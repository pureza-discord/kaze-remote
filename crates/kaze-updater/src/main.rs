#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Atualizador independente SaaS Pro do Kaze Link (`kaze-updater.exe`):
//! - Verifica assinatura Ed25519 + SHA-256 do instalador antes de encerrar o app
//! - Aguarda encerramento limpo do processo pai (`--parent-pid`) antes de fallback `taskkill /F`
//! - Libera teclas modificadoras (`release_stuck_modifier_keys`) para nunca travar o teclado local
//! - Detecta automaticamente se `install_dir` requer elevação UAC (`C:\Program Files\KazeLink`):
//!     * Pasta gravável (per-user): executa `/CURRENTUSER /VERYSILENT /NOAUTOLAUNCH` sem UAC
//!     * Pasta protegida (Program Files): eleva via `ShellExecuteExW("runas")` com `/ALLUSERS /VERYSILENT /NOAUTOLAUNCH`
//! - Valida `--self-check` com versão exata instalada (`KAZE_SELF_CHECK_OK=X.Y.Z`) + rollback automático
//! - É o ÚNICO responsável por relançar `kaze-app.exe --after-update` na sessão normal do usuário (sem corrida com o Inno Setup!)

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kaze_features::social::app_data_dir;
use kaze_features::updater::{
    load_update_state, save_update_state, verify_manifest_signature, UpdateManifest,
    WhatsNewEntry, OFFICIAL_UPDATE_PUBLIC_KEY_HEX,
};
use kaze_input::release_stuck_modifier_keys;
use serde::Serialize;
use sha2::{Digest, Sha256};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
};
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

fn sha256_file_hex(path: &Path) -> std::io::Result<String> {
    let bytes = fs::read(path)?;
    let digest = Sha256::digest(&bytes);
    let mut s = String::with_capacity(64);
    for b in digest {
        s.push_str(&format!("{b:02x}"));
    }
    Ok(s)
}

#[derive(Serialize)]
struct UpdateProgress {
    phase: String,
    percent: u8,
    message: String,
    done: bool,
    ok: bool,
    updated_at_unix: u64,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn log_update(data_dir: &Path, level: &str, msg: &str) {
    let dir = data_dir.join("logs");
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("update.log");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "[{}] [{}] {}", now_unix(), level, msg);
    }
}

fn write_progress(data_dir: &Path, phase: &str, percent: u8, message: &str, done: bool, ok: bool) {
    let _ = fs::create_dir_all(data_dir);
    let p = UpdateProgress {
        phase: phase.to_string(),
        percent,
        message: message.to_string(),
        done,
        ok,
        updated_at_unix: now_unix(),
    };
    if let Ok(bytes) = serde_json::to_vec_pretty(&p) {
        let tmp = data_dir.join("update-progress.json.tmp");
        let dst = data_dir.join("update-progress.json");
        if fs::write(&tmp, &bytes).is_ok() {
            let _ = fs::rename(&tmp, &dst).or_else(|_| fs::write(&dst, &bytes));
        }
    }
}

/// Aguarda até `timeout_ms` pelo encerramento gracioso do processo pai (`kaze-app.exe`).
fn wait_for_parent_exit(parent_pid: u32, timeout_ms: u32) {
    if parent_pid == 0 {
        return;
    }
    unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, parent_pid) {
            let _ = WaitForSingleObject(handle, timeout_ms);
            let _ = CloseHandle(handle);
        }
    }
}

