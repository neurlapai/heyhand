//! macOS backend: captures with CoreGraphics and injects input with Quartz events.
//!
//! It controls the main display. macOS lets a program do neither until the
//! person at the Mac allows it, under Privacy & Security in System Settings:
//! Screen Recording to capture, Accessibility to move the mouse and type.
//!
//! Positions are in pixels of the display. macOS places events in points,
//! which on a Retina display are two pixels wide.

use crate::arrow::draw_arrow;
use crate::keys;
use crate::{Permission, PermissionKind};
use anyhow::{anyhow, bail, Result};
use core_foundation::base::TCFType;
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::string::{CFString, CFStringRef};
use core_graphics::display::CGDisplay;
use core_graphics::event::{
    CGEvent, CGEventFlags, CGEventTapLocation, CGEventType, CGKeyCode, CGMouseButton, EventField, ScrollEventUnit,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::CGPoint;
use heyhand_core::Button;
use image::RgbImage;
use std::thread::sleep;
use std::time::{Duration, Instant};

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGPreflightPostEventAccess() -> bool;
    fn CGRequestPostEventAccess() -> bool;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    static kAXTrustedCheckOptionPrompt: CFStringRef;
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
}

/// Whether macOS lets this program use the mouse and keyboard.
fn may_post() -> bool {
    unsafe { CGPreflightPostEventAccess() || AXIsProcessTrusted() }
}

/// macOS 27.3 moved programs that are not aids for disabled people out of
/// the Accessibility list into one of their own.
fn control_list() -> &'static str {
    // The permissions view refreshes while open. Don't launch sw_vers every frame.
    static NAME: std::sync::OnceLock<&str> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        let version = std::process::Command::new("sw_vers").arg("-productVersion").output();
        let version = version.map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned()).unwrap_or_default();
        let mut parts = version.split('.').map(|part| part.parse::<u32>().unwrap_or(0));
        match (parts.next().unwrap_or(0), parts.next().unwrap_or(0)) {
            (major, minor) if major > 27 || (major == 27 && minor >= 3) => "System & App Protection Override",
            _ => "Accessibility",
        }
    })
}

/// Pause between injected events, so applications see them as separate input.
const EVENT_GAP: Duration = Duration::from_millis(4);
/// Pause after each typed character.
const TYPE_GAP: Duration = Duration::from_millis(6);
const LINE_GAP: Duration = Duration::from_millis(30);
const CLICK_GAP: Duration = Duration::from_millis(60);
const DRAG_STEPS: i32 = 12;
const DRAG_STEP_GAP: Duration = Duration::from_millis(12);
/// How a keyboard repeats a held key: after a pause, then steadily.
const REPEAT_DELAY: Duration = Duration::from_millis(500);
const REPEAT_GAP: Duration = Duration::from_millis(33);
/// Lines scrolled for one notch of a mouse wheel.
const LINES_PER_NOTCH: i32 = 3;
/// How long the place of the last move is trusted over where macOS says the pointer is.
const MOVE_SETTLES: Duration = Duration::from_millis(500);

const KEY_RETURN: CGKeyCode = 0x24;
const KEY_TAB: CGKeyCode = 0x30;
const KEY_SHIFT: CGKeyCode = 0x38;

pub struct MacOs {
    /// Mouse buttons held down: moving with one held is a drag.
    down: Vec<Button>,
    /// Modifier keys held down. Every event says which, as a real one would.
    flags: CGEventFlags,
    /// Which click of a double or triple click is being made.
    click: i64,
    /// Where the pointer was last moved to, in points, and when.
    moved: Option<(CGPoint, Instant)>,
}

/// What the person at this Mac still has to allow.
pub fn missing_permissions() -> Vec<Permission> {
    let mut missing = Vec::new();
    if !unsafe { CGPreflightScreenCaptureAccess() } {
        missing.push(Permission {
            kind: PermissionKind::Screen,
            purpose: "see the screen",
            list: "Screen & System Audio Recording",
            link: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
        });
    }
    if !may_post() {
        missing.push(Permission {
            kind: PermissionKind::Input,
            purpose: "use the mouse and keyboard",
            list: control_list(),
            link: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
        });
    }
    missing
}

/// Has macOS ask the person at the Mac for whatever is not allowed yet. It
/// asks once for each; after that this does nothing.
pub fn ask_for_permissions() {
    unsafe {
        CGRequestScreenCaptureAccess();
        if !may_post() {
            CGRequestPostEventAccess();
            let prompt = CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt);
            let options = CFDictionary::from_CFType_pairs(&[(prompt, CFBoolean::true_value())]);
            AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef());
        }
    }
}

