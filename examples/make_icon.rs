//! Draws Grabber's icon into packaging/icons, in every size the installers
//! and the window need:
//!
//!     cargo run --release --example make_icon
//!
//! A play button cut out of a download arrow, over a second arrowhead.

use image::codecs::ico::{IcoEncoder, IcoFrame};
use image::imageops::{FilterType, fast_blur, resize};
use image::{ExtendedColorType, GrayImage, Luma, Rgba, RgbaImage};
use std::fs::{self, File};
use std::path::Path;

const SIZE: u32 = 1024;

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

type Color = [f32; 3];
const WHITE: Color = [255.0; 3];
const SHADOW: Color = [5., 9., 13.];

fn mix(a: Color, b: Color, t: f32) -> Color {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t.clamp(0.0, 1.0))
}

// Distances in the 1024 px master are negative inside a shape. Fade over
// the pixel straddling its outline to antialias the edge.
fn coverage(distance: f32) -> f32 {
    (0.5 - distance).clamp(0.0, 1.0)
}

// An 824 px tile with slightly squared-off corners. The origin is at the
// top centre of the canvas for all the artwork.
fn tile(x: f32, y: f32) -> f32 {
    let u = (x.abs() - 150.0).max(0.0);
    let v = ((y - 512.0).abs() - 150.0).max(0.0);
    (u.powf(2.5) + v.powf(2.5)).powf(0.4) - 262.0
}

// Downward triangle with a base from (-w, 0) to (w, 0) and tip at (0, h).
// Mirror the left half, project onto the right edge, then round the corners
// by expanding the outline by radius.
fn triangle(x: f32, y: f32, w: f32, h: f32, radius: f32) -> f32 {
    let x = x.abs();
    let t = (((w - x) * w + y * h) / (w * w + h * h)).clamp(0.0, 1.0);
    let side = (x - w + w * t).hypot(y - h * t);
    let distance = if y < 0.0 && x < w {
        -y
    } else if y >= 0.0 && x * h + y * w < w * h {
        -y.min(side)
    } else {
        side
    };
    distance - radius
}

fn arrow(x: f32, y: f32) -> f32 {
    let u = (x.abs() - 90.0).max(0.0);
    let v = (302.0 - y).max(0.0);
    let stem = (u.hypot(v) - 72.0).max(y - 515.0);
    let head = triangle(x, y - 502.0, 236.0, 195.0, 40.0);
    // Swap axes for the right-facing play cutout.
    let play = triangle(y - 430.0, x + 56.0, 85.0, 147.0, 21.0);
    stem.min(head).max(-play)
}

fn lower_head(x: f32, y: f32) -> f32 {
    triangle(x, y - 600.0, 226.0, 188.0, 36.0)
}

fn glow(distance: f32, width: f32) -> f32 {
    (-(distance / width).powi(2)).exp()
}

fn background(x: f32, y: f32, edge: f32) -> Color {
    let base = mix([54., 62., 73.], [16., 19., 26.], (y - 100.) / 824.);
    let highlight = glow((x + 260.).hypot(y - 46.), 370.);
    let tint = glow((x - 380.).hypot(y - 949.), 465.);
    let mut color = mix(base, [113., 121., 130.], 0.7 * highlight);
    color = mix(color, [34., 39., 50.], 0.72 * tint);
    // Narrow highlight along the rim, strongest at the top.
    color = mix(color, SHADOW, 0.15 * glow(edge, 12.));
    mix(color, WHITE, (0.75 - y / 1450.) * glow(edge, 6.))
}

fn shadow(shape: fn(f32, f32) -> f32, offset: f32, blur: f32) -> GrayImage {
    let mask = GrayImage::from_fn(SIZE, SIZE, |i, j| {
        let d = shape(i as f32 - 511.5, j as f32 + 0.5 - offset);
        Luma([(coverage(d) * 255.).round() as u8])
    });
    fast_blur(&mask, blur)
}

fn draw() -> RgbaImage {
    let lower_shadow = shadow(lower_head, 22., 22.);
    let arrow_shadow = shadow(arrow, 24., 20.);
    let contact = shadow(arrow, 7., 5.);
    RgbaImage::from_fn(SIZE, SIZE, |i, j| {
        let x = i as f32 - 511.5;
        let y = j as f32 + 0.5;
        let edge = tile(x, y);
        let shade = |mask: &GrayImage| mask[(i, j)][0] as f32 / 255.;

        let mut color = background(x, y, edge);
        color = mix(color, SHADOW, 0.56 * shade(&lower_shadow));
        let accent = mix([0., 205., 161.], [119., 255., 206.], (y - 565.) / 235.);
        color = mix(color, accent, coverage(lower_head(x, y)));

        color = mix(color, SHADOW, 0.55 * shade(&arrow_shadow));
        color = mix(color, SHADOW, 0.22 * shade(&contact));
        let face = mix(WHITE, [225., 236., 235.], (y - 422.) / 320.);
        let bevel = mix(face, [163., 190., 188.], 0.7 * coverage(-arrow(x, y + 7.)));
        color = mix(color, bevel, coverage(arrow(x, y)));

        // Composite the tile over its shadow, keeping the outer margin transparent.
        let alpha = coverage(edge);
        let drop = 0.16 * glow(tile(x, y - 13.).max(0.), 24.);
        let opacity = alpha + (1.0 - alpha) * drop;
        if opacity < 0.5 / 255. {
            return Rgba([0; 4]);
        }
        let [r, g, b] = mix([7., 10., 18.], color, alpha / opacity).map(|c| c.round() as u8);
        Rgba([r, g, b, (opacity * 255.).round() as u8])
    })
}
