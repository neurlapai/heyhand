//! What is on the screen and when, the same on every system. A [`Backend`]
//! makes the windows, says where the pointer is and watches the mouse.

use super::{beneath, premultiplied, Pressed, State, ZONE_BUTTON, ZONE_NONE};
use crate::notice::{self, Painter, View};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_millis(16);
/// How often the glow is repainted.
const GLOW_FRAME: Duration = Duration::from_millis(40);
const IDLE: Duration = Duration::from_millis(150);
/// How often the windows are put back above the others and the screen size is read.
const UPKEEP: Duration = Duration::from_secs(1);
/// The glow brightens and dims once in this long.
const BREATH: f32 = 3.2;
/// A bright stretch travels once around the screen in this long.
const LAP: f32 = 6.0;
const RIPPLE: Duration = Duration::from_millis(550);
/// The drawn pointer closes most of its distance to the real one in this many seconds.
const GLIDE: f32 = 0.035;
// The brand's cyan and teal.
const CYAN: [f32; 3] = [34.0, 211.0, 238.0];
const TEAL: [f32; 3] = [14.0, 116.0, 144.0];
const WHITE: [f32; 3] = [255.0, 255.0, 255.0];
/// How wide and high the pointer's symbol is, in units of about a pixel at 100% scaling.
const POINTER_SIDE: f32 = 24.0;
/// How long the message stays large when control begins.
const LARGE: Duration = Duration::from_millis(5000);
/// How long it says that control has ended.
const ENDED: Duration = Duration::from_millis(2600);
/// How long it takes to appear, to change form and to go.
const FADE: f32 = 0.22;
/// How far below the top of the screen it sits, in points.
const DROP: f32 = 14.0;

/// One window that shows a picture, lets clicks through and takes no part in
/// the desktop: no frame, no focus, above everything.
pub(crate) trait Surface {
    /// The picture, row by row from the top, each pixel with its opacity
    /// multiplied in: `0xAARRGGBB`.
    fn pixels(&mut self) -> &mut [u32];
    /// Shows the picture with its corner at (`x`, `y`) of the screen, the
    /// whole of it at `opacity` of 255.
    fn present(&mut self, x: i32, y: i32, opacity: u8);
    fn show(&mut self, visible: bool);
    /// Puts it above the other windows again.
    fn raise(&mut self);
}

/// What a system has to do for the indicator. Everything is in screen pixels
/// counted from the top-left corner.
pub(crate) trait Backend {
    type Surface: Surface;
    /// The system keeps these windows out of screen captures by itself. Where
    /// it cannot, they are taken off the screen for the moment of a capture
    /// that asks for it.
    const LEFT_OUT_OF_CAPTURES: bool;

    /// Handles what the system has to say, once a frame.
    fn turn(&mut self) {}
    /// Makes sure that what was asked for has happened on the screen.
    fn settle(&mut self) {}
    fn screen(&mut self) -> (i32, i32);
    /// Pixels to a point of text.
    fn scale(&mut self) -> f32;
    /// How much of the top of the screen belongs to a menu bar or a panel.
    fn top(&mut self) -> i32 {
        0
    }
    /// How many screen pixels one pixel of the glow's picture may cover. The
    /// glow is soft, so on dense screens a coarser picture looks the same.
    fn grain(&mut self) -> i32 {
        1
    }
    fn pointer(&mut self) -> Option<(i32, i32)>;
    /// A window of `w` x `h` screen pixels whose picture has one pixel for
    /// every `grain` of them each way.
    fn surface(&mut self, w: i32, h: i32, grain: i32) -> Option<Self::Surface>;
    /// Starts or stops telling `state.pointing` what the mouse does. Returns
    /// whether that is now as asked; if not, it is asked again.
    fn watch(&mut self, state: &Arc<State>, on: bool) -> bool;
}

/// A surface and where it is.
struct Layer<S> {
    surface: S,
    w: i32,
    h: i32,
    x: i32,
    y: i32,
}