impl MacOs {
    pub const NAME: &'static str = "macos";

    pub fn open(_display: Option<&str>) -> Result<Self> {
        ask_for_permissions();
        let desktop = Self { down: Vec::new(), flags: CGEventFlags::CGEventFlagNull, click: 1, moved: None };
        desktop.size()?;
        Ok(desktop)
    }

    pub fn size(&self) -> Result<(u32, u32)> {
        let display = CGDisplay::main();
        let (w, h) = (display.pixels_wide(), display.pixels_high());
        if w == 0 || h == 0 {
            bail!("no display: run the agent in a signed-in desktop session");
        }
        Ok((w as u32, h as u32))
    }

    /// Pixels per point.
    fn scale(&self) -> f64 {
        let display = CGDisplay::main();
        let points = display.bounds().size.width;
        if points > 0.0 {
            display.pixels_wide() as f64 / points
        } else {
            1.0
        }
    }

    fn to_point(&self, x: i32, y: i32) -> CGPoint {
        let scale = self.scale();
        // The middle of the pixel.
        CGPoint::new((f64::from(x) + 0.5) / scale, (f64::from(y) + 0.5) / scale)
    }

    /// Where the pointer is, in points.
    fn pointer_point(&self) -> Result<CGPoint> {
        if let Some((at, when)) = self.moved {
            if when.elapsed() < MOVE_SETTLES {
                return Ok(at);
            }
        }
        Ok(CGEvent::new(source()?).map_err(|()| anyhow!("cannot read the pointer position"))?.location())
    }

    pub fn pointer(&self) -> Result<(i32, i32)> {
        let (at, scale, (w, h)) = (self.pointer_point()?, self.scale(), self.size()?);
        // The pointer may be on another display: report the nearest place on this one.
        let pixel = |v: f64, extent: u32| ((v * scale).floor() as i64).clamp(0, i64::from(extent) - 1) as i32;
        Ok((pixel(at.x, w), pixel(at.y, h)))
    }

    /// Captures the rectangle at (`x`, `y`) of size `w` x `h`, which must lie on the display.
    pub fn capture(&self, x: i32, y: i32, w: u32, h: u32, cursor: bool) -> Result<RgbImage> {
        if !unsafe { CGPreflightScreenCaptureAccess() } {
            bail!(
                "macOS has not allowed the agent to see the screen. At the Mac: System Settings, \
                 Privacy & Security, Screen & System Audio Recording, turn on Heyhand Agent, \
                 then quit and reopen the agent"
            );
        }
        let image = CGDisplay::main().image().ok_or_else(|| anyhow!("macOS refused the screen capture"))?;
        let (iw, ih, stride) = (image.width(), image.height(), image.bytes_per_row());
        if image.bits_per_pixel() != 32 || (x as usize + w as usize) > iw || (y as usize + h as usize) > ih {
            bail!("the capture came back as {iw}x{ih} at {} bits, not as expected", image.bits_per_pixel());
        }
        let data = image.data();
        let bytes = data.bytes();
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for row in y as usize..(y as usize + h as usize) {
            let start = row * stride + x as usize * 4;
            // Each pixel is blue, green, red, then a byte to skip.
            for px in bytes[start..start + w as usize * 4].as_chunks::<4>().0 {
                rgb.extend_from_slice(&[px[2], px[1], px[0]]);
            }
        }
        let mut image = RgbImage::from_raw(w, h, rgb).ok_or_else(|| anyhow!("bad capture size"))?;
        if cursor {
            // The capture has no pointer in it: draw one.
            let (px, py) = self.pointer()?;
            let scale = (self.size()?.1 / 1000).max(1) as i32;
            draw_arrow(&mut image, px - x, py - y, scale);
        }
        Ok(image)
    }

