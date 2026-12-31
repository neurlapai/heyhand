//! The small message on the screen of a controlled computer: the Heyhand
//! symbol and name, that the computer is being controlled and from where,
//! and a button that pauses it.
//!
//! It is large for a moment when control begins and a pill from then on. This
//! module only draws it, as pixels; putting them on the screen is the
//! indicator's work.

use ab_glyph::{point, Font, FontRef, PxScale, ScaleFont, VariableFont};

const INK: [f32; 3] = [22.0, 24.0, 28.0];
const LINE: [f32; 3] = [45.0, 53.0, 60.0];
const RAISED: [f32; 3] = [36.0, 63.0, 69.0];
const LIFTED: [f32; 3] = [46.0, 76.0, 82.0];
const TEXT: [f32; 3] = [244.0, 246.0, 248.0];
const MUTED: [f32; 3] = [181.0, 191.0, 201.0];
const FAINT: [f32; 3] = [151.0, 162.0, 174.0];
const ICE: [f32; 3] = [121.0, 229.0, 237.0];
const CYAN: [f32; 3] = [87.0, 220.0, 232.0];
const WHITE: [f32; 3] = [255.0, 255.0, 255.0];
const GREEN: [f32; 3] = [52.0, 211.0, 153.0];
const AMBER: [f32; 3] = [251.0, 191.0, 36.0];
/// Room around the message for its shadow.
const MARGIN: f32 = 18.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Controlled,
    Paused,
    /// The controller has just gone.
    Ended,
}

/// Everything that decides what the message looks like.
#[derive(Clone, PartialEq, Debug)]
pub struct View {
    pub state: State,
    /// The computers in control, as they are named to the person here.
    pub who: String,
    /// The large form, shown when control begins.
    pub large: bool,
    /// The pointer of the person at this computer is over the button.
    pub hover: bool,
    /// Pixels per point.
    pub scale: f32,
}

/// The message drawn: `w` x `h` pixels with opacity multiplied in, as layered
/// windows want them, and where in it the body and the button are.
pub struct Picture {
    pub w: i32,
    pub h: i32,
    pub pixels: Vec<u32>,
    /// The visible body, without the shadow: x, y, width, height.
    pub body: [i32; 4],
    pub button: Option<[i32; 4]>,
}

#[derive(Clone, Copy)]
enum Weight {
    Medium,
    Bold,
    ExtraBold,
}

pub struct Painter {
    fonts: [FontRef<'static>; 3],
    symbol: image::RgbaImage,
}

impl Painter {
    pub fn new() -> Option<Self> {
        let font = |weight: f32| {
            let mut font = FontRef::try_from_slice(heyhand_ui::JAKARTA).ok()?;
            font.set_variation(b"wght", weight);
            Some(font)
        };
        let symbol = image::load_from_memory(heyhand_ui::SYMBOL).ok()?.to_rgba8();
        Some(Self { fonts: [font(500.0)?, font(700.0)?, font(800.0)?], symbol })
    }

    fn font(&self, weight: Weight) -> &FontRef<'static> {
        &self.fonts[weight as usize]
    }

    fn width(&self, weight: Weight, size: f32, text: &str) -> f32 {
        let font = self.font(weight).as_scaled(PxScale::from(size));
        let mut width = 0.0;
        let mut last = None;
        for c in text.chars() {
            let glyph = font.glyph_id(c);
            width += last.map_or(0.0, |last| font.kern(last, glyph)) + font.h_advance(glyph);
            last = Some(glyph);
        }
        width
    }

    pub fn paint(&self, view: &View) -> Picture {
        if view.large {
            self.card(view)
        } else {
            self.pill(view)
        }
    }

    /// The words that say what is going on, and the label of the button.
    fn words(view: &View) -> (&'static str, Option<&'static str>, [f32; 3]) {
        match view.state {
            State::Controlled => ("controlled by", Some("Pause"), GREEN),
            State::Paused => ("control paused", Some("Resume"), AMBER),
            State::Ended => ("control ended", None, FAINT),
        }
    }

