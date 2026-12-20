use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::registry::{
    BrowserModule, ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION,
};

const MAX_ARCHIVED_REPORTS: usize = 20;
const TRACE_TAIL_LINES: usize = 100;
const CEF_LOG_TAIL_LINES: usize = 60;

#[derive(Debug, Clone)]
pub struct CrashReport {
    pub title: String,
    pub summary: String,
    pub body: String,
    pub path: PathBuf,
    pub is_crash: bool,
}

/// Registry-managed crash & error reporting module.
pub struct CrashReporterModule {
    primary_window: bool,
}

impl CrashReporterModule {
    pub fn new(primary_window: bool) -> Self {
        Self { primary_window }
    }
}

impl BrowserModule for CrashReporterModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "core.crash_reporter",
            name: "Crash & Error Reporter",
            version: APP_VERSION,
            dependencies: &[],
            phase: ModulePhase::Initialized,
        }
    }

    fn on_init(&self, _registry: &ModuleRegistry) -> Result<(), String> {
        let dir = log_dir();
        let _ = std::fs::create_dir_all(dir.join("crash-reports"));
        Ok(())
    }

    fn on_shutdown(&self) -> Result<(), String> {
        mark_clean_exit(self.primary_window);
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn log_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("KestrelBrowser")
}