impl<S: Surface> Layer<S> {
    fn new<B: Backend<Surface = S>>(backend: &mut B, [x, y, w, h]: [i32; 4], grain: i32) -> Option<Self> {
        Some(Self { surface: backend.surface(w, h, grain)?, w, h, x, y })
    }
}

/// One strip of the glow along an edge of the screen.
struct Strip<S> {
    layer: Layer<S>,
    /// For each pixel: how strong the glow is there, and how far around the screen it is.
    cells: Vec<(u8, u8)>,
}

impl<S: Surface> Strip<S> {
    fn new<B: Backend<Surface = S>>(
        backend: &mut B,
        screen: (i32, i32),
        rect: [i32; 4],
        depth: i32,
        grain: i32,
    ) -> Option<Self> {
        let [x, y, w, h] = rect;
        let layer = Layer::new(backend, rect, grain)?;
        let (sw, sh) = screen;
        let around = (2 * (sw + sh)) as f32;
        let line = (depth / 12).max(2);
        let (columns, rows) = ((w / grain).max(1), (h / grain).max(1));
        let mut cells = Vec::with_capacity((columns * rows) as usize);
        for row in 0..rows {
            for column in 0..columns {
                // The screen pixel in the middle of this one.
                let (px, py) = (x + (column * grain + grain / 2).min(w - 1), y + (row * grain + grain / 2).min(h - 1));
                // Clockwise from the top-left corner, along whichever edge is nearest.
                let (gap, along) = [
                    (py, px),
                    (sw - 1 - px, sw + py),
                    (sh - 1 - py, sw + sh + (sw - 1 - px)),
                    (px, 2 * sw + sh + (sh - 1 - py)),
                ]
                .into_iter()
                .min_by_key(|(gap, _)| *gap)
                .unwrap_or((0, 0));
                let fade = (1.0 - gap as f32 / depth as f32).clamp(0.0, 1.0);
                // A soft glow, with a firm line where the screen ends.
                let strength = if gap < line { 1.0 } else { 0.8 * fade.powf(1.7) };
                cells.push(((strength * 255.0) as u8, (along as f32 / around * 256.0) as u8));
            }
        }
        Some(Self { layer, cells })
    }

    /// `colors` are the glow at full strength, by how far around the screen.
    fn paint(&mut self, colors: &[u32; 256]) {
        let Self { layer, cells } = self;
        for (pixel, (strength, around)) in layer.surface.pixels().iter_mut().zip(cells.iter()) {
            // Whole numbers: this runs for every pixel of the glow, many times a second.
            let (color, strength) = (colors[*around as usize], u32::from(*strength));
            let (odd, even) = ((color >> 8) & 0x00FF_00FF, color & 0x00FF_00FF);
            *pixel = ((odd * strength) & 0xFF00_FF00) | (((even * strength) >> 8) & 0x00FF_00FF);
        }
        layer.surface.present(layer.x, layer.y, 255);
    }
}

/// The glow and the pointer, made for one screen size.
struct Scene<S> {
    screen: (i32, i32),
    strips: Vec<Strip<S>>,
    pointer: Layer<S>,
    /// The pointer's picture without a ripple.
    arrow: Vec<u32>,
    /// Where the tip is in the pointer's picture, from both edges.
    tip: i32,
    scale: f32,
    /// Where the tip is drawn on the screen.
    at: (f32, f32),
    /// Whether the picture last drawn had a ripple in it.
    rippling: bool,
}

