//! The indicator on Windows: layered windows that let clicks through and are
//! left out of screen captures, and a low-level hook that watches the mouse.

use super::engine::{self, Backend, Surface};
use super::{Mouse, State};
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
use std::sync::Arc;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetSystemMetrics, PeekMessageW, PostThreadMessageW, RegisterClassW, SetWindowDisplayAffinity, SetWindowPos,
    SetWindowsHookExW, ShowWindow, TranslateMessage, UnhookWindowsHookEx, UpdateLayeredWindow, HWND_TOPMOST,
    KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLMHF_INJECTED, LLMHF_LOWER_IL_INJECTED, MSG, MSLLHOOKSTRUCT, PM_REMOVE,
    SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WDA_EXCLUDEFROMCAPTURE, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN,
    WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

/// Starts the indicator on a thread of its own. Returns whether this system can show one.
pub(super) fn start(state: Arc<State>) -> bool {
    std::thread::spawn(move || engine::run(Windows::default(), state));
    true
}

/// One window and the picture it shows.
pub(super) struct Layer {
    window: HWND,
    dc: HDC,
    bitmap: HBITMAP,
    previous: *mut core::ffi::c_void,
    pixels: *mut u32,
    w: i32,
    h: i32,
}

impl Layer {
    unsafe fn new(class: *const u16, w: i32, h: i32) -> Option<Self> {
        let style = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        let module = GetModuleHandleW(null());
        let window =
            CreateWindowExW(style, class, null(), WS_POPUP, 0, 0, w, h, null_mut(), null_mut(), module, null());
        if window.is_null() {
            return None;
        }
        // Out of every capture: the controller must see the screen as it is
        // without this, and where that cannot be had, nothing is shown.
        if SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE) == 0 {
            DestroyWindow(window);
            return None;
        }
        let mut info: BITMAPINFO = zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            // Negative: rows run top to bottom.
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..zeroed()
        };
        let dc = CreateCompatibleDC(null_mut());
        let mut pixels = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
        if dc.is_null() || bitmap.is_null() || pixels.is_null() {
            DeleteDC(dc);
            DestroyWindow(window);
            return None;
        }
        let previous = SelectObject(dc, bitmap);
        Some(Self { window, dc, bitmap, previous, pixels: pixels.cast(), w, h })
    }
}

impl Surface for Layer {
    fn pixels(&mut self) -> &mut [u32] {
        // The bitmap is `w` x `h` pixels of 32 bits and lives as long as `self`.
        unsafe { std::slice::from_raw_parts_mut(self.pixels, (self.w * self.h) as usize) }
    }

    fn present(&mut self, x: i32, y: i32, opacity: u8) {
        let (at, size, from) = (POINT { x, y }, SIZE { cx: self.w, cy: self.h }, POINT { x: 0, y: 0 });
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: opacity,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe { UpdateLayeredWindow(self.window, null_mut(), &at, &size, self.dc, &from, 0, &blend, ULW_ALPHA) };
    }