pub fn reports_dir() -> PathBuf {
    log_dir().join("crash-reports")
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn read_text_lossy(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let text = String::from_utf8_lossy(&bytes).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn tail_lines(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

fn read_cef_log_tail() -> Option<String> {
    let base = log_dir();
    let candidates = [
        base.join("cef.log"),
        base.join("cef_debug.log"),
        base.join("cef_cache").join("cef.log"),
        base.join("cef_cache").join("debug.log"),
        PathBuf::from("cef.log"),
        PathBuf::from("debug.log"),
    ];
    for path in candidates {
        if let Some(content) = read_text_lossy(&path) {
            return Some(format!(
                "[{}]\n{}",
                path.display(),
                tail_lines(&content, CEF_LOG_TAIL_LINES)
            ));
        }
    }
    None
}

fn extract_summary_line(native: Option<&str>, veh: Option<&str>, panic_txt: Option<&str>) -> String {
    if let Some(txt) = panic_txt {
        if let Some(line) = txt.lines().find(|l| l.starts_with("message=")) {
            return line.trim_start_matches("message=").to_string();
        }
        if let Some(line) = txt.lines().next() {
            return line.to_string();
        }
    }
    for src in [native, veh].into_iter().flatten() {
        let code = src
            .lines()
            .find(|l| l.starts_with("exception="))
            .map(|l| l.trim_start_matches("exception="));
        let module = src
            .lines()
            .find(|l| l.starts_with("fault_module="))
            .map(|l| l.trim_start_matches("fault_module="));
        let access = src
            .lines()
            .find(|l| l.starts_with("access="))
            .map(|l| l.trim_start_matches("access="));
        if let Some(c) = code {
            let mut parts = vec![c.to_string()];
            if let Some(m) = module {
                parts.push(format!("in {}", m));
            }
            if let Some(a) = access {
                parts.push(format!("({})", a));
            }
            return parts.join(" ");
        }
    }
    "Previous session closed unexpectedly before clean shutdown.".to_string()
}

fn assemble_report_body(
    app_version: &str,
    native: Option<&str>,
    veh: Option<&str>,
    panic_txt: Option<&str>,
    trace_tail: Option<&str>,
    cef_tail: Option<&str>,
    unclean_marker: Option<&str>,
    reason: &str,
) -> String {
    let mut out = String::with_capacity(4096);
    out.push_str("=== Kestrel Browser Diagnostic / Crash Report ===\n");
    out.push_str(&format!("App Version: v{}\n", app_version));
    out.push_str(&format!("OS: {} ({})\n", std::env::consts::OS, std::env::consts::ARCH));
    out.push_str(&format!("Report Reason: {}\n", reason));
    out.push_str(&format!("Timestamp (unix): {}\n", unix_secs()));
    if let Some(marker) = unclean_marker {
        out.push_str("\n--- Interrupted Session Marker ---\n");
        out.push_str(marker);
        out.push('\n');
    }
    if let Some(txt) = native {
        out.push_str("\n--- Native Unhandled Exception (SEH) ---\n");
        out.push_str(txt);
        out.push('\n');
    }
    if let Some(txt) = veh {
        out.push_str("\n--- Vectored Exception Capture (VEH) ---\n");
        out.push_str(txt);
        out.push('\n');
    }
    if let Some(txt) = panic_txt {
        out.push_str("\n--- Rust Panic & Backtrace ---\n");
        out.push_str(txt);
        out.push('\n');
    }
    if let Some(txt) = trace_tail {
        out.push_str("\n--- Last Trace Breadcrumbs ---\n");
        out.push_str(txt);
        out.push('\n');
    }
    if let Some(txt) = cef_tail {
        out.push_str("\n--- CEF / Chromium Log Tail ---\n");
        out.push_str(txt);
        out.push('\n');
    }
    if native.is_none() && veh.is_none() && panic_txt.is_none() && trace_tail.is_none() {
        out.push_str("\nNo native crash log or trace breadcrumbs were captured yet.\n");
    }
    out
}

fn prune_old_reports(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(u64, PathBuf)> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|s| s.to_str())
                    .map(|ext| ext.eq_ignore_ascii_case("txt"))
                    .unwrap_or(false)
        })
        .map(|p| {
            let mtime = p
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            (mtime, p)
        })
        .collect();
    if files.len() <= MAX_ARCHIVED_REPORTS {
        return;
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in files.into_iter().skip(MAX_ARCHIVED_REPORTS) {
        let _ = std::fs::remove_file(path);
    }
}

fn save_archived_report(app_version: &str, body: &str, prefix: &str) -> PathBuf {
    let base = log_dir();
    let rdir = reports_dir();
    let _ = std::fs::create_dir_all(&rdir);
    let safe_ver: String = app_version
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
        .collect();
    let filename = format!("{}-v{}-{}.txt", prefix, safe_ver, unix_secs());
    let path = rdir.join(filename);
    let _ = std::fs::write(&path, body);
    let _ = std::fs::write(base.join("kestrel-crash-last.txt"), body);
    prune_old_reports(&rdir);
    path
}

/// Checks if the previous session crashed or exited uncleanly BEFORE `reset_trace_log()` clears it.
/// Consumes raw crash flags so the same report does not pop up repeatedly on clean launches.
pub fn collect_previous_crash_report(app_version: &str, primary_window: bool) -> Option<CrashReport> {
    let base = log_dir();
    let unseen_flag = base.join("crash-unseen.flag");
    let session_flag = base.join("session-running.flag");
    let native_path = base.join("kestrel-crash.log");
    let veh_path = base.join("kestrel-veh-last.log");
    let panic_path = base.join("kestrel-panic.log");
    let trace_path = base.join("kestrel-trace.log");

    let has_unseen = unseen_flag.exists();
    let has_unclean = primary_window && session_flag.exists();
    if !has_unseen && !has_unclean {
        return None;
    }

    let native = read_text_lossy(&native_path);
    let veh = read_text_lossy(&veh_path);
    let panic_txt = read_text_lossy(&panic_path);
    let unclean_marker = if has_unclean {
        read_text_lossy(&session_flag)
    } else {
        None
    };
    let trace_tail = read_text_lossy(&trace_path).map(|t| tail_lines(&t, TRACE_TAIL_LINES));
    let cef_tail = read_cef_log_tail();

    let reason = if native.is_some() {
        "Native Unhandled Crash (SEH)"
    } else if panic_txt.is_some() {
        "Rust Panic"
    } else if veh.is_some() {
        "Fatal Vectored Exception (VEH)"
    } else {
        "Unclean Shutdown / Terminated by OS"
    };

    let summary = extract_summary_line(native.as_deref(), veh.as_deref(), panic_txt.as_deref());
    let body = assemble_report_body(
        app_version,
        native.as_deref(),
        veh.as_deref(),
        panic_txt.as_deref(),
        trace_tail.as_deref(),
        cef_tail.as_deref(),
        unclean_marker.as_deref(),
        reason,
    );
    let saved_path = save_archived_report(app_version, &body, "crash");

    let _ = std::fs::remove_file(&unseen_flag);
    let _ = std::fs::remove_file(&native_path);
    let _ = std::fs::remove_file(&veh_path);
    let _ = std::fs::remove_file(&panic_path);

    Some(CrashReport {
        title: format!("Last Session Crash: {}", reason),
        summary,
        body,
        path: saved_path,
        is_crash: true,
    })
}

/// Returns the latest saved crash report if present, otherwise builds a live diagnostic snapshot.
pub fn load_latest_or_live_report(app_version: &str) -> CrashReport {
    let base = log_dir();
    let last_path = base.join("kestrel-crash-last.txt");
    if let Some(body) = read_text_lossy(&last_path) {
        let summary = body
            .lines()
            .find(|l| {
                l.starts_with("exception=")
                    || l.starts_with("message=")
                    || l.starts_with("Report Reason:")
            })
            .unwrap_or("Saved crash report from a previous session.")
            .to_string();
        return CrashReport {
            title: "Latest Saved Crash Report".to_string(),
            summary,
            body,
            path: last_path,
            is_crash: true,
        };
    }

    let trace_tail =
        read_text_lossy(&base.join("kestrel-trace.log")).map(|t| tail_lines(&t, TRACE_TAIL_LINES));
    let cef_tail = read_cef_log_tail();
    let veh = read_text_lossy(&base.join("kestrel-veh-last.log"));
    let body = assemble_report_body(
        app_version,
        None,
        veh.as_deref(),
        None,
        trace_tail.as_deref(),
        cef_tail.as_deref(),
        None,
        "Live Diagnostic Snapshot (No saved crash report yet)",
    );
    CrashReport {
        title: "Live Diagnostic & Error Log".to_string(),
        summary: "No previous crash report recorded. Showing current trace and log output."
            .to_string(),
        body,
        path: base.join("kestrel-trace.log"),
        is_crash: false,
    }
}

pub fn mark_session_started(app_version: &str, primary_window: bool) {
    if !primary_window {
        return;
    }
    let dir = log_dir();
    let _ = std::fs::create_dir_all(&dir);
    let content = format!(
        "version={}\npid={}\nstarted_unix={}\n",
        app_version,
        std::process::id(),
        unix_secs()
    );
    let _ = std::fs::write(dir.join("session-running.flag"), content);
}

pub fn mark_clean_exit(primary_window: bool) {
    if !primary_window {
        return;
    }
    let _ = std::fs::remove_file(log_dir().join("session-running.flag"));
}

pub fn open_report_location(path: &Path) {
    let dir = log_dir();
    let _ = std::fs::create_dir_all(&dir);
    #[cfg(target_os = "windows")]
    {
        if path.is_file() {
            let arg = format!("/select,{}", path.display());
            let _ = std::process::Command::new("explorer").arg(arg).spawn();
        } else {
            let target = reports_dir();
            let _ = std::fs::create_dir_all(&target);
            let _ = std::process::Command::new("explorer").arg(target).spawn();
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
    }
}

pub fn copy_report_text(text: &str) {
    if let Ok(mut clipboard) = arboard::Clipboard::new() {
        let _ = clipboard.set_text(text.to_string());
    }
}

/// Handles `kestrel-browser.exe --show-crash-report <path>` before CEF/Slint init.
/// Returns `true` if the CLI flag was handled and the process should exit immediately.
pub fn handle_cli_show_report(cli_args: &[String], app_version: &str) -> bool {
    let Some(pos) = cli_args.iter().position(|a| a == "--show-crash-report") else {
        return false;
    };
    let passed_path = cli_args.get(pos + 1).map(PathBuf::from);
    let base = log_dir();

    let native = read_text_lossy(&base.join("kestrel-crash.log"));
    let veh = read_text_lossy(&base.join("kestrel-veh-last.log"));
    let panic_txt = read_text_lossy(&base.join("kestrel-panic.log"));
    let trace_tail =
        read_text_lossy(&base.join("kestrel-trace.log")).map(|t| tail_lines(&t, TRACE_TAIL_LINES));
    let cef_tail = read_cef_log_tail();

    let (full_body, saved_path, summary) =
        if native.is_some() || veh.is_some() || panic_txt.is_some() {
            let reason = if native.is_some() {
                "Native Unhandled Crash (SEH)"
            } else if panic_txt.is_some() {
                "Rust Panic"
            } else {
                "Fatal Vectored Exception (VEH)"
            };
            let body = assemble_report_body(
                app_version,
                native.as_deref(),
                veh.as_deref(),
                panic_txt.as_deref(),
                trace_tail.as_deref(),
                cef_tail.as_deref(),
                None,
                reason,
            );
            let path = save_archived_report(app_version, &body, "crash");
            let sum = extract_summary_line(native.as_deref(), veh.as_deref(), panic_txt.as_deref());
            (body, path, sum)
        } else if let Some(ref p) = passed_path {
            if let Some(txt) = read_text_lossy(p) {
                (
                    txt,
                    p.clone(),
                    "See saved crash report details.".to_string(),
                )
            } else {
                let body = assemble_report_body(
                    app_version,
                    None,
                    None,
                    None,
                    trace_tail.as_deref(),
                    cef_tail.as_deref(),
                    None,
                    "Crash Dialog Triggered (No raw crash log found)",
                );
                let path = save_archived_report(app_version, &body, "crash");
                (body, path, "Crash detected without raw exception file.".to_string())
            }
        } else {
            let body = assemble_report_body(
                app_version,
                None,
                None,
                None,
                trace_tail.as_deref(),
                cef_tail.as_deref(),
                None,
                "Crash Dialog Triggered",
            );
            let path = save_archived_report(app_version, &body, "crash");
            (body, path, "Crash detected.".to_string())
        };

    show_native_crash_dialog(app_version, &summary, &full_body, &saved_path);
    true
}

#[cfg(target_os = "windows")]
fn show_native_crash_dialog(app_version: &str, summary: &str, full_body: &str, saved_path: &Path) {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            hwnd: *mut std::ffi::c_void,
            lp_text: *const u16,
            lp_caption: *const u16,
            u_type: u32,
        ) -> i32;
    }

    const MB_YESNO: u32 = 0x0000_0004;
    const MB_ICONERROR: u32 = 0x0000_0010;
    const MB_SETFOREGROUND: u32 = 0x0001_0000;
    const MB_TOPMOST: u32 = 0x0004_0000;
    const IDYES: i32 = 6;

    let preview_lines: String = full_body
        .lines()
        .take(28)
        .collect::<Vec<_>>()
        .join("\n");
    let title = format!("Kestrel Browser Crash Report (v{})\0", app_version);
    let message = format!(
        "Kestrel Browser crashed unexpectedly.\n\nError: {}\nSaved to: {}\n\n{}\n\nYes = Copy full report & open folder\nNo = Close\0",
        summary,
        saved_path.display(),
        preview_lines
    );

    let title_w: Vec<u16> = title.encode_utf16().collect();
    let msg_w: Vec<u16> = message.encode_utf16().collect();

    let choice = unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            msg_w.as_ptr(),
            title_w.as_ptr(),
            MB_YESNO | MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST,
        )
    };
    if choice == IDYES {
        copy_report_text(full_body);
        open_report_location(saved_path);
    }
}

