//! Draws the tray icon at the taskbar's actual DPI pixel size (16 px at 100%,
//! 24 px at 150%, 32 px at 200%) with pixel-aligned proportional digits, a thin
//! contrasting frame that separates it from a matching-color taskbar, a crisp
//! supersampled umbrella for rain, and a corner badge when data is stale.

use tray_icon::Icon;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows::Win32::UI::WindowsAndMessaging::SM_CXSMICON;

/// Actual small-icon pixel size for the current system DPI (16 at 100%, 24 at 150%, 32 at 200%).
pub fn tray_icon_size() -> u32 {
    unsafe {
        let dpi = GetDpiForSystem().max(96);
        let px = GetSystemMetricsForDpi(SM_CXSMICON, dpi);
        (px.clamp(16, 64)) as u32
    }
}

fn background(celsius_equiv: f64) -> [u8; 3] {
    match celsius_equiv {
        t if t <= 0.0 => [52, 101, 190],
        t if t < 15.0 => [20, 140, 160],
        t if t < 25.0 => [46, 150, 80],
        t if t < 32.0 => [222, 130, 20],
        _ => [200, 55, 45],
    }
}

/// Signed distance to a rounded square covering [0, size] x [0, size].
/// Negative inside, 0 on boundary, positive outside.
fn rounded_square_sdf(x: f32, y: f32, size: f32, r: f32) -> f32 {
    let half = size * 0.5;
    let qx = (x - half).abs() - (half - r);
    let qy = (y - half).abs() - (half - r);
    let out = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    out + inside - r
}

fn blend_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t).round() as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t).round() as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t).round() as u8,
    ]
}

fn blend_pixel(px: &mut [u8], size: usize, x: usize, y: usize, rgb: [u8; 3], alpha: f32) {
    if x >= size || y >= size || alpha <= 0.0 {
        return;
    }
    let a = alpha.clamp(0.0, 1.0);
    let i = (y * size + x) * 4;
    if px[i + 3] == 0 {
        px[i] = rgb[0];
        px[i + 1] = rgb[1];
        px[i + 2] = rgb[2];
        px[i + 3] = (a * 255.0).round() as u8;
    } else {
        px[i] = (px[i] as f32 * (1.0 - a) + rgb[0] as f32 * a).round() as u8;
        px[i + 1] = (px[i + 1] as f32 * (1.0 - a) + rgb[1] as f32 * a).round() as u8;
        px[i + 2] = (px[i + 2] as f32 * (1.0 - a) + rgb[2] as f32 * a).round() as u8;
        px[i + 3] = ((px[i + 3] as f32 + (255.0 - px[i + 3] as f32) * a).round() as u8).min(255);
    }
}

/// Compact 4x7 proportional pixel glyphs (used for 3-char strings at 16px).
fn glyph_small(c: char) -> (usize, &'static [u8]) {
    match c {
        '0' => (4, &[0b0110, 0b1001, 0b1001, 0b1001, 0b1001, 0b1001, 0b0110]),
        '1' => (2, &[0b01, 0b11, 0b01, 0b01, 0b01, 0b01, 0b01]),
        '2' => (4, &[0b0110, 0b1001, 0b0001, 0b0010, 0b0100, 0b1000, 0b1111]),
        '3' => (4, &[0b1110, 0b0001, 0b0001, 0b0110, 0b0001, 0b0001, 0b1110]),
        '4' => (4, &[0b0010, 0b0110, 0b1010, 0b1010, 0b1111, 0b0010, 0b0010]),
        '5' => (4, &[0b1111, 0b1000, 0b1110, 0b0001, 0b0001, 0b1001, 0b0110]),
        '6' => (4, &[0b0110, 0b1000, 0b1110, 0b1001, 0b1001, 0b1001, 0b0110]),
        '7' => (4, &[0b1111, 0b0001, 0b0010, 0b0010, 0b0100, 0b0100, 0b0100]),
        '8' => (4, &[0b0110, 0b1001, 0b1001, 0b0110, 0b1001, 0b1001, 0b0110]),
        '9' => (4, &[0b0110, 0b1001, 0b1001, 0b0111, 0b0001, 0b0010, 0b1100]),
        '-' => (3, &[0b000, 0b000, 0b000, 0b111, 0b000, 0b000, 0b000]),
        _ => (0, &[]),
    }
}

