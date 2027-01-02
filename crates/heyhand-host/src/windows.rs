//! Windows backend: captures with GDI and injects input with SendInput.
//!
//! It controls the primary monitor of the session it runs in. Windows keeps
//! some places out of reach of injected input: windows of programs running as
//! administrator (unless this program is too), the UAC prompt and the lock
//! screen.

use crate::arrow::draw_arrow;
use crate::keys;
use anyhow::{anyhow, bail, Result};
use heyhand_core::Button;
use image::RgbImage;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::thread::sleep;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, SRCCOPY,
};
use windows_sys::Win32::System::Console::{
    GetConsoleMode, GetStdHandle, SetConsoleCtrlHandler, SetConsoleMode, ENABLE_EXTENDED_FLAGS, ENABLE_QUICK_EDIT_MODE,
    STD_INPUT_HANDLE,
};
use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, OpenInputDesktop};
use windows_sys::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardLayout, MapVirtualKeyExW, MapVirtualKeyW, SendInput, ToUnicodeEx, VkKeyScanExW, HKL, INPUT,
    INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    MAPVK_VK_TO_VSC, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_WHEEL, MOUSEINPUT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, GetCursorPos, GetForegroundWindow, GetIconInfo, GetSystemMetrics,
    GetWindowThreadProcessId, CURSORINFO, CURSOR_SHOWING, DI_NORMAL, ICONINFO, SM_CXSCREEN, SM_CYSCREEN,
};

/// Pause between injected events, so applications see them as separate input.
const EVENT_GAP: Duration = Duration::from_millis(2);
/// Pause after a character sent as itself, so the application takes it before the next.
const UNICODE_GAP: Duration = Duration::from_millis(20);
/// Pause after each key event while typing text. Faster than this, some
/// applications drop or reorder characters.
const TYPE_GAP: Duration = Duration::from_millis(8);
const LINE_GAP: Duration = Duration::from_millis(30);
const CLICK_GAP: Duration = Duration::from_millis(40);
const DRAG_STEPS: i32 = 12;
const DRAG_STEP_GAP: Duration = Duration::from_millis(8);
/// How a keyboard repeats a held key: after a pause, then steadily.
const REPEAT_DELAY: Duration = Duration::from_millis(500);
const REPEAT_GAP: Duration = Duration::from_millis(33);
/// One notch of a mouse wheel, in the units Windows counts.
const WHEEL_DELTA: i32 = 120;

const VK_SHIFT: u16 = 0x10;
const VK_CONTROL: u16 = 0x11;
const VK_MENU: u16 = 0x12;
const VK_CAPITAL: u16 = 0x14;
const VK_RETURN: u16 = 0x0D;
const VK_TAB: u16 = 0x09;

pub struct Windows;

/// One key to press: a virtual key of the layout, or a character sent as itself.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stroke {
    Vk(u16),
    Unicode(u16),
}

impl Windows {
    pub const NAME: &'static str = "windows";

    pub fn open(_display: Option<&str>) -> Result<Self> {
        // Work in real pixels on scaled displays. Failure means it was already set.
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        // A click in the console window starts a text selection, which blocks this
        // program's next line of output, and the controller may well click there.
        // The console is also where a Ctrl+C typed by the controller would land
        // and stop this program. Ignore it: closing the window is how to stop.
        unsafe {
            SetConsoleCtrlHandler(None, 1);
            let console = GetStdHandle(STD_INPUT_HANDLE);
            let mut mode = 0;
            if GetConsoleMode(console, &mut mode) != 0 {
                SetConsoleMode(console, (mode & !ENABLE_QUICK_EDIT_MODE) | ENABLE_EXTENDED_FLAGS);
            }
        }
        let desktop = Self;
        desktop.size()?;
        Ok(desktop)
    }

    pub fn size(&self) -> Result<(u32, u32)> {
        let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        if w <= 0 || h <= 0 {
            bail!("no display: run heyhand-host in a signed-in desktop session, not as a service");
        }
        Ok((w as u32, h as u32))
    }

