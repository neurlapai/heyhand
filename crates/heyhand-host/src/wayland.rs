//! A Wayland session, through the desktop's portal.
//!
//! Wayland lets no program read the screen or send input on its own. The
//! desktop offers both through its portal: the person at the computer is asked
//! once to share a screen and allow control, and the answer is kept, so later
//! starts ask nothing. The screen then arrives as a PipeWire stream, and the
//! mouse and keyboard go through the same portal session.
//!
//! GNOME and KDE have such a portal. A desktop without one (Sway, Hyprland)
//! gets an error that says so.

use crate::arrow::draw_arrow;
use crate::keys;
use crate::layout::{self, Found, Layouts};
use anyhow::{anyhow, bail, Context, Result};
use ashpd::desktop::remote_desktop::{Axis, DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions};
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, Session};
use async_io::block_on;
use heyhand_core::Button;
use image::RgbImage;
use pipewire as pw;
use pw::spa;
use std::cell::Cell;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// Pause between injected events, so applications see them as separate input.
const EVENT_GAP: Duration = Duration::from_millis(2);
const CLICK_GAP: Duration = Duration::from_millis(40);
const KEY_GAP: Duration = Duration::from_millis(4);
/// How long programs get to notice the keyboard the desktop makes for the first key.
const KEYBOARD_START: Duration = Duration::from_millis(250);
/// How long what was read of the keyboard is believed.
const LAYOUT_FRESH: Duration = Duration::from_secs(1);
const SHIFT_R: u32 = 0xffe2;
const DRAG_STEPS: i32 = 12;
const DRAG_STEP_GAP: Duration = Duration::from_millis(8);
/// How long the first picture may take once sharing is allowed.
const FIRST_FRAME: Duration = Duration::from_secs(10);
/// The desktop sends a picture when the screen changes. A capture this soon
/// after an action waits, so that it shows what the action did.
const SETTLE: Duration = Duration::from_millis(120);
/// Where the answer to the desktop's question is kept, in the state folder.
const TOKEN_FILE: &str = "wayland-share";

const STOPPED: &str =
    "sharing of the screen was stopped at the remote computer, where the agent's window can share it again";

/// Mouse buttons as the kernel numbers them.
const BTN_LEFT: i32 = 0x110;
const BTN_RIGHT: i32 = 0x111;
const BTN_MIDDLE: i32 = 0x112;

/// Room for the pointer's picture in each buffer. Only its position is used,
/// but the desktop writes the picture too and must have the room.
const CURSOR_ROOM: i32 = (std::mem::size_of::<spa::sys::spa_meta_cursor>()
    + std::mem::size_of::<spa::sys::spa_meta_bitmap>()
    + 384 * 384 * 4) as i32;

/// The latest picture of the screen, as the stream delivered it.
#[derive(Default)]
struct Shot {
    width: u32,
    height: u32,
    stride: usize,
    /// Where red, green and blue sit in each four-byte pixel.
    order: [usize; 3],
    pixels: Vec<u8>,
    pointer: Option<(i32, i32)>,
    /// Why no more pictures will come.
    ended: Option<String>,
    /// The agent itself let go of the screen.
    dropped: bool,
}

#[derive(Default)]
struct Screen {
    shot: Mutex<Shot>,
    news: Condvar,
    /// Kept apart from the picture, which is held for as long as one is copied.
    sight: Mutex<Sight>,
    /// No more pictures will come.
    over: AtomicBool,
}

impl Screen {
    fn lock(&self) -> MutexGuard<'_, Shot> {
        self.shot.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn sight(&self) -> MutexGuard<'_, Sight> {
        self.sight.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn end(&self, why: String) {
        self.lock().ended.get_or_insert(why);
        self.over.store(true, Ordering::Relaxed);
        self.news.notify_all();
    }
}