/// Crisp 5x9 proportional pixel glyphs (used for 1-2 chars at 16px, 3 chars at 24px, 2x at 32px).
fn glyph_med(c: char) -> (usize, &'static [u8]) {
    match c {
        '0' => (5, &[0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110]),
        '1' => (3, &[0b010, 0b110, 0b010, 0b010, 0b010, 0b010, 0b010, 0b010, 0b111]),
        '2' => (5, &[0b01110, 0b10001, 0b00001, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111]),
        '3' => (5, &[0b01110, 0b10001, 0b00001, 0b00001, 0b00110, 0b00001, 0b00001, 0b10001, 0b01110]),
        '4' => (5, &[0b00010, 0b00110, 0b01010, 0b10010, 0b10010, 0b11111, 0b00010, 0b00010, 0b00010]),
        '5' => (5, &[0b11111, 0b10000, 0b10000, 0b11110, 0b00001, 0b00001, 0b00001, 0b10001, 0b01110]),
        '6' => (5, &[0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110]),
        '7' => (5, &[0b11111, 0b00001, 0b00010, 0b00010, 0b00100, 0b00100, 0b01000, 0b01000, 0b01000]),
        '8' => (5, &[0b01110, 0b10001, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b10001, 0b01110]),
        '9' => (5, &[0b01110, 0b10001, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b00100, 0b01100]),
        '-' => (3, &[0b000, 0b000, 0b000, 0b000, 0b111, 0b000, 0b000, 0b000, 0b000]),
        _ => (0, &[]),
    }
}

/// Bold 7x13 proportional pixel glyphs (2px thick stems; used for 1-2 chars at 24px and 3 chars at 32px).
fn glyph_large(c: char) -> (usize, &'static [u8]) {
    match c {
        '0' => (7, &[
            0b0111110, 0b1111111, 0b1100011, 0b1100011, 0b1100011, 0b1100011, 0b1100011,
            0b1100011, 0b1100011, 0b1100011, 0b1100011, 0b1111111, 0b0111110,
        ]),
        '1' => (5, &[
            0b00110, 0b01110, 0b11110, 0b10110, 0b00110, 0b00110, 0b00110,
            0b00110, 0b00110, 0b00110, 0b00110, 0b11111, 0b11111,
        ]),
        '2' => (7, &[
            0b0111110, 0b1111111, 0b1100011, 0b0000011, 0b0000011, 0b0000110, 0b0001100,
            0b0011000, 0b0110000, 0b1100000, 0b1100000, 0b1111111, 0b1111111,
        ]),
        '3' => (7, &[
            0b0111110, 0b1111111, 0b1100011, 0b0000011, 0b0000011, 0b0011110, 0b0011110,
            0b0000011, 0b0000011, 0b0000011, 0b1100011, 0b1111111, 0b0111110,
        ]),
        '4' => (7, &[
            0b0001110, 0b0011110, 0b0110110, 0b0110110, 0b1100110, 0b1100110, 0b1100110,
            0b1111111, 0b1111111, 0b0000110, 0b0000110, 0b0000110, 0b0000110,
        ]),
        '5' => (7, &[
            0b1111111, 0b1111111, 0b1100000, 0b1100000, 0b1111110, 0b1111111, 0b0000011,
            0b0000011, 0b0000011, 0b0000011, 0b1100011, 0b1111111, 0b0111110,
        ]),
        '6' => (7, &[
            0b0011110, 0b0111110, 0b1100000, 0b1100000, 0b1111110, 0b1111111, 0b1100011,
            0b1100011, 0b1100011, 0b1100011, 0b1100011, 0b1111111, 0b0111110,
        ]),
        '7' => (7, &[
            0b1111111, 0b1111111, 0b0000011, 0b0000110, 0b0000110, 0b0001100, 0b0001100,
            0b0011000, 0b0011000, 0b0110000, 0b0110000, 0b0110000, 0b0110000,
        ]),
        '8' => (7, &[
            0b0111110, 0b1111111, 0b1100011, 0b1100011, 0b1100011, 0b0111110, 0b0111110,
            0b1100011, 0b1100011, 0b1100011, 0b1100011, 0b1111111, 0b0111110,
        ]),
        '9' => (7, &[
            0b0111110, 0b1111111, 0b1100011, 0b1100011, 0b1100011, 0b1100011, 0b1111111,
            0b0111111, 0b0000011, 0b0000011, 0b0000110, 0b0111100, 0b0111000,
        ]),
        '-' => (5, &[
            0, 0, 0, 0, 0, 0b11111, 0b11111, 0, 0, 0, 0, 0, 0,
        ]),
        _ => (0, &[]),
    }
}

