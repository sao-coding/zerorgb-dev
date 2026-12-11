//! System sleep/resume listener.
//!
//! On Windows, `WM_POWERBROADCAST` is only broadcast to top-level windows (`hwndParent == 0`),
//! never to message-only windows (`HWND_MESSAGE`). We spawn a dedicated background thread owning
//! a hidden 0x0 top-level popup window (`WS_POPUP` with `WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`,
//! never shown) so power notifications keep arriving even when the Tauri WebView2 window is
//! destroyed while minimized to the system tray.

use std::sync::Arc;
use zerorgb_runtime::Runtime;

#[cfg(windows)]
#[allow(clippy::upper_case_acronyms)]
mod win {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::{Arc, OnceLock};
    use zerorgb_runtime::Runtime;

    type HWND = *mut c_void;
    type HINSTANCE = *mut c_void;
    type WPARAM = usize;
    type LPARAM = isize;
    type LRESULT = isize;
    type WNDPROC = Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>;

    const WS_POPUP: u32 = 0x8000_0000;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;

    const WM_POWERBROADCAST: u32 = 0x0218;
    const PBT_APMSUSPEND: usize = 0x0004;
    const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;

    #[repr(C)]
    #[allow(clippy::upper_case_acronyms)]
    struct WNDCLASSEXW {
        cb_size: u32,
        style: u32,
        lpfn_wnd_proc: WNDPROC,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: HINSTANCE,
        h_icon: *mut c_void,
        h_cursor: *mut c_void,
        hbr_background: *mut c_void,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: *mut c_void,
    }

    #[repr(C)]
    #[allow(clippy::upper_case_acronyms)]
    struct POINT {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[allow(clippy::upper_case_acronyms)]
    struct MSG {
        hwnd: HWND,
        message: u32,
        w_param: WPARAM,
        l_param: LPARAM,
        time: u32,
        pt: POINT,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> HINSTANCE;
        fn GetLastError() -> u32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(lpwcx: *const WNDCLASSEXW) -> u16;
        fn CreateWindowExW(
            dw_ex_style: u32,
            lp_class_name: *const u16,
            lp_window_name: *const u16,
            dw_style: u32,
            x: i32,
            y: i32,
            n_width: i32,
            n_height: i32,
            h_wnd_parent: HWND,
            h_menu: *mut c_void,
            h_instance: HINSTANCE,
            lp_param: *mut c_void,
        ) -> HWND;
        fn DefWindowProcW(h_wnd: HWND, msg: u32, w_param: WPARAM, l_param: LPARAM) -> LRESULT;
        fn GetMessageW(
            lp_msg: *mut MSG,
            h_wnd: HWND,
            w_msg_filter_min: u32,
            w_msg_filter_max: u32,
        ) -> i32;
        fn TranslateMessage(lp_msg: *const MSG) -> i32;
        fn DispatchMessageW(lp_msg: *const MSG) -> LRESULT;
    }

    static RUNTIME: OnceLock<Arc<Runtime>> = OnceLock::new();

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_POWERBROADCAST {
            match wparam {
                PBT_APMSUSPEND => {
                    tracing::info!("system suspending: releasing device handles");
                    if let Some(rt) = RUNTIME.get() {
                        rt.suspend();
                    }
                    return 1;
                }
                PBT_APMRESUMEAUTOMATIC => {
                    tracing::info!("system resumed: rescanning devices");
                    if let Some(rt) = RUNTIME.get() {
                        rt.resume();
                    }
                    return 1;
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    pub(super) fn spawn(rt: Arc<Runtime>) {
        if RUNTIME.set(rt).is_err() {
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("zerorgb-power".into())
            .spawn(run_loop);
        if let Err(e) = spawned {
            tracing::error!("failed to spawn power listener thread: {e}");
        }
    }

    fn run_loop() {
        let class_name: Vec<u16> = "ZeroRgbPowerListener"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let h_instance = unsafe { GetModuleHandleW(null()) };
        let wc = WNDCLASSEXW {
            cb_size: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfn_wnd_proc: Some(wnd_proc),
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance,
            h_icon: null_mut(),
            h_cursor: null_mut(),
            hbr_background: null_mut(),
            lpsz_menu_name: null(),
            lpsz_class_name: class_name.as_ptr(),
            h_icon_sm: null_mut(),
        };
        if unsafe { RegisterClassExW(&wc) } == 0 {
            let err = unsafe { GetLastError() };
            tracing::error!("RegisterClassExW for power listener failed: os error {err}");
            return;
        }
        // Top-level hidden window (hwndParent = 0, never ShowWindow): receives WM_POWERBROADCAST
        // without appearing in the taskbar or Alt+Tab switcher.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class_name.as_ptr(),
                class_name.as_ptr(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                h_instance,
                null_mut(),
            )
        };
        if hwnd.is_null() {
            let err = unsafe { GetLastError() };
            tracing::error!("CreateWindowExW for power listener failed: os error {err}");
            return;
        }
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        loop {
            let ret = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
            if ret <= 0 {
                break;
            }
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

pub fn spawn_power_listener(rt: Arc<Runtime>) {
    #[cfg(windows)]
    win::spawn(rt);
    #[cfg(not(windows))]
    let _ = rt;
}