    pub fn pointer(&self) -> Result<(i32, i32)> {
        let mut p = POINT { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut p) } == 0 {
            bail!("cannot read the pointer position");
        }
        Ok((p.x, p.y))
    }

    /// Captures the rectangle at (`x`, `y`) of size `w` x `h`, which must lie on the display.
    pub fn capture(&self, x: i32, y: i32, w: u32, h: u32, cursor: bool) -> Result<RgbImage> {
        reachable()?;
        let (wi, hi) = (w as i32, h as i32);
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        let mut cursor_drawn = false;
        let copied = unsafe {
            let screen = GetDC(null_mut());
            let memory = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, wi, hi);
            let previous = SelectObject(memory, bitmap);
            let blitted = BitBlt(memory, 0, 0, wi, hi, screen, x, y, SRCCOPY | CAPTUREBLT) != 0;
            if blitted && cursor {
                cursor_drawn = draw_cursor(memory, x, y);
            }
            // GetDIBits needs the bitmap out of the device context.
            SelectObject(memory, previous);
            let mut info: BITMAPINFO = zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: wi,
                // Negative: rows run top to bottom.
                biHeight: -hi,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..zeroed()
            };
            let rows = GetDIBits(screen, bitmap, 0, h, bgra.as_mut_ptr().cast(), &mut info, DIB_RGB_COLORS);
            DeleteObject(bitmap);
            DeleteDC(memory);
            ReleaseDC(null_mut(), screen);
            blitted && rows == hi
        };
        if !copied {
            bail!("Windows refused the screen capture (is the session locked?)");
        }
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for px in bgra.as_chunks::<4>().0 {
            rgb.extend_from_slice(&[px[2], px[1], px[0]]);
        }
        let mut image = RgbImage::from_raw(w, h, rgb).ok_or_else(|| anyhow!("bad capture size"))?;
        if cursor && !cursor_drawn {
            // Windows shows no pointer, for example when no mouse is attached:
            // draw one, so whoever looks at the capture still sees where it is.
            let (px, py) = self.pointer()?;
            let scale = (self.size()?.1 / 1000).max(1) as i32;
            draw_arrow(&mut image, px - x, py - y, scale);
        }
        Ok(image)
    }

    pub fn move_to(&self, x: i32, y: i32) -> Result<()> {
        let (w, h) = self.size()?;
        // Absolute moves use a 0..=65535 scale across the primary monitor.
        let scale = |v: i32, extent: u32| {
            ((i64::from(v) * 65535 + i64::from(extent.max(2) - 1) / 2) / i64::from(extent.max(2) - 1)) as i32
        };
        mouse(scale(x, w), scale(y, h), 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE)
    }

    pub fn button(&mut self, button: Button, down: bool) -> Result<()> {
        let flags = match (button, down) {
            (Button::Left, true) => MOUSEEVENTF_LEFTDOWN,
            (Button::Left, false) => MOUSEEVENTF_LEFTUP,
            (Button::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
            (Button::Middle, false) => MOUSEEVENTF_MIDDLEUP,
            (Button::Right, true) => MOUSEEVENTF_RIGHTDOWN,
            (Button::Right, false) => MOUSEEVENTF_RIGHTUP,
        };
        mouse(0, 0, 0, flags)
    }

    pub fn click(&mut self, button: Button, count: u8) -> Result<()> {
        for i in 0..count {
            if i > 0 {
                sleep(CLICK_GAP);
            }
            self.button(button, true)?;
            sleep(EVENT_GAP);
            self.button(button, false)?;
        }
        Ok(())
    }

    pub fn drag(&mut self, from: [i32; 2], to: [i32; 2], button: Button) -> Result<()> {
        self.move_to(from[0], from[1])?;
        sleep(DRAG_STEP_GAP);
        self.button(button, true)?;
        // Applications start a drag only after they see the pointer travel.
        for step in 1..=DRAG_STEPS {
            sleep(DRAG_STEP_GAP);
            let at = |i: usize| from[i] + (to[i] - from[i]) * step / DRAG_STEPS;
            self.move_to(at(0), at(1))?;
        }
        sleep(DRAG_STEP_GAP);
        self.button(button, false)
    }

    /// Scrolls by wheel notches: positive `dy` is down, positive `dx` is right.
    pub fn scroll(&self, dx: i32, dy: i32) -> Result<()> {
        // Windows counts a wheel turn away from the user, which scrolls up, as positive.
        for (amount, flags, unit) in [(dy, MOUSEEVENTF_WHEEL, -WHEEL_DELTA), (dx, MOUSEEVENTF_HWHEEL, WHEEL_DELTA)] {
            for _ in 0..amount.unsigned_abs() {
                mouse(0, 0, unit * amount.signum(), flags)?;
                sleep(EVENT_GAP);
            }
        }
        Ok(())
    }

    pub fn type_text(&mut self, text: &str) -> Result<()> {
        let layout = foreground_layout();
        let mut units = [0u16; 2];
        for c in text.chars() {
            match c {
                '\r' => {}
                // After these keys an application may reflow, indent or move the
                // focus, and lose a key that arrives meanwhile.
                '\n' | '\t' => {
                    tap(&[Stroke::Vk(if c == '\n' { VK_RETURN } else { VK_TAB })])?;
                    sleep(LINE_GAP);
                }
                c => match keys_for_char(c, layout) {
                    // Pressed as the keys of the layout, which every application reads reliably.
                    Some(keys) => {
                        press(&keys, true)?;
                        sleep(TYPE_GAP);
                        release(&keys)?;
                        sleep(TYPE_GAP);
                    }
                    // A character the layout cannot type is sent as itself. Applications
                    // mix such characters up when they arrive quickly, so these go slowly.
                    None => {
                        for unit in c.encode_utf16(&mut units) {
                            key(Stroke::Unicode(*unit), true)?;
                            key(Stroke::Unicode(*unit), false)?;
                        }
                        sleep(UNICODE_GAP);
                    }
                },
            }
        }
        Ok(())
    }

    /// Presses a combination: every key down in order, then up in reverse.
    pub fn key_combo(&mut self, combo: &str, repeat: u32) -> Result<()> {
        let strokes = strokes(combo)?;
        let (last, mods) = strokes.split_last().ok_or_else(|| anyhow!("no key given"))?;
        press(mods, true)?;
        let pressed = (0..repeat).try_for_each(|_| tap(&[*last]));
        release(mods)?;
        pressed
    }

    pub fn hold_combo(&mut self, combo: &str, duration: Duration, guard: &crate::control::Guard<'_>) -> Result<()> {
        let strokes = strokes(combo)?;
        press(&strokes, true)?;
        // Windows repeats a held key only for a real keyboard, so repeat it here.
        let end = Instant::now() + duration;
        let mut wait = REPEAT_DELAY;
        let repeated = loop {
            let left = end.saturating_duration_since(Instant::now());
            if let Err(err) = guard.sleep(wait.min(left)) {
                break Err(err);
            }
            match strokes.last() {
                Some(last) if left > wait => {
                    if let Err(e) = key(*last, true) {
                        break Err(e);
                    }
                }
                _ => break Ok(()),
            }
            wait = REPEAT_GAP;
        };
        release(&strokes)?;
        repeated
    }

    /// Holds the keys of `modifiers` while `action` runs.
    pub fn with_modifiers(
        &mut self,
        modifiers: Option<&str>,
        action: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        match modifiers.filter(|m| !m.is_empty()) {
            None => action(self),
            Some(combo) => {
                let strokes = strokes(combo)?;
                press(&strokes, true)?;
                let result = action(self);
                release(&strokes)?;
                result
            }
        }
    }
}

