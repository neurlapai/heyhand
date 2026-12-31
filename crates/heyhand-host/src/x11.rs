//! X11 backend: captures with GetImage and injects input with XTEST.

use crate::keys::{self, SHIFT_L};
use anyhow::{anyhow, bail, Context, Result};
use heyhand_core::Button;
use image::RgbImage;
use std::thread::sleep;
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::protocol::xfixes::ConnectionExt as _;
use x11rb::protocol::xproto::{
    ConnectionExt as _, ImageFormat, ImageOrder, Window, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, KEY_PRESS_EVENT,
    KEY_RELEASE_EVENT, MOTION_NOTIFY_EVENT,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

/// Pause between injected events, so applications see them as separate input.
const EVENT_GAP: Duration = Duration::from_millis(2);
const CLICK_GAP: Duration = Duration::from_millis(40);
/// Pause after the keyboard mapping changes, for clients to load the new one.
const REMAP_GAP: Duration = Duration::from_millis(15);
const DRAG_STEPS: i32 = 12;
const DRAG_STEP_GAP: Duration = Duration::from_millis(8);

pub struct X11 {
    conn: RustConnection,
    root: Window,
    min_keycode: u8,
    max_keycode: u8,
    has_xfixes: bool,
}

/// One key of the current mapping: where a keysym sits and whether it needs Shift.
#[derive(Clone, Copy)]
struct KeyPos {
    keycode: u8,
    shift: bool,
}

/// The keys of a combination, resolved on the current mapping.
pub struct Held {
    keycodes: Vec<u8>,
    /// A spare key pointed at a keysym the layout lacks, to give back.
    borrowed: Option<u8>,
    map: Keymap,
}

struct Keymap {
    first: u8,
    per: usize,
    syms: Vec<u32>,
}

impl Keymap {
    fn locate(&self, keysym: u32) -> Option<KeyPos> {
        let rows = || self.syms.chunks(self.per).enumerate();
        let pos = |i: usize, shift| KeyPos { keycode: self.first + i as u8, shift };
        if let Some((i, _)) = rows().find(|(_, row)| row[0] == keysym) {
            return Some(pos(i, false));
        }
        if let Some((i, _)) = rows().find(|(_, row)| row.get(1) == Some(&keysym)) {
            return Some(pos(i, true));
        }
        // A row that lists only a lowercase letter also gives its capital.
        if let Some(lower) =
            char::from_u32(keysym).filter(|c| c.is_ascii_uppercase()).map(|c| c.to_ascii_lowercase() as u32)
        {
            return rows()
                .find(|(_, row)| row[0] == lower && row.get(1).is_none_or(|s| *s == 0))
                .map(|(i, _)| pos(i, true));
        }
        None
    }

    /// A keycode with no keysym, free to borrow for characters off the layout.
    fn spare(&self) -> Option<u8> {
        self.syms
            .chunks(self.per)
            .enumerate()
            .rev()
            .find(|(_, row)| row.iter().all(|s| *s == 0))
            .map(|(i, _)| self.first + i as u8)
    }
}

/// Every keysym of the keyboard layout the X server has now, or `None` if no X server answers.
pub fn layout() -> Option<std::collections::HashSet<u32>> {
    let (conn, _) = x11rb::connect(None).ok()?;
    let setup = conn.setup();
    let count = setup.max_keycode - setup.min_keycode + 1;
    let reply = conn.get_keyboard_mapping(setup.min_keycode, count).ok()?.reply().ok()?;
    let mut keysyms: std::collections::HashSet<u32> = reply.keysyms.into_iter().filter(|keysym| *keysym != 0).collect();
    // A key that lists only a lowercase letter also gives its capital.
    let capitals: Vec<u32> = keysyms
        .iter()
        .filter_map(|keysym| char::from_u32(*keysym).filter(|c| c.is_ascii_lowercase()))
        .map(|c| c.to_ascii_uppercase() as u32)
        .collect();
    keysyms.extend(capitals);
    Some(keysyms)
}

impl X11 {
    pub const NAME: &'static str = "x11";

    pub fn open(display: Option<&str>) -> Result<Self> {
        let (conn, screen) = x11rb::connect(display).context("cannot open the X display; is DISPLAY set?")?;
        let setup = conn.setup();
        let root = setup.roots.get(screen).ok_or_else(|| anyhow!("no X screen"))?.root;
        let (min_keycode, max_keycode) = (setup.min_keycode, setup.max_keycode);

        conn.xtest_get_version(2, 2)
            .ok()
            .and_then(|c| c.reply().ok())
            .ok_or_else(|| anyhow!("the X server has no XTEST extension, so input cannot be injected"))?;
        // XFIXES is only used to draw the pointer into screenshots.
        let has_xfixes = conn.xfixes_query_version(4, 0).ok().and_then(|c| c.reply().ok()).is_some();

        Ok(Self { conn, root, min_keycode, max_keycode, has_xfixes })
    }

    pub fn size(&self) -> Result<(u32, u32)> {
        let g = self.conn.get_geometry(self.root)?.reply()?;
        Ok((g.width.into(), g.height.into()))
    }

    pub fn pointer(&self) -> Result<(i32, i32)> {
        let p = self.conn.query_pointer(self.root)?.reply()?;
        Ok((p.root_x.into(), p.root_y.into()))
    }

    /// Captures the rectangle at (`x`, `y`) of size `w` x `h`, which must lie on the display.
    pub fn capture(&self, x: i32, y: i32, w: u32, h: u32, cursor: bool) -> Result<RgbImage> {
        let reply = self
            .conn
            .get_image(ImageFormat::Z_PIXMAP, self.root, x as i16, y as i16, w as u16, h as u16, !0)?
            .reply()
            .context("the X server refused the screen capture")?;
        let setup = self.conn.setup();
        let bpp = setup.pixmap_formats.iter().find(|f| f.depth == reply.depth).map(|f| f.bits_per_pixel).unwrap_or(0);
        if bpp != 32 || reply.data.len() < (w * h * 4) as usize {
            bail!("unsupported display format: depth {}, {bpp} bits per pixel", reply.depth);
        }
        let (r, g, b) = match setup.image_byte_order {
            ImageOrder::MSB_FIRST => (1, 2, 3),
            _ => (2, 1, 0),
        };
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for px in reply.data.as_chunks::<4>().0.iter().take((w * h) as usize) {
            rgb.extend_from_slice(&[px[r], px[g], px[b]]);
        }
        let mut image = RgbImage::from_raw(w, h, rgb).ok_or_else(|| anyhow!("bad capture size"))?;
        if cursor && self.has_xfixes {
            // A pointer that cannot be read is left out; the capture is still good.
            let _ = self.draw_cursor(&mut image, x, y);
        }
        Ok(image)
    }

    fn draw_cursor(&self, image: &mut RgbImage, origin_x: i32, origin_y: i32) -> Result<()> {
        let c = self.conn.xfixes_get_cursor_image()?.reply()?;
        let left = i32::from(c.x) - i32::from(c.xhot) - origin_x;
        let top = i32::from(c.y) - i32::from(c.yhot) - origin_y;
        for (i, argb) in c.cursor_image.iter().enumerate() {
            let px = left + (i % c.width as usize) as i32;
            let py = top + (i / c.width as usize) as i32;
            if px < 0 || py < 0 || px >= image.width() as i32 || py >= image.height() as i32 {
                continue;
            }
            // Cursor pixels are ARGB with the colour already multiplied by alpha.
            let [b, g, r, a] = argb.to_le_bytes();
            let dst = image.get_pixel_mut(px as u32, py as u32);
            for (d, s) in dst.0.iter_mut().zip([r, g, b]) {
                *d = (u32::from(s) + u32::from(*d) * (255 - u32::from(a)) / 255).min(255) as u8;
            }
        }
        Ok(())
    }

    pub fn move_to(&self, x: i32, y: i32) -> Result<()> {
        self.fake(MOTION_NOTIFY_EVENT, 0, x as i16, y as i16)
    }

    pub fn button(&mut self, button: Button, down: bool) -> Result<()> {
        let detail = match button {
            Button::Left => 1,
            Button::Middle => 2,
            Button::Right => 3,
        };
        self.raw_button(detail, down)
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
        for (amount, back, forward) in [(dy, 4, 5), (dx, 6, 7)] {
            let detail = if amount < 0 { back } else { forward };
            for _ in 0..amount.unsigned_abs() {
                self.raw_button(detail, true)?;
                self.raw_button(detail, false)?;
                sleep(EVENT_GAP);
            }
        }
        Ok(())
    }

    pub fn type_text(&mut self, text: &str) -> Result<()> {
        let mut map = self.keymap()?;
        let shift = map.locate(SHIFT_L);
        let mut borrowed = None;
        let result = text.chars().try_for_each(|c| {
            let keysym = keys::keysym_for_char(c);
            let pos = match map.locate(keysym) {
                Some(pos) => pos,
                None => {
                    let spare = borrowed
                        .or_else(|| map.spare())
                        .ok_or_else(|| anyhow!("the keyboard layout has no free key to type {c:?}"))?;
                    self.remap(&mut map, spare, keysym)?;
                    borrowed = Some(spare);
                    KeyPos { keycode: spare, shift: false }
                }
            };
            match (pos.shift, shift) {
                (true, Some(shift)) => {
                    self.raw_key(shift.keycode, true)?;
                    self.tap(pos.keycode)?;
                    self.raw_key(shift.keycode, false)
                }
                _ => self.tap(pos.keycode),
            }
        });
        if let Some(spare) = borrowed {
            sleep(REMAP_GAP);
            self.remap(&mut map, spare, 0)?;
        }
        result
    }

    /// Presses a combination: every key down in order, then up in reverse.
    pub fn key_combo(&mut self, combo: &str, repeat: u32) -> Result<()> {
        self.with_combo(combo, |x, keycodes| {
            let (last, mods) = keycodes.split_last().ok_or_else(|| anyhow!("no key given"))?;
            for kc in mods {
                x.raw_key(*kc, true)?;
            }
            let pressed = (0..repeat).try_for_each(|_| x.tap(*last));
            for kc in mods.iter().rev() {
                x.raw_key(*kc, false)?;
            }
            pressed
        })
    }

    pub fn hold_combo(&mut self, combo: &str, duration: Duration) -> Result<()> {
        self.with_combo(combo, |x, keycodes| {
            for kc in keycodes {
                x.raw_key(*kc, true)?;
            }
            sleep(duration);
            keycodes.iter().rev().try_for_each(|kc| x.raw_key(*kc, false))
        })
    }

    /// Presses the keys of `modifiers`, to be let go with [`Self::release_modifiers`].
    pub fn hold_modifiers(&mut self, modifiers: &str) -> Result<Held> {
        let held = self.resolve(modifiers)?;
        if let Err(error) = held.keycodes.iter().try_for_each(|kc| self.raw_key(*kc, true)) {
            let _ = self.release_modifiers(held);
            return Err(error);
        }
        Ok(held)
    }

    pub fn release_modifiers(&mut self, held: Held) -> Result<()> {
        let released = held.keycodes.iter().rev().try_for_each(|kc| self.raw_key(*kc, false));
        self.restore(held)?;
        released
    }

    /// Runs `action` with the keycodes of a combination.
    fn with_combo(&mut self, combo: &str, action: impl FnOnce(&mut Self, &[u8]) -> Result<()>) -> Result<()> {
        let held = self.resolve(combo)?;
        let result = action(self, &held.keycodes);
        self.restore(held)?;
        result
    }

    /// Resolves a combination to keycodes, borrowing a spare key for a keysym
    /// the layout lacks. [`Self::restore`] gives the spare key back.
    fn resolve(&mut self, combo: &str) -> Result<Held> {
        let keysyms = keys::parse_combo(combo)?;
        let mut map = self.keymap()?;
        let mut borrowed = None;
        let mut keycodes = Vec::with_capacity(keysyms.len() + 1);
        for keysym in keysyms {
            match map.locate(keysym) {
                Some(pos) => {
                    if pos.shift {
                        if let Some(shift) = map.locate(SHIFT_L) {
                            keycodes.push(shift.keycode);
                        }
                    }
                    keycodes.push(pos.keycode);
                }
                None if borrowed.is_none() => {
                    let spare = map.spare().ok_or_else(|| anyhow!("the keyboard layout has no key for {combo:?}"))?;
                    self.remap(&mut map, spare, keysym)?;
                    borrowed = Some(spare);
                    keycodes.push(spare);
                }
                None => {
                    if let Some(spare) = borrowed {
                        let _ = self.remap(&mut map, spare, 0);
                    }
                    bail!("{combo:?} has more than one key that is not on the keyboard layout")
                }
            }
        }
        keycodes.dedup();
        Ok(Held { keycodes, borrowed, map })
    }

    fn restore(&mut self, mut held: Held) -> Result<()> {
        if let Some(spare) = held.borrowed {
            sleep(REMAP_GAP);
            self.remap(&mut held.map, spare, 0)?;
        }
        Ok(())
    }

    fn keymap(&self) -> Result<Keymap> {
        let count = self.max_keycode - self.min_keycode + 1;
        let reply = self.conn.get_keyboard_mapping(self.min_keycode, count)?.reply()?;
        Ok(Keymap { first: self.min_keycode, per: usize::from(reply.keysyms_per_keycode).max(1), syms: reply.keysyms })
    }

    /// Points `keycode` at `keysym` (0 clears it), on the server and in `map`.
    fn remap(&self, map: &mut Keymap, keycode: u8, keysym: u32) -> Result<()> {
        let mut row = vec![0u32; map.per];
        row[0] = keysym;
        self.conn.change_keyboard_mapping(1, keycode, map.per as u8, &row)?.check()?;
        let start = usize::from(keycode - map.first) * map.per;
        map.syms[start..start + map.per].copy_from_slice(&row);
        if keysym != 0 {
            sleep(REMAP_GAP);
        }
        Ok(())
    }

    fn tap(&self, keycode: u8) -> Result<()> {
        self.raw_key(keycode, true)?;
        sleep(EVENT_GAP);
        self.raw_key(keycode, false)?;
        sleep(EVENT_GAP);
        Ok(())
    }

    fn raw_key(&self, keycode: u8, down: bool) -> Result<()> {
        self.fake(if down { KEY_PRESS_EVENT } else { KEY_RELEASE_EVENT }, keycode, 0, 0)
    }

    fn raw_button(&self, detail: u8, down: bool) -> Result<()> {
        self.fake(if down { BUTTON_PRESS_EVENT } else { BUTTON_RELEASE_EVENT }, detail, 0, 0)
    }

    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) -> Result<()> {
        // `check` waits for the server, so events take effect in the order sent.
        self.conn
            .xtest_fake_input(kind, detail, x11rb::CURRENT_TIME, self.root, x, y, 0)?
            .check()
            .context("the X server refused the input event")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> Keymap {
        // keycode 8: a/A, 9: only b, 10: 1/!, 11: empty
        Keymap { first: 8, per: 2, syms: vec![0x61, 0x41, 0x62, 0, 0x31, 0x21, 0, 0] }
    }

    #[test]
    fn locates_plain_and_shifted() {
        let m = map();
        let at = |s| m.locate(s).map(|p| (p.keycode, p.shift));
        assert_eq!(at(0x61), Some((8, false)));
        assert_eq!(at(0x41), Some((8, true)));
        assert_eq!(at(0x21), Some((10, true)));
        assert_eq!(at(0x42), Some((9, true)), "capital of a row that lists only the lowercase");
        assert_eq!(at(0x7a), None);
    }

    #[test]
    fn finds_a_spare_key() {
        assert_eq!(map().spare(), Some(11));
    }
}
