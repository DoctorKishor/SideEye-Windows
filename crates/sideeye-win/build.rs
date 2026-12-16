fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=assets/yunet.onnx");
    println!("cargo:rerun-if-changed=assets/whenet.onnx");
    println!("cargo:rerun-if-changed=assets/mobilefacenet.onnx");

    let mut res = winresource::WindowsResource::new();
    res.set_manifest_file("app.manifest");
    if let Err(e) = res.compile() {
        println!("cargo:warning=winresource skipped: {e}");
    }
}
