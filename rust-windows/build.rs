fn main() {
    println!("cargo:rerun-if-changed=ui/");
    println!("cargo:rerun-if-changed=assets/");
    println!("cargo:rerun-if-changed=VERSION");

    let version = std::fs::read_to_string("VERSION")
        .unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string());
    println!("cargo:rustc-env=KESTREL_APP_VERSION={}", version.trim());

    if std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() == "windows" {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/kestrel.ico");
        res.set("ProductName", "Kestrel Browser");
        res.set("FileDescription", "Kestrel Browser (Chromium + Slint)");
        if let Err(err) = res.compile() {
            println!("cargo:warning=Failed to embed Windows icon resource: {}", err);
        }
    }

    slint_build::compile("ui/app.slint").expect("Failed to compile Slint UI files");
}
