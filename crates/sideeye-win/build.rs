fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=assets/sideeye.ico");
    println!("cargo:rerun-if-changed=assets/brand_64.rgba");
    println!("cargo:rerun-if-changed=assets/yunet.onnx");
    println!("cargo:rerun-if-changed=assets/whenet.onnx");
    println!("cargo:rerun-if-changed=assets/mobilefacenet.onnx");

    let mut res = winresource::WindowsResource::new();
    res.set_manifest_file("app.manifest");
    res.set_icon("assets/sideeye.ico");
    res.set("ProductName", "SideEye for Windows");
    res.set(
        "FileDescription",
        "SideEye for Windows \u{2014} Local AI Screen Privacy",
    );
    res.set("CompanyName", "SideEye-Windows Contributors");
    res.set("LegalCopyright", "Copyright (c) 2026 SideEye-Windows contributors");
    res.set("OriginalFilename", "sideeye.exe");
    res.set("InternalName", "sideeye");
    if let Err(e) = res.compile() {
        println!("cargo:warning=winresource skipped: {e}");
    }
}