    fn card(&self, view: &View) -> Picture {
        let s = view.scale;
        let (logo, gap, pad_x, pad_y) = (34.0 * s, 12.0 * s, 14.0 * s, 12.0 * s);
        let title = "This computer is being controlled";
        let (brand_size, title_size, sub_size, button_size) = (12.0 * s, 15.0 * s, 12.5 * s, 12.0 * s);
        let by = self.width(Weight::Medium, sub_size, "by ");
        let text_width = self
            .width(Weight::Bold, title_size, title)
            .max(by + self.width(Weight::Bold, sub_size, &view.who))
            .max(self.width(Weight::ExtraBold, brand_size, "Heyhand"));
        let lines = [15.0 * s, 20.0 * s, 17.0 * s];
        let inner_height = lines.iter().sum::<f32>();
        let label = "Pause";
        let button = [self.width(Weight::Bold, button_size, label) + 26.0 * s, 30.0 * s];
        let width = pad_x + logo + gap + text_width + 18.0 * s + button[0] + pad_x;
        let height = inner_height + 2.0 * pad_y;
        let margin = MARGIN * s;
        let mut canvas = Canvas::new(width + 2.0 * margin, height + 2.0 * margin);
        canvas.panel(margin, margin, width, height, 14.0 * s, s);

        let x = margin + pad_x;
        canvas.image(&self.symbol, x, margin + (height - logo) / 2.0, logo);
        let x = x + logo + gap;
        let mut top = margin + pad_y;
        self.line(&mut canvas, Weight::ExtraBold, brand_size, x, top, lines[0], "Heyhand", ICE);
        top += lines[0];
        self.line(&mut canvas, Weight::Bold, title_size, x, top, lines[1], title, TEXT);
        top += lines[1];
        let after = self.line(&mut canvas, Weight::Medium, sub_size, x, top, lines[2], "by ", MUTED);
        self.line(&mut canvas, Weight::Bold, sub_size, after, top, lines[2], &view.who, TEXT);

        let rect = [margin + width - pad_x - button[0], margin + (height - button[1]) / 2.0, button[0], button[1]];
        let fill = if view.hover { ICE } else { CYAN };
        canvas.round(rect[0], rect[1], rect[2], rect[3], 8.0 * s, fill, 1.0);
        let label_x = rect[0] + (rect[2] - self.width(Weight::Bold, button_size, label)) / 2.0;
        self.line(&mut canvas, Weight::Bold, button_size, label_x, rect[1], rect[3], label, INK);
        canvas.finish([margin, margin, width, height], Some(rect))
    }

    fn pill(&self, view: &View) -> Picture {
        let s = view.scale;
        let (says, label, dot_color) = Self::words(view);
        let size = 12.5 * s;
        let (height, dot, logo) = (34.0 * s, 8.0 * s, 18.0 * s);
        let says = format!("  \u{b7}  {says}");
        let who = if view.state == State::Controlled { format!(" {}", view.who) } else { String::new() };
        let button_size = 11.5 * s;
        let button = label.map(|label| [self.width(Weight::Bold, button_size, label) + 22.0 * s, 24.0 * s]);
        let text_width = self.width(Weight::ExtraBold, size, "Heyhand")
            + self.width(Weight::Medium, size, &says)
            + self.width(Weight::Bold, size, &who);
        let tail = button.map_or(14.0 * s, |button| 10.0 * s + button[0] + 5.0 * s);
        let width = 13.0 * s + dot + 9.0 * s + logo + 7.0 * s + text_width + tail;
        let margin = MARGIN * s;
        let mut canvas = Canvas::new(width + 2.0 * margin, height + 2.0 * margin);
        canvas.panel(margin, margin, width, height, height / 2.0, s);

        let mut x = margin + 13.0 * s;
        let middle = margin + height / 2.0;
        canvas.round(x - 3.0 * s, middle - dot / 2.0 - 3.0 * s, dot + 6.0 * s, dot + 6.0 * s, dot, dot_color, 0.25);
        canvas.round(x, middle - dot / 2.0, dot, dot, dot / 2.0, dot_color, 1.0);
        x += dot + 9.0 * s;
        canvas.image(&self.symbol, x, middle - logo / 2.0, logo);
        x += logo + 7.0 * s;
        x = self.line(&mut canvas, Weight::ExtraBold, size, x, margin, height, "Heyhand", WHITE);
        x = self.line(&mut canvas, Weight::Medium, size, x, margin, height, &says, MUTED);
        x = self.line(&mut canvas, Weight::Bold, size, x, margin, height, &who, TEXT);

        let rect = button.map(|button| [x + 10.0 * s, middle - button[1] / 2.0, button[0], button[1]]);
        if let (Some(rect), Some(label)) = (rect, label) {
            // Resuming is what the person is waited on for: it gets the accent.
            let resume = view.state == State::Paused;
            let (fill, ink) = match (resume, view.hover) {
                (true, false) => (CYAN, INK),
                (true, true) => (ICE, INK),
                (false, false) => (RAISED, TEXT),
                (false, true) => (LIFTED, TEXT),
            };
            canvas.round(rect[0], rect[1], rect[2], rect[3], rect[3] / 2.0, if resume { fill } else { LINE }, 1.0);
            if !resume {
                canvas.round(
                    rect[0] + s,
                    rect[1] + s,
                    rect[2] - 2.0 * s,
                    rect[3] - 2.0 * s,
                    rect[3] / 2.0 - s,
                    fill,
                    1.0,
                );
            }
            let label_x = rect[0] + (rect[2] - self.width(Weight::Bold, button_size, label)) / 2.0;
            self.line(&mut canvas, Weight::Bold, button_size, label_x, rect[1], rect[3], label, ink);
        }
        canvas.finish([margin, margin, width, height], rect)
    }

