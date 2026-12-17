use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=assets/sideeye-setup.ico");
    println!("cargo:rerun-if-changed=assets/brand_64.rgba");
    println!("cargo:rerun-if-env-changed=SIDEEYE_BIN_PATH");

    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let default_exe = manifest_dir
        .join("..")
        .join("..")
        .join("target")
        .join("release")
        .join("sideeye.exe");
    println!("cargo:rerun-if-changed={}", default_exe.display());

    let source_exe = env::var_os("SIDEEYE_BIN_PATH")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .unwrap_or(default_exe);

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let out_bin = out_dir.join("embedded_sideeye.bin");

    if source_exe.is_file() {
        fs::copy(&source_exe, &out_bin).expect("copy sideeye.exe into setup payload");
    } else {
        fs::write(&out_bin, b"SIDEEYE_PLACEHOLDER").expect("write setup placeholder payload");
    }

    let mut res = winresource::WindowsResource::new();
    res.set_manifest_file("app.manifest");
    res.set_icon("assets/sideeye-setup.ico");
    res.set("ProductName", "SideEye for Windows");
    res.set("FileDescription", "SideEye for Windows Setup Wizard");
    res.set("CompanyName", "SideEye-Windows Contributors");
    res.set("LegalCopyright", "Copyright (c) 2026 SideEye-Windows contributors");
    res.set("OriginalFilename", "sideeye-setup.exe");
    res.set("InternalName", "sideeye-setup");
    if let Err(e) = res.compile() {
        println!("cargo:warning=winresource skipped: {e}");
    }
}