/// Draws the mouse pointer into a capture whose top-left corner is at (`origin_x`, `origin_y`).
/// Returns whether it drew one.
unsafe fn draw_cursor(memory: windows_sys::Win32::Graphics::Gdi::HDC, origin_x: i32, origin_y: i32) -> bool {
    let mut info: CURSORINFO = zeroed();
    info.cbSize = size_of::<CURSORINFO>() as u32;
    if GetCursorInfo(&mut info) == 0 || info.flags & CURSOR_SHOWING == 0 {
        return false;
    }
    let mut icon: ICONINFO = zeroed();
    if GetIconInfo(info.hCursor, &mut icon) == 0 {
        return false;
    }
    let x = info.ptScreenPos.x - icon.xHotspot as i32 - origin_x;
    let y = info.ptScreenPos.y - icon.yHotspot as i32 - origin_y;
    let drawn = DrawIconEx(memory, x, y, info.hCursor, 0, 0, 0, null_mut(), DI_NORMAL) != 0;
    // GetIconInfo hands over copies of the cursor's bitmaps.
    DeleteObject(icon.hbmMask);
    if !icon.hbmColor.is_null() {
        DeleteObject(icon.hbmColor);
    }
    drawn
}

fn mouse(dx: i32, dy: i32, data: i32, flags: u32) -> Result<()> {
    send(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as _, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    })
}