    /// Writes `text` from `x`, centred in a line `height` high that starts at
    /// `top`, and returns where it ends.
    #[allow(clippy::too_many_arguments)]
    fn line(
        &self,
        canvas: &mut Canvas,
        weight: Weight,
        size: f32,
        x: f32,
        top: f32,
        height: f32,
        text: &str,
        color: [f32; 3],
    ) -> f32 {
        let font = self.font(weight).as_scaled(PxScale::from(size));
        let baseline = top + (height - (font.ascent() - font.descent())) / 2.0 + font.ascent();
        let mut x = x;
        let mut last = None;
        for c in text.chars() {
            let id = font.glyph_id(c);
            x += last.map_or(0.0, |last| font.kern(last, id));
            let glyph = id.with_scale_and_position(PxScale::from(size), point(x, baseline));
            if let Some(outline) = self.font(weight).outline_glyph(glyph) {
                let bounds = outline.px_bounds();
                outline.draw(|gx, gy, cover| {
                    canvas.put(bounds.min.x as i32 + gx as i32, bounds.min.y as i32 + gy as i32, color, cover);
                });
            }
            x += font.h_advance(id);
            last = Some(id);
        }
        x
    }
}

/// Pixels being drawn on, each a colour and how much of the pixel it covers.
struct Canvas {
    w: i32,
    h: i32,
    pixels: Vec<[f32; 4]>,
}

impl Canvas {
    fn new(w: f32, h: f32) -> Self {
        let (w, h) = (w.ceil() as i32, h.ceil() as i32);
        Self { w, h, pixels: vec![[0.0; 4]; (w * h) as usize] }
    }

    /// Lays `color` over the pixel at (`x`, `y`), covering `cover` of it.
    fn put(&mut self, x: i32, y: i32, color: [f32; 3], cover: f32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h || cover <= 0.0 {
            return;
        }
        let cover = cover.min(1.0);
        let pixel = &mut self.pixels[(y * self.w + x) as usize];
        // Colours here are kept multiplied by their opacity.
        for (kept, new) in pixel.iter_mut().zip(color) {
            *kept = new * cover + *kept * (1.0 - cover);
        }
        pixel[3] = cover + pixel[3] * (1.0 - cover);
    }

    /// How far (`px`, `py`) is outside a rounded rectangle, negative inside it.
    fn outside(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32, radius: f32) -> f32 {
        let radius = radius.min(w / 2.0).min(h / 2.0);
        let (dx, dy) =
            ((px - (x + w / 2.0)).abs() - (w / 2.0 - radius), (py - (y + h / 2.0)).abs() - (h / 2.0 - radius));
        dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius
    }

    #[allow(clippy::too_many_arguments)]
    fn round(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: [f32; 3], opacity: f32) {
        for py in (y.floor() as i32 - 1)..=((y + h).ceil() as i32 + 1) {
            for px in (x.floor() as i32 - 1)..=((x + w).ceil() as i32 + 1) {
                let d = Self::outside(px as f32 + 0.5, py as f32 + 0.5, x, y, w, h, radius);
                self.put(px, py, color, (0.5 - d).clamp(0.0, 1.0) * opacity);
            }
        }
    }

    /// The body of the message: a shadow, a hairline and the dark fill.
    fn panel(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, s: f32) {
        let (blur, drop) = (14.0 * s, 4.0 * s);
        for py in 0..self.h {
            for px in 0..self.w {
                let d = Self::outside(px as f32 + 0.5, py as f32 + 0.5, x, y + drop, w, h, radius);
                let fade = (1.0 - d / blur).clamp(0.0, 1.0);
                self.put(px, py, [0.0; 3], 0.42 * fade * fade);
            }
        }
        self.round(x, y, w, h, radius, LINE, 1.0);
        self.round(x + s, y + s, w - 2.0 * s, h - 2.0 * s, radius - s, INK, 1.0);
    }

    /// Draws `image` scaled to `side` pixels square, with its corner at (`x`, `y`).
    fn image(&mut self, image: &image::RgbaImage, x: f32, y: f32, side: f32) {
        let side = side.round().max(1.0) as u32;
        let small = image::imageops::resize(image, side, side, image::imageops::FilterType::Lanczos3);
        for (ix, iy, pixel) in small.enumerate_pixels() {
            let [r, g, b, a] = pixel.0.map(f32::from);
            self.put(x.round() as i32 + ix as i32, y.round() as i32 + iy as i32, [r, g, b], a / 255.0);
        }
    }

