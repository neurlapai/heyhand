//! A mouse pointer to paint into a capture that has none.

use image::RgbImage;

/// An arrow pointer: `#` is the outline, `.` the fill. Its tip is the top-left corner.
const ARROW: [&str; 17] = [
    "#",
    "##",
    "#.#",
    "#..#",
    "#...#",
    "#....#",
    "#.....#",
    "#......#",
    "#.......#",
    "#........#",
    "#.....#####",
    "#..#..#",
    "#.# #..#",
    "##  #..#",
    "#    #..#",
    "     #..#",
    "      ##",
];

/// Paints the arrow with its tip at (`x`, `y`) of `image`, clipped to the image.
pub fn draw_arrow(image: &mut RgbImage, x: i32, y: i32, scale: i32) {
    for (row, line) in ARROW.iter().enumerate() {
        for (col, cell) in line.bytes().enumerate() {
            let color = match cell {
                b'#' => [0, 0, 0],
                b'.' => [255, 255, 255],
                _ => continue,
            };
            for (dx, dy) in (0..scale).flat_map(|dx| (0..scale).map(move |dy| (dx, dy))) {
                let (px, py) = (x + col as i32 * scale + dx, y + row as i32 * scale + dy);
                if px >= 0 && py >= 0 && (px as u32) < image.width() && (py as u32) < image.height() {
                    image.put_pixel(px as u32, py as u32, image::Rgb(color));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrow_is_drawn_at_its_tip_and_clipped() {
        let mut image = RgbImage::from_pixel(8, 8, image::Rgb([9, 9, 9]));
        draw_arrow(&mut image, 6, 2, 1);
        assert_eq!(image.get_pixel(6, 2).0, [0, 0, 0], "tip");
        assert_eq!(image.get_pixel(7, 4).0, [255, 255, 255], "fill");
        assert_eq!(image.get_pixel(5, 2).0, [9, 9, 9], "left of the arrow is untouched");
        draw_arrow(&mut image, -30, -30, 2);
    }
}
