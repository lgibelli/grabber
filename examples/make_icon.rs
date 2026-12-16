//! Draws Grabber's icon into packaging/icons, in every size the installers
//! and the window need:
//!
//!     cargo run --release --example make_icon
//!
//! A rounded indigo square (inset, as macOS icons are) with a white arrow
//! dropping into a tray. Drawn from shapes, so it's sharp at any size.

use image::codecs::ico::{IcoEncoder, IcoFrame};
use image::imageops::{FilterType, resize};
use image::{ExtendedColorType, Rgba, RgbaImage};
use std::fs::{self, File};
use std::path::Path;

const SIZE: u32 = 1024;
/// Samples per pixel along each axis, for smooth edges.
const SAMPLES: u32 = 4;

fn main() {
    let icon = draw();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("packaging/icons");
    fs::create_dir_all(&dir).unwrap();
    icon.save(dir.join("icon.png")).unwrap();
    // The PNGs cargo-packager makes the macOS .icns and the Linux icons from
    // (@2x: Retina), and the window's own icon (256x256).
    for (name, px) in [("32x32.png", 32), ("128x128.png", 128), ("128x128@2x.png", 256), ("256x256.png", 256), ("512x512.png", 512)] {
        resize(&icon, px, px, FilterType::Lanczos3).save(dir.join(name)).unwrap();
    }
    // Windows: the executable's, the installers' and the shortcuts' icon.
    let frames: Vec<IcoFrame> = [16, 24, 32, 48, 64, 128, 256]
        .iter()
        .map(|&px| {
            let small = resize(&icon, px, px, FilterType::Lanczos3);
            IcoFrame::as_png(small.as_raw(), px, px, ExtendedColorType::Rgba8).unwrap()
        })
        .collect();
    IcoEncoder::new(File::create(dir.join("icon.ico")).unwrap()).encode_images(&frames).unwrap();
    println!("Wrote the icons to {}", dir.display());
}

fn draw() -> RgbaImage {
    let mut img = RgbaImage::new(SIZE, SIZE);
    let top = [0x81, 0x8C, 0xF8];
    let bottom = [0x4F, 0x46, 0xE5];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let (mut tile, mut glyph) = (0.0f32, 0.0f32);
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let u = (x as f32 + (sx as f32 + 0.5) / SAMPLES as f32) / SIZE as f32;
                    let v = (y as f32 + (sy as f32 + 0.5) / SAMPLES as f32) / SIZE as f32;
                    if in_tile(u, v) {
                        tile += 1.0;
                        if in_glyph(u, v) {
                            glyph += 1.0;
                        }
                    }
                }
            }
            let n = (SAMPLES * SAMPLES) as f32;
            let (tile, glyph) = (tile / n, glyph / n);
            if tile == 0.0 {
                continue;
            }
            let t = y as f32 / SIZE as f32;
            let bg: Vec<f32> = (0..3).map(|i| top[i] as f32 + (bottom[i] as f32 - top[i] as f32) * t).collect();
            // White glyph over the gradient, by the share of samples it covers.
            let mix = if tile > 0.0 { glyph / tile } else { 0.0 };
            let c = |i: usize| (bg[i] + (255.0 - bg[i]) * mix).round() as u8;
            img.put_pixel(x, y, Rgba([c(0), c(1), c(2), (tile * 255.0).round() as u8]));
        }
    }
    img
}

/// The rounded square: 824 of 1024, as Apple's icon grid has it.
fn in_tile(u: f32, v: f32) -> bool {
    rounded_rect(u, v, 0.0977, 0.0977, 0.9023, 0.9023, 0.18)
}

fn in_glyph(u: f32, v: f32) -> bool {
    // The arrow's shaft and head.
    let shaft = rounded_rect(u, v, 0.445, 0.25, 0.555, 0.56, 0.03);
    let head = in_triangle(u, v, (0.30, 0.47), (0.70, 0.47), (0.50, 0.66));
    // The tray: a bar with raised ends.
    let tray = rounded_rect(u, v, 0.28, 0.70, 0.72, 0.76, 0.03)
        || rounded_rect(u, v, 0.28, 0.61, 0.34, 0.76, 0.03)
        || rounded_rect(u, v, 0.66, 0.61, 0.72, 0.76, 0.03);
    shaft || head || tray
}

fn rounded_rect(u: f32, v: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> bool {
    if u < x0 || u > x1 || v < y0 || v > y1 {
        return false;
    }
    let cx = u.clamp(x0 + r, x1 - r);
    let cy = v.clamp(y0 + r, y1 - r);
    (u - cx).powi(2) + (v - cy).powi(2) <= r * r
}

fn in_triangle(u: f32, v: f32, a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> bool {
    let side = |p: (f32, f32), q: (f32, f32)| (q.0 - p.0) * (v - p.1) - (q.1 - p.1) * (u - p.0);
    let (d1, d2, d3) = (side(a, b), side(b, c), side(c, a));
    let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(neg && pos)
}
