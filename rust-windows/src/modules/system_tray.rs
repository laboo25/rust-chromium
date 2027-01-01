//! Lightweight Windows System Tray icon support (zero extra crates).
//! Lets Aurora stay alive in the background when closing the window so downloads & extensions keep running.

use std::sync::mpsc::Sender;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ShowWindow,
    NewTab,
    TaskManager,
    ExitApp,
}

#[cfg(target_os = "windows")]
mod imp {
    use super::TrayCommand;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::{mpsc::Sender, OnceLock};

    const WM_NULL: u32 = 0x0000;
    const WM_APP: u32 = 0x8000;
    const WM_TRAYICON: u32 = WM_APP + 77;
    const WM_COMMAND: u32 = 0x0111;
    const WM_CLOSE: u32 = 0x0010;
    const WM_DESTROY: u32 = 0x0002;
    const WM_RBUTTONUP: u32 = 0x0205;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_LBUTTONDBLCLK: u32 = 0x0203;
    const NIM_ADD: u32 = 0x0000_0000;
    const NIM_DELETE: u32 = 0x0000_0002;
    const NIF_MESSAGE: u32 = 0x0000_0001;
    const NIF_ICON: u32 = 0x0000_0002;
    const NIF_TIP: u32 = 0x0000_0004;
    const MF_STRING: u32 = 0x0000_0000;
    const MF_SEPARATOR: u32 = 0x0000_0800;
    const TPM_RIGHTBUTTON: u32 = 0x0002;
    const TPM_RETURNCMD: u32 = 0x0100;
    const IDI_APPLICATION: usize = 32512;
    const HWND_MESSAGE: isize = -3;

    const CMD_SHOW: usize = 1001;
    const CMD_NEW_TAB: usize = 1002;
    const CMD_TASKS: usize = 1003;
    const CMD_EXIT: usize = 1004;

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Msg {
        hwnd: isize,
        message: u32,
        w_param: usize,
        l_param: isize,
        time: u32,
        pt: Point,
        l_private: u32,
    }

    #[repr(C)]
    struct WndClassW {
        style: u32,
        lpfn_wnd_proc: Option<unsafe extern "system" fn(isize, u32, usize, isize) -> isize>,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: isize,
        h_icon: isize,
        h_cursor: isize,
        hbr_background: isize,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
    }