/// Draws a supersampled white umbrella centered inside the tile at any pixel size.
fn draw_umbrella(px: &mut [u8], size: usize) {
    let s = size as f32;
    let r = (s * 0.20).clamp(2.5, 10.0);
    // Work in normalized 0..64 coordinates so proportions stay identical at 16, 24, 32, 64 px.
    let (cx, cy, rx, ry) = (32.0f32, 32.0f32, 23.0f32, 12.0f32);
    for y in 0..size {
        for x in 0..size {
            let mut hits = 0u32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let px_x = x as f32 + (sx as f32 + 0.5) * 0.25;
                    let px_y = y as f32 + (sy as f32 + 0.5) * 0.25;
                    if rounded_square_sdf(px_x, px_y, s, r) > -1.0 {
                        continue;
                    }
                    let fx = px_x * 64.0 / s;
                    let fy = px_y * 64.0 / s;
                    let dome = fy <= cy
                        && ((fx - cx) / rx).powi(2) + ((fy - cy) / ry).powi(2) <= 1.0;
                    // Three scalloped panels along the canopy bottom.
                    let panel = fy >= cy
                        && [20.5f32, cx, 43.5]
                            .iter()
                            .any(|p| (fx - p).powi(2) + (fy - cy).powi(2) <= 40.0);
                    let tip = (fx - cx).abs() <= 2.4 && (15.5..=21.0).contains(&fy);
                    let stem = (fx - cx).abs() <= 2.6 && (31.5..=50.5).contains(&fy);
                    let (hx, hy) = (fx - 25.0, fy - 45.5);
                    let hook = fx >= 23.0 && fx <= 34.6 && fy >= 45.5 && {
                        let d = (hx * hx + hy * hy).sqrt();
                        (3.8..=8.8).contains(&d)
                    };
                    if dome || panel || tip || stem || hook {
                        hits += 1;
                    }
                }
            }
            if hits > 0 {
                blend_pixel(px, size, x, y, [255, 255, 255], hits as f32 / 16.0);
            }
        }
    }
}

fn stale_badge_geom(size: usize) -> (f32, f32, f32, f32) {
    let s = size as f32;
    let r_dot = (s * 0.115).max(1.5);
    let r_ring = r_dot + (s * 0.045).max(0.85);
    let cx = s - r_ring;
    let cy = r_ring;
    (cx, cy, r_dot, r_ring)
}

/// Draws a crisp amber corner badge when data is stale/offline, scaled to `size`.
fn draw_stale_badge(px: &mut [u8], size: usize) {
    let (cx, cy, r_dot, r_ring) = stale_badge_geom(size);
    for y in 0..size {
        for x in 0..size {
            let mut dot_hits = 0u32;
            let mut ring_hits = 0u32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let fx = x as f32 + (sx as f32 + 0.5) * 0.25 - cx;
                    let fy = y as f32 + (sy as f32 + 0.5) * 0.25 - cy;
                    let d = (fx * fx + fy * fy).sqrt();
                    if d <= r_dot {
                        dot_hits += 1;
                    } else if d <= r_ring {
                        ring_hits += 1;
                    }
                }
            }
            if ring_hits > 0 {
                blend_pixel(px, size, x, y, [24, 24, 28], ring_hits as f32 / 16.0);
            }
            if dot_hits > 0 {
                blend_pixel(px, size, x, y, [245, 190, 50], dot_hits as f32 / 16.0);
            }
        }
    }
}