impl<S: Surface> Scene<S> {
    fn new<B: Backend<Surface = S>>(backend: &mut B, screen: (i32, i32)) -> Option<Self> {
        let (w, h) = screen;
        let grain = backend.grain().max(1);
        let depth = (h / 32).clamp(16, 80) / grain * grain;
        let strips = [
            [0, 0, w, depth],
            [0, h - depth, w, depth],
            [0, depth, depth, h - 2 * depth],
            [w - depth, depth, depth, h - 2 * depth],
        ]
        .into_iter()
        .map(|rect| Strip::new(backend, screen, rect, depth, grain))
        .collect::<Option<Vec<_>>>()?;

        let scale = (h as f32 / 1000.0).max(1.0) * 1.5;
        let tip = (26.0 * scale) as i32;
        let size = tip + (34.0 * scale) as i32;
        let pointer = Layer::new(backend, [0, 0, size, size], 1)?;
        let arrow = symbol_pointer(size, tip, scale);
        let at = backend.pointer().unwrap_or((w / 2, h / 2));
        Some(Self { screen, strips, pointer, arrow, tip, scale, at: (at.0 as f32, at.1 as f32), rippling: false })
    }

    fn show(&mut self, visible: bool) {
        for layer in self.strips.iter_mut().map(|s| &mut s.layer).chain([&mut self.pointer]) {
            layer.surface.show(visible);
        }
    }

    fn raise(&mut self) {
        for layer in self.strips.iter_mut().map(|s| &mut s.layer).chain([&mut self.pointer]) {
            layer.surface.raise();
        }
    }

    fn paint_glow(&mut self, seconds: f32) {
        let breath = 0.5 + 0.5 * (seconds / BREATH * std::f32::consts::TAU).sin();
        let lap = seconds / LAP;
        let mut colors = [0u32; 256];
        for (i, color) in colors.iter_mut().enumerate() {
            let around = i as f32 / 256.0;
            // Two bright stretches, opposite each other, travelling clockwise.
            let behind = ((lap - around).rem_euclid(1.0) * 2.0).rem_euclid(1.0);
            // Rising quickly at its head and trailing off behind it.
            let bright = if behind < 0.06 { behind / 0.06 } else { (1.0 - (behind - 0.06) * 2.4).max(0.0).powi(2) };
            let mix = 0.5 + 0.5 * ((around + lap * 0.5) * std::f32::consts::TAU * 2.0).sin();
            let rgb = [0, 1, 2].map(|c| {
                let base = CYAN[c] + (TEAL[c] - CYAN[c]) * mix;
                base + (255.0 - base) * bright * 0.4
            });
            *color = premultiplied(rgb, (0.5 + 0.22 * breath + 0.4 * bright).min(1.0));
        }
        for strip in &mut self.strips {
            strip.paint(&colors);
        }
    }

    /// Moves the pointer toward the real one, at `real`, and draws it, with a
    /// ripple `ripple` of the way through (0 to 1) if a press is being shown.
    fn paint_pointer(&mut self, real: Option<(i32, i32)>, ripple: Option<f32>, first: bool, since_last: f32) {
        let before = (self.at, self.rippling);
        if let Some((tx, ty)) = real.map(|(x, y)| (x as f32, y as f32)) {
            let step = 1.0 - (-since_last / GLIDE).exp();
            self.at.0 += (tx - self.at.0) * step;
            self.at.1 += (ty - self.at.1) * step;
            if (tx - self.at.0).abs() < 0.6 && (ty - self.at.1).abs() < 0.6 {
                self.at = (tx, ty);
            }
        }
        self.rippling = ripple.is_some();
        if !first && before == (self.at, false) && !self.rippling {
            // Nothing moved: what is on the screen is still right.
            return;
        }
        let (tip, scale, size) = (self.tip, self.scale, self.pointer.w);
        let pixels = self.pointer.surface.pixels();
        pixels.copy_from_slice(&self.arrow);
        if let Some(progress) = ripple {
            let radius = (5.0 + 19.0 * progress) * scale;
            let width = (2.6 - 1.2 * progress) * scale;
            let strength = (1.0 - progress).powf(1.5) * 0.9;
            for (i, pixel) in pixels.iter_mut().enumerate() {
                let (dx, dy) = ((i as i32 % size - tip) as f32, (i as i32 / size - tip) as f32);
                let off = ((dx * dx + dy * dy).sqrt() - radius).abs();
                if off < width + 1.0 {
                    let ring = premultiplied(CYAN, strength * (width + 0.5 - off).clamp(0.0, 1.0));
                    *pixel = beneath(*pixel, ring);
                }
            }
        }
        let (x, y) = (self.at.0.round() as i32 - tip, self.at.1.round() as i32 - tip);
        self.pointer.surface.present(x, y, 255);
    }
}