fn kill_all_kaze_targets(data_dir: &Path) {
    let _ = fs::remove_file(data_dir.join("app-url.txt"));
    for exe in [
        "kaze-viewer.exe",
        "kaze-host.exe",
        "kaze-signaling.exe",
        "kaze-app.exe",
    ] {
        let _ = Command::new("taskkill")
            .args(["/F", "/IM", exe])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    // Fecha apenas o perfil WebView/Edge isolado da UI do Kaze Link (nunca toca no Kaze Launcher nem no navegador do usuário)
    let _ = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-WindowStyle",
            "Hidden",
            "-Command",
            "Get-CimInstance Win32_Process -Filter \"Name='msedge.exe'\" | Where-Object { $_.CommandLine -like '*KazeLink*ui-profile*' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    release_stuck_modifier_keys();
}

/// Verifica se o usuário atual tem permissão de escrita em `install_dir` (sem precisar de UAC).
fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".kaze-write-probe-{}", std::process::id()));
    match OpenOptions::new().create(true).write(true).open(&probe) {
        Ok(f) => {
            drop(f);
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Executa o instalador com elevação UAC (`ShellExecuteExW` com verbo `"runas"`) e aguarda conclusão.
fn run_elevated_installer(setup_path: &Path, args: &[String]) -> Result<u32, String> {
    let to_wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let quote_arg = |a: &str| -> String {
        if a.contains(' ') || a.contains('\t') {
            format!("\"{a}\"")
        } else {
            a.to_string()
        }
    };
    let params_str = args
        .iter()
        .map(|a| quote_arg(a))
        .collect::<Vec<_>>()
        .join(" ");

    let verb_w = to_wide("runas");
    let file_w = to_wide(&setup_path.to_string_lossy());
    let params_w = to_wide(&params_str);

    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb_w.as_ptr()),
        lpFile: PCWSTR(file_w.as_ptr()),
        lpParameters: PCWSTR(params_w.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };

    unsafe {
        if let Err(e) = ShellExecuteExW(&mut sei) {
            return Err(format!("Elevação UAC recusada ou falhou: {e}"));
        }
        if sei.hProcess.is_invalid() {
            return Err("ShellExecuteExW não retornou handle de processo do instalador".into());
        }
        let wait_res = WaitForSingleObject(sei.hProcess, 180_000);
        let mut exit_code: u32 = 1;
        let _ = GetExitCodeProcess(sei.hProcess, &mut exit_code);
        let _ = CloseHandle(sei.hProcess);
        if wait_res != WAIT_OBJECT_0 {
            return Err("Tempo limite de 180s excedido aguardando instalador elevado".into());
        }
        Ok(exit_code)
    }
}

fn backup_install_dir(install_dir: &Path, backup_dir: &Path) {
    let _ = fs::remove_dir_all(backup_dir);
    let _ = fs::create_dir_all(backup_dir);
    for bin in [
        "kaze-app.exe",
        "kaze-host.exe",
        "kaze-viewer.exe",
        "kaze-signaling.exe",
        "kaze-updater.exe",
    ] {
        let src = install_dir.join(bin);
        if src.exists() {
            let _ = fs::copy(&src, backup_dir.join(bin));
        }
    }
}

fn restore_backup(backup_dir: &Path, install_dir: &Path) {
    for bin in [
        "kaze-app.exe",
        "kaze-host.exe",
        "kaze-viewer.exe",
        "kaze-signaling.exe",
        "kaze-updater.exe",
    ] {
        let src = backup_dir.join(bin);
        if src.exists() {
            let _ = fs::copy(&src, install_dir.join(bin));
        }
    }
}

fn relaunch_app(
    install_dir: &Path,
    relaunch_host: bool,
    headless: bool,
    after_update: bool,
    data_dir: &Path,
) {
    let app_exe = install_dir.join("kaze-app.exe");
    if !app_exe.exists() {
        log_update(
            data_dir,
            "ERROR",
            &format!("Não foi possível relançar: {} não existe", app_exe.display()),
        );
        return;
    }
    let mut cmd = Command::new(&app_exe);
    if after_update {
        cmd.arg("--after-update");
    }
    if relaunch_host {
        cmd.arg("--auto-start-host");
    }
    if headless {
        cmd.arg("--headless").arg("--no-auto-check");
    }
    match cmd
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
    {
        Ok(child) => log_update(
            data_dir,
            "INFO",
            &format!(
                "Relançado {} (PID={}, after_update={}, auto_start_host={}, headless={})",
                app_exe.display(),
                child.id(),
                after_update,
                relaunch_host,
                headless
            ),
        ),
        Err(e) => log_update(
            data_dir,
            "ERROR",
            &format!("Falha ao relançar {}: {e}", app_exe.display()),
        ),
    }
}

fn main() -> anyhow::Result<()> {
    let mut setup_path = PathBuf::new();
    let mut manifest_path = PathBuf::new();
    let mut install_dir = PathBuf::new();
    let mut data_dir = app_data_dir();
    let mut pubkey_override: Option<String> = None;
    let mut parent_pid: u32 = 0;
    let mut relaunch_app_flag = true;
    let mut relaunch_host_flag = false;
    let mut relaunch_headless = false;

    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--setup" => setup_path = PathBuf::from(it.next().unwrap_or_default()),
            "--manifest" => manifest_path = PathBuf::from(it.next().unwrap_or_default()),
            "--install-dir" => install_dir = PathBuf::from(it.next().unwrap_or_default()),
            "--data-dir" => data_dir = PathBuf::from(it.next().unwrap_or_default()),
            "--pubkey" => {
                let v = it.next().unwrap_or_default();
                if !v.trim().is_empty() {
                    pubkey_override = Some(v);
                }
            }
            "--parent-pid" => {
                parent_pid = it.next().unwrap_or_default().parse().unwrap_or(0);
            }
            "--no-relaunch" => relaunch_app_flag = false,
            "--relaunch-host" => relaunch_host_flag = true,
            "--relaunch-headless" => relaunch_headless = true,
            _ => {}
        }
    }

    log_update(
        &data_dir,
        "INFO",
        &format!(
            "=== Iniciando kaze-updater.exe | setup={} | install_dir={} | parent_pid={} | relaunch_host={} ===",
            setup_path.display(),
            install_dir.display(),
            parent_pid,
            relaunch_host_flag
        ),
    );
    write_progress(
        &data_dir,
        "verifying",
        45,
        "Verificando assinatura Ed25519 e integridade SHA-256...",
        false,
        true,
    );

    let raw = fs::read_to_string(&manifest_path)?;
    let manifest: UpdateManifest = serde_json::from_str(raw.trim_start_matches('\u{FEFF}'))?;

    // 1) Verificação criptográfica obrigatória (Ed25519 + SHA-256) ANTES de encerrar o app!
    let pubkey = pubkey_override
        .as_deref()
        .unwrap_or(OFFICIAL_UPDATE_PUBLIC_KEY_HEX);
    if !verify_manifest_signature(&manifest, pubkey) {
        let msg = "Assinatura Ed25519 inválida ou ausente";
        log_update(&data_dir, "ERROR", msg);
        write_progress(&data_dir, "failed", 100, msg, true, false);
        anyhow::bail!(msg);
    }
    let actual_sha = sha256_file_hex(&setup_path)?;
    if !actual_sha.eq_ignore_ascii_case(&manifest.windows_setup_sha256) {
        let msg = format!(
            "SHA-256 divergente! esperado={}, atual={}",
            manifest.windows_setup_sha256, actual_sha
        );
        log_update(&data_dir, "ERROR", &msg);
        write_progress(&data_dir, "failed", 100, &msg, true, false);
        anyhow::bail!(msg);
    }
    log_update(
        &data_dir,
        "INFO",
        &format!(
            "Integridade OK (Ed25519 + SHA-256={actual_sha}) para v{}",
            manifest.version
        ),
    );

    // 2) Aguarda encerramento gracioso do app pai, encerra processos restantes e cria backup
    write_progress(
        &data_dir,
        "closing",
        58,
        "Encerrando Kaze Link com segurança...",
        false,
        true,
    );
    wait_for_parent_exit(parent_pid, 3500);
    kill_all_kaze_targets(&data_dir);
    std::thread::sleep(Duration::from_millis(600));

    let backup_dir = data_dir.join("backup-prev");
    backup_install_dir(&install_dir, &backup_dir);
    log_update(
        &data_dir,
        "INFO",
        &format!("Backup salvo em {}", backup_dir.display()),
    );

    // 3) Detecta automaticamente se a pasta de instalação exige elevação UAC (ex.: C:\Program Files\KazeLink)
    let writable = is_dir_writable(&install_dir);
    let mode_arg = if writable { "/CURRENTUSER" } else { "/ALLUSERS" };
    let inno_log = data_dir.join("logs").join("inno-setup.log");
    let args = vec![
        mode_arg.to_string(),
        "/SP-".to_string(),
        "/VERYSILENT".to_string(),
        "/SUPPRESSMSGBOXES".to_string(),
        "/NORESTART".to_string(),
        "/CLOSEAPPLICATIONS".to_string(),
        "/NOAUTOLAUNCH".to_string(),
        format!("/LOG={}", inno_log.display()),
        format!("/DIR={}", install_dir.display()),
    ];

    let install_msg = if writable {
        format!("Instalando Kaze Link v{}...", manifest.version)
    } else {
        format!(
            "Instalando Kaze Link v{} (confirme o aviso de administrador do Windows)...",
            manifest.version
        )
    };
    write_progress(&data_dir, "installing", 72, &install_msg, false, true);
    log_update(
        &data_dir,
        "INFO",
        &format!(
            "Executando instalador silencioso ({mode_arg}, writable={writable}, dir={})",
            install_dir.display()
        ),
    );

    let install_result: Result<u32, String> = if writable {
        match Command::new(&setup_path)
            .args(&args)
            .creation_flags(CREATE_NO_WINDOW)
            .status()
        {
            Ok(st) => Ok(st.code().unwrap_or(1) as u32),
            Err(e) => Err(format!("Falha ao executar instalador: {e}")),
        }
    } else {
        run_elevated_installer(&setup_path, &args)
    };

    let install_ok = matches!(install_result, Ok(0));
    log_update(
        &data_dir,
        "INFO",
        &format!("Resultado do instalador: install_ok={install_ok} ({install_result:?})"),
    );

    // 4) Valida nova versão com --self-check (exige versão exata!)
    write_progress(
        &data_dir,
        "self_check",
        88,
        "Validando nova versão (--self-check)...",
        false,
        true,
    );
    let new_app = install_dir.join("kaze-app.exe");
    let expected_marker = format!("KAZE_SELF_CHECK_OK={}", manifest.version.trim());
    let check_out = if install_ok && new_app.exists() {
        Command::new(&new_app)
            .arg("--self-check")
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()
    } else {
        None
    };

    let self_check_ok = check_out.as_ref().is_some_and(|o| {
        let out_s = String::from_utf8_lossy(&o.stdout);
        o.status.success() && out_s.contains(&expected_marker)
    });

    let mut st = load_update_state(&data_dir);

    if !self_check_ok {
        let err_detail = match &install_result {
            Err(e) => e.clone(),
            Ok(code) if *code != 0 => format!("Instalador retornou código {code} (veja inno-setup.log)"),
            _ => format!(
                "Self-check da v{} falhou (esperado '{}', obtido '{}')",
                manifest.version,
                expected_marker,
                check_out
                    .as_ref()
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                    .unwrap_or_default()
            ),
        };
        log_update(
            &data_dir,
            "WARN",
            &format!("Atualização falhou ({err_detail}) — executando ROLLBACK/recuperação!"),
        );
        if writable {
            write_progress(
                &data_dir,
                "rollback",
                94,
                "Restaurando versão anterior...",
                false,
                false,
            );
            restore_backup(&backup_dir, &install_dir);
        }
        st.last_rollback = Some(err_detail.clone());
        st.last_error = Some(err_detail.clone());
        st.apply_on_exit = false;
        st.downloaded_setup_path = None;
        st.verified = false;
        let _ = save_update_state(&data_dir, &st);
        write_progress(&data_dir, "failed", 100, &err_detail, true, false);
        // Sempre relança a versão anterior para o usuário nunca ficar sem app aberto!
        if relaunch_app_flag {
            relaunch_app(&install_dir, relaunch_host_flag, relaunch_headless, false, &data_dir);
        }
        return Ok(());
    }

    // 5) Sucesso! Salva Novidades, limpa backup/setup antigo e relança automaticamente!
    log_update(
        &data_dir,
        "INFO",
        &format!(
            "Self-check OK: {}",
            String::from_utf8_lossy(&check_out.unwrap().stdout).trim()
        ),
    );
    st.whats_new = Some(WhatsNewEntry {
        version: manifest.version.clone(),
        release_notes: manifest.release_notes.clone(),
        dismissed: false,
    });
    st.available = None;
    st.downloaded_setup_path = None;
    st.verified = false;
    st.apply_on_exit = false;
    st.last_error = None;
    st.last_rollback = None;
    let _ = save_update_state(&data_dir, &st);
    let _ = fs::remove_dir_all(&backup_dir);
    // Só remove o instalador se ele estiver dentro do cache de updates em %APPDATA% (nunca apaga arquivos de dist/ ou Downloads!)
    if setup_path.starts_with(data_dir.join("updates")) {
        let _ = fs::remove_file(&setup_path);
    }
    write_progress(
        &data_dir,
        "completed",
        100,
        &format!("Atualizado para v{}! Relançando Kaze Link...", manifest.version),
        true,
        true,
    );

    if relaunch_app_flag {
        relaunch_app(
            &install_dir,
            relaunch_host_flag,
            relaunch_headless,
            true,
            &data_dir,
        );
    }
    log_update(&data_dir, "INFO", "=== Atualização concluída com sucesso ===");
    Ok(())
}