/// What is known of the shared screen, for whoever draws on it: the agent
/// marks a controlled screen there, and has to know which screen that is and
/// where the pointer is on it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sight {
    /// How wide and high the picture of the screen is, in its pixels.
    pub size: (u32, u32),
    /// Where the desktop says the screen is among its screens, and how large
    /// there. On a scaled display these are not pixels of the picture.
    pub place: Option<(i32, i32)>,
    pub layout: Option<(i32, i32)>,
    /// Where the desktop says the pointer is, in pixels of the picture. Not every desktop says.
    pub pointer: Option<(i32, i32)>,
    /// Where the controller last sent the pointer, and when.
    pub aimed: Option<((i32, i32), Instant)>,
    /// When the controller last pressed a mouse button.
    pub pressed: Option<Instant>,
    /// When the latest picture came.
    pub pictured: Option<Instant>,
}

/// The screen that is shared now. This program shares one at a time.
static SHARED: Mutex<Weak<Screen>> = Mutex::new(Weak::new());

/// What is known of the screen that is shared now, if one is.
pub fn sight() -> Option<Sight> {
    let screen = SHARED.lock().unwrap_or_else(|e| e.into_inner()).upgrade()?;
    let sight = *screen.sight();
    (!screen.over.load(Ordering::Relaxed) && sight.size.0 > 0).then_some(sight)
}

/// One key to press: by what it types, or by where it sits on the keyboard.
#[derive(Clone, Copy)]
pub enum Press {
    Keysym(u32),
    /// The key as the kernel numbers it.
    Keycode(i32),
}

/// Says which characters cannot be pressed, and what would make them pressable.
fn refuse(layouts: &Layouts, elsewhere: Vec<char>, nowhere: Vec<char>, nothing: &str) -> Result<()> {
    let list = |mut chars: Vec<char>| {
        chars.dedup();
        chars.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>().join(", ")
    };
    if !nowhere.is_empty() {
        bail!(
            "the keyboard of the remote computer has no key for {} in any of its layouts, and in a Wayland \
             session only its keys can be pressed. {nothing}",
            list(nowhere)
        );
    }
    if !elsewhere.is_empty() {
        let active = layouts.active_name().map(|name| format!(" ({name})")).unwrap_or_default();
        bail!(
            "the keyboard layout that is active on the remote computer{active} has no key for {}; another of \
             its layouts has. Switch the layout there (on GNOME the key combination super+space does it) and \
             try again. {nothing}",
            list(elsewhere)
        );
    }
    Ok(())
}

pub struct Wayland {
    portal: RemoteDesktop,
    session: Arc<Session<RemoteDesktop>>,
    /// The stream that carries the screen, which pointer positions refer to.
    node: u32,
    screen: Arc<Screen>,
    stop: pw::channel::Sender<()>,
    /// The size the desktop says the shared screen has. On a scaled display it
    /// is smaller than the picture, and absolute positions beyond it are refused.
    layout: Option<(i32, i32)>,
    /// Where the pointer was last put, for a desktop that does not report it.
    put: (i32, i32),
    acted: Cell<Instant>,
    /// Whether the pointer was put anywhere yet.
    moved: bool,
    /// Whether a key was sent yet.
    keyboard: bool,
    /// The keyboard as last read, and when.
    layouts: Option<(Instant, Option<Layouts>)>,
}

impl Wayland {
    pub const NAME: &'static str = "wayland";