/// Chooses the sharpest integer-aligned bitmap glyph set and scale that fits inside `inner`
/// (and clears the top-right stale badge when `stale` is true).
fn draw_digits(px: &mut [u8], size: usize, text: &str, stale: bool) {
    let border = (size as f32 / 24.0).round().max(1.0) as usize;
    let inner = size.saturating_sub(border * 2 + 2);
    let (bcx, bcy, _, bring) = stale_badge_geom(size);
    let clears_badge = |x0: usize, y0: usize, w: usize, h: usize| -> bool {
        if !stale {
            return true;
        }
        // Check closest point of the digit bounding box to the badge circle center.
        let near_x = bcx.clamp(x0 as f32, (x0 + w) as f32);
        let near_y = bcy.clamp(y0 as f32, (y0 + h) as f32);
        let dx = near_x - bcx;
        let dy = near_y - bcy;
        (dx * dx + dy * dy).sqrt() >= bring + 0.35
    };
    let place = |total_w: usize, total_h: usize| -> (usize, usize) {
        let mut x0 = size.saturating_sub(total_w) / 2;
        let mut y0 = size.saturating_sub(total_h) / 2;
        if stale {
            // Try nudging down-left within the safe border to maximize size while clearing the badge.
            let min_x = border + 1;
            let max_y = size.saturating_sub(border + 1 + total_h);
            if !clears_badge(x0, y0, total_w, total_h) {
                let nx = x0.saturating_sub(2).max(min_x);
                let ny = (y0 + 2).min(max_y);
                if clears_badge(nx, ny, total_w, total_h) {
                    x0 = nx;
                    y0 = ny;
                } else {
                    x0 = min_x;
                    y0 = max_y;
                }
            }
        }
        (x0, y0)
    };

    type FontFn = fn(char) -> (usize, &'static [u8]);
    // Keep visual height consistent across 1-2 digit numbers (e.g. "24" and "-5" match at 32px).
    let candidates: [(FontFn, usize, usize, usize); 5] = [
        (glyph_med, 9, 2, 2),
        (glyph_large, 13, 1, 2),
        (glyph_large, 13, 1, 1),
        (glyph_med, 9, 1, 1),
        (glyph_small, 7, 1, 1),
    ];

    let mut chosen = (glyph_small as FontFn, 7usize, 1usize, 1usize);
    for (font, h, scale, gap) in candidates {
        let glyphs: Vec<(usize, &'static [u8])> = text.chars().map(font).collect();
        let total_w: usize = glyphs.iter().map(|(w, _)| w * scale).sum::<usize>()
            + gap * glyphs.len().saturating_sub(1);
        let total_h = h * scale;
        if total_w <= inner && total_h <= inner {
            let (x0, y0) = place(total_w, total_h);
            if clears_badge(x0, y0, total_w, total_h) {
                chosen = (font, h, scale, gap);
                break;
            }
        }
    }

    let (font, h, scale, gap) = chosen;
    let glyphs: Vec<(usize, &'static [u8])> = text.chars().map(font).collect();
    let total_w: usize = glyphs.iter().map(|(w, _)| w * scale).sum::<usize>()
        + gap * glyphs.len().saturating_sub(1);
    let total_h = h * scale;
    let (mut x_cursor, y0) = place(total_w, total_h);

    for (gw, rows) in glyphs {
        for (row, &bits) in rows.iter().enumerate() {
            for col in 0..gw {
                if bits & (1 << (gw - 1 - col)) == 0 {
                    continue;
                }
                let gx = x_cursor + col * scale;
                let gy = y0 + row * scale;
                for dy in 0..scale {
                    for dx in 0..scale {
                        let (tx, ty) = (gx + dx, gy + dy);
                        if tx < size && ty < size {
                            let i = (ty * size + tx) * 4;
                            px[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
                        }
                    }
                }
            }
        }
        x_cursor += gw * scale + gap;
    }
}

/// Renders the tray icon at an explicit pixel size and taskbar theme.
pub fn render_at(
    temp: f64,
    celsius: bool,
    rain_likely: bool,
    stale: bool,
    light_taskbar: bool,
    size: u32,
) -> (Vec<u8>, u32, u32) {
    let size = size.clamp(16, 64) as usize;
    let mut bg = background(if celsius { temp } else { (temp - 32.0) / 1.8 });
    if stale {
        // Desaturate and dim when offline so stale values do not read as live.
        for c in &mut bg {
            *c = ((*c as u16 * 55 + 90 * 45) / 100) as u8;
        }
    }
    // Thin frame color that separates a colored tile from a matching-color taskbar.
    let border_rgb = if light_taskbar {
        blend_rgb(bg, [15, 20, 28], 0.42)
    } else {
        blend_rgb(bg, [255, 255, 255], 0.62)
    };
    let s = size as f32;
    let radius = (s * 0.20).clamp(2.5, 10.0);
    let border_w = (s / 24.0).clamp(1.0, 1.5);
    let mut px = vec![0u8; size * size * 4];

    for y in 0..size {
        for x in 0..size {
            let mut inside_hits = 0u32;
            let mut border_hits = 0u32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let fx = x as f32 + (sx as f32 + 0.5) * 0.25;
                    let fy = y as f32 + (sy as f32 + 0.5) * 0.25;
                    let d = rounded_square_sdf(fx, fy, s, radius);
                    if d <= 0.0 {
                        inside_hits += 1;
                        if d >= -border_w {
                            border_hits += 1;
                        }
                    }
                }
            }
            if inside_hits > 0 {
                let b_ratio = border_hits as f32 / inside_hits as f32;
                let rgb = blend_rgb(bg, border_rgb, b_ratio);
                let a = (inside_hits as f32 / 16.0 * 255.0).round() as u8;
                let i = (y * size + x) * 4;
                px[i..i + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], a]);
            }
        }
    }

    if rain_likely {
        draw_umbrella(&mut px, size);
    } else {
        let text = crate::weather::fmt_temp0(temp);
        draw_digits(&mut px, size, &text, stale);
    }

    if stale {
        draw_stale_badge(&mut px, size);
    }
    (px, size as u32, size as u32)
}