/// The brand's symbol as a pointer, in a picture `size` pixels square with
/// the symbol's tip at `tip` from both edges. A white rim and a soft shadow
/// keep it in view on a screen of any colour.
fn symbol_pointer(size: i32, tip: i32, scale: f32) -> Vec<u32> {
    let side = ((POINTER_SIDE * scale) as u32).max(8);
    let Ok(symbol) = image::load_from_memory(heyhand_ui::SYMBOL) else { return vec![0; (size * size) as usize] };
    let symbol = image::imageops::resize(&symbol.to_rgba8(), side, side, image::imageops::FilterType::Triangle);
    // Where the symbol's corner goes, so that its tip lands on `tip`.
    let side = side as i32;
    let corner = (
        tip - (heyhand_ui::SYMBOL_TIP.0 * side as f32).round() as i32,
        tip - (heyhand_ui::SYMBOL_TIP.1 * side as f32).round() as i32,
    );
    let at = |x: i32, y: i32| {
        let (sx, sy) = (x - corner.0, y - corner.1);
        (sx >= 0 && sy >= 0 && sx < side && sy < side).then(|| symbol.get_pixel(sx as u32, sy as u32).0)
    };
    // How far each pixel is from the symbol, in pixels: two sweeps, each
    // taking the least of what its neighbours already know.
    let far = (size * 2) as f32;
    let mut away: Vec<f32> = (0..size * size)
        .map(|i| if at(i % size, i / size).is_some_and(|pixel| pixel[3] >= 128) { 0.0 } else { far })
        .collect();
    let near = |away: &[f32], x: i32, y: i32, cost: f32| {
        if x >= 0 && y >= 0 && x < size && y < size {
            away[(y * size + x) as usize] + cost
        } else {
            far
        }
    };
    const DIAGONAL: f32 = std::f32::consts::SQRT_2;
    for y in 0..size {
        for x in 0..size {
            let least = [(-1, 0, 1.0), (0, -1, 1.0), (-1, -1, DIAGONAL), (1, -1, DIAGONAL)]
                .into_iter()
                .fold(away[(y * size + x) as usize], |least, (dx, dy, cost)| {
                    least.min(near(&away, x + dx, y + dy, cost))
                });
            away[(y * size + x) as usize] = least;
        }
    }
    for y in (0..size).rev() {
        for x in (0..size).rev() {
            let least = [(1, 0, 1.0), (0, 1, 1.0), (1, 1, DIAGONAL), (-1, 1, DIAGONAL)]
                .into_iter()
                .fold(away[(y * size + x) as usize], |least, (dx, dy, cost)| {
                    least.min(near(&away, x + dx, y + dy, cost))
                });
            away[(y * size + x) as usize] = least;
        }
    }
    let (rim_width, shadow_width) = (1.6 * scale, 3.0 * scale);
    (0..size * size)
        .map(|i| {
            let d = away[i as usize];
            let fill = at(i % size, i / size).map_or(0, |[r, g, b, a]| {
                premultiplied([f32::from(r), f32::from(g), f32::from(b)], f32::from(a) / 255.0)
            });
            let rim = premultiplied(WHITE, 0.5 - (d - rim_width));
            let shadow = premultiplied([0.0; 3], 0.28 * (1.0 - (d - rim_width) / shadow_width));
            beneath(beneath(fill, rim), shadow)
        })
        .collect()
}

