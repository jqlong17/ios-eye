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
    /// RGB hex of the estimated chat desk/background color
    pub dominant_bg_hex: String,
    /// Fraction (0..1) of pixels in the full chat content viewport matching background
    pub content_uniform_ratio: f32,
    /// Fraction (0..1) of pixels in the bottom half of the chat viewport matching background
    pub bottom_half_uniform_ratio: f32,
    /// Fraction (0..1) of non-background pixels (text, borders, cards) in content viewport
    pub ink_density: f32,
    /// Fraction (0..1) of high-contrast edges in bottom half (distinguishes real text from solid bg)
    pub bottom_edge_density: f32,
    /// Detected visual flags for this single frame
    pub flags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameDiffMetrics {
    /// Fraction (0..1) of pixels in content viewport that changed significantly (ΔRGB > 18)
    pub content_diff_ratio: f32,
    /// Fraction (0..1) of pixels in bottom half that changed significantly
    pub bottom_half_diff_ratio: f32,
    /// Whether the frame transitioned from a blank bottom to suddenly populated content
    pub blank_to_content_snap: bool,
    /// Whether the entire content viewport jumped abruptly in a single sample
    pub sudden_full_jump: bool,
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

    // 2. Measure uniform-background ratio & edge activity in full content and bottom half
    let mut content_total: u64 = 0;
    let mut content_bg: u64 = 0;
    let mut bottom_total: u64 = 0;
    let mut bottom_bg: u64 = 0;
    let mut bottom_edges: u64 = 0;

    let mut y = y_start;
    while y < y_end {
        let in_bottom = y >= y_mid;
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
                if x + stride < w {
                    let right = img.get_pixel(x + stride, y);
                    if !rgb_close(*p, *right, 22) {
                        bottom_edges += 1;
                    }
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
    let bottom_edge_density = if bottom_total > 0 {
        bottom_edges as f32 / bottom_total as f32
    } else {
        0.0
    };

    let mut flags = Vec::new();
    if content_uniform_ratio >= (blank_threshold + 0.03).min(0.98) {
        flags.push("BLANK_FULL_CONTENT".to_string());
    } else if bottom_half_uniform_ratio >= blank_threshold && bottom_edge_density < 0.006 {
        flags.push("BLANK_AT_BOTTOM".to_string());
    }

    VisualMetrics {
        width: w,
        height: h,
        dominant_bg_hex: format!("#{:02X}{:02X}{:02X}", bg[0], bg[1], bg[2]),
        content_uniform_ratio,
        bottom_half_uniform_ratio,
        ink_density,
        bottom_edge_density,
        flags,
    }
}

pub fn diff_png_files(
    before_path: &Path,
    after_path: &Path,
    insets: ContentInsets,
    blank_threshold: f32,
    jump_threshold: f32,
) -> Result<FrameDiffMetrics> {
    let a = image::open(before_path)
        .with_context(|| format!("failed to open PNG: {}", before_path.display()))?
        .to_rgb8();
    let b = image::open(after_path)
        .with_context(|| format!("failed to open PNG: {}", after_path.display()))?
        .to_rgb8();
    let m_before = analyze_rgb_image(&a, insets, blank_threshold);
    let m_after = analyze_rgb_image(&b, insets, blank_threshold);
    Ok(diff_rgb_images(&a, &b, &m_before, &m_after, insets, jump_threshold))
}

pub fn diff_rgb_images(
    a: &image::RgbImage,
    b: &image::RgbImage,
    m_before: &VisualMetrics,
    m_after: &VisualMetrics,
    insets: ContentInsets,
    jump_threshold: f32,
) -> FrameDiffMetrics {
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

    let mut y = y_start;
    while y < y_end {
        let in_bottom = y >= y_mid;
        let mut x = 0;
        while x < w {
            let pa = a.get_pixel(x, y);
            let pb = b.get_pixel(x, y);
            let diff = !rgb_close(*pa, *pb, 10);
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

    let was_blank = !m_before.flags.is_empty();
    let now_has_content = m_after.flags.is_empty() && m_after.ink_density > 0.08;
    let blank_to_content_snap = was_blank && now_has_content && bottom_half_diff_ratio > 0.15;
    let sudden_full_jump = content_diff_ratio >= jump_threshold;

    FrameDiffMetrics {
        content_diff_ratio,
        bottom_half_diff_ratio,
        blank_to_content_snap,
        sudden_full_jump,
    }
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
    }
}
