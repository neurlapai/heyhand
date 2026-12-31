//! Makes the icons the apps use from the two drawings of the brand kit:
//! `scripts/cargo run -p brand-assets`. Run it again when the kit changes; the
//! results are kept in the repository so that building the apps needs no tool.
//!
//! The kit has one app icon, the symbol on a dark tile. The agent gets the
//! other pairing the kit shows, the symbol on the pale tile, so the two apps
//! can be told apart in a taskbar or Dock.

use anyhow::{Context, Result};
use image::imageops::{overlay, resize, FilterType};
use image::{Rgba, RgbaImage};
use std::path::Path;

/// The pale tile the kit shows the symbol on.
const PALE: [u8; 3] = [0xE2, 0xF6, 0xFA];
/// Corner radius of the kit's tile, as a share of its side.
const CORNER: f32 = 0.22;
/// How much of the tile the symbol spans in the kit's app icon.
const SYMBOL_SPAN: f32 = 0.78;
/// The sizes Windows picks from.
const ICO_SIZES: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];
/// macOS expects its icons drawn inside a margin: 824 of 1024 points.
const MAC_SPAN: f32 = 824.0 / 1024.0;

fn main() -> Result<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/brand");
    let open = |name: &str| -> Result<RgbaImage> {
        let path = dir.join("kit").join(name);
        Ok(image::open(&path).with_context(|| format!("cannot read {}", path.display()))?.to_rgba8())
    };
    let symbol = open("symbol.png")?;
    let app = open("app-icon.png")?;
    let agent = on_tile(&symbol, PALE, app.width());

    save(&resize(&symbol, 256, 256, FilterType::Lanczos3), &dir.join("symbol.png"))?;
    for (name, icon) in [("app", &app), ("agent", &agent)] {
        save(&resize(icon, 256, 256, FilterType::Lanczos3), &dir.join(format!("{name}-icon.png")))?;
        save(&with_margin(icon), &dir.join(format!("{name}-icon-mac.png")))?;
        ico(icon, &dir.join(format!("{name}.ico")))?;
    }
    Ok(())
}

/// The symbol centred on a rounded tile of one colour.
fn on_tile(symbol: &RgbaImage, color: [u8; 3], side: u32) -> RgbaImage {
    let radius = CORNER * side as f32;
    let mut tile = RgbaImage::from_fn(side, side, |x, y| {
        // Coverage of the pixel by the rounded square, from 4 x 4 samples.
        let mut inside = 0;
        for sy in 0..4 {
            for sx in 0..4 {
                let (px, py) = (x as f32 + (sx as f32 + 0.5) / 4.0, y as f32 + (sy as f32 + 0.5) / 4.0);
                let nearest = |p: f32| p.clamp(radius, side as f32 - radius);
                let (dx, dy) = (px - nearest(px), py - nearest(py));
                inside += u32::from(dx * dx + dy * dy <= radius * radius);
            }
        }
        Rgba([color[0], color[1], color[2], (inside * 255 / 16) as u8])
    });
    let span = (SYMBOL_SPAN * side as f32).round() as u32;
    let small = resize(symbol, span, span, FilterType::Lanczos3);
    let at = i64::from((side - span) / 2);
    overlay(&mut tile, &small, at, at);
    tile
}

fn with_margin(icon: &RgbaImage) -> RgbaImage {
    let side = icon.width();
    let span = (MAC_SPAN * side as f32).round() as u32;
    let mut canvas = RgbaImage::new(side, side);
    let at = i64::from((side - span) / 2);
    overlay(&mut canvas, &resize(icon, span, span, FilterType::Lanczos3), at, at);
    canvas
}

fn ico(icon: &RgbaImage, path: &Path) -> Result<()> {
    use image::codecs::ico::{IcoEncoder, IcoFrame};
    let frames = ICO_SIZES
        .iter()
        .map(|&size| {
            let small = resize(icon, size, size, FilterType::Lanczos3);
            IcoFrame::as_png(small.as_raw(), size, size, image::ExtendedColorType::Rgba8)
        })
        .collect::<image::ImageResult<Vec<_>>>()?;
    let file = std::fs::File::create(path).with_context(|| format!("cannot write {}", path.display()))?;
    IcoEncoder::new(file).encode_images(&frames)?;
    Ok(())
}

fn save(image: &RgbaImage, path: &Path) -> Result<()> {
    image.save(path).with_context(|| format!("cannot write {}", path.display()))
}
