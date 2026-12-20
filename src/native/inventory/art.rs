//! Bounded local artwork. No image URLs from the network or local file paths
//! reach Rune. User-chosen files are reduced to a small self-contained PNG.

use super::*;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use rune::{Icon, Pixels, SurfaceFit, image};
use std::{cell::RefCell, collections::VecDeque, fmt::Write};

pub(super) const COLORS: [(&str, &str, u32); 8] = [
    ("", "Automatic", 0x9ca3af),
    ("blue", "Blue", 0x7dd3fc),
    ("green", "Green", 0x86efac),
    ("rose", "Rose", 0xf9a8d4),
    ("amber", "Amber", 0xfcd34d),
    ("violet", "Violet", 0xc4b5fd),
    ("cyan", "Cyan", 0x67e8f9),
    ("coral", "Coral", 0xfda4af),
];

// Match the original card colours and curves across upgrades and renames.
fn hash(value: &str) -> u32 {
    value
        .encode_utf16()
        .fold(2166136261, |h, c| (h ^ u32::from(c)).wrapping_mul(16777619))
}

pub(super) fn custom(value: &str) -> Option<u32> {
    let raw = value.strip_prefix('#')?;
    if raw.len() != 6 || !raw.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(raw, 16).ok()
}

pub(crate) fn tone(seed: &str, color: &str) -> u32 {
    if let Some(rgb) = custom(color) {
        return rgb;
    }
    let palette = &COLORS[1..];
    palette
        .iter()
        .find(|item| item.0 == color)
        .unwrap_or(&palette[hash(seed) as usize % palette.len()])
        .2
}

pub(super) fn blend(a: u32, b: u32, weight: u32) -> u32 {
    let component = |shift: u32| {
        let (a, b) = ((a >> shift) & 255, (b >> shift) & 255);
        ((a * (100 - weight) + b * weight + 50) / 100) << shift
    };
    component(16) | component(8) | component(0)
}

pub(super) fn ink(rgb: u32) -> u32 {
    // A custom colour can be black. Only the artwork uses the unmodified RGB.
    let lightness = (rgb >> 16) * 299 + ((rgb >> 8) & 255) * 587 + (rgb & 255) * 114;
    let strength = if lightness >= 182000 {
        14
    } else {
        ((182000 - lightness) * 100 / (255000 - lightness)).max(14)
    };
    blend(rgb, 0xffffff, strength)
}