    fn post_mouse(&self, kind: CGEventType, at: CGPoint, button: Button) -> Result<()> {
        allowed_to_post()?;
        let which = match button {
            Button::Left => CGMouseButton::Left,
            Button::Right => CGMouseButton::Right,
            Button::Middle => CGMouseButton::Center,
        };
        let event = CGEvent::new_mouse_event(source()?, kind, at, which)
            .map_err(|()| anyhow!("macOS refused to make a mouse event"))?;
        event.set_flags(self.flags);
        event.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, self.click);
        event.set_integer_value_field(EventField::EVENT_SOURCE_USER_DATA, crate::POSTED_MARK);
        event.post(CGEventTapLocation::HID);
        sleep(EVENT_GAP);
        Ok(())
    }

    pub fn move_to(&mut self, x: i32, y: i32) -> Result<()> {
        let at = self.to_point(x, y);
        // With a button held, applications follow the pointer only through drag events.
        let (kind, button) = match self.down.last() {
            Some(Button::Left) => (CGEventType::LeftMouseDragged, Button::Left),
            Some(Button::Right) => (CGEventType::RightMouseDragged, Button::Right),
            Some(Button::Middle) => (CGEventType::OtherMouseDragged, Button::Middle),
            None => (CGEventType::MouseMoved, Button::Left),
        };
        self.post_mouse(kind, at, button)?;
        self.moved = Some((at, Instant::now()));
        Ok(())
    }

    pub fn button(&mut self, button: Button, down: bool) -> Result<()> {
        let kind = match (button, down) {
            (Button::Left, true) => CGEventType::LeftMouseDown,
            (Button::Left, false) => CGEventType::LeftMouseUp,
            (Button::Right, true) => CGEventType::RightMouseDown,
            (Button::Right, false) => CGEventType::RightMouseUp,
            (Button::Middle, true) => CGEventType::OtherMouseDown,
            (Button::Middle, false) => CGEventType::OtherMouseUp,
        };
        let at = self.pointer_point()?;
        self.post_mouse(kind, at, button)?;
        self.down.retain(|held| *held != button);
        if down {
            self.down.push(button);
        }
        Ok(())
    }

    pub fn click(&mut self, button: Button, count: u8) -> Result<()> {
        let mut result = Ok(());
        for i in 1..=count {
            if i > 1 {
                sleep(CLICK_GAP);
            }
            // macOS takes a double click from this number, not from the timing.
            self.click = i64::from(i);
            result = self.button(button, true).and_then(|()| self.button(button, false));
            if result.is_err() {
                break;
            }
        }
        self.click = 1;
        result
    }

    pub fn drag(&mut self, from: [i32; 2], to: [i32; 2], button: Button) -> Result<()> {
        self.move_to(from[0], from[1])?;
        sleep(DRAG_STEP_GAP);
        self.button(button, true)?;
        // Applications start a drag only after they see the pointer travel.
        let mut travelled = Ok(());
        for step in 1..=DRAG_STEPS {
            sleep(DRAG_STEP_GAP);
            let at = |i: usize| from[i] + (to[i] - from[i]) * step / DRAG_STEPS;
            travelled = self.move_to(at(0), at(1));
            if travelled.is_err() {
                break;
            }
        }
        sleep(DRAG_STEP_GAP);
        self.button(button, false)?;
        travelled
    }

    /// Scrolls by wheel notches: positive `dy` is down, positive `dx` is right.
    pub fn scroll(&self, dx: i32, dy: i32) -> Result<()> {
        allowed_to_post()?;
        for (amount, vertical) in [(dy, true), (dx, false)] {
            for _ in 0..amount.unsigned_abs() {
                // macOS counts a turn that scrolls up, or left, as positive.
                let lines = -amount.signum() * LINES_PER_NOTCH;
                let (wheel1, wheel2) = if vertical { (lines, 0) } else { (0, lines) };
                let event = CGEvent::new_scroll_event(source()?, ScrollEventUnit::LINE, 2, wheel1, wheel2, 0)
                    .map_err(|()| anyhow!("macOS refused to make a scroll event"))?;
                event.set_flags(self.flags);
                event.set_integer_value_field(EventField::EVENT_SOURCE_USER_DATA, crate::POSTED_MARK);
                event.post(CGEventTapLocation::HID);
                sleep(EVENT_GAP * 3);
            }
        }
        Ok(())
    }

    fn post_key(&self, code: CGKeyCode, down: bool, text: Option<char>, repeat: bool) -> Result<()> {
        allowed_to_post()?;
        let event = CGEvent::new_keyboard_event(source()?, code, down)
            .map_err(|()| anyhow!("macOS refused to make a key event"))?;
        if let Some(c) = text {
            event.set_string(c.encode_utf8(&mut [0; 4]));
        }
        if repeat {
            event.set_integer_value_field(EventField::KEYBOARD_EVENT_AUTOREPEAT, 1);
        }
        event.set_flags(self.flags);
        event.set_integer_value_field(EventField::EVENT_SOURCE_USER_DATA, crate::POSTED_MARK);
        event.post(CGEventTapLocation::HID);
        Ok(())
    }

    /// Presses or releases a key, keeping track of the modifiers held.
    fn key(&mut self, code: CGKeyCode, down: bool) -> Result<()> {
        if let Some(flag) = modifier_flag(code) {
            self.flags.set(flag, down);
        }
        self.post_key(code, down, None, false)?;
        sleep(EVENT_GAP);
        Ok(())
    }

    fn press(&mut self, codes: &[CGKeyCode]) -> Result<()> {
        codes.iter().try_for_each(|code| self.key(*code, true))
    }

    /// Releases in reverse order, and all of them even if one fails.
    fn release(&mut self, codes: &[CGKeyCode]) -> Result<()> {
        // Every key is let go, even after one of them fails.
        let mut released = Ok(());
        for code in codes.iter().rev() {
            released = released.and(self.key(*code, false));
        }
        released
    }

    pub fn type_text(&mut self, text: &str) -> Result<()> {
        for c in text.chars() {
            match c {
                '\r' => {}
                // After these keys an application may reflow, indent or move the
                // focus, and lose a key that arrives meanwhile.
                '\n' | '\t' => {
                    let code = if c == '\n' { KEY_RETURN } else { KEY_TAB };
                    self.key(code, true)?;
                    self.key(code, false)?;
                    sleep(LINE_GAP);
                }
                // Sent as the character itself, whatever the keyboard layout is.
                c => {
                    self.post_key(0, true, Some(c), false)?;
                    sleep(TYPE_GAP);
                    self.post_key(0, false, Some(c), false)?;
                    sleep(TYPE_GAP);
                }
            }
        }
        Ok(())
    }

    /// Presses a combination: every key down in order, then up in reverse.
    pub fn key_combo(&mut self, combo: &str, repeat: u32) -> Result<()> {
        let codes = key_codes(combo)?;
        let (last, mods) = codes.split_last().ok_or_else(|| anyhow!("no key given"))?;
        let pressed = self
            .press(mods)
            .and_then(|()| (0..repeat).try_for_each(|_| self.key(*last, true).and_then(|()| self.key(*last, false))));
        self.release(mods)?;
        pressed
    }

    pub fn hold_combo(&mut self, combo: &str, duration: Duration, guard: &crate::control::Guard<'_>) -> Result<()> {
        let codes = key_codes(combo)?;
        let pressed = self.press(&codes);
        // macOS repeats a held key only for a real keyboard, so repeat it here.
        let end = Instant::now() + duration;
        let mut wait = REPEAT_DELAY;
        let repeated = pressed.and_then(|()| loop {
            let left = end.saturating_duration_since(Instant::now());
            if let Err(err) = guard.sleep(wait.min(left)) {
                break Err(err);
            }
            match codes.last() {
                Some(last) if left > wait && modifier_flag(*last).is_none() => {
                    if let Err(e) = self.post_key(*last, true, None, true) {
                        break Err(e);
                    }
                }
                Some(_) if left > wait => {}
                _ => break Ok(()),
            }
            wait = REPEAT_GAP;
        });
        self.release(&codes)?;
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
                let codes = key_codes(combo)?;
                let result = self.press(&codes).and_then(|()| action(self));
                self.release(&codes)?;
                result
            }
        }
    }
}

