use anyhow::{Context, Result};
use image::Rgb;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ContentInsets {
    pub top_ratio: f32,
    pub bottom_ratio: f32,
}

impl ContentInsets {
    pub fn clamped(top_ratio: f32, bottom_ratio: f32) -> Self {
        Self {
            top_ratio: top_ratio.clamp(0.0, 0.45),
            bottom_ratio: bottom_ratio.clamp(0.0, 0.45),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VisualMetrics {
    pub width: u32,
    pub height: u32,
    /// RGB hex of the estimated outer desk/background color
    pub dominant_bg_hex: String,
    /// Fraction (0..1) of pixels in the full content viewport matching outer background
    pub content_uniform_ratio: f32,
    /// Fraction (0..1) of pixels in the bottom half of the viewport matching outer background
    pub bottom_half_uniform_ratio: f32,
    /// Fraction (0..1) of non-outer-background pixels in content viewport
    pub ink_density: f32,
    /// Color-agnostic gradient/edge density across the inner content region (0..1)
    pub content_edge_density: f32,
    /// Fraction (0..1) of high-contrast edges in bottom half (distinguishes real text from solid bg/card)
    pub bottom_edge_density: f32,
    /// Fraction (0..1) of inner content grid tiles with near-zero internal edge variance
    pub flat_tile_ratio: f32,
    /// Fraction (0..1) of bottom-half inner grid tiles with near-zero internal edge variance
    pub bottom_flat_tile_ratio: f32,
    /// Detected visual flags for this single frame
    pub flags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameDiffMetrics {
    /// True when the raw RGB byte buffers are 100% identical (fast-path short-circuit)
    pub exact_match: bool,
    /// Perceptual precision used (0.0..1.0; e.g. 0.98 => OKLab Delta-E threshold 2.0)
    pub perceptual_precision: f32,
    /// Single-source-of-truth match percentage (0..100) for content viewport
    pub match_percent: f32,
    /// Fraction (0..1) of pixels in content viewport exceeding the perceptual Delta-E threshold
    pub content_diff_ratio: f32,
    /// Fraction (0..1) of pixels in bottom half exceeding the perceptual Delta-E threshold
    pub bottom_half_diff_ratio: f32,
    /// Maximum observed OKLab Delta-E (0..100) across sampled content pixels
    pub max_delta_e: f32,
    /// Whether the frame transitioned from a blank bottom to suddenly populated content
    pub blank_to_content_snap: bool,
    /// Whether the entire content viewport jumped abruptly in a single sample
    pub sudden_full_jump: bool,
    /// Optional path to generated contrast-stretched highlight diff PNG
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff_image: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaticWaitResult {
    pub settled: bool,
    pub elapsed_ms: u64,
    pub samples: usize,
    pub last_diff_ratio: f32,
    pub last_match_percent: f32,
    pub exact_match: bool,
    pub final_visual: Option<VisualMetrics>,
}

pub fn analyze_png_file(
    path: &Path,
    insets: ContentInsets,
    blank_threshold: f32,
) -> Result<VisualMetrics> {
    let img = image::open(path)
        .with_context(|| format!("failed to open PNG: {}", path.display()))?
        .to_rgb8();
    Ok(analyze_rgb_image(&img, insets, blank_threshold))
}

pub fn analyze_rgb_image(
    img: &image::RgbImage,
    insets: ContentInsets,
    blank_threshold: f32,
) -> VisualMetrics {
    let (w, h) = img.dimensions();
    let y_start = ((h as f32) * insets.top_ratio) as u32;
    let y_end = ((h as f32) * (1.0 - insets.bottom_ratio)).max((y_start + 2) as f32) as u32;
    let y_end = y_end.min(h);
    let y_mid = y_start + (y_end.saturating_sub(y_start)) / 2;

    // Step sampling (stride 2 on large retina screenshots) keeps analysis < 5ms per frame
    let stride: u32 = if w >= 800 { 2 } else { 1 };

    // 1. Estimate dominant background color from left/right margins (avoids mistaking a large white message card for background)
    let mut buckets: HashMap<(u8, u8, u8), (u64, u64, u64, u64)> = HashMap::new();
    let margin_w = (w / 24).clamp(4, 14);
    let mut y = y_start;
    while y < y_end {
        for x in (0..margin_w).chain(w.saturating_sub(margin_w)..w) {
            let p = img.get_pixel(x, y);
            let key = (p[0] >> 3, p[1] >> 3, p[2] >> 3);
            let entry = buckets.entry(key).or_insert((0, 0, 0, 0));
            entry.0 += 1;
            entry.1 += u64::from(p[0]);
            entry.2 += u64::from(p[1]);
            entry.3 += u64::from(p[2]);
        }
        y += stride;
    }

    let bg = buckets
        .values()
        .max_by_key(|v| v.0)
        .map(|v| {
            let c = v.0.max(1);
            Rgb([(v.1 / c) as u8, (v.2 / c) as u8, (v.3 / c) as u8])
        })
        .unwrap_or(Rgb([245, 245, 242]));

    // 2. Measure uniform-background ratio + color-agnostic inner gradient & tile flatness
    // Excluding outer 8% horizontal margins prevents a blank card's own 1px border from counting as text.
    let x_inner_start = ((w as f32) * 0.08) as u32;
    let x_inner_end = ((w as f32) * 0.92)
        .max((x_inner_start + 2) as f32)
        .min(w as f32) as u32;
    let inner_w = x_inner_end.saturating_sub(x_inner_start).max(1);
    let inner_h = y_end.saturating_sub(y_start).max(1);

    const TILE_COLS: usize = 8;
    const TILE_ROWS: usize = 12;
    let mut tile_total = [0_u64; TILE_COLS * TILE_ROWS];
    let mut tile_edges = [0_u64; TILE_COLS * TILE_ROWS];

    let mut content_total: u64 = 0;
    let mut content_bg: u64 = 0;
    let mut bottom_total: u64 = 0;
    let mut bottom_bg: u64 = 0;
    let mut inner_total: u64 = 0;
    let mut inner_edges: u64 = 0;
    let mut bottom_inner_total: u64 = 0;
    let mut bottom_inner_edges: u64 = 0;

    let mut y = y_start;
    while y < y_end {
        let in_bottom = y >= y_mid;
        let ty = (((y - y_start) as usize) * TILE_ROWS / (inner_h as usize)).min(TILE_ROWS - 1);
        let mut x = 0;
        while x < w {
            let p = img.get_pixel(x, y);
            let is_bg = rgb_close(*p, bg, 6);
            content_total += 1;
            if is_bg {
                content_bg += 1;
            }
            if in_bottom {
                bottom_total += 1;
                if is_bg {
                    bottom_bg += 1;
                }
            }
            if x >= x_inner_start && x < x_inner_end {
                let mut is_edge = false;
                if x + stride < x_inner_end {
                    let right = img.get_pixel(x + stride, y);
                    if !rgb_close(*p, *right, 18) {
                        is_edge = true;
                    }
                }
                if !is_edge && y + stride < y_end {
                    let down = img.get_pixel(x, y + stride);
                    if !rgb_close(*p, *down, 18) {
                        is_edge = true;
                    }
                }
                inner_total += 1;
                if is_edge {
                    inner_edges += 1;
                }
                if in_bottom {
                    bottom_inner_total += 1;
                    if is_edge {
                        bottom_inner_edges += 1;
                    }
                }
                let tx = (((x - x_inner_start) as usize) * TILE_COLS / (inner_w as usize))
                    .min(TILE_COLS - 1);
                let idx = ty * TILE_COLS + tx;
                tile_total[idx] += 1;
                if is_edge {
                    tile_edges[idx] += 1;
                }
            }
            x += stride;
        }
        y += stride;
    }

    let content_uniform_ratio = if content_total > 0 {
        content_bg as f32 / content_total as f32
    } else {
        1.0
    };
    let bottom_half_uniform_ratio = if bottom_total > 0 {
        bottom_bg as f32 / bottom_total as f32
    } else {
        1.0
    };
    let ink_density = (1.0 - content_uniform_ratio).clamp(0.0, 1.0);
    let content_edge_density = if inner_total > 0 {
        inner_edges as f32 / inner_total as f32
    } else {
        0.0
    };
    let bottom_edge_density = if bottom_inner_total > 0 {
        bottom_inner_edges as f32 / bottom_inner_total as f32
    } else {
        0.0
    };

    let mut active_tiles: usize = 0;
    let mut flat_tiles: usize = 0;
    let mut bottom_active_tiles: usize = 0;
    let mut bottom_flat_tiles: usize = 0;
    for row in 0..TILE_ROWS {
        let in_bottom_row = row >= TILE_ROWS / 2;
        for col in 0..TILE_COLS {
            let idx = row * TILE_COLS + col;
            let tot = tile_total[idx];
            if tot == 0 {
                continue;
            }
            let edge_ratio = tile_edges[idx] as f32 / tot as f32;
            let is_flat = edge_ratio < 0.008;
            active_tiles += 1;
            if is_flat {
                flat_tiles += 1;
            }
            if in_bottom_row {
                bottom_active_tiles += 1;
                if is_flat {
                    bottom_flat_tiles += 1;
                }
            }
        }
    }
    let flat_tile_ratio = if active_tiles > 0 {
        flat_tiles as f32 / active_tiles as f32
    } else {
        1.0
    };
    let bottom_flat_tile_ratio = if bottom_active_tiles > 0 {
        bottom_flat_tiles as f32 / bottom_active_tiles as f32
    } else {
        1.0
    };

    let mut flags = Vec::new();
    let uniform_full_blank = content_uniform_ratio >= (blank_threshold + 0.03).min(0.98);
    // Color-agnostic blank card / empty sheet detection (e.g. #FFFFFF blank card on #E4E6E1 desk)
    let texture_full_blank = flat_tile_ratio >= 0.85 && content_edge_density < 0.008;
    if uniform_full_blank || texture_full_blank {
        flags.push("BLANK_FULL_CONTENT".to_string());
    } else if (bottom_half_uniform_ratio >= blank_threshold || bottom_flat_tile_ratio >= 0.85)
        && bottom_edge_density < 0.006
    {
        flags.push("BLANK_AT_BOTTOM".to_string());
    }

    VisualMetrics {
        width: w,
        height: h,
        dominant_bg_hex: format!("#{:02X}{:02X}{:02X}", bg[0], bg[1], bg[2]),
        content_uniform_ratio,
        bottom_half_uniform_ratio,
        ink_density,
        content_edge_density,
        bottom_edge_density,
        flat_tile_ratio,
        bottom_flat_tile_ratio,
        flags,
    }
}

pub fn diff_png_files_perceptual(
    before_path: &Path,
    after_path: &Path,
    insets: ContentInsets,
    blank_threshold: f32,
    jump_threshold: f32,
    perceptual_precision: f32,
    diff_out: Option<&Path>,
) -> Result<FrameDiffMetrics> {
    let a = image::open(before_path)
        .with_context(|| format!("failed to open PNG: {}", before_path.display()))?
        .to_rgb8();
    let b = image::open(after_path)
        .with_context(|| format!("failed to open PNG: {}", after_path.display()))?
        .to_rgb8();
    let m_before = analyze_rgb_image(&a, insets, blank_threshold);
    let m_after = analyze_rgb_image(&b, insets, blank_threshold);
    let mut metrics = diff_rgb_images_perceptual(
        &a,
        &b,
        &m_before,
        &m_after,
        insets,
        jump_threshold,
        perceptual_precision,
    );
    if let Some(out_path) = diff_out {
        write_contrast_diff_png(&a, &b, insets, perceptual_precision, out_path)?;
        metrics.diff_image = Some(out_path.display().to_string());
    }
    Ok(metrics)
}

pub fn diff_rgb_images(
    a: &image::RgbImage,
    b: &image::RgbImage,
    m_before: &VisualMetrics,
    m_after: &VisualMetrics,
    insets: ContentInsets,
    jump_threshold: f32,
) -> FrameDiffMetrics {
    diff_rgb_images_perceptual(a, b, m_before, m_after, insets, jump_threshold, 0.98)
}

/// Perceptual OKLab Delta-E comparison with fast-path exact-byte short-circuit.
/// `perceptual_precision` in `0.0..=1.0` maps to `delta_threshold = (1.0 - precision) * 100.0`
/// (e.g., `0.98` => Delta-E <= 2.0, matching human JND and filtering anti-aliasing jitter).
pub fn diff_rgb_images_perceptual(
    a: &image::RgbImage,
    b: &image::RgbImage,
    m_before: &VisualMetrics,
    m_after: &VisualMetrics,
    insets: ContentInsets,
    jump_threshold: f32,
    perceptual_precision: f32,
) -> FrameDiffMetrics {
    let precision = perceptual_precision.clamp(0.0, 1.0);
    // Fast-path exact match short-circuit (mirrors swift-snapshot-testing memcmp fast path)
    if a.dimensions() == b.dimensions() && a.as_raw() == b.as_raw() {
        return FrameDiffMetrics {
            exact_match: true,
            perceptual_precision: precision,
            match_percent: 100.0,
            content_diff_ratio: 0.0,
            bottom_half_diff_ratio: 0.0,
            max_delta_e: 0.0,
            blank_to_content_snap: false,
            sudden_full_jump: false,
            diff_image: None,
        };
    }

    let delta_threshold = (1.0 - precision) * 100.0;
    let (wa, ha) = a.dimensions();
    let (wb, hb) = b.dimensions();
    let w = wa.min(wb);
    let h = ha.min(hb);
    let y_start = ((h as f32) * insets.top_ratio) as u32;
    let y_end = ((h as f32) * (1.0 - insets.bottom_ratio)).max((y_start + 2) as f32) as u32;
    let y_end = y_end.min(h);
    let y_mid = y_start + (y_end.saturating_sub(y_start)) / 2;
    let stride: u32 = if w >= 800 { 2 } else { 1 };

    let mut total: u64 = 0;
    let mut changed: u64 = 0;
    let mut bottom_total: u64 = 0;
    let mut bottom_changed: u64 = 0;
    let mut max_delta_e: f32 = 0.0;

    let mut y = y_start;
    while y < y_end {
        let in_bottom = y >= y_mid;
        let mut x = 0;
        while x < w {
            let pa = *a.get_pixel(x, y);
            let pb = *b.get_pixel(x, y);
            let diff = if pa == pb {
                false
            } else {
                let de = oklab_delta_e(pa, pb);
                if de > max_delta_e {
                    max_delta_e = de;
                }
                de > delta_threshold
            };
            total += 1;
            if diff {
                changed += 1;
            }
            if in_bottom {
                bottom_total += 1;
                if diff {
                    bottom_changed += 1;
                }
            }
            x += stride;
        }
        y += stride;
    }

    let content_diff_ratio = if total > 0 {
        changed as f32 / total as f32
    } else {
        0.0
    };
    let bottom_half_diff_ratio = if bottom_total > 0 {
        bottom_changed as f32 / bottom_total as f32
    } else {
        0.0
    };
    let match_percent = ((1.0 - content_diff_ratio) * 100.0).clamp(0.0, 100.0);

    let was_blank = !m_before.flags.is_empty();
    let now_has_content = m_after.flags.is_empty() && m_after.ink_density > 0.08;
    let blank_to_content_snap = was_blank && now_has_content && bottom_half_diff_ratio > 0.15;
    let sudden_full_jump = content_diff_ratio >= jump_threshold;

    FrameDiffMetrics {
        exact_match: false,
        perceptual_precision: precision,
        match_percent,
        content_diff_ratio,
        bottom_half_diff_ratio,
        max_delta_e,
        blank_to_content_snap,
        sudden_full_jump,
        diff_image: None,
    }
}

/// Generates a contrast-stretched perceptual diff PNG highlighting changed regions in vivid
/// magenta/red over a dimmed copy of `after`, making subtle shifts immediately visible.
pub fn write_contrast_diff_png(
    a: &image::RgbImage,
    b: &image::RgbImage,
    insets: ContentInsets,
    perceptual_precision: f32,
    out_path: &Path,
) -> Result<()> {
    let (wa, ha) = a.dimensions();
    let (wb, hb) = b.dimensions();
    let w = wa.min(wb);
    let h = ha.min(hb);
    let y_start = ((h as f32) * insets.top_ratio) as u32;
    let y_end = ((h as f32) * (1.0 - insets.bottom_ratio))
        .max((y_start + 2) as f32)
        .min(h as f32) as u32;
    let delta_threshold = (1.0 - perceptual_precision.clamp(0.0, 1.0)) * 100.0;

    let mut deltas = vec![0.0_f32; (w as usize) * (h as usize)];
    let mut max_de: f32 = 0.0;
    for y in y_start..y_end {
        let row_off = (y as usize) * (w as usize);
        for x in 0..w {
            let pa = *a.get_pixel(x, y);
            let pb = *b.get_pixel(x, y);
            if pa != pb {
                let de = oklab_delta_e(pa, pb);
                if de > delta_threshold {
                    deltas[row_off + (x as usize)] = de;
                    if de > max_de {
                        max_de = de;
                    }
                }
            }
        }
    }

    let mut out = image::RgbImage::new(w, h);
    let scale = if max_de > 0.0 { 1.0 / max_de } else { 0.0 };
    for y in 0..h {
        let row_off = (y as usize) * (w as usize);
        let in_viewport = y >= y_start && y < y_end;
        for x in 0..w {
            let pb = *b.get_pixel(x, y);
            if !in_viewport {
                // Dim excluded top/bottom chrome slightly to emphasize inspected viewport
                out.put_pixel(
                    x,
                    y,
                    Rgb([
                        (u16::from(pb[0]) * 6 / 10) as u8,
                        (u16::from(pb[1]) * 6 / 10) as u8,
                        (u16::from(pb[2]) * 6 / 10) as u8,
                    ]),
                );
                continue;
            }
            let de = deltas[row_off + (x as usize)];
            if de > 0.0 {
                // Contrast-stretched alpha in [0.45, 1.0] so even small perceptual changes stand out
                let norm = (de * scale).clamp(0.0, 1.0);
                let alpha = 0.45 + 0.55 * norm;
                let r = (255.0 * alpha + f32::from(pb[0]) * (1.0 - alpha)) as u8;
                let g = (30.0 * alpha + f32::from(pb[1]) * (1.0 - alpha)) as u8;
                let b_ch = (120.0 * alpha + f32::from(pb[2]) * (1.0 - alpha)) as u8;
                out.put_pixel(x, y, Rgb([r, g, b_ch]));
            } else {
                // Softly dim unchanged viewport pixels
                out.put_pixel(
                    x,
                    y,
                    Rgb([
                        (u16::from(pb[0]) * 8 / 10) as u8,
                        (u16::from(pb[1]) * 8 / 10) as u8,
                        (u16::from(pb[2]) * 8 / 10) as u8,
                    ]),
                );
            }
        }
    }

    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    out.save(out_path)
        .with_context(|| format!("failed to write diff PNG: {}", out_path.display()))?;
    Ok(())
}

/// Polls consecutive screenshots until `stable_frames` consecutive pairs satisfy
/// `exact_match || content_diff_ratio <= max_diff` (Maestro-inspired anti-flakiness wait).
pub fn wait_until_static(
    target: &str,
    insets: ContentInsets,
    timeout_ms: u64,
    interval_ms: u64,
    max_diff: f32,
    perceptual_precision: f32,
    stable_frames: usize,
    require_non_blank: bool,
) -> Result<(StaticWaitResult, Option<image::RgbImage>)> {
    let required_stable = stable_frames.max(1);
    let start = std::time::Instant::now();
    let tmp = std::env::temp_dir().join(format!(
        "xcprobe-static-wait-{}.png",
        std::process::id()
    ));

    let mut samples: usize = 0;
    let mut consecutive_static: usize = 0;
    let mut prev_img: Option<image::RgbImage> = None;
    let mut prev_metrics: Option<VisualMetrics> = None;
    let mut last_diff_ratio: f32 = 1.0;
    let mut last_match_percent: f32 = 0.0;
    let mut last_exact = false;

    while start.elapsed().as_millis() < u128::from(timeout_ms) {
        crate::device::capture_screenshot(target, &tmp)?;
        let curr = image::open(&tmp)
            .with_context(|| format!("failed to decode screenshot {}", tmp.display()))?
            .to_rgb8();
        let curr_m = analyze_rgb_image(&curr, insets, 0.92);
        samples += 1;

        if let (Some(prev), Some(pm)) = (&prev_img, &prev_metrics) {
            let d = diff_rgb_images_perceptual(
                prev,
                &curr,
                pm,
                &curr_m,
                insets,
                0.65,
                perceptual_precision,
            );
            last_diff_ratio = d.content_diff_ratio;
            last_match_percent = d.match_percent;
            last_exact = d.exact_match;

            // Only reject truly full-blank / splash screens during settle wait; short list home screens
            // legitimately have whitespace in the bottom half.
            let non_blank_ok = !require_non_blank
                || !curr_m.flags.iter().any(|f| f == "BLANK_FULL_CONTENT");
            if (d.exact_match || d.content_diff_ratio <= max_diff) && non_blank_ok {
                consecutive_static += 1;
                if consecutive_static >= required_stable {
                    let _ = std::fs::remove_file(&tmp);
                    return Ok((
                        StaticWaitResult {
                            settled: true,
                            elapsed_ms: start.elapsed().as_millis() as u64,
                            samples,
                            last_diff_ratio,
                            last_match_percent,
                            exact_match: last_exact,
                            final_visual: Some(curr_m),
                        },
                        Some(curr),
                    ));
                }
            } else {
                consecutive_static = 0;
            }
        }

        prev_img = Some(curr);
        prev_metrics = Some(curr_m);
        if start.elapsed().as_millis() < u128::from(timeout_ms) {
            std::thread::sleep(std::time::Duration::from_millis(interval_ms));
        }
    }

    let _ = std::fs::remove_file(&tmp);
    Ok((
        StaticWaitResult {
            settled: false,
            elapsed_ms: start.elapsed().as_millis() as u64,
            samples,
            last_diff_ratio,
            last_match_percent,
            exact_match: last_exact,
            final_visual: prev_metrics,
        },
        prev_img,
    ))
}

/// Computes perceptual color distance in OKLab space, scaled to 0..100
/// (analogous to CIE Lab Delta-E where <= 2.0 is below human JND).
#[inline]
pub fn oklab_delta_e(a: Rgb<u8>, b: Rgb<u8>) -> f32 {
    if a == b {
        return 0.0;
    }
    let (l1, a1, b1) = rgb_to_oklab(a);
    let (l2, a2, b2) = rgb_to_oklab(b);
    let dl = l1 - l2;
    let da = a1 - a2;
    let db = b1 - b2;
    ((dl * dl + da * da + db * db).sqrt() * 100.0).min(100.0)
}

#[inline]
fn srgb_to_linear(c: u8) -> f32 {
    let v = f32::from(c) / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn rgb_to_oklab(rgb: Rgb<u8>) -> (f32, f32, f32) {
    let r = srgb_to_linear(rgb[0]);
    let g = srgb_to_linear(rgb[1]);
    let b = srgb_to_linear(rgb[2]);

    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();

    let big_l = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s;
    let big_a = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s;
    let big_b = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;
    (big_l, big_a, big_b)
}

#[inline]
fn rgb_close(a: Rgb<u8>, b: Rgb<u8>, tol: i16) -> bool {
    (i16::from(a[0]) - i16::from(b[0])).abs() <= tol
        && (i16::from(a[1]) - i16::from(b[1])).abs() <= tol
        && (i16::from(a[2]) - i16::from(b[2])).abs() <= tol
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbImage;

    fn solid_img(w: u32, h: u32, color: Rgb<u8>) -> RgbImage {
        RgbImage::from_pixel(w, h, color)
    }

    #[test]
    fn detects_blank_at_bottom_when_only_top_has_bubble() {
        let bg = Rgb([242, 242, 238]);
        let mut img = solid_img(200, 400, bg);
        // Draw a message card in upper half only (y: 80..170)
        for y in 80..170 {
            for x in 20..180 {
                img.put_pixel(x, y, Rgb([255, 255, 255]));
            }
        }
        // Dark text strokes inside upper card
        for y in 100..150 {
            for x in 30..160 {
                if (x + y) % 5 == 0 {
                    img.put_pixel(x, y, Rgb([30, 30, 30]));
                }
            }
        }
        let metrics = analyze_rgb_image(&img, ContentInsets::clamped(0.14, 0.14), 0.92);
        assert!(
            metrics.flags.contains(&"BLANK_AT_BOTTOM".to_string()),
            "expected BLANK_AT_BOTTOM, got {:?}",
            metrics
        );
    }

    #[test]
    fn healthy_chat_with_bottom_message_has_no_blank_flags() {
        let bg = Rgb([242, 242, 238]);
        let mut img = solid_img(200, 400, bg);
        // Draw dense message cards across both upper and lower halves
        for y in 70..330 {
            for x in 16..184 {
                let c = if (y % 12 < 4) && (x % 6 < 3) {
                    Rgb([32, 32, 32])
                } else {
                    Rgb([255, 255, 255])
                };
                img.put_pixel(x, y, c);
            }
        }
        let metrics = analyze_rgb_image(&img, ContentInsets::clamped(0.14, 0.14), 0.92);
        assert!(metrics.flags.is_empty(), "expected healthy frame, got {:?}", metrics);
        assert!(metrics.bottom_half_uniform_ratio < 0.5);
    }

    #[test]
    fn detects_blank_to_content_snap() {
        let bg = Rgb([242, 242, 238]);
        let blank = solid_img(200, 400, bg);
        let mut populated = solid_img(200, 400, bg);
        for y in 70..330 {
            for x in 16..184 {
                let c = if (y % 10 < 4) && (x % 5 < 2) {
                    Rgb([28, 28, 28])
                } else {
                    Rgb([255, 255, 255])
                };
                populated.put_pixel(x, y, c);
            }
        }
        let insets = ContentInsets::clamped(0.14, 0.14);
        let mb = analyze_rgb_image(&blank, insets, 0.92);
        let ma = analyze_rgb_image(&populated, insets, 0.92);
        let diff = diff_rgb_images(&blank, &populated, &mb, &ma, insets, 0.65);
        assert!(diff.blank_to_content_snap);
        assert!(!diff.exact_match);
        assert!(diff.max_delta_e > 2.0);
    }

    #[test]
    fn perceptual_diff_ignores_subpixel_jitter_and_fast_paths_exact_match() {
        let a = solid_img(100, 200, Rgb([242, 242, 238]));
        let b_exact = a.clone();
        let insets = ContentInsets::clamped(0.14, 0.14);
        let ma = analyze_rgb_image(&a, insets, 0.92);

        let exact = diff_rgb_images_perceptual(&a, &b_exact, &ma, &ma, insets, 0.65, 0.98);
        assert!(exact.exact_match);
        assert_eq!(exact.match_percent, 100.0);

        // 1-2 RGB step jitter should be below Delta-E 2.0 (perceptual_precision 0.98)
        let b_jitter = solid_img(100, 200, Rgb([241, 242, 239]));
        let mj = analyze_rgb_image(&b_jitter, insets, 0.92);
        let jitter = diff_rgb_images_perceptual(&a, &b_jitter, &ma, &mj, insets, 0.65, 0.98);
        assert!(!jitter.exact_match);
        assert_eq!(jitter.content_diff_ratio, 0.0);
        assert_eq!(jitter.match_percent, 100.0);

        // Real color shift (card vs dark text) must exceed Delta-E 2.0
        assert!(oklab_delta_e(Rgb([255, 255, 255]), Rgb([30, 30, 30])) > 50.0);
    }

    #[test]
    fn writes_contrast_diff_png() {
        let a = solid_img(80, 120, Rgb([242, 242, 238]));
        let mut b = a.clone();
        for y in 40..70 {
            for x in 20..60 {
                b.put_pixel(x, y, Rgb([20, 20, 20]));
            }
        }
        let out = std::env::temp_dir().join("xcprobe-test-diff.png");
        write_contrast_diff_png(&a, &b, ContentInsets::clamped(0.1, 0.1), 0.98, &out).unwrap();
        assert!(out.exists());
        let _ = std::fs::remove_file(out);
    }

    #[test]
    fn detects_blank_white_card_inside_sage_desk() {
        // Exact PobBot 837KB note bug: #E4E6E1 desk + #FFFFFF empty card with 1px border, zero text
        let desk = Rgb([0xE4, 0xE6, 0xE1]);
        let border = Rgb([0xD4, 0xD6, 0xD1]);
        let paper = Rgb([0xFF, 0xFF, 0xFF]);
        let mut img = solid_img(390, 844, desk);
        for y in 90..760 {
            for x in 12..378 {
                let is_border = x == 12 || x == 377 || y == 90 || y == 759;
                img.put_pixel(x, y, if is_border { border } else { paper });
            }
        }
        let metrics = analyze_rgb_image(&img, ContentInsets::clamped(0.14, 0.14), 0.92);
        assert!(
            metrics.flags.contains(&"BLANK_FULL_CONTENT".to_string()),
            "expected BLANK_FULL_CONTENT on pure-white empty card inside sage desk, got {:?}",
            metrics
        );
        assert!(metrics.flat_tile_ratio >= 0.85);
        assert!(metrics.content_edge_density < 0.008);
    }

    #[test]
    fn detects_blank_dark_card_inside_black_desk() {
        let desk = Rgb([0x00, 0x00, 0x00]);
        let card = Rgb([0x1C, 0x1C, 0x1E]);
        let mut img = solid_img(390, 844, desk);
        for y in 90..760 {
            for x in 14..376 {
                img.put_pixel(x, y, card);
            }
        }
        let metrics = analyze_rgb_image(&img, ContentInsets::clamped(0.14, 0.14), 0.92);
        assert!(
            metrics.flags.contains(&"BLANK_FULL_CONTENT".to_string()),
            "expected BLANK_FULL_CONTENT on dark empty card, got {:?}",
            metrics
        );
    }

    #[test]
    fn detects_bottom_blank_inside_white_card() {
        // White card fills viewport, top half has dense text strokes, bottom half is empty white void
        let desk = Rgb([0xE4, 0xE6, 0xE1]);
        let paper = Rgb([0xFF, 0xFF, 0xFF]);
        let ink = Rgb([0x22, 0x22, 0x22]);
        let mut img = solid_img(300, 600, desk);
        for y in 60..540 {
            for x in 12..288 {
                img.put_pixel(x, y, paper);
            }
        }
        // Text lines only in top half (y: 100..260)
        for y in 100..260 {
            if y % 14 < 5 {
                for x in 36..264 {
                    if x % 6 < 3 {
                        img.put_pixel(x, y, ink);
                    }
                }
            }
        }
        let metrics = analyze_rgb_image(&img, ContentInsets::clamped(0.14, 0.14), 0.92);
        assert!(
            metrics.flags.contains(&"BLANK_AT_BOTTOM".to_string()),
            "expected BLANK_AT_BOTTOM on half-empty white card, got {:?}",
            metrics
        );
        assert!(metrics.bottom_flat_tile_ratio >= 0.85);
    }
}