    fn show(&mut self, visible: bool) {
        unsafe { ShowWindow(self.window, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
    }

    fn raise(&mut self) {
        unsafe { SetWindowPos(self.window, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
            DestroyWindow(self.window);
        }
    }
}

#[derive(Default)]
struct Windows {
    /// The name of the windows' class, once it is registered.
    class: Option<Vec<u16>>,
    /// The thread that watches the mouse, once it has started.
    watcher: Arc<AtomicU32>,
}

impl Backend for Windows {
    type Surface = Layer;
    const LEFT_OUT_OF_CAPTURES: bool = true;

    fn turn(&mut self) {
        if self.class.is_none() {
            return;
        }
        unsafe {
            let mut event: MSG = zeroed();
            while PeekMessageW(&mut event, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&event);
                DispatchMessageW(&event);
            }
        }
    }

    fn screen(&mut self) -> (i32, i32) {
        unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
    }

    fn scale(&mut self) -> f32 {
        unsafe { GetDpiForSystem() as f32 / 96.0 }
    }

    fn pointer(&mut self) -> Option<(i32, i32)> {
        let mut point = POINT { x: 0, y: 0 };
        (unsafe { GetCursorPos(&mut point) } != 0).then_some((point.x, point.y))
    }

    fn surface(&mut self, w: i32, h: i32, _grain: i32) -> Option<Layer> {
        let class = self.class.get_or_insert_with(|| {
            let class: Vec<u16> = "heyhand-agent-indicator".encode_utf16().chain([0]).collect();
            unsafe {
                let mut registration: WNDCLASSW = zeroed();
                registration.lpfnWndProc = Some(DefWindowProcW);
                registration.hInstance = GetModuleHandleW(null());
                registration.lpszClassName = class.as_ptr();
                RegisterClassW(&registration);
            }
            class
        });
        unsafe { Layer::new(class.as_ptr(), w, h) }
    }

    fn watch(&mut self, state: &Arc<State>, on: bool) -> bool {
        if on {
            // The state lives as long as the program: this thread keeps it.
            WATCHED.store(Arc::as_ptr(state).cast_mut(), Ordering::Relaxed);
            let watcher = self.watcher.clone();
            std::thread::spawn(move || watch(&watcher));
            return true;
        }
        let watcher = self.watcher.swap(0, Ordering::Relaxed);
        // Until the watch has started there is nothing to stop yet.
        watcher != 0 && unsafe { PostThreadMessageW(watcher, WM_QUIT, 0, 0) } != 0
    }
}

/// What the watch on the mouse reads: the indicator's state.
static WATCHED: AtomicPtr<State> = AtomicPtr::new(null_mut());

/// Sees every mouse event before the program under the pointer does. Windows
/// marks the events that do not come from a real mouse.
unsafe extern "system" fn mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let state = WATCHED.load(Ordering::Relaxed);
    let what = match wparam as u32 {
        WM_MOUSEMOVE | WM_MOUSEWHEEL | WM_MOUSEHWHEEL | WM_RBUTTONDOWN | WM_MBUTTONDOWN => Some(Mouse::Moved),
        WM_LBUTTONDOWN => Some(Mouse::Down),
        WM_LBUTTONUP => Some(Mouse::Up),
        _ => None,
    };
    if let (true, false, Some(what)) = (code >= 0, state.is_null(), what) {
        let event = &*(lparam as *const MSLLHOOKSTRUCT);
        let real = event.flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED) == 0;
        if real && what != Mouse::Up {
            (*state).local_input(false);
        }
        if (*state).pointing.mouse(what, (event.pt.x, event.pt.y), real) {
            return 1;
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

// No text translation or storage. Ignore synthetic input, including Heyhand.
unsafe extern "system" fn activity(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let state = WATCHED.load(Ordering::Acquire);
    if code >= 0 && !state.is_null() && matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
        let event = &*(lparam as *const KBDLLHOOKSTRUCT);
        if event.flags & LLKHF_INJECTED == 0 {
            (*state).local_input(event.vkCode == 0x6f + u32::from((*state).key()));
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

/// Watches the mouse until told to stop. It does nothing else, because
/// Windows holds every mouse event until this thread has seen it.
fn watch(watcher: &AtomicU32) {
    unsafe {
        let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), GetModuleHandleW(null()), 0);
        if hook.is_null() {
            return;
        }
        let keys = SetWindowsHookExW(WH_KEYBOARD_LL, Some(activity), GetModuleHandleW(null()), 0);
        let state = WATCHED.load(Ordering::Acquire);
        if !state.is_null() {
            (*state).observing.store(!keys.is_null(), Ordering::Release);
        }
        watcher.store(GetCurrentThreadId(), Ordering::Relaxed);
        let mut message: MSG = zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {}
        if !keys.is_null() {
            UnhookWindowsHookEx(keys);
        }
        if !state.is_null() {
            (*state).observing.store(false, Ordering::Release);
        }
        UnhookWindowsHookEx(hook);
    }
}