#[cfg(not(target_os = "windows"))]
fn show_native_crash_dialog(app_version: &str, summary: &str, _full_body: &str, saved_path: &Path) {
    eprintln!(
        "Kestrel Browser Crash Report (v{}): {} (saved to {})",
        app_version,
        summary,
        saved_path.display()
    );
}

static POPUP_SPAWNED: AtomicBool = AtomicBool::new(false);

fn install_panic_logger(app_version: &'static str) {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let dir = log_dir();
        let _ = std::fs::create_dir_all(&dir);
        let thread = std::thread::current();
        let tname = thread.name().unwrap_or("unnamed");
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            info.to_string()
        };
        let bt = std::backtrace::Backtrace::force_capture();
        let body = format!(
            "version=v{}\npid={}\nthread={}\nlocation={}\nmessage={}\n\nbacktrace:\n{}\n",
            app_version,
            std::process::id(),
            tname,
            loc,
            msg,
            bt
        );
        let panic_path = dir.join("kestrel-panic.log");
        let _ = std::fs::write(&panic_path, &body);
        let _ = std::fs::write(dir.join("crash-unseen.flag"), "panic\n");
        crate::modules::browser_engine::trace_log(&format!("RUST_PANIC [{}]: {}", loc, msg));

        if !POPUP_SPAWNED.swap(true, Ordering::AcqRel) {
            if let Ok(exe) = std::env::current_exe() {
                let _ = std::process::Command::new(exe)
                    .arg("--show-crash-report")
                    .arg(&panic_path)
                    .spawn();
            }
        }
        default_hook(info);
    }));
}

