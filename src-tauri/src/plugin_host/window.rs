//! A plain Win32 top-level window that holds one plugin's view (E6f-2).

use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::c_void;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetWindowLongPtrW, LoadCursorW,
    PeekMessageW, RegisterClassW, SetForegroundWindow, SetWindowPos, ShowWindow, TranslateMessage, CW_USEDEFAULT, GWL_EXSTYLE, GWL_STYLE,
    IDC_ARROW, MSG, PM_REMOVE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SW_RESTORE, SW_SHOW, WM_CLOSE, WNDCLASSW, WS_CAPTION, WS_CLIPCHILDREN,
    WS_EX_APPWINDOW, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
};

const CLASS: &str = "NusicPluginWindow";

thread_local! {
    /// Windows the user asked to close (the host closes them after saving the state).
    static CLOSED: RefCell<HashSet<isize>> = RefCell::new(HashSet::new());
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_CLOSE {
        CLOSED.with(|c| c.borrow_mut().insert(hwnd as isize));
        return 0;
    }
    // SAFETY: default handling for every other message.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn register() {
    thread_local!(static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let name = wide(CLASS);
    // SAFETY: a static class description; the name buffer lives through the call.
    unsafe {
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: GetModuleHandleW(std::ptr::null()),
            hIcon: std::ptr::null_mut(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: name.as_ptr(),
        };
        RegisterClassW(&wc);
    }
}

pub struct Window {
    hwnd: HWND,
}

impl Window {
    pub fn new(title: &str) -> Result<Self, String> {
        register();
        let (class, title) = (wide(CLASS), wide(title));
        // SAFETY: plain window creation with a registered class.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_APPWINDOW,
                class.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                400,
                300,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            return Err("cannot create the plugin window".into());
        }
        Ok(Self { hwnd })
    }

    pub fn hwnd(&self) -> *mut c_void {
        self.hwnd as *mut c_void
    }

    /// Resize so the area inside the frame is `w` × `h`.
    pub fn set_client_size(&self, w: u32, h: u32) {
        // SAFETY: our own window.
        unsafe {
            let mut r = RECT { left: 0, top: 0, right: w.max(1) as i32, bottom: h.max(1) as i32 };
            let style = GetWindowLongPtrW(self.hwnd, GWL_STYLE) as u32;
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32;
            AdjustWindowRectEx(&mut r, style, 0, ex);
            SetWindowPos(self.hwnd, std::ptr::null_mut(), 0, 0, r.right - r.left, r.bottom - r.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    pub fn show(&self) {
        // SAFETY: our own window.
        unsafe {
            ShowWindow(self.hwnd, SW_SHOW);
        }
        self.front();
    }

    pub fn front(&self) {
        // SAFETY: our own window.
        unsafe {
            ShowWindow(self.hwnd, SW_RESTORE);
            BringWindowToTop(self.hwnd);
            SetForegroundWindow(self.hwnd);
        }
    }

    /// The user clicked the close button.
    pub fn closed(&self) -> bool {
        CLOSED.with(|c| c.borrow().contains(&(self.hwnd as isize)))
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        CLOSED.with(|c| c.borrow_mut().remove(&(self.hwnd as isize)));
        // SAFETY: our own window, destroyed once.
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}

/// Handle every waiting message of this thread's windows (plugin views included).
pub fn pump() {
    // SAFETY: the standard message loop, without blocking.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
