//! Native Win32 window + real-time keyboard camera input for `xuma-parity-demo`.

use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use anyhow::{Result, bail};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use xuma_hal::{Camera, WindowHandle};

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
        WM_CLOSE => {
            SHOULD_CLOSE.store(true, Ordering::Relaxed);
            0
        }
        WM_DESTROY => {
            SHOULD_CLOSE.store(true, Ordering::Relaxed);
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
        let class_name: Vec<u16> = "XumaParityWindowClass\0".encode_utf16().collect();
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

/// Interactive 3D FPS/orbit camera controller (WASD move, Q/E vertical, Arrow keys look).
pub struct CameraController {
    pub pos: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub fov_y: f32,
}

impl Default for CameraController {
    fn default() -> Self {
        Self {
            pos: [0.0, 2.0, -4.6],
            yaw: 0.0,
            pitch: -0.28,
            fov_y: 55.0f32.to_radians(),
        }
    }
}

impl CameraController {
    fn key_down(vk: i32) -> bool {
        (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0
    }

    pub fn update(&mut self, dt_sec: f32) {
        let dt = dt_sec.clamp(0.0005, 0.05);
        let move_speed = 3.2 * dt;
        let rot_speed = 1.6 * dt;

        // Arrow keys: yaw / pitch
        if Self::key_down(0x25) {
            self.yaw -= rot_speed; // Left
        }
        if Self::key_down(0x27) {
            self.yaw += rot_speed; // Right
        }
        if Self::key_down(0x26) {
            self.pitch = (self.pitch + rot_speed).min(1.2); // Up
        }
        if Self::key_down(0x28) {
            self.pitch = (self.pitch - rot_speed).max(-1.2); // Down
        }

        let fwd = [
            self.yaw.sin() * self.pitch.cos(),
            self.pitch.sin(),
            self.yaw.cos() * self.pitch.cos(),
        ];
        let right = [self.yaw.cos(), 0.0, -self.yaw.sin()];

        // WASD + Q/E
        if Self::key_down(b'W' as i32) {
            for i in 0..3 {
                self.pos[i] += fwd[i] * move_speed;
            }
        }
        if Self::key_down(b'S' as i32) {
            for i in 0..3 {
                self.pos[i] -= fwd[i] * move_speed;
            }
        }
        if Self::key_down(b'D' as i32) {
            for i in 0..3 {
                self.pos[i] += right[i] * move_speed;
            }
        }
        if Self::key_down(b'A' as i32) {
            for i in 0..3 {
                self.pos[i] -= right[i] * move_speed;
            }
        }
        if Self::key_down(b'E' as i32) {
            self.pos[1] += move_speed;
        }
        if Self::key_down(b'Q' as i32) {
            self.pos[1] -= move_speed;
        }
    }

    pub fn to_camera(&self) -> Camera {
        let fwd = [
            self.yaw.sin() * self.pitch.cos(),
            self.pitch.sin(),
            self.yaw.cos() * self.pitch.cos(),
        ];
        Camera {
            position: self.pos,
            target: [
                self.pos[0] + fwd[0],
                self.pos[1] + fwd[1],
                self.pos[2] + fwd[2],
            ],
            up: [0.0, 1.0, 0.0],
            fov_y_radians: self.fov_y,
            near_z: 0.1,
            far_z: 100.0,
        }
    }
}