    fn finish(self, body: [f32; 4], button: Option<[f32; 4]>) -> Picture {
        let whole = |rect: [f32; 4]| rect.map(|v| v.round() as i32);
        let pixels = self
            .pixels
            .iter()
            .map(|[r, g, b, a]| {
                let part = |v: f32| v.round().clamp(0.0, 255.0) as u32;
                part(a * 255.0) << 24 | part(*r) << 16 | part(*g) << 8 | part(*b)
            })
            .collect();
        Picture { w: self.w, h: self.h, pixels, body: whole(body), button: button.map(whole) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(state: State, large: bool) -> View {
        View { state, who: "192.168.0.174".into(), large, hover: false, scale: 1.0 }
    }

    fn inside(inner: [i32; 4], outer: [i32; 4]) -> bool {
        inner[0] >= outer[0]
            && inner[1] >= outer[1]
            && inner[0] + inner[2] <= outer[0] + outer[2]
            && inner[1] + inner[3] <= outer[1] + outer[3]
    }

    #[test]
    fn the_button_is_within_the_body_and_the_body_within_the_picture() {
        let painter = Painter::new().unwrap();
        for (state, large) in [(State::Controlled, true), (State::Controlled, false), (State::Paused, false)] {
            let picture = painter.paint(&view(state, large));
            assert_eq!(picture.pixels.len(), (picture.w * picture.h) as usize);
            assert!(inside(picture.body, [0, 0, picture.w, picture.h]), "{state:?}");
            assert!(inside(picture.button.unwrap(), picture.body), "{state:?}");
        }
    }

    #[test]
    fn when_control_has_ended_there_is_nothing_to_press() {
        let picture = Painter::new().unwrap().paint(&view(State::Ended, false));
        assert!(picture.button.is_none());
    }

    #[test]
    fn the_body_is_solid_and_the_corners_are_clear() {
        let picture = Painter::new().unwrap().paint(&view(State::Controlled, false));
        let at = |x: i32, y: i32| picture.pixels[(y * picture.w + x) as usize];
        let [x, y, w, _] = picture.body;
        assert_eq!(at(x + w / 2, y + 3) >> 24, 255, "inside the pill");
        assert_eq!(at(0, 0), 0, "the corner of the picture");
        // No colour may exceed its opacity, or the screen shows it too bright.
        for pixel in &picture.pixels {
            let alpha = pixel >> 24;
            assert!([16, 8, 0].iter().all(|shift| (pixel >> shift) & 255 <= alpha));
        }
    }

    #[test]
    fn a_larger_scale_gives_a_larger_picture() {
        let painter = Painter::new().unwrap();
        let small = painter.paint(&view(State::Controlled, true));
        let large = painter.paint(&View { scale: 2.0, ..view(State::Controlled, true) });
        assert!(large.w > small.w * 3 / 2 && large.h > small.h * 3 / 2);
    }

    /// `cargo test -p heyhand-agent -- --ignored previews` writes the message
    /// in each of its forms to `target/notice/`, over a backdrop, to look at.
    #[test]
    #[ignore]
    fn previews() {
        let painter = Painter::new().unwrap();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/notice");
        std::fs::create_dir_all(&dir).unwrap();
        let forms = [
            ("card", State::Controlled, true, false),
            ("card-hover", State::Controlled, true, true),
            ("pill", State::Controlled, false, false),
            ("pill-hover", State::Controlled, false, true),
            ("paused", State::Paused, false, false),
            ("ended", State::Ended, false, false),
        ];
        for scale in [1.0, 2.0] {
            for (name, state, large, hover) in forms {
                let picture = painter.paint(&View { hover, scale, ..view(state, large) });
                let image = image::RgbImage::from_fn(picture.w as u32, picture.h as u32, |x, y| {
                    let pixel = picture.pixels[(y as i32 * picture.w + x as i32) as usize];
                    // A two-tone backdrop, so the shadow shows on light and on dark.
                    let behind = if x < picture.w as u32 / 2 { [236.0, 240.0, 244.0] } else { [18.0, 58.0, 156.0] };
                    let keep = 1.0 - (pixel >> 24) as f32 / 255.0;
                    image::Rgb([0, 1, 2].map(|i| (((pixel >> (16 - 8 * i)) & 255) as f32 + behind[i] * keep) as u8))
                });
                image.save(dir.join(format!("{name}@{scale}x.png"))).unwrap();
            }
        }
    }
}
