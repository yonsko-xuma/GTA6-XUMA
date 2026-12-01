//! Native Win32 window for `xuma-first-frame` (zero external windowing crate required).

use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use anyhow::{Result, bail};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use xuma_hal::WindowHandle;

static SHOULD_CLOSE: AtomicBool = AtomicBool::new(false);
static RESIZE_PENDING: AtomicBool = AtomicBool::new(false);
static PENDING_W: AtomicU32 = AtomicU32::new(0);
static PENDING_H: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLOSE | WM_DESTROY => {
            SHOULD_CLOSE.store(true, Ordering::Relaxed);
            unsafe { PostQuitMessage(0) };
            0
        }
        WM_SIZE => {
            let w = (lparam & 0xFFFF) as u32;
            let h = ((lparam >> 16) & 0xFFFF) as u32;
            if w > 0 && h > 0 {
                PENDING_W.store(w, Ordering::Relaxed);
                PENDING_H.store(h, Ordering::Relaxed);
                RESIZE_PENDING.store(true, Ordering::Relaxed);
            }
            0
        }
        WM_KEYDOWN => {
            if wparam == 0x1B {
                // ESC closes cleanly
                SHOULD_CLOSE.store(true, Ordering::Relaxed);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub struct NativeWindow {
    hwnd: HWND,
    hinstance: *mut core::ffi::c_void,
    width: u32,
    height: u32,
}

impl NativeWindow {
    pub fn create(title: &str, width: u32, height: u32) -> Result<Self> {
        SHOULD_CLOSE.store(false, Ordering::Relaxed);
        RESIZE_PENDING.store(false, Ordering::Relaxed);

        let hinstance = unsafe { GetModuleHandleW(null()) };
        let class_name: Vec<u16> = "XumaEngineWindowClass\0".encode_utf16().collect();
        let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();

        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: null_mut(),
            hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: null_mut(),
        };
        unsafe { RegisterClassExW(&wc) };

        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
        unsafe { AdjustWindowRect(&mut rect, style, 0) };

        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_name.as_ptr(),
                title_w.as_ptr(),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                rect.right - rect.left,
                rect.bottom - rect.top,
                null_mut(),
                null_mut(),
                hinstance,
                null(),
            )
        };
        if hwnd.is_null() {
            bail!("CreateWindowExW failed");
        }
        unsafe {
            ShowWindow(hwnd, SW_SHOW);
        }

        Ok(Self {
            hwnd,
            hinstance,
            width,
            height,
        })
    }

    pub fn handle(&self) -> WindowHandle {
        WindowHandle {
            raw_window: self.hwnd as usize,
            raw_instance: self.hinstance as usize,
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn poll_events(&mut self) -> bool {
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        while unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) } != 0 {
            if msg.message == WM_QUIT {
                SHOULD_CLOSE.store(true, Ordering::Relaxed);
            }
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        !SHOULD_CLOSE.load(Ordering::Relaxed)
    }

    pub fn take_resize(&mut self) -> Option<(u32, u32)> {
        if RESIZE_PENDING.swap(false, Ordering::Relaxed) {
            let w = PENDING_W.load(Ordering::Relaxed);
            let h = PENDING_H.load(Ordering::Relaxed);
            if w > 0 && h > 0 && (w != self.width || h != self.height) {
                self.width = w;
                self.height = h;
                return Some((w, h));
            }
        }
        None
    }

    /// Programmatically triggers a real Win32 window resize (fires `WM_SIZE`).
    pub fn request_resize(&self, width: u32, height: u32) {
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        unsafe {
            AdjustWindowRect(&mut rect, WS_OVERLAPPEDWINDOW, 0);
            SetWindowPos(
                self.hwnd,
                null_mut(),
                0,
                0,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOMOVE | SWP_NOZORDER,
            );
        }
    }

    pub fn set_title(&self, title: &str) {
        let w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            SetWindowTextW(self.hwnd, w.as_ptr());
        }
    }
}

impl Drop for NativeWindow {
    fn drop(&mut self) {
        if !self.hwnd.is_null() {
            unsafe {
                DestroyWindow(self.hwnd);
            }
            self.hwnd = null_mut();
        }
    }
}