fn key(stroke: Stroke, down: bool) -> Result<()> {
    let up = if down { 0 } else { KEYEVENTF_KEYUP };
    let (vk, scan, flags) = match stroke {
        Stroke::Unicode(unit) => (0, unit, KEYEVENTF_UNICODE | up),
        Stroke::Vk(vk) => {
            let scan = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC) } as u16;
            let extended = if is_extended(vk) { KEYEVENTF_EXTENDEDKEY } else { 0 };
            (vk, scan, extended | up)
        }
    };
    send(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    })
}

/// Fails while Windows shows the lock screen or a UAC prompt. Those live on a
/// separate desktop, where this program can neither look nor type.
pub(crate) fn reachable() -> Result<()> {
    const DESKTOP_READOBJECTS: u32 = 0x0001;
    let desktop = unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS) };
    if desktop.is_null() {
        bail!(heyhand_core::PROTECTED);
    }
    unsafe { CloseDesktop(desktop) };
    Ok(())
}

fn send(input: INPUT) -> Result<()> {
    reachable()?;
    if unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) } != 1 {
        bail!("Windows blocked the input (a window of a program run as administrator, a UAC prompt or the lock screen is in front)");
    }
    Ok(())
}

fn press(strokes: &[Stroke], down: bool) -> Result<()> {
    strokes.iter().try_for_each(|s| key(*s, down))
}

fn release(strokes: &[Stroke]) -> Result<()> {
    strokes.iter().rev().try_for_each(|s| key(*s, false))
}

fn tap(strokes: &[Stroke]) -> Result<()> {
    press(strokes, true)?;
    sleep(EVENT_GAP);
    release(strokes)?;
    sleep(EVENT_GAP);
    Ok(())
}

/// The keyboard layout of the window that has the focus, which is the one that
/// will interpret the keys.
pub(crate) fn foreground_layout() -> HKL {
    unsafe { GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), null_mut())) }
}

/// The keys that type `c` on `layout`: modifiers first, then the key. `None` if the
/// layout has no key for it, or the key would not produce exactly `c` right now.
fn keys_for_char(c: char, layout: HKL) -> Option<Vec<Stroke>> {
    let mut units = [0u16; 2];
    let [unit] = *c.encode_utf16(&mut units) else { return None };
    let found = unsafe { VkKeyScanExW(unit, layout) };
    if found == -1 {
        return None;
    }
    let (vk, shift_state) = ((found & 0xff) as u16, (found >> 8) as u8);
    // Shift, and Ctrl+Alt (which is AltGr), are the modifiers a layout types with.
    let (shift, altgr) = match shift_state {
        0 => (false, false),
        1 => (true, false),
        6 => (false, true),
        7 => (true, true),
        _ => return None,
    };
    // Caps Lock would turn the letter into the other case.
    if c.is_alphabetic() && unsafe { GetKeyState(i32::from(VK_CAPITAL)) } & 1 != 0 {
        return None;
    }
    // Ask the layout what the key gives. This rules out dead keys, which wait
    // for a second key instead of typing the character.
    let mut state = [0u8; 256];
    for (held, vks) in [(shift, &[VK_SHIFT][..]), (altgr, &[VK_CONTROL, VK_MENU][..])] {
        for vk in vks.iter().filter(|_| held) {
            state[usize::from(*vk)] = 0x80;
        }
    }
    let mut typed = [0u16; 4];
    // Flag 4: leave the keyboard's own state alone.
    let count = unsafe {
        let scan = MapVirtualKeyExW(u32::from(vk), MAPVK_VK_TO_VSC, layout);
        ToUnicodeEx(u32::from(vk), scan, state.as_ptr(), typed.as_mut_ptr(), typed.len() as i32, 4, layout)
    };
    if count != 1 || typed[0] != unit {
        return None;
    }
    let mut keys = Vec::with_capacity(4);
    if shift {
        keys.push(Stroke::Vk(VK_SHIFT));
    }
    if altgr {
        keys.extend([Stroke::Vk(VK_CONTROL), Stroke::Vk(VK_MENU)]);
    }
    keys.push(Stroke::Vk(vk));
    Some(keys)
}

