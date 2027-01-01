//! Per-user Windows Default Browser and URL/file association helper.
//! Uses built-in `reg.exe` and `explorer.exe` (no admin rights, zero extra crates).

#[cfg(target_os = "windows")]
fn run_reg(args: &[&str]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = std::process::Command::new("reg")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to invoke reg.exe: {}", e))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!("reg.exe failed: {}", stderr.trim()))
    }
}

#[cfg(target_os = "windows")]
fn open_command_for_exe(exe_path: &str) -> String {
    format!("\"{}\" --url=\"%1\"", exe_path)
}

#[cfg(target_os = "windows")]
pub fn register_default_browser() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Failed to resolve executable: {}", e))?;
    let exe_str = exe.to_string_lossy().to_string();
    let icon_val = format!("\"{}\",0", exe_str);
    let open_cmd = open_command_for_exe(&exe_str);

    // 1. Register ProgIDs for web URLs/documents and PDF files (per-user HKCU).
    for (prog_id, friendly_name) in [
        ("AuroraHTML", "Aurora HTML Document"),
        ("AuroraPDF", "Aurora PDF Document"),
    ] {
        let base = format!("HKCU\\Software\\Classes\\{}", prog_id);
        let icon_key = format!("{}\\DefaultIcon", base);
        let cmd_key = format!("{}\\shell\\open\\command", base);
        run_reg(&["add", &base, "/ve", "/d", friendly_name, "/f"])?;
        run_reg(&["add", &base, "/v", "FriendlyTypeName", "/d", friendly_name, "/f"])?;
        run_reg(&["add", &base, "/v", "URL Protocol", "/d", "", "/f"])?;
        run_reg(&["add", &icon_key, "/ve", "/d", &icon_val, "/f"])?;
        run_reg(&["add", &cmd_key, "/ve", "/d", &open_cmd, "/f"])?;
    }

    // 2. Register StartMenuInternet client + Capabilities for Windows Default Apps.
    let client = "HKCU\\Software\\Clients\\StartMenuInternet\\AuroraBrowser";
    let caps = format!("{}\\Capabilities", client);
    let url_assoc = format!("{}\\URLAssociations", caps);
    let file_assoc = format!("{}\\FileAssociations", caps);
    let start_icon = format!("{}\\DefaultIcon", client);
    let start_cmd = format!("{}\\shell\\open\\command", client);

    run_reg(&["add", client, "/ve", "/d", "Aurora Browser", "/f"])?;
    run_reg(&["add", &start_icon, "/ve", "/d", &icon_val, "/f"])?;
    run_reg(&["add", &start_cmd, "/ve", "/d", &format!("\"{}\"", exe_str), "/f"])?;

    run_reg(&["add", &caps, "/v", "ApplicationName", "/d", "Aurora Browser", "/f"])?;
    run_reg(&[
        "add",
        &caps,
        "/v",
        "ApplicationDescription",
        "/d",
        "Fast, modern minimal desktop browser with extension support.",
        "/f",
    ])?;
    run_reg(&["add", &caps, "/v", "ApplicationIcon", "/d", &icon_val, "/f"])?;

    // URL protocol associations
    for proto in ["http", "https"] {
        run_reg(&["add", &url_assoc, "/v", proto, "/d", "AuroraHTML", "/f"])?;
    }

    // File extension associations
    for ext in [".htm", ".html", ".xhtml", ".svg", ".webp"] {
        run_reg(&["add", &file_assoc, "/v", ext, "/d", "AuroraHTML", "/f"])?;
        let owp = format!("HKCU\\Software\\Classes\\{}\\OpenWithProgids", ext);
        run_reg(&["add", &owp, "/v", "AuroraHTML", "/t", "REG_NONE", "/f"])?;
    }
    run_reg(&["add", &file_assoc, "/v", ".pdf", "/d", "AuroraPDF", "/f"])?;
    run_reg(&[
        "add",
        "HKCU\\Software\\Classes\\.pdf\\OpenWithProgids",
        "/v",
        "AuroraPDF",
        "/t",
        "REG_NONE",
        "/f",
    ])?;

    // 3. Publish under RegisteredApplications so Windows Settings lists Aurora Browser.
    run_reg(&[
        "add",
        "HKCU\\Software\\RegisteredApplications",
        "/v",
        "AuroraBrowser",
        "/d",
        "Software\\Clients\\StartMenuInternet\\AuroraBrowser\\Capabilities",
        "/f",
    ])?;

    Ok(())
}

#[cfg(target_os = "windows")]
pub fn open_windows_default_apps_settings() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("explorer.exe")
        .arg("ms-settings:defaultapps")
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Failed to open Windows Default Apps settings: {}", e))
}

#[cfg(target_os = "windows")]
pub fn is_default_browser() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("reg")
        .args([
            "query",
            "HKCU\\Software\\Microsoft\\Windows\\Shell\\Associations\\UrlAssociations\\https\\UserChoice",
            "/v",
            "ProgId",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let txt = String::from_utf8_lossy(&o.stdout);
            txt.contains("AuroraHTML")
        }
        _ => false,
    }
}

#[cfg(not(target_os = "windows"))]
pub fn register_default_browser() -> Result<(), String> {
    Err("Default browser registration is only available on Windows.".to_string())
}

#[cfg(not(target_os = "windows"))]
pub fn open_windows_default_apps_settings() -> Result<(), String> {
    Err("Windows Default Apps settings are only available on Windows.".to_string())
}

#[cfg(not(target_os = "windows"))]
pub fn is_default_browser() -> bool {
    false
}