    #[repr(C)]
    struct NotifyIconDataW {
        cb_size: u32,
        h_wnd: isize,
        u_id: u32,
        u_flags: u32,
        u_callback_message: u32,
        h_icon: isize,
        sz_tip: [u16; 128],
        dw_state: u32,
        dw_state_mask: u32,
        sz_info: [u16; 256],
        u_timeout_or_version: u32,
        sz_info_title: [u16; 64],
        dw_info_flags: u32,
        guid_item: [u8; 16],
        h_balloon_icon: isize,
    }

    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> isize;
        fn RegisterClassW(lp_wnd_class: *const WndClassW) -> u16;
        fn CreateWindowExW(
            dw_ex_style: u32,
            lp_class_name: *const u16,
            lp_window_name: *const u16,
            dw_style: u32,
            x: i32,
            y: i32,
            n_width: i32,
            n_height: i32,
            h_wnd_parent: isize,
            h_menu: isize,
            h_instance: isize,
            lp_param: *mut c_void,
        ) -> isize;
        fn DefWindowProcW(h_wnd: isize, msg: u32, w_param: usize, l_param: isize) -> isize;
        fn GetMessageW(lp_msg: *mut Msg, h_wnd: isize, w_msg_filter_min: u32, w_msg_filter_max: u32) -> i32;
        fn TranslateMessage(lp_msg: *const Msg) -> i32;
        fn DispatchMessageW(lp_msg: *const Msg) -> isize;
        fn PostQuitMessage(n_exit_code: i32);
        fn LoadIconW(h_instance: isize, lp_icon_name: *const u16) -> isize;
        fn CreatePopupMenu() -> isize;
        fn AppendMenuW(h_menu: isize, u_flags: u32, u_id_new_item: usize, lp_new_item: *const u16) -> i32;
        fn DestroyMenu(h_menu: isize) -> i32;
        fn GetCursorPos(lp_point: *mut Point) -> i32;
        fn SetForegroundWindow(h_wnd: isize) -> i32;
        fn TrackPopupMenu(
            h_menu: isize,
            u_flags: u32,
            x: i32,
            y: i32,
            n_reserved: i32,
            h_wnd: isize,
            prc_rect: *const c_void,
        ) -> i32;
        fn PostMessageW(h_wnd: isize, msg: u32, w_param: usize, l_param: isize) -> i32;
        fn DestroyWindow(h_wnd: isize) -> i32;
        fn Shell_NotifyIconW(dw_message: u32, lp_data: *mut NotifyIconDataW) -> i32;
    }

    static TRAY_TX: OnceLock<Sender<TrayCommand>> = OnceLock::new();
    static STARTED: OnceLock<()> = OnceLock::new();
    static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: isize,
        msg: u32,
        w_param: usize,
        l_param: isize,
    ) -> isize {
        if msg == WM_TRAYICON {
            let ev = (l_param as u32) & 0xFFFF;
            if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                if let Some(tx) = TRAY_TX.get() {
                    let _ = tx.send(TrayCommand::ShowWindow);
                }
                return 0;
            }
            if ev == WM_RBUTTONUP {
                let menu = CreatePopupMenu();
                if menu != 0 {
                    let s_open = to_wide("Open Aurora Browser");
                    let s_new = to_wide("New Tab");
                    let s_tasks = to_wide("Task Manager");
                    let s_exit = to_wide("Exit Aurora");
                    AppendMenuW(menu, MF_STRING, CMD_SHOW, s_open.as_ptr());
                    AppendMenuW(menu, MF_STRING, CMD_NEW_TAB, s_new.as_ptr());
                    AppendMenuW(menu, MF_STRING, CMD_TASKS, s_tasks.as_ptr());
                    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                    AppendMenuW(menu, MF_STRING, CMD_EXIT, s_exit.as_ptr());
                    let mut pt = Point { x: 0, y: 0 };
                    GetCursorPos(&mut pt);
                    SetForegroundWindow(hwnd);
                    let picked = TrackPopupMenu(
                        menu,
                        TPM_RIGHTBUTTON | TPM_RETURNCMD,
                        pt.x,
                        pt.y,
                        0,
                        hwnd,
                        std::ptr::null(),
                    ) as usize;
                    PostMessageW(hwnd, WM_NULL, 0, 0);
                    DestroyMenu(menu);
                    if let Some(tx) = TRAY_TX.get() {
                        match picked {
                            CMD_SHOW => {
                                let _ = tx.send(TrayCommand::ShowWindow);
                            }
                            CMD_NEW_TAB => {
                                let _ = tx.send(TrayCommand::NewTab);
                            }
                            CMD_TASKS => {
                                let _ = tx.send(TrayCommand::TaskManager);
                            }
                            CMD_EXIT => {
                                let _ = tx.send(TrayCommand::ExitApp);
                            }
                            _ => {}
                        }
                    }
                }
                return 0;
            }
        } else if msg == WM_COMMAND {
            if let Some(tx) = TRAY_TX.get() {
                match w_param & 0xFFFF {
                    CMD_SHOW => {
                        let _ = tx.send(TrayCommand::ShowWindow);
                    }
                    CMD_NEW_TAB => {
                        let _ = tx.send(TrayCommand::NewTab);
                    }
                    CMD_TASKS => {
                        let _ = tx.send(TrayCommand::TaskManager);
                    }
                    CMD_EXIT => {
                        let _ = tx.send(TrayCommand::ExitApp);
                    }
                    _ => {}
                }
            }
            return 0;
        } else if msg == WM_CLOSE {
            DestroyWindow(hwnd);
            return 0;
        } else if msg == WM_DESTROY {
            TRAY_HWND.store(0, Ordering::Release);
            PostQuitMessage(0);
            return 0;
        }
        DefWindowProcW(hwnd, msg, w_param, l_param)
    }

    pub fn start(tx: Sender<TrayCommand>) {
        if STARTED.set(()).is_err() {
            return;
        }
        let _ = TRAY_TX.set(tx);
        let _ = std::thread::Builder::new()
            .name("aurora-tray".to_string())
            .spawn(|| unsafe {
                let hinst = GetModuleHandleW(std::ptr::null());
                let class_name = to_wide("AuroraBrowserTrayClass");
                let wc = WndClassW {
                    style: 0,
                    lpfn_wnd_proc: Some(tray_wnd_proc),
                    cb_cls_extra: 0,
                    cb_wnd_extra: 0,
                    h_instance: hinst,
                    h_icon: 0,
                    h_cursor: 0,
                    hbr_background: 0,
                    lpsz_menu_name: std::ptr::null(),
                    lpsz_class_name: class_name.as_ptr(),
                };
                RegisterClassW(&wc);
                let title = to_wide("AuroraTray");
                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    title.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    0,
                    hinst,
                    std::ptr::null_mut(),
                );
                if hwnd == 0 {
                    return;
                }
                TRAY_HWND.store(hwnd, Ordering::Release);
                let mut nid: NotifyIconDataW = std::mem::zeroed();
                nid.cb_size = std::mem::size_of::<NotifyIconDataW>() as u32;
                nid.h_wnd = hwnd;
                nid.u_id = 1;
                nid.u_flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
                nid.u_callback_message = WM_TRAYICON;
                // Prefer executable embedded app icon (resource ID 1) with fallback.
                let mut icon = LoadIconW(hinst, 1usize as *const u16);
                if icon == 0 {
                    icon = LoadIconW(0, IDI_APPLICATION as *const u16);
                }
                nid.h_icon = icon;
                let tip = to_wide("Aurora Browser");
                let copy_len = tip.len().min(nid.sz_tip.len());
                nid.sz_tip[..copy_len].copy_from_slice(&tip[..copy_len]);
                Shell_NotifyIconW(NIM_ADD, &mut nid);

                let mut msg: Msg = std::mem::zeroed();
                while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                Shell_NotifyIconW(NIM_DELETE, &mut nid);
            });
    }

    pub fn shutdown() {
        let hwnd = TRAY_HWND.swap(0, Ordering::AcqRel);
        if hwnd != 0 {
            unsafe {
                let mut nid: NotifyIconDataW = std::mem::zeroed();
                nid.cb_size = std::mem::size_of::<NotifyIconDataW>() as u32;
                nid.h_wnd = hwnd;
                nid.u_id = 1;
                Shell_NotifyIconW(NIM_DELETE, &mut nid);
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::TrayCommand;
    use std::sync::mpsc::Sender;
    pub fn start(_tx: Sender<TrayCommand>) {}
    pub fn shutdown() {}
}

pub fn start(tx: Sender<TrayCommand>) {
    imp::start(tx);
}

pub fn shutdown() {
    imp::shutdown();
}