#[cfg(target_os = "windows")]
mod win_native {
    use std::cell::UnsafeCell;
    use std::ffi::c_void;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::OnceLock;

    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const CREATE_ALWAYS: u32 = 2;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
    const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 0x0000_0004;
    const GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT: u32 = 0x0000_0002;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

    #[repr(C)]
    struct WinExceptionRecord {
        exception_code: u32,
        exception_flags: u32,
        exception_record: *mut WinExceptionRecord,
        exception_address: *mut c_void,
        number_parameters: u32,
        _pad: u32,
        exception_information: [usize; 15],
    }

    #[repr(C)]
    struct WinExceptionPointers {
        exception_record: *mut WinExceptionRecord,
        context_record: *mut c_void,
    }

    #[repr(C)]
    struct StartupInfoW {
        cb: u32,
        lp_reserved: *mut u16,
        lp_desktop: *mut u16,
        lp_title: *mut u16,
        dw_x: u32,
        dw_y: u32,
        dw_x_size: u32,
        dw_y_size: u32,
        dw_x_count_chars: u32,
        dw_y_count_chars: u32,
        dw_fill_attribute: u32,
        dw_flags: u32,
        w_show_window: u16,
        cb_reserved2: u16,
        lp_reserved2: *mut u8,
        h_std_input: *mut c_void,
        h_std_output: *mut c_void,
        h_std_error: *mut c_void,
    }