// These are fixed line drawings in the same 24-point coordinate system as
// the native rail. Keys mirror the values accepted by the profile service.
macro_rules! mark {
    ($id:literal,$name:literal,$path:literal) => { ($id,$name, Icon {
        name:concat!("a0-instance-", $id),
        view:24.,
        body:concat!(r#"<path fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" d=""#, $path,r#""/>"#),
    }) };
}
pub(super) static ICONS: &[(&str, &str, Icon)] = &[
    (
        "",
        "Favicon",
        Icon::svg(
            "a0-instance-brand",
            include_str!("../../../app/assets/darkSymbol.svg"),
        ),
    ),
    mark!(
        "language",
        "Globe",
        "M22 12a10 10 0 1 0-20 0 10 10 0 1 0 20 0M2 12h20M12 2q-9 10 0 20 9-10 0-20"
    ),
    mark!(
        "smart_toy",
        "Agent",
        "M6 6h12q2 0 2 2v10q0 2-2 2H6q-2 0-2-2V8q0-2 2-2M12 6V2m-1 0h2M4 11H2v4h2m16-4h2v4h-2M8 11v1m8-1v1m-7 4h6"
    ),
    mark!(
        "psychology",
        "Mind",
        "M12 6a4 4 0 0 0-8 1 5 5 0 0 0 0 9 4 4 0 0 0 8 2V6a4 4 0 0 1 8 1 5 5 0 0 1 0 9 4 4 0 0 1-8 2M4 7l2 2m14-2-2 2M4 16l3-1m13 1-3-1M12 13 9 10m3 3 3-3"
    ),
    mark!(
        "terminal",
        "Terminal",
        "M4 5h16q1 0 1 1v12q0 1-1 1H4q-1 0-1-1V6q0-1 1-1M3 7h18M7 10l3 3-3 3m5 0h5"
    ),
    mark!(
        "rocket_launch",
        "Rocket",
        "M6 14Q11 2 21 3q1 10-11 15zM8 10l-3 1-3 4 4-1M14 16l-1 3-4 3 1-4M5 17l-3 5 5-3M17 9a2 2 0 1 0-4 0 2 2 0 1 0 4 0"
    ),
    mark!(
        "hub",
        "Network",
        "M15 12a3 3 0 1 0-6 0 3 3 0 1 0 6 0M12 9V6m2-2a2 2 0 1 0-4 0 2 2 0 1 0 4 0M9 11 6 10m0-1a2 2 0 1 0-4 0 2 2 0 1 0 4 0M15 11l3-1m4-1a2 2 0 1 0-4 0 2 2 0 1 0 4 0M10 15l-2 3m1 2a2 2 0 1 0-4 0 2 2 0 1 0 4 0M14 15l2 3m3 2a2 2 0 1 0-4 0 2 2 0 1 0 4 0"
    ),
    mark!(
        "science",
        "Lab",
        "M8 3h8M10 3v7L3 19q-1 2 2 2h14q3 0 2-2l-7-9V3M7 15h10"
    ),
    mark!("code", "Code", "M8 7l-5 5 5 5M16 7l5 5-5 5"),
    mark!(
        "memory",
        "Memory",
        "M5 5h14v14H5zM9 9h6v6H9zM8 2v3m4-3v3m4-3v3M8 19v3m4-3v3m4-3v3M2 8h3m-3 4h3m-3 4h3M19 8h3m-3 4h3m-3 4h3"
    ),
    mark!(
        "explore",
        "Compass",
        "M22 12a10 10 0 1 0-20 0 10 10 0 1 0 20 0M7 17l3-7 7-3-3 7zM12 12h.1"
    ),
    mark!("bolt", "Energy", "M13 2 4 14h7l-1 8 10-13h-8z"),
    mark!(
        "shield",
        "Shield",
        "M12 2l8 4v6q-1 7-8 10-7-3-8-10V6zM8 12l3 3 5-6"
    ),
    mark!(
        "auto_awesome",
        "Spark",
        "M10 6q1 7 8 8-7 1-8 8-1-7-8-8 7-1 8-8M18 2q1 3 4 4-3 1-4 4-1-3-4-4 3-1 4-4"
    ),
    mark!(
        "favorite",
        "Heart",
        "M12 21 4 13C-3 5 7 0 12 7 17 0 27 5 20 13z"
    ),
];

fn decode(data: &str, side: u32, max_bytes: usize) -> Option<(u32, u32, Vec<u8>)> {
    if data.len() > max_bytes.div_ceil(3) * 4 + 64 {
        return None;
    }
    let (mime, encoded) = data.strip_prefix("data:image/")?.split_once(";base64,")?;
    if !matches!(
        mime,
        "png" | "jpeg" | "gif" | "webp" | "svg+xml" | "x-icon" | "vnd.microsoft.icon"
    ) {
        return None;
    }
    let decoder = if encoded.ends_with('=') {
        STANDARD
    } else {
        STANDARD_NO_PAD
    };
    let bytes = decoder.decode(encoded).ok()?;
    if bytes.len() > max_bytes {
        return None;
    }
    let limits = image::ImageLimits::new()
        .with_max_encoded_bytes(max_bytes as u64)
        .with_max_source_side(8192)
        .with_max_source_pixels(24_000_000)
        .with_max_source_alloc(100 * 1024 * 1024)
        .with_max_side(side)
        .with_max_pixels(u64::from(side) * u64::from(side));
    if mime == "svg+xml" {
        image::svg_rgba_with_options(&bytes, &image::SvgRasterOptions::new(side).limits(limits))
            .ok()
    } else {
        image::raster_rgba_contain(&bytes, side, side, limits).ok()
    }
}

pub(super) fn thumbnail(data: &str) -> Option<String> {
    // 112px leaves room for a lossless RGBA image below the 64 KiB service budget.
    let (w, h, rgba) = decode(data, 112, 5 * 1024 * 1024)?;
    let png = image::encode_png_rgba8(w, h, &rgba).ok()?;
    (png.len() <= 64 * 1024).then(|| format!("data:image/png;base64,{}", STANDARD.encode(png)))
}

thread_local! {
    static IMAGES: RefCell<VecDeque<(String, Option<Pixels>)>> = const {RefCell::new(VecDeque::new())};
    static CONTOURS: RefCell<VecDeque<(u32, Pixels)>> = const {RefCell::new(VecDeque::new())};
}

pub(crate) fn emblem(id: &str, favicon: &str, size: f32, color: u32) -> El {
    let value = if id.is_empty() { favicon } else { id };
    if value.starts_with("data:image/") && value.len() <= 96 * 1024 {
        let image = IMAGES.with_borrow_mut(|cache| {
            if let Some((_, pixels)) = cache.iter().find(|(key, _)| key == value) {
                return pixels.clone();
            }
            let pixels =
                decode(value, 72, 64 * 1024).map(|(w, h, data)| Pixels::from_rgba(w, h, data));
            if cache.len() >= 64 {
                cache.pop_front();
            }
            cache.push_back((value.into(), pixels.clone()));
            pixels
        });
        if let Some(pixels) = image {
            return el()
                .size(size, size)
                .pixels_fit(&pixels, SurfaceFit::Fit)
                .a11y_hidden();
        }
    }
    let mark = ICONS.iter().find(|item| item.0 == id).unwrap_or(&ICONS[0]);
    icon(&mark.2, size).color(Color::srgb(color)).a11y_hidden()
}

// Each Instance has a stable silhouette. The SVG contains only numbers
// derived from its seed, never names, URLs, paths or uploaded markup.
fn contours(hash: u32) -> Option<Pixels> {
    let ridge = (169 + hash % 100) as f32;
    let crest = (7 + (hash >> 8) % 37) as f32;
    let rise = (hash >> 16) % 98;
    let bend = ((hash >> 24) % 4) as f32 - 1.5;
    let mut svg = String::from(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="106 0 234 128"><path fill="none" stroke="white" stroke-width="0.88" d=""#,
    );
    for i in 0..28 {
        let x = ridge + (i as f32 - 14.) * bend;
        let y = crest + i as f32 * 2.8;
        write!(
            &mut svg,
            "M0 {}C{} {} {} {y:.1} {x} {y:.1}C{} {y:.1} 325 {} 404 {}",
            98 + i,
            x - 96.,
            148 - 3 * i,
            x - 65.,
            x + 62.,
            118 - rise + i,
            rise + i * 2
        )
        .ok()?;
    }
    svg.push_str(r#""/></svg>"#);
    let (w, h, mut pixels) = image::svg_rgba(svg.as_bytes(), 432).ok()?;
    for (n, rgba) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        if rgba[3] == 0 {
            continue;
        }
        let u = ((n as u32 % w) as f32 / w as f32 - 0.77) / 0.79;
        let v = ((n as u32 / w) as f32 / h as f32 - 0.25) / 0.61;
        let weight = ((0.97 - u.hypot(v)) / 0.85).clamp(0., 1.);
        rgba[3] = (rgba[3] as f32 * weight) as u8;
    }
    Some(Pixels::from_rgba(w, h, pixels))
}

pub(crate) fn artwork(seed: &str, color: u32, w: f32, h: f32) -> El {
    let key = hash(seed);
    let wave = CONTOURS.with_borrow_mut(|cache| {
        if let Some((_, pixels)) = cache.iter().find(|(id, _)| *id == key) {
            return Some(pixels.clone());
        }
        let pixels = contours(key)?;
        if cache.len() >= 48 {
            cache.pop_front();
        }
        cache.push_back((key, pixels.clone()));
        Some(pixels)
    });
    let mut layer = el()
        .size(w, h)
        .clip_corners([11., 11., 0., 0.])
        .a11y_hidden()
        .linear_gradient(
            0.75,
            [
                (0., Color::srgb(PANEL)),
                (1., Color::srgb(blend(PANEL, color, 18))),
            ],
        )
        .child(el().absolute(0., 0.).size(w, h).linear_gradient(
            std::f32::consts::PI,
            [
                (0.2, Color::srgb(PANEL).alpha(0.)),
                (0.97, Color::srgb(PANEL)),
            ],
        ));
    if let Some(pixels) = wave {
        let offset = 108f32.min(w * 0.39);
        layer = layer.child(
            el().absolute(offset, 0.)
                .size(w - offset, h)
                .pixels(&pixels)
                .pixels_tint(Color::srgb(blend(color, 0xffffff, 14)).alpha(0.76)),
        );
    }
    layer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uploads_become_bounded_pngs_with_no_external_reference() {
        let raw = include_bytes!("../../../app/assets/darkSymbol.svg");
        let data = format!("data:image/svg+xml;base64,{}", STANDARD.encode(raw));
        let icon = thumbnail(&data).unwrap();
        assert!(icon.starts_with("data:image/png;base64,"));
        let (w, h, rgba) = decode(&icon, 64, 64 * 1024).unwrap();
        assert!(w <= 64 && h <= 64 && rgba.as_chunks::<4>().0.iter().any(|p| p[3] != 0));
        assert!(thumbnail("https://example.org/image.png").is_none());
        assert!(thumbnail("data:image/png;base64,AA==").is_none());
    }

    #[test]
    fn seed_and_custom_colours_survive_refresh() {
        assert_eq!(tone("seed", "#0C1020"), 0x0c1020);
        assert_eq!(tone("abc123", "blue"), 0x7dd3fc);
        assert_ne!(ink(0), 0);
        let a = contours(hash("abc123")).unwrap();
        assert!(a.rgba().as_chunks::<4>().0.iter().any(|p| p[3] > 100));
        assert_ne!(a.rgba(), contours(hash("xyz")).unwrap().rgba());
    }
}
