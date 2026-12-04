//! Windows: manifesto que pede administrador ao abrir (instalar driver exige).
fn main() {
    println!("cargo::rerun-if-changed=../../packaging/windows/mydriver.manifest");
    println!("cargo::rerun-if-changed=../../packaging/icone/mydriver.ico");
    let target_windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    // O compilador de recursos (rc.exe) só existe quando o build roda no próprio Windows.
    if target_windows && cfg!(windows) {
        let mut res = winresource::WindowsResource::new();
        res.set_manifest_file("../../packaging/windows/mydriver.manifest")
            .set_icon("../../packaging/icone/mydriver.ico")
            .set("FileDescription", "MyDriver - drivers de impressora")
            .set("ProductName", "MyDriver");
        if let Err(e) = res.compile_for("mydriver") {
            println!("cargo::warning=recursos do Windows não embutidos: {e}");
        }
    } else if target_windows {
        println!("cargo::warning=compilação cruzada: manifesto do Windows não embutido");
    }
}
