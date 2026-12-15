#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Atualizador independente do Kaze Link (`kaze-updater.exe`):
//! - Verifica assinatura Ed25519 + SHA-256 do instalador antes de qualquer alteração
//! - Registra log completo em `%APPDATA%\KazeLink\logs\update.log` e progresso em `update-progress.json`
//! - Encerra todos os processos Kaze Link com segurança e libera teclas modificadoras (`release_stuck_modifier_keys`)
//! - Cria backup da versão atual, executa instalador em modo `/VERYSILENT`, valida `--self-check`
//! - Rollback automático caso a instalação ou `--self-check` falhe
//! - Relança automaticamente o `kaze-app.exe` (com `--auto-start-host` se o Host estava ativo antes!)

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

fn sha256_file_hex(path: &Path) -> std::io::Result<String> {
    let bytes = fs::read(path)?;
    let digest = Sha256::digest(&bytes);
    let mut s = String::with_capacity(64);
    for b in digest {
        s.push_str(&format!("{b:02x}"));
    }
    Ok(s)
}

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DETACHED_PROCESS: u32 = 0x0000_0008;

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
        let _ = fs::write(data_dir.join("update-progress.json"), bytes);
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
    // Fecha apenas o Edge isolado da UI do Kaze Link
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
    // Garante que nenhuma tecla modificadora ficou presa após encerrar kaze-host.exe
    release_stuck_modifier_keys();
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

fn relaunch_app(install_dir: &Path, relaunch_host: bool, headless: bool, data_dir: &Path) {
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
    if relaunch_host {
        cmd.arg("--auto-start-host");
    }
    if headless {
        cmd.arg("--headless").arg("--no-auto-check");
    }
    match cmd
        .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW)
        .spawn()
    {
        Ok(child) => log_update(
            data_dir,
            "INFO",
            &format!(
                "Relançado {} (PID={}, auto_start_host={})",
                app_exe.display(),
                child.id(),
                relaunch_host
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
            "=== Iniciando kaze-updater.exe | setup={} | install_dir={} | relaunch_host={} ===",
            setup_path.display(),
            install_dir.display(),
            relaunch_host_flag
        ),
    );
    write_progress(&data_dir, "verifying", 10, "Verificando assinatura Ed25519 e SHA-256...", false, true);

    let raw = fs::read_to_string(&manifest_path)?;
    let manifest: UpdateManifest = serde_json::from_str(raw.trim_start_matches('\u{FEFF}'))?;

    // 1) Verificação criptográfica obrigatória (Ed25519 + SHA-256)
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
        &format!("Integridade OK (Ed25519 + SHA-256={actual_sha}) para v{}", manifest.version),
    );

    // 2) Encerra todos os processos do Kaze Link com segurança e faz backup
    write_progress(&data_dir, "closing", 30, "Encerrando Kaze Link e preparando backup...", false, true);
    std::thread::sleep(Duration::from_millis(350));
    kill_all_kaze_targets(&data_dir);
    std::thread::sleep(Duration::from_millis(500));

    let backup_dir = data_dir.join("backup-prev");
    backup_install_dir(&install_dir, &backup_dir);
    log_update(&data_dir, "INFO", &format!("Backup salvo em {}", backup_dir.display()));

    // 3) Executa instalador em modo silencioso
    write_progress(
        &data_dir,
        "installing",
        60,
        &format!("Instalando Kaze Link v{}...", manifest.version),
        false,
        true,
    );
    let install_lower = install_dir.to_string_lossy().to_ascii_lowercase();
    let mode_arg = if install_lower.contains("\\program files") {
        "/ALLUSERS"
    } else {
        "/CURRENTUSER"
    };
    let inno_log = data_dir.join("logs").join("inno-setup.log");
    let log_arg = format!("/LOG={}", inno_log.display());
    let dir_arg = format!("/DIR={}", install_dir.display());
    log_update(
        &data_dir,
        "INFO",
        &format!("Executando instalador silencioso ({mode_arg}, dir={})", install_dir.display()),
    );
    let status = Command::new(&setup_path)
        .args([
            mode_arg,
            "/SP-",
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/CLOSEAPPLICATIONS",
            &log_arg,
            &dir_arg,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .status();

    let install_ok = matches!(status, Ok(s) if s.success());
    log_update(&data_dir, "INFO", &format!("Resultado do instalador: install_ok={install_ok} ({status:?})"));

    // 4) Valida nova versão com --self-check
    write_progress(&data_dir, "self_check", 85, "Validando nova versão (--self-check)...", false, true);
    let new_app = install_dir.join("kaze-app.exe");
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
        o.status.success()
            && String::from_utf8_lossy(&o.stdout).contains("KAZE_SELF_CHECK_OK=")
    });

    let mut st = load_update_state(&data_dir);

    if !self_check_ok {
        log_update(
            &data_dir,
            "WARN",
            &format!("Self-check falhou para v{} — executando ROLLBACK automático!", manifest.version),
        );
        write_progress(
            &data_dir,
            "rollback",
            92,
            "Nova versão falhou ao iniciar — restaurando versão anterior...",
            false,
            false,
        );
        restore_backup(&backup_dir, &install_dir);
        st.last_rollback = Some(format!(
            "Versão {} falhou no self-check e foi revertida com segurança.",
            manifest.version
        ));
        st.apply_on_exit = false;
        st.downloaded_setup_path = None;
        st.verified = false;
        let _ = save_update_state(&data_dir, &st);
        write_progress(
            &data_dir,
            "rolled_back",
            100,
            "Versão anterior restaurada com sucesso.",
            true,
            false,
        );
        if relaunch_app_flag {
            relaunch_app(&install_dir, relaunch_host_flag, relaunch_headless, &data_dir);
        }
        return Ok(());
    }

    // 5) Sucesso! Salva Novidades, limpa backup e relança automaticamente!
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
    let _ = save_update_state(&data_dir, &st);
    let _ = fs::remove_dir_all(&backup_dir);
    write_progress(
        &data_dir,
        "completed",
        100,
        &format!("Atualizado para v{}! Relançando Kaze Link...", manifest.version),
        true,
        true,
    );

    if relaunch_app_flag {
        relaunch_app(&install_dir, relaunch_host_flag, relaunch_headless, &data_dir);
    }
    log_update(&data_dir, "INFO", "=== Atualização concluída com sucesso ===");
    Ok(())
}
