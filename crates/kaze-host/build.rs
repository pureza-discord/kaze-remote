use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico = manifest_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("resources")
        .join("branding")
        .join("icon.ico");
    println!("cargo:rerun-if-changed={}", ico.display());
    if !ico.exists() {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let rc_path = out_dir.join("kaze_icon.rc");
    let ico_escaped = ico.to_string_lossy().replace('\\', "/");
    fs::write(&rc_path, format!("1 ICON \"{ico_escaped}\"\n")).unwrap();

    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "msvc" {
        let res_path = out_dir.join("kaze_icon.res");
        if let Ok(st) = Command::new("rc.exe")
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

    let status = Command::new(&windres)
        .args([
            rc_path.to_str().unwrap(),
            "-O",
            "coff",
            "-o",
            obj_path.to_str().unwrap(),
        ])
        .status();

    if let Ok(st) = status {
        if st.success() && obj_path.exists() {
            println!("cargo:rustc-link-arg={}", obj_path.display());
        }
    }
}