pub fn render(temp: f64, celsius: bool, rain_likely: bool, stale: bool) -> (Vec<u8>, u32, u32) {
    render_at(
        temp,
        celsius,
        rain_likely,
        stale,
        crate::autostart::taskbar_is_light(),
        tray_icon_size(),
    )
}

pub fn temperature_icon(temp: f64, celsius: bool, rain_likely: bool, stale: bool) -> Option<Icon> {
    let (px, w, h) = render(temp, celsius, rain_likely, stale);
    Icon::from_rgba(px, w, h).ok()
}

/// The icon bundled into the EXE by build.rs (resource id 1).
pub fn app_icon() -> Option<Icon> {
    let sz = tray_icon_size();
    Icon::from_resource(1, Some((sz, sz))).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_crisp_digits_at_all_dpi_sizes_and_widths() {
        for size in [16u32, 24, 32] {
            for t in [-15.0, -5.0, -0.4, 0.0, 7.0, 24.0, 72.4, 104.0, 123.0] {
                let (px, w, h) = render_at(t, false, false, false, false, size);
                assert_eq!((w, h), (size, size));
                assert_eq!(px.len(), (w * h * 4) as usize);
                assert!(
                    px.chunks(4).any(|p| p == [255, 255, 255, 255]),
                    "no pure-white digits drawn for {t} at {size}px"
                );
            }
        }
    }

    #[test]
    fn border_differs_from_interior_to_separate_matching_taskbar() {
        for size in [16u32, 24, 32] {
            for light in [false, true] {
                let (px, w, _) = render_at(-2.0, true, false, false, light, size);
                let edge_i = ((w / 2) as usize) * 4; // top edge middle pixel (on the frame)
                let inner_i = ((2 * w + w / 2) as usize) * 4;
                assert_ne!(
                    &px[edge_i..edge_i + 3],
                    &px[inner_i..inner_i + 3],
                    "border must contrast with tile interior at {size}px light={light}"
                );
            }
        }
    }

    #[test]
    fn rain_replaces_the_digits_with_an_umbrella_at_every_size() {
        for size in [16u32, 24, 32] {
            let (px, w, _) = render_at(20.0, true, true, false, false, size);
            let mid = (w / 2) as usize;
            let canopy_y = (w * 25 / 64) as usize;
            let stem_y = (w * 42 / 64) as usize;
            let is_bright = |x: usize, y: usize| {
                let i = (y * w as usize + x) * 4;
                px[i] > 200 && px[i + 1] > 200 && px[i + 2] > 200
            };
            assert!(is_bright(mid, canopy_y), "no canopy at {size}px");
            assert!(is_bright(mid, stem_y), "no stem at {size}px");
        }
    }

    #[test]
    fn stale_adds_warning_badge() {
        for size in [16u32, 24, 32] {
            let (fresh, ..) = render_at(-2.0, true, false, false, false, size);
            let (stale, ..) = render_at(-2.0, true, false, true, false, size);
            assert_ne!(fresh, stale);
            assert!(
                stale.chunks(4).any(|p| p[0] > 220 && p[1] > 160 && p[2] < 80),
                "no amber stale badge drawn at {size}px"
            );
            // At 24px and 32px, no pure-white digit pixel should intersect the badge circle.
            if size >= 24 {
                let (cx, cy, _, r_ring) = stale_badge_geom(size as usize);
                let mut overlap = false;
                for y in 0..size as usize {
                    for x in 0..size as usize {
                        let i = (y * size as usize + x) * 4;
                        if stale[i..i + 4] == [255, 255, 255, 255] {
                            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                            if d < r_ring {
                                overlap = true;
                            }
                        }
                    }
                }
                assert!(!overlap, "stale badge overlapped digits at {size}px");
            }
        }
    }
}