    /// Asks the desktop for the screen and for control. The first time, this
    /// waits for the person at the computer to allow it.
    pub fn open(state_dir: &Path) -> Result<Self> {
        let token_file = state_dir.join(TOKEN_FILE);
        let granted = block_on(ask(token_file))?;
        let screen = Arc::new(Screen::default());
        let (stop, stopped) = pw::channel::channel::<()>();
        let (for_stream, node) = (screen.clone(), granted.node);
        let fd = granted.fd;
        std::thread::Builder::new().name("screen".into()).spawn(move || {
            if let Err(error) = watch(fd, node, &for_stream, stopped) {
                for_stream.end(format!("the screen stream failed: {error}"));
            } else {
                for_stream.end(STOPPED.into());
            }
        })?;
        {
            let shot = screen.lock();
            let (shot, _) = screen
                .news
                .wait_timeout_while(shot, FIRST_FRAME, |shot| shot.pixels.is_empty() && shot.ended.is_none())
                .unwrap_or_else(|e| e.into_inner());
            if let Some(why) = &shot.ended {
                bail!("{why}");
            }
            if shot.pixels.is_empty() {
                bail!("the desktop allowed sharing but sent no picture of the screen");
            }
        }
        // The desktop shows that the screen is shared, with a way to stop it.
        let session = Arc::new(granted.session);
        {
            let mut sight = screen.sight();
            (sight.place, sight.layout) = (granted.place, granted.layout);
        }
        *SHARED.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(&screen);
        let (closing, told) = (session.clone(), screen.clone());
        std::thread::Builder::new().name("share".into()).spawn(move || {
            block_on(async {
                use futures_lite::StreamExt;
                let Ok(mut closed) = closing.receive_closed().await else { return };
                loop {
                    let stopped = async { closed.next().await.is_some() };
                    let tick = async {
                        async_io::Timer::after(Duration::from_secs(1)).await;
                        false
                    };
                    if futures_lite::future::or(stopped, tick).await {
                        return told.end(STOPPED.into());
                    }
                    if told.lock().dropped {
                        return;
                    }
                }
            });
        })?;
        Ok(Self {
            portal: granted.portal,
            session,
            node,
            screen,
            stop,
            layout: granted.layout,
            put: (0, 0),
            acted: Cell::new(Instant::now()),
            moved: false,
            keyboard: false,
            layouts: None,
        })
    }

    /// Waits out the moment after an action in which the stream still shows the screen from before it.
    fn settle(&self) {
        if let Some(wait) = SETTLE.checked_sub(self.acted.get().elapsed()) {
            sleep(wait);
        }
    }