/// The keys of a combination, in the order to press them.
fn strokes(combo: &str) -> Result<Vec<Stroke>> {
    let layout = foreground_layout();
    let mut out = Vec::new();
    for keysym in keys::parse_combo(combo)? {
        if let Some(vk) = named_key(keysym) {
            out.push(Stroke::Vk(vk));
            continue;
        }
        let c = keys::char_for_keysym(keysym).ok_or_else(|| anyhow!("{combo:?} has a key Windows does not have"))?;
        let mut units = [0u16; 2];
        let units = c.encode_utf16(&mut units);
        // Shortcuts such as ctrl+s need the key, not the character: the key that types
        // it on the layout in use, or for a layout without Latin letters, the key
        // that carries the letter on a Latin keyboard.
        let key = keys_for_char(c, layout)
            .filter(|keys| keys.iter().all(|k| *k == Stroke::Vk(VK_SHIFT) || keys.last() == Some(k)));
        match (key, c.to_ascii_uppercase()) {
            (Some(keys), _) => out.extend(keys),
            (None, latin @ ('A'..='Z' | '0'..='9')) => out.push(Stroke::Vk(latin as u16)),
            (None, _) => out.extend(units.iter().map(|unit| Stroke::Unicode(*unit))),
        }
    }
    out.dedup();
    Ok(out)
}

/// The virtual key for a keysym that names a key, not a character.
fn named_key(keysym: u32) -> Option<u16> {
    Some(match keysym {
        0xff0d | 0xff8d => VK_RETURN,
        0xff1b => 0x1B,
        0xff09 => VK_TAB,
        0xff08 => 0x08,
        0xffff => 0x2E,
        0xff63 => 0x2D,
        0x20 => 0x20,
        0xff50 => 0x24,
        0xff51 => 0x25,
        0xff52 => 0x26,
        0xff53 => 0x27,
        0xff54 => 0x28,
        0xff55 => 0x21,
        0xff56 => 0x22,
        0xff57 => 0x23,
        0xffe1 => VK_SHIFT,
        0xffe2 => 0xA1,
        0xffe3 => 0x11,
        0xffe4 => 0xA3,
        0xffe5 => 0x14,
        0xffe7..=0xffe9 => 0x12,
        0xffea | 0xfe03 => 0xA5,
        0xffeb => 0x5B,
        0xffec => 0x5C,
        0xff67 => 0x5D,
        0xff61 => 0x2C,
        0xff13 => 0x13,
        0xff14 => 0x91,
        0xff7f => 0x90,
        0xffab => 0x6B,
        0xffad => 0x6D,
        0xffaa => 0x6A,
        0xffaf => 0x6F,
        0xffae => 0x6E,
        0x1008_ff12 => 0xAD,
        0x1008_ff11 => 0xAE,
        0x1008_ff13 => 0xAF,
        f @ 0xffbe..=0xffd5 => 0x70 + (f - 0xffbe) as u16,
        n @ 0xffb0..=0xffb9 => 0x60 + (n - 0xffb0) as u16,
        _ => return None,
    })
}

/// Keys that share a scan code with a numeric-keypad key and need a flag to tell them apart.
fn is_extended(vk: u16) -> bool {
    matches!(vk, 0x21..=0x28 | 0x2C | 0x2D | 0x2E | 0x5B | 0x5C | 0x5D | 0x6F | 0x90 | 0xA3 | 0xA5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_map_to_virtual_keys() {
        assert_eq!(named_key(0xff0d), Some(0x0D));
        assert_eq!(named_key(0xffc2), Some(0x74), "F5");
        assert_eq!(named_key(0xffb3), Some(0x63), "keypad 3");
        assert_eq!(named_key(0x61), None, "a letter is a character, not a named key");
    }

    #[test]
    fn navigation_keys_are_extended() {
        assert!(is_extended(0x25) && is_extended(0x2E) && is_extended(0x5B));
        assert!(!is_extended(0x0D) && !is_extended(0x41));
    }
}
