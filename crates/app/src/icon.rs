//! The app's icon, drawn rather than stored: five bars of a level meter.
//!
//! Used for the window and the tray, and by the build script for the
//! Windows program's icon, so this file depends on nothing but `std`.

pub const ON_COLOR: [u8; 3] = [32, 160, 140];
pub const OFF_COLOR: [u8; 3] = [140, 140, 150];

/// Draws the icon, `size` pixels square, as RGBA: five bars of a level meter.
pub fn icon_rgba(size: u32, color: [u8; 3], opacity: f32) -> Vec<u8> {
    const HEIGHTS: [f32; 5] = [0.42, 0.72, 0.96, 0.72, 0.42];
    const MARGIN: f32 = 0.1;
    const SUB: u32 = 4; // samples per pixel side, for smooth edges
    let bar = (1.0 - 2.0 * MARGIN) / (HEIGHTS.len() as f32 + (HEIGHTS.len() - 1) as f32 * 0.6);
    let radius = bar / 2.0;
    let inside = |x: f32, y: f32| {
        HEIGHTS.iter().enumerate().any(|(i, height)| {
            let center = MARGIN + radius + i as f32 * bar * 1.6;
            let half = height * (0.5 - MARGIN) - radius;
            let dy = ((y - 0.5).abs() - half).max(0.0);
            let dx = x - center;
            dx * dx + dy * dy <= radius * radius
        })
    };
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            let mut hits = 0;
            for sy in 0..SUB {
                for sx in 0..SUB {
                    let x = (px as f32 + (sx as f32 + 0.5) / SUB as f32) / size as f32;
                    let y = (py as f32 + (sy as f32 + 0.5) / SUB as f32) / size as f32;
                    hits += u32::from(inside(x, y));
                }
            }
            let alpha = hits as f32 / (SUB * SUB) as f32 * opacity;
            rgba.extend_from_slice(&color);
            rgba.push((alpha * 255.0).round() as u8);
        }
    }
    rgba
}

/// A Windows icon file holding the icon at each of `sizes` (at most 256).
#[cfg_attr(not(test), allow(dead_code))]
pub fn ico(sizes: &[u32], color: [u8; 3]) -> Vec<u8> {
    // Each image is a bottom-up 32-bit bitmap followed by a 1-bit mask
    // (all clear: the alpha channel decides), its header giving twice the
    // height for the two.
    let images: Vec<Vec<u8>> = sizes
        .iter()
        .map(|&size| {
            let rgba = icon_rgba(size, color, 1.0);
            let mask_row = size.div_ceil(32) * 4;
            let mut image = Vec::new();
            for value in [40, size, size * 2] {
                image.extend_from_slice(&value.to_le_bytes());
            }
            image.extend_from_slice(&1u16.to_le_bytes()); // planes
            image.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
            image.extend_from_slice(&[0; 24]); // no compression, sizes and palette unset
            for row in rgba.chunks_exact(size as usize * 4).rev() {
                for pixel in row.chunks_exact(4) {
                    image.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
                }
            }
            image.resize(image.len() + (mask_row * size) as usize, 0);
            image
        })
        .collect();
    let mut file = Vec::new();
    for value in [0u16, 1, sizes.len() as u16] {
        file.extend_from_slice(&value.to_le_bytes());
    }
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (&size, image) in sizes.iter().zip(&images) {
        let side = if size >= 256 { 0 } else { size as u8 };
        file.extend_from_slice(&[side, side, 0, 0]);
        file.extend_from_slice(&1u16.to_le_bytes());
        file.extend_from_slice(&32u16.to_le_bytes());
        file.extend_from_slice(&(image.len() as u32).to_le_bytes());
        file.extend_from_slice(&offset.to_le_bytes());
        offset += image.len() as u32;
    }
    for image in images {
        file.extend_from_slice(&image);
    }
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha_at(rgba: &[u8], size: u32, x: u32, y: u32) -> u8 {
        rgba[((y * size + x) * 4 + 3) as usize]
    }

    #[test]
    fn the_icon_is_bars_on_a_clear_background() {
        let size = 32;
        let rgba = icon_rgba(size, ON_COLOR, 1.0);
        assert_eq!(rgba.len(), (size * size * 4) as usize);
        // Corners are clear, the middle of the tallest bar is solid.
        assert_eq!(alpha_at(&rgba, size, 0, 0), 0);
        assert_eq!(alpha_at(&rgba, size, size - 1, size - 1), 0);
        assert_eq!(alpha_at(&rgba, size, size / 2, size / 2), 255);
        // The tallest bar reaches higher than the outer ones.
        let solid_rows = |x: u32| (0..size).filter(|&y| alpha_at(&rgba, size, x, y) > 128).count();
        let outer = (0..size / 4).map(solid_rows).max().unwrap();
        assert!(solid_rows(size / 2) > outer + 6);
        // Mirror image left to right.
        for y in 0..size {
            for x in 0..size {
                let a = alpha_at(&rgba, size, x, y) as i32;
                let b = alpha_at(&rgba, size, size - 1 - x, y) as i32;
                assert!((a - b).abs() <= 1, "({x}, {y}): {a} vs {b}");
            }
        }
    }

    #[test]
    fn a_dimmed_icon_keeps_its_shape() {
        let full = icon_rgba(18, [0, 0, 0], 1.0);
        let dim = icon_rgba(18, [0, 0, 0], 0.5);
        for (a, b) in full.chunks_exact(4).zip(dim.chunks_exact(4)) {
            assert!((a[3] as f32 * 0.5 - b[3] as f32).abs() <= 1.0);
        }
    }

    #[test]
    fn an_icon_file_holds_every_size() {
        let u16_at = |b: &[u8], i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        let u32_at = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let sizes = [16, 32, 256];
        let file = ico(&sizes, ON_COLOR);
        assert_eq!((u16_at(&file, 0), u16_at(&file, 2), u16_at(&file, 4)), (0, 1, 3));
        let mut end = 6 + 16 * sizes.len();
        for (i, &size) in sizes.iter().enumerate() {
            let entry = 6 + 16 * i;
            assert_eq!(file[entry] as u32, size % 256);
            assert_eq!(u16_at(&file, entry + 6), 32);
            let (length, offset) = (u32_at(&file, entry + 8) as usize, u32_at(&file, entry + 12) as usize);
            assert_eq!(offset, end, "images follow each other");
            let side = size as usize;
            assert_eq!(length, 40 + side * side * 4 + side.div_ceil(32) * 4 * side);
            let image = &file[offset..offset + length];
            assert_eq!(
                (u32_at(image, 0), u32_at(image, 4), u32_at(image, 8)),
                (40, size, size * 2)
            );
            // Pixels are BGRA; the middle one is (mostly) covered.
            let middle = 40 + (side / 2 * side + side / 2) * 4;
            assert!(image[middle + 3] > 128);
            assert_eq!(&image[middle..middle + 3], &[ON_COLOR[2], ON_COLOR[1], ON_COLOR[0]]);
            assert_eq!(
                &image[40..44],
                &[ON_COLOR[2], ON_COLOR[1], ON_COLOR[0], 0],
                "corner is clear"
            );
            end += length;
        }
        assert_eq!(file.len(), end);
    }
}