    fn shot(&self) -> Result<MutexGuard<'_, Shot>> {
        let shot = self.screen.lock();
        match &shot.ended {
            Some(why) => bail!("{why}"),
            None => Ok(shot),
        }
    }

    pub fn logical_width(&self) -> Option<u32> {
        self.layout.and_then(|(w, _)| u32::try_from(w).ok()).filter(|w| *w > 0)
    }
    pub fn size(&self) -> Result<(u32, u32)> {
        let shot = self.shot()?;
        Ok((shot.width, shot.height))
    }

    pub fn pointer(&self) -> Result<(i32, i32)> {
        self.settle();
        Ok(self.shot()?.pointer.unwrap_or(self.put))
    }

    /// Captures the rectangle at (`x`, `y`) of size `w` x `h`, which must lie on the display.
    pub fn capture(&self, x: i32, y: i32, w: u32, h: u32, cursor: bool) -> Result<RgbImage> {
        self.settle();
        let shot = self.shot()?;
        if x < 0 || y < 0 || x as u32 + w > shot.width || y as u32 + h > shot.height {
            bail!("the screen changed size to {}x{}", shot.width, shot.height);
        }
        let [r, g, b] = shot.order;
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for row in y as usize..(y as usize + h as usize) {
            let start = row * shot.stride + x as usize * 4;
            let line = shot.pixels.get(start..start + w as usize * 4).ok_or_else(|| anyhow!("short picture"))?;
            for px in line.as_chunks::<4>().0 {
                rgb.extend_from_slice(&[px[r], px[g], px[b]]);
            }
        }
        // On a dense display an arrow of one pixel a dot would be hard to see.
        let (pointer, dot) = (shot.pointer, (shot.height / 1200).max(1) as i32);
        drop(shot);
        let mut image = RgbImage::from_raw(w, h, rgb).ok_or_else(|| anyhow!("bad capture size"))?;
        if let (true, Some((px, py))) = (cursor, pointer) {
            draw_arrow(&mut image, px - x, py - y, dot);
        }
        Ok(image)
    }

    /// Puts the pointer on a pixel of the screen's picture.
    ///
    /// GNOME takes an absolute position in pixels of the picture, as wanted.
    /// On a scaled display the portal in front of it refuses any position
    /// beyond the screen's smaller layout size, which leaves the right and
    /// lower parts out of reach. The pointer gets there by a relative move
    /// from where it is, which is counted in layout units.
    pub fn move_to(&mut self, x: i32, y: i32) -> Result<()> {
        let (width, height) = self.size()?;
        // Said before the pointer goes there: what is drawn on the screen
        // lets the controller's click through where it aims.
        self.screen.sight().aimed = Some(((x, y), Instant::now()));
        let (reach_x, reach_y) = match self.layout {
            Some((w, h)) if w > 0 && h > 0 && (w as u32) < width => (w, h),
            _ => (width as i32, height as i32),
        };
        if x < reach_x && y < reach_y {
            self.send(self.portal.notify_pointer_motion_absolute(
                &self.session,
                self.node,
                f64::from(x),
                f64::from(y),
                Default::default(),
            ))?;
        } else {
            let scale = f64::from(width) / f64::from(reach_x);
            let mut from = self.put;
            if self.acted.get().elapsed() >= SETTLE || !self.moved {
                // Someone at the computer may have moved the mouse since.
                match self.shot()?.pointer {
                    Some(seen) => from = seen,
                    None if !self.moved => {
                        // Nothing says where the pointer is: start from a place that can be named.
                        from = (x.min(reach_x - 1), y.min(reach_y - 1));
                        self.send(self.portal.notify_pointer_motion_absolute(
                            &self.session,
                            self.node,
                            f64::from(from.0),
                            f64::from(from.1),
                            Default::default(),
                        ))?;
                    }
                    None => {}
                }
            }
            let (dx, dy) = (f64::from(x - from.0) / scale, f64::from(y - from.1) / scale);
            self.send(self.portal.notify_pointer_motion(&self.session, dx, dy, Default::default()))?;
        }
        (self.put, self.moved) = ((x, y), true);
        Ok(())
    }

    pub fn button(&mut self, button: Button, down: bool) -> Result<()> {
        let code = match button {
            Button::Left => BTN_LEFT,
            Button::Middle => BTN_MIDDLE,
            Button::Right => BTN_RIGHT,
        };
        if down {
            // Said first, so that nothing on the screen takes it for a press of the person there.
            self.screen.sight().pressed = Some(Instant::now());
        }
        self.send(self.portal.notify_pointer_button(&self.session, code, state(down), Default::default()))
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
    pub fn scroll(&mut self, dx: i32, dy: i32) -> Result<()> {
        for (amount, sideways) in [(dy, false), (dx, true)] {
            for _ in 0..amount.unsigned_abs() {
                let axis = if sideways { Axis::Horizontal } else { Axis::Vertical };
                self.send(self.portal.notify_pointer_axis_discrete(
                    &self.session,
                    axis,
                    amount.signum(),
                    Default::default(),
                ))?;
                sleep(EVENT_GAP);
            }
        }
        Ok(())
    }

    /// Types text a character at a time. The desktop finds the key for each
    /// character on the keyboard layout that is active, and presses Shift
    /// where needed.
    pub fn type_text(&mut self, text: &str) -> Result<()> {
        self.for_text(text)?.into_iter().try_for_each(|keysym| self.tap(Press::Keysym(keysym)))
    }

    /// Fails if `text` cannot be typed, with nothing typed yet.
    pub fn check_text(&mut self, text: &str) -> Result<()> {
        self.for_text(text).map(drop)
    }

    /// Presses a combination: every key down in order, then up in reverse.
    pub fn key_combo(&mut self, combo: &str, repeat: u32) -> Result<()> {
        let presses = self.for_combo(combo)?;
        let (last, mods) = presses.split_last().ok_or_else(|| anyhow!("no key given"))?;
        self.press(mods)?;
        let pressed = (0..repeat).try_for_each(|_| self.tap(*last));
        self.release(mods);
        pressed
    }

    pub fn hold_combo(&mut self, combo: &str, duration: Duration, guard: &crate::control::Guard<'_>) -> Result<()> {
        let presses = self.for_combo(combo)?;
        self.press(&presses)?;
        let result = guard.sleep(duration);
        self.release(&presses);
        result
    }

    /// Presses the keys of `modifiers`, to be let go with [`Self::release_modifiers`].
    pub fn hold_modifiers(&mut self, modifiers: &str) -> Result<Vec<Press>> {
        let presses = self.for_combo(modifiers)?;
        self.press(&presses)?;
        Ok(presses)
    }

    pub fn release_modifiers(&mut self, held: Vec<Press>) {
        self.release(&held);
    }

    /// The keyboard as it is now. It is read again after a moment, and after
    /// any combination, which may be the one that switches the layout.
    fn layouts(&mut self) -> Option<&Layouts> {
        if self.layouts.as_ref().is_none_or(|(read, _)| read.elapsed() > LAYOUT_FRESH) {
            self.layouts = Some((Instant::now(), Layouts::read()));
        }
        self.layouts.as_ref().and_then(|(_, layouts)| layouts.as_ref())
    }

    /// The keysyms that type `text`, as the keyboard names them. Fails if the
    /// active layout lacks one of its characters: the desktop would drop
    /// those without a word and the text would arrive with holes in it.
    fn for_text(&mut self, text: &str) -> Result<Vec<u32>> {
        let Some(layouts) = self.layouts() else {
            // Nothing tells what the keyboard has: the keys are sent unchecked.
            return Ok(text.chars().map(|c| layout::canonical(keys::keysym_for_char(c))).collect());
        };
        let (mut keysyms, mut elsewhere, mut nowhere) = (Vec::new(), Vec::new(), Vec::new());
        for c in text.chars() {
            match layouts.find(keys::keysym_for_char(c)) {
                Found::Here(key) => keysyms.push(key.keysym),
                Found::Elsewhere(_) => elsewhere.push(c),
                Found::Nowhere => nowhere.push(c),
            }
        }
        refuse(layouts, elsewhere, nowhere, "Nothing was typed")?;
        Ok(keysyms)
    }

    /// How to press each key of a combination.
    ///
    /// A character pressed along with other keys is pressed by the place of
    /// its key, as a person's finger would: a shortcut such as Ctrl+C then
    /// works whichever layout is active, since programs match shortcuts by
    /// that place. A character on its own is typed, like text.
    fn for_combo(&mut self, combo: &str) -> Result<Vec<Press>> {
        let keysyms = keys::parse_combo(combo)?;
        // The combination may switch the layout: read the keyboard again afterwards.
        let layouts = self.layouts.take().and_then(|(_, layouts)| layouts).or_else(Layouts::read);
        let Some(layouts) = layouts else {
            return Ok(keysyms.into_iter().map(|keysym| Press::Keysym(layout::canonical(keysym))).collect());
        };
        let alone = keysyms.len() == 1;
        let mut shift = keysyms.iter().any(|keysym| matches!(*keysym, keys::SHIFT_L | SHIFT_R));
        let (mut presses, mut elsewhere, mut nowhere) = (Vec::new(), Vec::new(), Vec::new());
        for keysym in keysyms {
            let Some(c) = keys::char_for_keysym(keysym) else {
                presses.push(Press::Keysym(keysym));
                continue;
            };
            match layouts.find(keysym) {
                Found::Nowhere => nowhere.push(c),
                Found::Elsewhere(_) if alone => elsewhere.push(c),
                Found::Here(key) if alone => presses.push(Press::Keysym(key.keysym)),
                Found::Here(key) | Found::Elsewhere(key) => match key.position {
                    Some((keycode, shifted)) => {
                        if shifted && !shift {
                            shift = true;
                            presses.push(Press::Keysym(keys::SHIFT_L));
                        }
                        presses.push(Press::Keycode(keycode));
                    }
                    None => presses.push(Press::Keysym(key.keysym)),
                },
            }
        }
        refuse(&layouts, elsewhere, nowhere, "Nothing was pressed")?;
        Ok(presses)
    }

    fn tap(&mut self, press: Press) -> Result<()> {
        self.key(press, true)?;
        self.key(press, false)?;
        sleep(KEY_GAP);
        Ok(())
    }

    /// Presses keys in order. If one fails, those already down are let go.
    fn press(&mut self, presses: &[Press]) -> Result<()> {
        for (i, press) in presses.iter().enumerate() {
            if let Err(error) = self.key(*press, true) {
                self.release(&presses[..i]);
                return Err(error);
            }
            sleep(KEY_GAP);
        }
        Ok(())
    }

    fn release(&mut self, presses: &[Press]) {
        for press in presses.iter().rev() {
            let _ = self.key(*press, false);
        }
    }

    fn key(&mut self, press: Press, down: bool) -> Result<()> {
        if !self.keyboard {
            // The desktop makes its keyboard on the first key, and programs
            // miss what is typed before they have heard of it.
            self.keyboard = true;
            self.key(Press::Keysym(keys::SHIFT_L), true)?;
            self.key(Press::Keysym(keys::SHIFT_L), false)?;
            sleep(KEYBOARD_START);
        }
        match press {
            Press::Keysym(keysym) => self.send(self.portal.notify_keyboard_keysym(
                &self.session,
                keysym as i32,
                state(down),
                Default::default(),
            )),
            Press::Keycode(keycode) => {
                self.send(self.portal.notify_keyboard_keycode(&self.session, keycode, state(down), Default::default()))
            }
        }
    }

    /// Tells why the screen is no longer shared, once it is not.
    pub fn watch(&self) -> impl Fn() -> Option<String> + Send + Sync + 'static {
        let screen = self.screen.clone();
        move || screen.lock().ended.clone()
    }

    fn send(&self, call: impl std::future::Future<Output = ashpd::Result<()>>) -> Result<()> {
        drop(self.shot()?);
        if let Err(error) = block_on(call) {
            // The share may have ended a moment ago: say that, not what the refusal looked like.
            sleep(Duration::from_millis(300));
            drop(self.shot()?);
            return Err(error).context("the desktop did not take the input");
        }
        self.acted.set(Instant::now());
        Ok(())
    }
}

