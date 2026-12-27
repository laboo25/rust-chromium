fn main() {
    println!("cargo:rerun-if-changed=ui/");
    println!("cargo:rerun-if-changed=assets/");
    println!("cargo:rerun-if-changed=VERSION");

    let version = std::fs::read_to_string("VERSION")
        .unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string());
    let clean_version = version.trim();
    println!("cargo:rustc-env=KESTREL_APP_VERSION={}", clean_version);

    if std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() == "windows" {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/kestrel.ico");
        res.set("ProductName", "Kestrel Browser");
        res.set("CompanyName", "Kestrel Browser Contributors");
        res.set("FileDescription", "Kestrel Browser (Chromium + Slint)");
        res.set("OriginalFilename", "kestrel-browser.exe");
        res.set("InternalName", "kestrel-browser");
        res.set("FileVersion", clean_version);
        res.set("ProductVersion", clean_version);
        let core = clean_version.split('-').next().unwrap_or("0.0.0");
        let mut parts = core.split('.').filter_map(|p| p.parse::<u64>().ok());
        let maj = parts.next().unwrap_or(0);
        let min = parts.next().unwrap_or(0);
        let pat = parts.next().unwrap_or(0);
        let packed = (maj << 48) | (min << 32) | (pat << 16);
        res.set_version_info(winresource::VersionInfo::FILEVERSION, packed);
        res.set_version_info(winresource::VersionInfo::PRODUCTVERSION, packed);
        if let Err(err) = res.compile() {
            println!("cargo:warning=Failed to embed Windows icon/version resource: {}", err);
        }
    }

    slint_build::compile("ui/app.slint").expect("Failed to compile Slint UI files");
}
