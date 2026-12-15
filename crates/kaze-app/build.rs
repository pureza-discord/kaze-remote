//! Gera lista de assets estáticos embutidos de `apps/desktop/dist/` em tempo de compilação.
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn collect_files(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, base, out);
        } else if let Ok(rel) = path.strip_prefix(base) {
            let web_path = format!("/{}", rel.to_string_lossy().replace('\\', "/"));
            out.push((web_path, path));
        }
    }
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let dist_dir = manifest_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("apps")
        .join("desktop")
        .join("dist");

    println!("cargo:rerun-if-changed={}", dist_dir.display());
    let mut files = Vec::new();
    collect_files(&dist_dir, &dist_dir, &mut files);

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let mut code = String::from("pub fn lookup_asset(path: &str) -> Option<(&'static str, &'static [u8])> {\n    match path {\n");
    for (web_path, abs_path) in files {
        let mime = if web_path.ends_with(".html") {
            "text/html; charset=utf-8"
        } else if web_path.ends_with(".js") {
            "application/javascript; charset=utf-8"
        } else if web_path.ends_with(".css") {
            "text/css; charset=utf-8"
        } else if web_path.ends_with(".svg") {
            "image/svg+xml"
        } else if web_path.ends_with(".png") {
            "image/png"
        } else {
            "application/octet-stream"
        };
        let escaped = abs_path.to_string_lossy().replace('\\', "\\\\");
        if web_path == "/index.html" {
            code.push_str(&format!(
                "        \"/\" | \"/index.html\" => Some((\"{mime}\", include_bytes!(\"{escaped}\"))),\n"
            ));
        } else {
            code.push_str(&format!(
                "        \"{web_path}\" => Some((\"{mime}\", include_bytes!(\"{escaped}\"))),\n"
            ));
        }
    }
    code.push_str("        _ => None,\n    }\n}\n");
    fs::write(out_dir.join("embedded_assets.rs"), code).unwrap();

    // Embute icon.ico no executável PE do kaze-app.exe (Explorer, Barra de Tarefas, Bandeja)
    let ico = manifest_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("resources")
        .join("branding")
        .join("icon.ico");
    println!("cargo:rerun-if-changed={}", ico.display());
    if ico.exists() {
        let rc_path = out_dir.join("kaze_icon.rc");
        let ico_escaped = ico.to_string_lossy().replace('\\', "/");
        fs::write(&rc_path, format!("1 ICON \"{ico_escaped}\"\n")).unwrap();

        let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
        if target_env == "msvc" {
            let res_path = out_dir.join("kaze_icon.res");
            if let Ok(st) = std::process::Command::new("rc.exe")
                .args(["/fo", res_path.to_str().unwrap(), rc_path.to_str().unwrap()])
                .status()
            {
                if st.success() && res_path.exists() {
                    println!("cargo:rustc-link-arg={}", res_path.display());
                }
            }
            return;
        }

        let obj_path = out_dir.join("kaze_icon.o");
        let mut windres = PathBuf::from("windres");
        if let Ok(local) = env::var("LOCALAPPDATA") {
            let cand = PathBuf::from(local).join(r"KazeToolchain\mingw64\bin\windres.exe");
            if cand.exists() {
                windres = cand;
            }
        }
        if let Ok(st) = std::process::Command::new(&windres)
            .args([
                rc_path.to_str().unwrap(),
                "-O",
                "coff",
                "-o",
                obj_path.to_str().unwrap(),
            ])
            .status()
        {
            if st.success() && obj_path.exists() {
                println!("cargo:rustc-link-arg={}", obj_path.display());
            }
        }
    }
}