impl Drop for Wayland {
    fn drop(&mut self) {
        self.screen.lock().dropped = true;
        self.screen.over.store(true, Ordering::Relaxed);
        let _ = self.stop.send(());
        let _ = block_on(self.session.close());
    }
}

fn state(down: bool) -> KeyState {
    if down {
        KeyState::Pressed
    } else {
        KeyState::Released
    }
}

/// What the desktop gave after the person allowed it.
struct Granted {
    portal: RemoteDesktop,
    session: Session<RemoteDesktop>,
    fd: OwnedFd,
    node: u32,
    place: Option<(i32, i32)>,
    layout: Option<(i32, i32)>,
}

async fn ask(token_file: PathBuf) -> Result<Granted> {
    let no_portal = "this desktop has no way for a program to control it: it needs the RemoteDesktop portal, \
                     which GNOME and KDE have";
    let portal = RemoteDesktop::new().await.context(no_portal)?;
    let cast = Screencast::new().await.context(no_portal)?;
    let session = portal.create_session(Default::default()).await.context(no_portal)?;
    let granted = allow(&portal, &cast, &session, &token_file).await;
    if granted.is_err() {
        // Takes the desktop's question off the screen.
        let _ = session.close().await;
    }
    let (fd, node, place, layout) = granted?;
    Ok(Granted { portal, session, fd, node, place, layout })
}