/// The message that says who controls this computer.
struct Message<S> {
    painter: Option<Painter>,
    layer: Option<Layer<S>>,
    /// What the picture in `layer` shows.
    shown: Option<View>,
    /// Where and how opaque it was last put on the screen.
    placed: Option<(i32, i32, u8)>,
    /// Where its body and button are within the picture.
    body: [i32; 4],
    button: Option<[i32; 4]>,
    was_controlled: bool,
    /// When control began, and when it ended.
    began: Instant,
    ended: Option<Instant>,
    visible: bool,
}

impl<S: Surface> Message<S> {
    fn new() -> Self {
        Self {
            painter: Painter::new(),
            layer: None,
            shown: None,
            placed: None,
            body: [0; 4],
            button: None,
            was_controlled: false,
            began: Instant::now(),
            ended: None,
            visible: false,
        }
    }

    /// Whether there is anything to show, given whether this computer is controlled.
    fn wanted(&mut self, controlled: bool) -> bool {
        if controlled && !self.was_controlled {
            self.began = Instant::now();
            self.ended = None;
        }
        if !controlled && self.was_controlled {
            self.ended = Some(Instant::now());
        }
        self.was_controlled = controlled;
        controlled || self.ended.is_some_and(|at| at.elapsed() < ENDED)
    }

    /// Takes it off the screen for a moment, as it is.
    fn cover(&mut self) {
        if std::mem::take(&mut self.visible) {
            if let Some(layer) = &mut self.layer {
                layer.surface.show(false);
            }
        }
    }

    fn hide(&mut self, state: &State) {
        state.pointing.live.store(false, Ordering::Relaxed);
        state.pointing.hover.store(ZONE_NONE, Ordering::Relaxed);
        self.cover();
        self.placed = None;
    }

    /// Draws the message as things stand and puts it on the screen.
    fn show<B: Backend<Surface = S>>(&mut self, backend: &mut B, screen: (i32, i32), state: &State, controlled: bool) {
        let Some(painter) = &self.painter else { return };
        let paused = state.paused.load(Ordering::Relaxed);
        let since = self.began.elapsed();
        let large = controlled && !paused && since < LARGE;
        let scale = backend.scale().max(1.0) * 1.1;
        let view = View {
            state: match (controlled, paused) {
                (false, _) => notice::State::Ended,
                (true, true) => notice::State::Paused,
                (true, false) => notice::State::Controlled,
            },
            who: state.who.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            large,
            hover: state.pointing.hover.load(Ordering::Relaxed) == ZONE_BUTTON,
            scale,
        };
        let mut redrawn = false;
        if self.shown.as_ref() != Some(&view) {
            let picture = painter.paint(&view);
            if self.layer.as_ref().is_none_or(|l| (l.w, l.h) != (picture.w, picture.h)) {
                // Another size: another window. The old one goes when this is assigned.
                self.layer = Layer::new(backend, [0, 0, picture.w, picture.h], 1);
                self.visible = false;
            }
            let Some(layer) = self.layer.as_mut() else { return };
            layer.surface.pixels().copy_from_slice(&picture.pixels);
            (self.body, self.button) = (picture.body, picture.button);
            self.shown = Some(view);
            redrawn = true;
        }
        let Some(layer) = self.layer.as_mut() else { return };

        // It fades in as it drops into place, fades across when it changes
        // from large to small, and fades away when control has ended.
        let seconds = since.as_secs_f32();
        let turn = seconds - LARGE.as_secs_f32();
        let mut opacity = (seconds / FADE).min(1.0);
        if controlled && turn.abs() < FADE {
            opacity = opacity.min(turn.abs() / FADE);
        }
        if let Some(ended) = self.ended {
            opacity = opacity.min(((ENDED.as_secs_f32() - ended.elapsed().as_secs_f32()) / FADE).clamp(0.0, 1.0));
        }
        let arriving = 1.0 - (seconds / FADE).min(1.0);
        let x = (screen.0 - layer.w) / 2;
        let y = backend.top() + ((DROP - 10.0 * arriving * arriving) * scale) as i32 - self.body[1];
        let place = (x, y, (opacity * 255.0) as u8);
        if redrawn || self.placed != Some(place) {
            layer.surface.present(place.0, place.1, place.2);
            self.placed = Some(place);
        }
        if !self.visible {
            layer.surface.show(true);
            layer.surface.raise();
            self.visible = true;
        }

        // Where the person's mouse can press it. Not while it is fading.
        let on_screen = |[bx, by, w, h]: [i32; 4]| [x + bx, y + by, w, h];
        for (slot, value) in state.pointing.body.iter().zip(on_screen(self.body)) {
            slot.store(value, Ordering::Relaxed);
        }
        for (slot, value) in state.pointing.button.iter().zip(self.button.map_or([0; 4], on_screen)) {
            slot.store(value, Ordering::Relaxed);
        }
        state.pointing.live.store(controlled && opacity > 0.9, Ordering::Relaxed);
    }

