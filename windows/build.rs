use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn target_arch_dir() -> &'static str {
    match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x64",
        Ok("x86") => "x86",
        Ok("aarch64") => "arm64",
        _ => "x64",
    }
}

fn find_webview2_loader(build_dir: &Path, arch: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(build_dir).ok()?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("webview2-com-sys-") {
            continue;
        }
        let candidate = entry.path().join("out").join(arch).join("WebView2Loader.dll");
        if let Ok(meta) = fs::metadata(&candidate) {
            let mtime = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            if best.as_ref().is_none_or(|(prev, _)| mtime > *prev) {
                best = Some((mtime, candidate));
            }
        }
    }
    best.map(|(_, p)| p)
}

fn copy_if_needed(src: &Path, dst: &Path) {
    if let Some(parent) = dst.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let same = match (fs::metadata(src), fs::metadata(dst)) {
        (Ok(a), Ok(b)) => a.len() == b.len(),
        _ => false,
    };
    if !same {
        let _ = fs::copy(src, dst);
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    // On GNU/MinGW targets, webview2-com-sys dynamically links WebView2Loader.dll.
    // Stage WebView2Loader.dll alongside the compiled binary and test executables
    // in target/<profile>/ and target/<profile>/deps/ so `cargo run`, `cargo test`,
    // and `cargo build --release` never fail with a missing-DLL dialog.
    let Ok(out_dir) = env::var("OUT_DIR") else {
        return;
    };
    let out_path = PathBuf::from(out_dir);
    // OUT_DIR = <target>/<profile>/build/<crate>-<hash>/out
    let Some(build_dir) = out_path.parent().and_then(|p| p.parent()) else {
        return;
    };
    let Some(profile_dir) = build_dir.parent() else {
        return;
    };

    if let Some(dll) = find_webview2_loader(build_dir, target_arch_dir()) {
        copy_if_needed(&dll, &profile_dir.join("WebView2Loader.dll"));
        copy_if_needed(&dll, &profile_dir.join("deps").join("WebView2Loader.dll"));
    }
}