/// How the pointer is asked for, of what the desktop offers. Apart from the
/// picture is best: it says where the pointer is and leaves it out of
/// screenshots. Drawn into the picture is next; its place is then only known
/// from where it was last put.
fn cursor_mode(offered: CursorMode) -> CursorMode {
    [CursorMode::METADATA, CursorMode::EMBEDDED, CursorMode::HIDDEN]
        .into_iter()
        .find(|mode| offered.contains(*mode))
        // Nothing is said to be offered: ask for the best, and let the desktop answer.
        .unwrap_or(CursorMode::METADATA)
}

/// Has the desktop ask for the screen and the input devices, and waits for the answer.
async fn allow(
    portal: &RemoteDesktop,
    cast: &Screencast,
    session: &Session<RemoteDesktop>,
    token_file: &Path,
) -> Result<(OwnedFd, u32, Option<(i32, i32)>, Option<(i32, i32)>)> {
    let token = std::fs::read_to_string(token_file).ok().map(|token| token.trim().to_owned()).filter(|t| !t.is_empty());
    portal
        .select_devices(
            session,
            SelectDevicesOptions::default()
                .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER)
                .set_persist_mode(PersistMode::ExplicitlyRevoked)
                .set_restore_token(token.as_deref()),
        )
        .await
        .and_then(|request| request.response())
        .context("the desktop refused control of the mouse and keyboard")?;
    // A desktop whose sharing service has lost its footing offers nothing at
    // all, and refuses every request in words that explain nothing.
    let sources = cast.available_source_types().await.unwrap_or(SourceType::MONITOR);
    if !sources.contains(SourceType::MONITOR) {
        bail!(
            "this desktop's screen sharing service offers no screen to share. Restarting it usually helps: \
             log out and in again, or run `systemctl --user restart xdg-desktop-portal`"
        );
    }
    let offered = cast.available_cursor_modes().await.unwrap_or(CursorMode::METADATA);
    cast.select_sources(
        session,
        SelectSourcesOptions::default()
            .set_cursor_mode(cursor_mode(offered))
            .set_sources(SourceType::MONITOR)
            .set_multiple(false),
    )
    .await
    .and_then(|request| request.response())
    .context("the desktop refused to share a screen")?;

    // The question stays up until someone answers it, however long that
    // takes. Giving up on it would close the session under a question still
    // on the screen, and answering that one afterwards has crashed GNOME's
    // sharing service (xdg-desktop-portal-gnome 50).
    let start = async {
        let request = portal.start(session, None, Default::default()).await;
        request.and_then(|request| request.response()).map_err(|error| match error {
            ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled) => {
                anyhow!("sharing the screen was not allowed at this computer")
            }
            error => anyhow!("the desktop did not start sharing: {error}"),
        })
    };
    let answer = start.await?;
    if !answer.devices().contains(DeviceType::KEYBOARD | DeviceType::POINTER) {
        bail!("the screen was shared without control of the mouse and keyboard. Try again and turn on remote interaction in the desktop's question");
    }
    // Each start gives a new token, and the old one stops working.
    match answer.restore_token() {
        Some(token) => crate::write_private(token_file, token.as_bytes())?,
        None => drop(std::fs::remove_file(token_file)),
    }
    let stream = answer.streams().first().ok_or_else(|| anyhow!("no screen was chosen to share"))?;
    let (node, place, layout) = (stream.pipe_wire_node_id(), stream.position(), stream.size());
    let fd = cast.open_pipe_wire_remote(session, Default::default()).await.context("cannot reach the screen stream")?;
    Ok((fd, node, place, layout))
}