    fn raise(&mut self) {
        if let (true, Some(layer)) = (self.visible, &mut self.layer) {
            layer.surface.raise();
        }
    }
}

/// The indicator on one system.
pub(crate) struct Engine<B: Backend> {
    backend: B,
    state: Arc<State>,
    started: Instant,
    scene: Option<Scene<B::Surface>>,
    /// The glow and the pointer are on the screen.
    visible: bool,
    upkeep: Instant,
    presses: u32,
    ripple: Option<Instant>,
    glow: Instant,
    last: Instant,
    message: Message<B::Surface>,
    watching: bool,
    /// Controlled, or paused since it was.
    engaged: bool,
}

impl<B: Backend> Engine<B> {
    pub fn new(backend: B, state: Arc<State>) -> Self {
        let now = Instant::now();
        Self {
            backend,
            presses: state.presses.load(Ordering::Relaxed),
            state,
            started: now,
            scene: None,
            visible: false,
            upkeep: now,
            ripple: None,
            glow: now,
            last: now,
            message: Message::new(),
            watching: false,
            engaged: false,
        }
    }

    /// Puts the screen as it should be now. Returns how long to wait before the next time.
    pub fn tick(&mut self) -> Duration {
        let state = self.state.clone();
        self.backend.turn();
        if state.interrupted.swap(false, Ordering::AcqRel) {
            run_handler(&state.on_interrupt);
        }
        let paused = state.paused.load(Ordering::Relaxed);
        // The glow and the pointer go while control is paused; the message
        // stays, to say so and to resume. It stays even if the controller
        // leaves meanwhile: its button is the way back.
        self.engaged = state.controlled.load(Ordering::Relaxed) || (paused && self.engaged);
        let controlled = self.engaged;
        let glowing = controlled && !paused;
        let telling = self.message.wanted(controlled);

        // The mouse is watched only while there is a button to press.
        if controlled != self.watching && self.backend.watch(&state, controlled) {
            self.watching = controlled;
        }
        match state.pointing.pressed.swap(ZONE_NONE, Ordering::Relaxed) {
            super::ZONE_BUTTON => run_handler(&state.on_pause),
            super::ZONE_BODY => run_handler(&state.on_open),
            _ => {}
        }

        // Taken after what a press asks for is done: that may wait for a capture, which waits for this.
        let _drawing = state.drawing.lock().unwrap_or_else(|e| e.into_inner());
        if !B::LEFT_OUT_OF_CAPTURES && state.concealing.load(Ordering::Relaxed) > 0 {
            // Someone is taking a picture of the screen that must not have
            // this in it: off it goes until they are done.
            if std::mem::take(&mut self.visible) {
                if let Some(scene) = &mut self.scene {
                    scene.show(false);
                }
            }
            self.message.cover();
            self.backend.settle();
            state.showing.store(false, Ordering::Relaxed);
            return FRAME / 4;
        }

        if !glowing && std::mem::take(&mut self.visible) {
            if let Some(scene) = &mut self.scene {
                scene.show(false);
            }
        }
        if !telling {
            self.message.hide(&state);
        }
        if !glowing && !telling {
            self.presses = state.presses.load(Ordering::Relaxed);
            self.backend.settle();
            state.showing.store(false, Ordering::Relaxed);
            return IDLE;
        }
        // Nothing above asks the system about the screen: on Windows the answer
        // is right only once the server has said that this program works in
        // real pixels, which it has by the time someone connects.
        let screen = self.backend.screen();
        if self.scene.as_ref().is_none_or(|s| s.screen != screen) && self.upkeep.elapsed() >= UPKEEP {
            // First use, or the screen changed size: make everything to fit.
            self.scene = if screen.0 > 0 && screen.1 > 200 { Scene::new(&mut self.backend, screen) } else { None };
            let failed = self.scene.is_none();
            if failed && !state.failed.swap(failed, Ordering::Relaxed) {
                // Nothing on the screen says that it is controlled: the
                // agent's own window has to.
                run_handler(&state.on_open);
            }
            state.failed.store(failed, Ordering::Relaxed);
            self.visible = false;
            self.upkeep = Instant::now();
        }
        let raise = self.upkeep.elapsed() >= UPKEEP;

        if let (true, Some(scene)) = (glowing, self.scene.as_mut()) {
            let now = state.presses.load(Ordering::Relaxed);
            if std::mem::replace(&mut self.presses, now) != now {
                self.ripple = Some(Instant::now());
            }
            let progress = self.ripple.map(|at| at.elapsed().as_secs_f32() / RIPPLE.as_secs_f32());
            if progress.is_some_and(|p| p >= 1.0) {
                self.ripple = None;
            }
            if self.glow.elapsed() >= GLOW_FRAME || !self.visible {
                scene.paint_glow(self.started.elapsed().as_secs_f32());
                self.glow = Instant::now();
            }
            let since_last = std::mem::replace(&mut self.last, Instant::now()).elapsed().as_secs_f32();
            let real = self.backend.pointer();
            scene.paint_pointer(real, progress.filter(|p| *p < 1.0), !self.visible, since_last);
            if !self.visible {
                scene.show(true);
                scene.raise();
                self.visible = true;
            }
            if raise {
                // Taskbars and other always-on-top windows climb over these.
                scene.raise();
            }
        }
        // Where the glow cannot be had, neither can the message: both need to
        // be left out of what the controller sees.
        if telling && self.scene.is_some() {
            self.message.show(&mut self.backend, screen, &state, controlled);
            if raise {
                self.message.raise();
            }
        }
        if raise {
            self.upkeep = Instant::now();
        }
        state.showing.store(self.visible || self.message.visible, Ordering::Relaxed);
        FRAME
    }
}

/// Keeps the indicator going on this thread, for as long as the program runs.
#[cfg(not(target_os = "macos"))]
pub(crate) fn run<B: Backend>(backend: B, state: Arc<State>) {
    let mut engine = Engine::new(backend, state);
    loop {
        std::thread::sleep(engine.tick());
    }
}

fn run_handler(handler: &Mutex<Option<Pressed>>) {
    if let Some(handler) = handler.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        handler();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_is_the_symbol_with_its_tip_in_place() {
        let (size, tip, scale) = (90, 39, 1.5);
        let picture = symbol_pointer(size, tip, scale);
        assert_eq!(picture.len(), (size * size) as usize);
        let alpha = |x: i32, y: i32| picture[(y * size + x) as usize] >> 24;
        assert_eq!(alpha(0, 0), 0, "clear far from the symbol");
        assert_eq!(alpha(size - 1, 0), 0);
        // A little way in from the tip is the symbol itself; a little way out is its rim.
        assert_eq!(alpha(tip + 6, tip + 6), 255);
        assert!(alpha(tip - 1, tip - 1) > 200, "the rim reaches past the tip");
        assert_eq!(alpha(tip - 12, tip - 12), 0, "and ends soon after");
    }
}