    #[repr(C)]
    struct ProcessInformation {
        h_process: *mut c_void,
        h_thread: *mut c_void,
        dw_process_id: u32,
        dw_thread_id: u32,
    }

    type ExceptionFilterFn = unsafe extern "system" fn(*mut WinExceptionPointers) -> i32;

    #[link(name = "kernel32")]
    extern "system" {
        fn AddVectoredExceptionHandler(first: u32, handler: Option<ExceptionFilterFn>) -> *mut c_void;
        fn SetUnhandledExceptionFilter(filter: Option<ExceptionFilterFn>) -> *mut c_void;
        fn RtlCaptureStackBackTrace(
            frames_to_skip: u32,
            frames_to_capture: u32,
            back_trace: *mut *mut c_void,
            back_trace_hash: *mut u32,
        ) -> u16;
        fn GetModuleHandleExW(
            dw_flags: u32,
            lp_module_name: *const c_void,
            ph_module: *mut *mut c_void,
        ) -> i32;
        fn GetModuleFileNameW(h_module: *mut c_void, lp_filename: *mut u16, n_size: u32) -> u32;
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *mut c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: *mut c_void,
        ) -> *mut c_void;
        fn WriteFile(
            h_file: *mut c_void,
            lp_buffer: *const u8,
            n_number_of_bytes_to_write: u32,
            lp_number_of_bytes_written: *mut u32,
            lp_overlapped: *mut c_void,
        ) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
        fn GetCurrentThreadId() -> u32;
        fn GetCurrentProcessId() -> u32;
        fn CreateProcessW(
            lp_application_name: *const u16,
            lp_command_line: *mut u16,
            lp_process_attributes: *mut c_void,
            lp_thread_attributes: *mut c_void,
            b_inherit_handles: i32,
            dw_creation_flags: u32,
            lp_environment: *mut c_void,
            lp_current_directory: *const u16,
            lp_startup_info: *const StartupInfoW,
            lp_process_information: *mut ProcessInformation,
        ) -> i32;
    }

    struct Scratch {
        text: [u8; 4096],
        len: usize,
        path_w: [u16; 260],
        cmd_w: [u16; 1024],
        frames: [*mut c_void; 24],
    }

    impl Scratch {
        const fn new() -> Self {
            Self {
                text: [0; 4096],
                len: 0,
                path_w: [0; 260],
                cmd_w: [0; 1024],
                frames: [std::ptr::null_mut(); 24],
            }
        }

        fn reset(&mut self) {
            self.len = 0;
        }

        fn push_bytes(&mut self, bytes: &[u8]) {
            let avail = self.text.len().saturating_sub(self.len);
            let n = bytes.len().min(avail);
            self.text[self.len..self.len + n].copy_from_slice(&bytes[..n]);
            self.len += n;
        }

        fn push_str(&mut self, s: &str) {
            self.push_bytes(s.as_bytes());
        }

        fn push_u32(&mut self, mut val: u32) {
            let mut tmp = [0u8; 16];
            let mut idx = tmp.len();
            if val == 0 {
                self.push_bytes(b"0");
                return;
            }
            while val > 0 && idx > 0 {
                idx -= 1;
                tmp[idx] = b'0' + (val % 10) as u8;
                val /= 10;
            }
            self.push_bytes(&tmp[idx..]);
        }

        fn push_hex_u32(&mut self, val: u32) {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            let mut tmp = [0u8; 10];
            tmp[0] = b'0';
            tmp[1] = b'x';
            for i in 0..8 {
                let shift = (7 - i) * 4;
                tmp[2 + i] = HEX[((val >> shift) & 0xF) as usize];
            }
            self.push_bytes(&tmp);
        }

        fn push_hex_usize(&mut self, val: usize) {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            let digits = std::mem::size_of::<usize>() * 2;
            let mut tmp = [0u8; 18];
            tmp[0] = b'0';
            tmp[1] = b'x';
            for i in 0..digits {
                let shift = (digits - 1 - i) * 4;
                tmp[2 + i] = HEX[((val >> shift) & 0xF) as usize];
            }
            self.push_bytes(&tmp[..2 + digits]);
        }

        fn push_module_and_offset(&mut self, addr: *mut c_void) {
            if addr.is_null() {
                self.push_str("<null>");
                return;
            }
            let mut hmod: *mut c_void = std::ptr::null_mut();
            let ok = unsafe {
                GetModuleHandleExW(
                    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                        | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                    addr as *const c_void,
                    &mut hmod,
                )
            };
            if ok == 0 || hmod.is_null() {
                self.push_str("<unknown>+");
                self.push_hex_usize(addr as usize);
                return;
            }
            let path_len = unsafe {
                GetModuleFileNameW(hmod, self.path_w.as_mut_ptr(), self.path_w.len() as u32)
            } as usize;
            if path_len == 0 {
                self.push_str("<module>+");
            } else {
                let capped = path_len.min(self.path_w.len());
                let mut start = 0usize;
                for i in 0..capped {
                    let ch = self.path_w[i];
                    if ch == b'\\' as u16 || ch == b'/' as u16 {
                        start = i + 1;
                    }
                }
                let mut name_buf = [0u8; 128];
                let mut nlen = 0usize;
                for i in start..capped {
                    if nlen >= name_buf.len() {
                        break;
                    }
                    let ch = self.path_w[i];
                    name_buf[nlen] = if (0x20..=0x7E).contains(&ch) {
                        ch as u8
                    } else {
                        b'?'
                    };
                    nlen += 1;
                }
                self.push_bytes(&name_buf[..nlen]);
                self.push_bytes(b"+");
            }
            let offset = (addr as usize).wrapping_sub(hmod as usize);
            self.push_hex_usize(offset);
        }
    }

    struct LockedScratch {
        busy: AtomicBool,
        inner: UnsafeCell<Scratch>,
    }

    unsafe impl Sync for LockedScratch {}

    static VEH_SCRATCH: LockedScratch = LockedScratch {
        busy: AtomicBool::new(false),
        inner: UnsafeCell::new(Scratch::new()),
    };

    static SEH_SCRATCH: LockedScratch = LockedScratch {
        busy: AtomicBool::new(false),
        inner: UnsafeCell::new(Scratch::new()),
    };

    static APP_VERSION_STR: OnceLock<&'static str> = OnceLock::new();
    static CRASH_LOG_W: OnceLock<Vec<u16>> = OnceLock::new();
    static VEH_LOG_W: OnceLock<Vec<u16>> = OnceLock::new();
    static UNSEEN_FLAG_W: OnceLock<Vec<u16>> = OnceLock::new();
    static REPORTER_CMD_W: OnceLock<Vec<u16>> = OnceLock::new();
    static PREV_UNHANDLED_FILTER: AtomicUsize = AtomicUsize::new(0);
    static VEH_INSTALLED: AtomicBool = AtomicBool::new(false);

    fn encode_wide_nul(path: &Path) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn exception_name(code: u32) -> &'static str {
        match code {
            0xC000_0005 => "ACCESS_VIOLATION",
            0xC000_0006 => "IN_PAGE_ERROR",
            0xC000_0017 => "NO_MEMORY",
            0xC000_001D => "ILLEGAL_INSTRUCTION",
            0xC000_0025 => "NONCONTINUABLE_EXCEPTION",
            0xC000_008C => "ARRAY_BOUNDS_EXCEEDED",
            0xC000_008E => "FLT_DIVIDE_BY_ZERO",
            0xC000_0094 => "INT_DIVIDE_BY_ZERO",
            0xC000_0096 => "PRIV_INSTRUCTION",
            0xC000_00FD => "STACK_OVERFLOW",
            0xC000_0374 => "HEAP_CORRUPTION",
            0xC000_0409 => "STACK_BUFFER_OVERRUN_FASTFAIL",
            0xC000_0420 => "ASSERTION_FAILURE",
            0x8000_0003 => "BREAKPOINT_CHECK_FAIL",
            0x8000_0004 => "SINGLE_STEP",
            _ => "UNKNOWN_EXCEPTION",
        }
    }

    fn is_fatal_veh_code(code: u32) -> bool {
        matches!(
            code,
            0xC000_0005
                | 0xC000_0006
                | 0xC000_0017
                | 0xC000_001D
                | 0xC000_0025
                | 0xC000_008C
                | 0xC000_008E
                | 0xC000_0094
                | 0xC000_0096
                | 0xC000_00FD
                | 0xC000_0374
                | 0xC000_0409
                | 0xC000_0420
                | 0x8000_0003
        )
    }

    unsafe fn write_raw_file(path_w: &[u16], bytes: &[u8]) {
        let invalid = (-1isize) as *mut c_void;
        let handle = CreateFileW(
            path_w.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ,
            std::ptr::null_mut(),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        );
        if handle.is_null() || handle == invalid {
            return;
        }
        let mut written: u32 = 0;
        let _ = WriteFile(
            handle,
            bytes.as_ptr(),
            bytes.len().min(u32::MAX as usize) as u32,
            &mut written,
            std::ptr::null_mut(),
        );
        let _ = CloseHandle(handle);
    }

    unsafe fn format_exception_report(scratch: &mut Scratch, info: *mut WinExceptionPointers, kind: &str) {
        scratch.reset();
        scratch.push_str("source=");
        scratch.push_str(kind);
        scratch.push_str("\nversion=v");
        scratch.push_str(APP_VERSION_STR.get().copied().unwrap_or("unknown"));
        scratch.push_str("\npid=");
        scratch.push_u32(GetCurrentProcessId());
        scratch.push_str("\ntid=");
        scratch.push_u32(GetCurrentThreadId());

        if !info.is_null() && !(*info).exception_record.is_null() {
            let rec = &*(*info).exception_record;
            scratch.push_str("\nexception=");
            scratch.push_hex_u32(rec.exception_code);
            scratch.push_str(" (");
            scratch.push_str(exception_name(rec.exception_code));
            scratch.push_str(")\nflags=");
            scratch.push_hex_u32(rec.exception_flags);
            scratch.push_str("\nfault_address=");
            scratch.push_hex_usize(rec.exception_address as usize);
            scratch.push_str("\nfault_module=");
            scratch.push_module_and_offset(rec.exception_address);

            if rec.exception_code == 0xC000_0005 && rec.number_parameters >= 2 {
                let op = match rec.exception_information[0] {
                    0 => "READ",
                    1 => "WRITE",
                    8 => "DEP_EXEC",
                    _ => "ACCESS",
                };
                scratch.push_str("\naccess=");
                scratch.push_str(op);
                scratch.push_str(" @ ");
                scratch.push_hex_usize(rec.exception_information[1]);
            }
        } else {
            scratch.push_str("\nexception=0x00000000 (NO_RECORD)");
        }

        scratch.push_str("\nstack_backtrace:\n");
        let count = RtlCaptureStackBackTrace(
            0,
            scratch.frames.len() as u32,
            scratch.frames.as_mut_ptr(),
            std::ptr::null_mut(),
        ) as usize;
        let capped = count.min(scratch.frames.len());
        for i in 0..capped {
            let addr = scratch.frames[i];
            scratch.push_str("  #");
            if i < 10 {
                scratch.push_bytes(b"0");
            }
            scratch.push_u32(i as u32);
            scratch.push_bytes(b" ");
            scratch.push_module_and_offset(addr);
            scratch.push_str(" (");
            scratch.push_hex_usize(addr as usize);
            scratch.push_str(")\n");
        }
    }

    unsafe fn spawn_reporter_popup(scratch: &mut Scratch) {
        if super::POPUP_SPAWNED.swap(true, Ordering::AcqRel) {
            return;
        }
        let Some(cmd_src) = REPORTER_CMD_W.get() else {
            return;
        };
        if cmd_src.is_empty() || cmd_src.len() > scratch.cmd_w.len() {
            return;
        }
        scratch.cmd_w[..cmd_src.len()].copy_from_slice(cmd_src);

        let si = StartupInfoW {
            cb: std::mem::size_of::<StartupInfoW>() as u32,
            lp_reserved: std::ptr::null_mut(),
            lp_desktop: std::ptr::null_mut(),
            lp_title: std::ptr::null_mut(),
            dw_x: 0,
            dw_y: 0,
            dw_x_size: 0,
            dw_y_size: 0,
            dw_x_count_chars: 0,
            dw_y_count_chars: 0,
            dw_fill_attribute: 0,
            dw_flags: 0,
            w_show_window: 0,
            cb_reserved2: 0,
            lp_reserved2: std::ptr::null_mut(),
            h_std_input: std::ptr::null_mut(),
            h_std_output: std::ptr::null_mut(),
            h_std_error: std::ptr::null_mut(),
        };
        let mut pi = ProcessInformation {
            h_process: std::ptr::null_mut(),
            h_thread: std::ptr::null_mut(),
            dw_process_id: 0,
            dw_thread_id: 0,
        };

        let ok = CreateProcessW(
            std::ptr::null(),
            scratch.cmd_w.as_mut_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            DETACHED_PROCESS,
            std::ptr::null_mut(),
            std::ptr::null(),
            &si,
            &mut pi,
        );
        if ok != 0 {
            if !pi.h_thread.is_null() {
                let _ = CloseHandle(pi.h_thread);
            }
            if !pi.h_process.is_null() {
                let _ = CloseHandle(pi.h_process);
            }
        }
    }

    unsafe extern "system" fn kestrel_veh_handler(info: *mut WinExceptionPointers) -> i32 {
        if info.is_null() || (*info).exception_record.is_null() {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let code = (*(*info).exception_record).exception_code;
        if !is_fatal_veh_code(code) {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        if VEH_SCRATCH.busy.swap(true, Ordering::AcqRel) {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let scratch = &mut *VEH_SCRATCH.inner.get();
        format_exception_report(scratch, info, "VEH");
        if let Some(path_w) = VEH_LOG_W.get() {
            write_raw_file(path_w, &scratch.text[..scratch.len]);
        }
        VEH_SCRATCH.busy.store(false, Ordering::Release);
        EXCEPTION_CONTINUE_SEARCH
    }

    unsafe extern "system" fn kestrel_unhandled_exception_filter(
        info: *mut WinExceptionPointers,
    ) -> i32 {
        if !SEH_SCRATCH.busy.swap(true, Ordering::AcqRel) {
            let scratch = &mut *SEH_SCRATCH.inner.get();
            format_exception_report(scratch, info, "SEH");
            if let Some(path_w) = CRASH_LOG_W.get() {
                write_raw_file(path_w, &scratch.text[..scratch.len]);
            }
            if let Some(flag_w) = UNSEEN_FLAG_W.get() {
                write_raw_file(flag_w, b"seh\n");
            }
            spawn_reporter_popup(scratch);
            SEH_SCRATCH.busy.store(false, Ordering::Release);
        }

        let prev = PREV_UNHANDLED_FILTER.load(Ordering::Acquire);
        let self_addr = kestrel_unhandled_exception_filter as usize;
        if prev != 0 && prev != self_addr {
            let prev_fn: ExceptionFilterFn = std::mem::transmute(prev);
            return prev_fn(info);
        }
        EXCEPTION_CONTINUE_SEARCH
    }

    pub fn install(app_version: &'static str, dir: &Path) {
        let _ = APP_VERSION_STR.set(app_version);
        let crash_path = dir.join("kestrel-crash.log");
        let veh_path = dir.join("kestrel-veh-last.log");
        let flag_path = dir.join("crash-unseen.flag");

        let _ = CRASH_LOG_W.set(encode_wide_nul(&crash_path));
        let _ = VEH_LOG_W.set(encode_wide_nul(&veh_path));
        let _ = UNSEEN_FLAG_W.set(encode_wide_nul(&flag_path));

        if let Ok(exe) = std::env::current_exe() {
            let cmd = format!("\"{}\" --show-crash-report \"{}\"\0", exe.display(), crash_path.display());
            let cmd_w: Vec<u16> = cmd.encode_utf16().collect();
            let _ = REPORTER_CMD_W.set(cmd_w);
        }

        unsafe {
            if !VEH_INSTALLED.swap(true, Ordering::AcqRel) {
                // `first = 0` runs after handlers like V8's trap handler that resolve benign faults,
                // while still capturing unhandled fatal exceptions before termination.
                let _ = AddVectoredExceptionHandler(0, Some(kestrel_veh_handler));
            }
            reinstall_filter();
        }
    }

    pub fn reinstall_filter() {
        unsafe {
            let prev = SetUnhandledExceptionFilter(Some(kestrel_unhandled_exception_filter));
            let prev_addr = prev as usize;
            let self_addr = kestrel_unhandled_exception_filter as usize;
            if prev_addr != 0 && prev_addr != self_addr {
                PREV_UNHANDLED_FILTER.store(prev_addr, Ordering::Release);
            }
        }
    }
}

/// Installs native crash handlers (VEH + SEH) and the Rust panic hook with backtraces.
pub fn install_handlers(app_version: &'static str) {
    let dir = log_dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::create_dir_all(dir.join("crash-reports"));

    #[cfg(target_os = "windows")]
    win_native::install(app_version, &dir);

    install_panic_logger(app_version);
}

/// Re-installs the unhandled exception filter after third-party libraries (e.g., CEF/Crashpad)
/// initialize, chaining to their filter instead of losing our crash report.
pub fn reinstall_unhandled_filter() {
    #[cfg(target_os = "windows")]
    win_native::reinstall_filter();
}