/// Reads the stream until it ends or `stopped` hears from the owner.
fn watch(fd: OwnedFd, node: u32, screen: &Arc<Screen>, stopped: pw::channel::Receiver<()>) -> Result<(), pw::Error> {
    use spa::param::format::{FormatProperties, MediaSubtype, MediaType};
    use spa::param::video::{VideoFormat, VideoInfoRaw};
    use spa::pod::{self, Pod};
    use spa::utils::{Fraction, Rectangle, SpaTypes};

    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_fd_rc(fd, None)?;
    let quit = mainloop.clone();
    let _stopped = stopped.attach(mainloop.loop_(), move |()| quit.quit());

    let stream = pw::stream::StreamBox::new(
        &core,
        "heyhand-screen",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        },
    )?;
    let serialize = |object: pod::Object| -> Vec<u8> {
        pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &pod::Value::Object(object))
            .map(|(cursor, _)| cursor.into_inner())
            .unwrap_or_default()
    };
    let (on_state, on_format, on_frame, quit) = (screen.clone(), screen.clone(), screen.clone(), mainloop.clone());
    let cursor_room = serialize(pod::object!(
        SpaTypes::ObjectParamMeta,
        spa::param::ParamType::Meta,
        pod::Property::new(spa::sys::SPA_PARAM_META_type, pod::Value::Id(spa::utils::Id(spa::sys::SPA_META_Cursor))),
        pod::Property::new(spa::sys::SPA_PARAM_META_size, pod::Value::Int(CURSOR_ROOM)),
    ));
    let _listener = stream
        .add_local_listener_with_user_data(VideoInfoRaw::default())
        .state_changed(move |_, _, _, new| match new {
            pw::stream::StreamState::Error(error) => {
                on_state.end(format!("the screen stream failed: {error}"));
                quit.quit();
            }
            pw::stream::StreamState::Unconnected => {
                on_state.end(STOPPED.into());
                quit.quit();
            }
            _ => {}
        })
        .param_changed(move |stream, format, id, param| {
            let Some(param) = param else { return };
            if id != spa::param::ParamType::Format.as_raw() || format.parse(param).is_err() {
                return;
            }
            let order = match format.format() {
                VideoFormat::BGRx | VideoFormat::BGRA => [2, 1, 0],
                VideoFormat::RGBx | VideoFormat::RGBA => [0, 1, 2],
                other => {
                    return on_format.end(format!("the screen arrives in a form this agent cannot read ({other:?})"))
                }
            };
            let mut shot = on_format.lock();
            (shot.width, shot.height, shot.order) = (format.size().width, format.size().height, order);
            shot.pixels.clear();
            drop(shot);
            on_format.sight().size = (format.size().width, format.size().height);
            if let Some(room) = Pod::from_bytes(&cursor_room) {
                let _ = stream.update_params(&mut [room]);
            }
        })
        .process(move |stream, _| {
            // Every waiting buffer is read: one that says only where the
            // pointer went may follow one that carries a picture.
            let mut news = false;
            while let Some(mut buffer) = stream.dequeue_buffer() {
                let pointer = buffer
                    .find_meta::<spa::buffer::meta::MetaCursor>()
                    .filter(|cursor| cursor.is_valid())
                    .map(|cursor| (cursor.position().x, cursor.position().y));
                let mut shot = on_frame.lock();
                if pointer.is_some() {
                    shot.pointer = pointer;
                    on_frame.sight().pointer = pointer;
                }
                let Some(data) = buffer.datas_mut().first_mut() else { continue };
                let (size, offset, stride) =
                    (data.chunk().size() as usize, data.chunk().offset() as usize, data.chunk().stride());
                let needed = shot.height as usize * stride.max(0) as usize;
                if size == 0 || stride <= 0 || needed == 0 {
                    continue;
                }
                let Some(bytes) = data.data() else { continue };
                if let Some(picture) = bytes.get(offset..offset + needed.min(size)).filter(|p| p.len() == needed) {
                    shot.stride = stride as usize;
                    shot.pixels.clear();
                    shot.pixels.extend_from_slice(picture);
                    on_frame.sight().pictured = Some(Instant::now());
                }
                news = true;
            }
            if news {
                on_frame.news.notify_all();
            }
        })
        .register()?;

    let formats = serialize(pod::object!(
        SpaTypes::ObjectParamFormat,
        spa::param::ParamType::EnumFormat,
        pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
        pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        pod::property!(
            FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::RGBx,
            VideoFormat::BGRA,
            VideoFormat::RGBA,
        ),
        pod::property!(
            FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            Rectangle { width: 1920, height: 1080 },
            Rectangle { width: 1, height: 1 },
            Rectangle { width: 16384, height: 16384 }
        ),
        pod::property!(
            FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            Fraction { num: 30, denom: 1 },
            Fraction { num: 0, denom: 1 },
            Fraction { num: 60, denom: 1 }
        ),
    ));
    let mut params = [Pod::from_bytes(&formats).ok_or(pw::Error::CreationFailed)?];
    stream.connect(
        spa::utils::Direction::Input,
        Some(node),
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        &mut params,
    )?;
    mainloop.run();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_is_asked_for_in_the_best_way_the_desktop_offers() {
        assert_eq!(cursor_mode(CursorMode::all()), CursorMode::METADATA);
        assert_eq!(cursor_mode(CursorMode::HIDDEN | CursorMode::EMBEDDED), CursorMode::EMBEDDED);
        assert_eq!(cursor_mode(CursorMode::HIDDEN), CursorMode::HIDDEN);
        assert_eq!(cursor_mode(CursorMode::empty()), CursorMode::METADATA);
    }
}