fn source() -> Result<CGEventSource> {
    CGEventSource::new(CGEventSourceStateID::HIDSystemState).map_err(|()| anyhow!("macOS gave no event source"))
}

fn allowed_to_post() -> Result<()> {
    if may_post() {
        return Ok(());
    }
    bail!(
        "macOS has not allowed the agent to use the mouse and keyboard. At the Mac: System Settings, \
         Privacy & Security, {}, add and turn on Heyhand Agent, then quit and reopen the agent",
        control_list()
    )
}

fn modifier_flag(code: CGKeyCode) -> Option<CGEventFlags> {
    Some(match code {
        0x38 | 0x3C => CGEventFlags::CGEventFlagShift,
        0x3B | 0x3E => CGEventFlags::CGEventFlagControl,
        0x3A | 0x3D => CGEventFlags::CGEventFlagAlternate,
        0x37 | 0x36 => CGEventFlags::CGEventFlagCommand,
        _ => return None,
    })
}

/// The keys of a combination, in the order to press them.
fn key_codes(combo: &str) -> Result<Vec<CGKeyCode>> {
    let mut out = Vec::new();
    for keysym in keys::parse_combo(combo)? {
        if let Some(code) = named_key(keysym) {
            out.push(code);
            continue;
        }
        let (code, shifted) = keys::char_for_keysym(keysym)
            .and_then(key_for_char)
            .ok_or_else(|| anyhow!("{combo:?} has a key this Mac's keyboard does not have"))?;
        if shifted {
            out.push(KEY_SHIFT);
        }
        out.push(code);
    }
    out.dedup();
    Ok(out)
}

/// The key that carries `c` on a US keyboard, and whether Shift is held for it.
/// Shortcuts are pressed as keys, and macOS reads them by where the key is.
fn key_for_char(c: char) -> Option<(CGKeyCode, bool)> {
    const PLAIN: &str = "asdfhgzxcvbqweryt123465=97-80]ou[ip\nlj'k;\\,/nm.\t `";
    const SHIFTED: &str = "ASDFHGZXCVBQWERYT!@#$^%+(&_*)}OU{IP\nLJ\"K:|<?NM>\t ~";
    // The position in these rows is the key's number, but for one gap after `b`.
    let number = |row: &str| row.chars().position(|k| k == c).map(|i| if i >= 10 { i + 1 } else { i } as CGKeyCode);
    if matches!(c, '\n' | '\t') {
        return None;
    }
    number(PLAIN).map(|code| (code, false)).or_else(|| number(SHIFTED).map(|code| (code, true)))
}

/// The key for a keysym that names a key, not a character.
fn named_key(keysym: u32) -> Option<CGKeyCode> {
    const FUNCTION: [CGKeyCode; 20] = [
        0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F, 0x69, 0x6B, 0x71, 0x6A, 0x40, 0x4F,
        0x50, 0x5A,
    ];
    const KEYPAD: [CGKeyCode; 10] = [0x52, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5B, 0x5C];
    Some(match keysym {
        0xff0d => KEY_RETURN,
        0xff8d => 0x4C,
        0xff1b => 0x35,
        0xff09 => KEY_TAB,
        0xff08 => 0x33,
        0xffff => 0x75,
        0xff63 => 0x72,
        0x20 => 0x31,
        0xff50 => 0x73,
        0xff51 => 0x7B,
        0xff52 => 0x7E,
        0xff53 => 0x7C,
        0xff54 => 0x7D,
        0xff55 => 0x74,
        0xff56 => 0x79,
        0xff57 => 0x77,
        0xffe1 => KEY_SHIFT,
        0xffe2 => 0x3C,
        0xffe3 => 0x3B,
        0xffe4 => 0x3E,
        0xffe5 => 0x39,
        // Command is the Mac's Super, and what `cmd` and `win` mean here.
        0xffe7 | 0xffeb => 0x37,
        0xffe8 | 0xffec => 0x36,
        0xffe9 => 0x3A,
        0xffea | 0xfe03 => 0x3D,
        0xffab => 0x45,
        0xffad => 0x4E,
        0xffaa => 0x43,
        0xffaf => 0x4B,
        0xffae => 0x41,
        0x1008_ff12 => 0x4A,
        0x1008_ff11 => 0x49,
        0x1008_ff13 => 0x48,
        f @ 0xffbe..=0xffd1 => FUNCTION[(f - 0xffbe) as usize],
        n @ 0xffb0..=0xffb9 => KEYPAD[(n - 0xffb0) as usize],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_map_to_us_keys() {
        assert_eq!(key_for_char('a'), Some((0x00, false)));
        assert_eq!(key_for_char('b'), Some((0x0B, false)));
        assert_eq!(key_for_char('q'), Some((0x0C, false)));
        assert_eq!(key_for_char('c'), Some((0x08, false)));
        assert_eq!(key_for_char('V'), Some((0x09, true)));
        assert_eq!(key_for_char('1'), Some((0x12, false)));
        assert_eq!(key_for_char('5'), Some((0x17, false)));
        assert_eq!(key_for_char('6'), Some((0x16, false)));
        assert_eq!(key_for_char('0'), Some((0x1D, false)));
        assert_eq!(key_for_char('l'), Some((0x25, false)));
        assert_eq!(key_for_char('m'), Some((0x2E, false)));
        assert_eq!(key_for_char('.'), Some((0x2F, false)));
        assert_eq!(key_for_char('`'), Some((0x32, false)));
        assert_eq!(key_for_char('?'), Some((0x2C, true)));
        assert_eq!(key_for_char('é'), None);
    }

    #[test]
    fn combinations_become_keys() {
        assert_eq!(key_codes("cmd+c").unwrap(), [0x37, 0x08]);
        assert_eq!(key_codes("cmd+shift+4").unwrap(), [0x37, 0x38, 0x15]);
        assert_eq!(key_codes("Return").unwrap(), [KEY_RETURN]);
        assert_eq!(key_codes("ctrl+Left").unwrap(), [0x3B, 0x7B]);
        assert_eq!(key_codes("F5").unwrap(), [0x60]);
        assert!(key_codes("cmd+é").is_err());
    }
}
