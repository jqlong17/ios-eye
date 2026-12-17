use crate::device;
use crate::visual::{self, ContentInsets, StaticWaitResult, VisualMetrics};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

const SIM_HID_SWIFT_SRC: &str = include_str!("../helpers/sim-hid/xcprobe-sim-hid.swift");
const VISION_OCR_SWIFT_SRC: &str = include_str!("../helpers/vision-ocr/ios-eye-ocr.swift");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TouchResult {
    pub backend: String,
    pub action: String,
    pub ok: bool,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settled: Option<StaticWaitResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_screenshot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visual: Option<VisualMetrics>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrBox {
    pub text: String,
    pub confidence: f32,
    pub nx: f64,
    pub ny: f64,
    pub nw: f64,
    pub nh: f64,
}

#[derive(Debug, Clone)]
pub struct PostActionOptions {
    pub wait_static: bool,
    pub timeout_ms: u64,
    pub save: Option<PathBuf>,
    pub check: bool,
    pub top_inset: f32,
    pub bottom_inset: f32,
    pub blank_threshold: f32,
}

fn compile_cached_swift_helper(prefix: &str, src: &str) -> Result<PathBuf> {
    let mut hasher = DefaultHasher::new();
    src.hash(&mut hasher);
    let hash = hasher.finish();

    let cache_dir = std::env::var("HOME")
        .map(|h| PathBuf::from(h).join(".cache/ios-eye"))
        .unwrap_or_else(|_| std::env::temp_dir().join("ios-eye-cache"));
    fs::create_dir_all(&cache_dir)?;

    let bin_path = cache_dir.join(format!("{prefix}-{hash:016x}"));
    if bin_path.exists() {
        return Ok(bin_path);
    }

    let src_path = cache_dir.join(format!("{prefix}-{hash:016x}.swift"));
    fs::write(&src_path, src)?;

    let status = Command::new("swiftc")
        .args([
            "-O",
            src_path.to_str().unwrap_or(""),
            "-o",
            bin_path.to_str().unwrap_or(""),
        ])
        .status()
        .with_context(|| format!("failed to invoke swiftc to build {prefix} helper"))?;

    let _ = fs::remove_file(&src_path);
    if !status.success() {
        bail!("swiftc failed to compile {prefix} helper");
    }
    Ok(bin_path)
}

pub fn ensure_sim_hid_binary() -> Result<PathBuf> {
    compile_cached_swift_helper("ios-eye-sim-hid", SIM_HID_SWIFT_SRC)
}

pub fn ensure_ocr_binary() -> Result<PathBuf> {
    compile_cached_swift_helper("ios-eye-ocr", VISION_OCR_SWIFT_SRC)
}

/// Runs macOS native Vision OCR on a PNG screenshot and returns recognized text boxes
/// in top-left normalized coordinates (0.0..1.0).
pub fn ocr_image(image_path: &Path) -> Result<Vec<OcrBox>> {
    let bin = ensure_ocr_binary()?;
    let output = Command::new(&bin)
        .arg(image_path)
        .output()
        .context("failed to run ios-eye-ocr helper")?;
    if !output.status.success() {
        bail!(
            "Vision OCR failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let boxes: Vec<OcrBox> = serde_json::from_slice(&output.stdout)
        .context("failed to parse Vision OCR JSON output")?;
    Ok(boxes)
}

/// Selects the target OCR match: prefers exact case-insensitive matches first (unless `exact` is false
/// and none exist, in which case falls back to substring containment), then picks `index`.
pub fn select_ocr_match<'a>(
    boxes: &'a [OcrBox],
    query: &str,
    exact_only: bool,
    index: usize,
) -> Option<&'a OcrBox> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    let exact_matches: Vec<&OcrBox> = boxes
        .iter()
        .filter(|b| b.text.trim().to_lowercase() == q)
        .collect();
    if !exact_matches.is_empty() {
        return exact_matches.get(index).copied();
    }
    if exact_only {
        return None;
    }
    let partial_matches: Vec<&OcrBox> = boxes
        .iter()
        .filter(|b| b.text.to_lowercase().contains(&q))
        .collect();
    partial_matches.get(index).copied()
}

/// Captures the current screen, locates `query` via macOS Vision OCR, and taps its center.
pub fn tap_text(
    target: &str,
    query: &str,
    exact: bool,
    index: usize,
    hold_ms: u64,
    runner_url: Option<&str>,
) -> Result<TouchResult> {
    let tmp = std::env::temp_dir().join(format!("ios-eye-tap-text-{}.png", std::process::id()));
    device::capture_screenshot(target, &tmp)?;
    let boxes = ocr_image(&tmp)?;
    let _ = fs::remove_file(&tmp);

    let Some(hit) = select_ocr_match(&boxes, query, exact, index) else {
        let preview: Vec<String> = boxes
            .iter()
            .take(15)
            .map(|b| format!("\"{}\"({:.2},{:.2})", b.text, b.nx, b.ny))
            .collect();
        bail!(
            "text \"{query}\" not found on screen (visible sample: [{}])",
            preview.join(", ")
        );
    };

    let mut res = tap(target, hit.nx, hit.ny, hold_ms, runner_url)?;
    res.action = "tap-text".to_string();
    res.matched_text = Some(hit.text.clone());
    res.detail = format!(
        "matched=\"{}\" at ({:.3}, {:.3}) · {}",
        hit.text, hit.nx, hit.ny, res.detail
    );
    Ok(res)
}

/// Injects a normalized tap (`nx`, `ny` in 0.0..1.0).
/// Uses Real-Device HTTP Runner when `runner_url` is set, otherwise Simulator DTUHID (zero XCUITest).
pub fn tap(
    target: &str,
    nx: f64,
    ny: f64,
    hold_ms: u64,
    runner_url: Option<&str>,
) -> Result<TouchResult> {
    if let Some(base) = runner_url {
        let url = format!("{}/touch", base.trim_end_matches('/'));
        let body = json!({ "nx": nx, "ny": ny, "duration": (hold_ms as f64) / 1000.0 });
        post_runner_json(&url, &body)?;
        return Ok(TouchResult {
            backend: format!("http-runner({base})"),
            action: "tap".to_string(),
            ok: true,
            detail: format!("nx={nx:.3}, ny={ny:.3}, hold_ms={hold_ms}"),
            matched_text: None,
            settled: None,
            saved_screenshot: None,
            visual: None,
        });
    }

    let bin = ensure_sim_hid_binary()?;
    let output = Command::new(&bin)
        .args([
            "tap",
            target,
            &format!("{nx:.4}"),
            &format!("{ny:.4}"),
            &hold_ms.to_string(),
        ])
        .output()
        .context("failed to run ios-eye-sim-hid tap")?;
    if !output.status.success() {
        bail!(
            "DTUHID tap failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(TouchResult {
        backend: "sim-dtuhid".to_string(),
        action: "tap".to_string(),
        ok: true,
        detail: String::from_utf8_lossy(&output.stdout).trim().to_string(),
        matched_text: None,
        settled: None,
        saved_screenshot: None,
        visual: None,
    })
}

/// Injects a normalized swipe from `(x1, y1)` to `(x2, y2)` in `0.0..1.0`.
pub fn swipe(
    target: &str,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    duration_ms: u64,
    steps: usize,
    runner_url: Option<&str>,
) -> Result<TouchResult> {
    if let Some(base) = runner_url {
        let url = format!("{}/swipe", base.trim_end_matches('/'));
        let body = json!({
            "start": { "nx": x1, "ny": y1 },
            "end": { "nx": x2, "ny": y2 },
            "duration": (duration_ms as f64) / 1000.0
        });
        post_runner_json(&url, &body)?;
        return Ok(TouchResult {
            backend: format!("http-runner({base})"),
            action: "swipe".to_string(),
            ok: true,
            detail: format!("({x1:.2},{y1:.2})->({x2:.2},{y2:.2}) {duration_ms}ms"),
            matched_text: None,
            settled: None,
            saved_screenshot: None,
            visual: None,
        });
    }

    let bin = ensure_sim_hid_binary()?;
    let output = Command::new(&bin)
        .args([
            "swipe",
            target,
            &format!("{x1:.4}"),
            &format!("{y1:.4}"),
            &format!("{x2:.4}"),
            &format!("{y2:.4}"),
            &duration_ms.to_string(),
            &steps.max(4).to_string(),
        ])
        .output()
        .context("failed to run ios-eye-sim-hid swipe")?;
    if !output.status.success() {
        bail!(
            "DTUHID swipe failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(TouchResult {
        backend: "sim-dtuhid".to_string(),
        action: "swipe".to_string(),
        ok: true,
        detail: String::from_utf8_lossy(&output.stdout).trim().to_string(),
        matched_text: None,
        settled: None,
        saved_screenshot: None,
        visual: None,
    })
}

/// Computes normalized swipe endpoints `(x1, y1, x2, y2)` in **user reading direction**:
/// - `down`: scroll down to read lower content (finger drags bottom -> top)
/// - `up`: scroll up to read earlier/higher content (finger drags top -> bottom)
/// - `right`: scroll right to reveal content on the right (finger drags right -> left)
/// - `left`: scroll left to reveal content on the left (finger drags left -> right)
pub fn scroll_endpoints(direction: &str, distance_ratio: f64) -> Result<(f64, f64, f64, f64)> {
    let d = distance_ratio.clamp(0.08, 0.70);
    let half = d / 2.0;
    match direction.to_ascii_lowercase().as_str() {
        "down" => Ok((0.5, 0.5 + half, 0.5, 0.5 - half)),
        "up" => Ok((0.5, 0.5 - half, 0.5, 0.5 + half)),
        "right" => Ok((0.5 + half, 0.5, 0.5 - half, 0.5)),
        "left" => Ok((0.5 - half, 0.5, 0.5 + half, 0.5)),
        other => bail!("unsupported scroll direction '{other}' (expected down|up|left|right)"),
    }
}

/// Directional scroll in user reading direction (`down` reveals lower content, `up` reveals higher content).
pub fn scroll(
    target: &str,
    direction: &str,
    distance_ratio: f64,
    duration_ms: u64,
    runner_url: Option<&str>,
) -> Result<TouchResult> {
    let (x1, y1, x2, y2) = scroll_endpoints(direction, distance_ratio)?;
    let mut res = swipe(target, x1, y1, x2, y2, duration_ms, 18, runner_url)?;
    res.action = format!("scroll-{direction}");
    Ok(res)
}

/// Injects UTF-8 text (Chinese, Emoji, English) into the currently focused field.
/// On Simulator: copies via `xcrun simctl pbcopy` + injects `Cmd+V` over DTUHID (bypasses IME issues!).
/// On Real-Device HTTP Runner: POSTs to `/inputText`.
pub fn type_text(
    target: &str,
    text: &str,
    submit: bool,
    runner_url: Option<&str>,
) -> Result<TouchResult> {
    if let Some(base) = runner_url {
        let url = format!("{}/inputText", base.trim_end_matches('/'));
        let payload = if submit {
            json!({ "text": format!("{text}\n"), "typingSpeed": 60 })
        } else {
            json!({ "text": text, "typingSpeed": 60 })
        };
        post_runner_json(&url, &payload)?;
        return Ok(TouchResult {
            backend: format!("http-runner({base})"),
            action: "type".to_string(),
            ok: true,
            detail: format!("chars={} submit={submit}", text.chars().count()),
            matched_text: None,
            settled: None,
            saved_screenshot: None,
            visual: None,
        });
    }

    // 1. Load UTF-8 text into Simulator pasteboard via `xcrun simctl pbcopy`
    use std::io::Write;
    let mut pb = Command::new("xcrun")
        .args(["simctl", "pbcopy", target])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .context("failed to spawn xcrun simctl pbcopy")?;
    if let Some(mut stdin) = pb.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }
    let pb_status = pb.wait()?;
    if !pb_status.success() {
        bail!("xcrun simctl pbcopy failed for target {target}");
    }

    // 2. Prefer tapping iOS QuickType clipboard suggestion ("粘贴自 CoreSimulatorBridge" / "Paste from ...")
    //    which pastes arbitrary UTF-8/Chinese/Emoji cleanly without needing a hardware keyboard.
    //    If the keyboard was already open before `pbcopy`, nudge the focused field once above the
    //    keyboard so iOS refreshes the QuickType paste suggestion.
    let find_paste_hit = |boxes: &[OcrBox]| -> Option<(f64, f64)> {
        boxes
            .iter()
            .find(|b| {
                let l = b.text.to_lowercase();
                l.contains("粘贴自")
                    || l.contains("paste from")
                    || l.contains("coresimulatorbridge")
                    || b.text.trim() == "粘贴"
                    || l.trim() == "paste"
            })
            .map(|b| (b.nx, b.ny))
    };

    let tmp = std::env::temp_dir().join(format!("ios-eye-paste-ocr-{}.png", std::process::id()));
    let mut method = "sim-dtuhid+pbcopy";
    let mut pasted_via_ui = false;
    for attempt in 0..2 {
        std::thread::sleep(std::time::Duration::from_millis(if attempt == 0 { 220 } else { 380 }));
        if device::capture_screenshot(target, &tmp).is_ok() {
            if let Ok(boxes) = ocr_image(&tmp) {
                if let Some((hx, hy)) = find_paste_hit(&boxes) {
                    let _ = tap(target, hx, hy, 40, None)?;
                    pasted_via_ui = true;
                    method = "sim-quicktype-paste";
                    break;
                }
                // On first miss, double-tap the focused input bar (just above keyboard ~y=0.595)
                // so iOS refreshes the QuickType "粘贴自 CoreSimulatorBridge" suggestion!
                if attempt == 0 {
                    let nudge_y = boxes
                        .iter()
                        .rfind(|b| b.ny > 0.56 && b.ny < 0.63 && b.nx > 0.15 && b.nx < 0.75)
                        .map(|b| b.ny)
                        .unwrap_or(0.595);
                    let _ = tap(target, 0.35, nudge_y, 40, None);
                    std::thread::sleep(std::time::Duration::from_millis(120));
                    let _ = tap(target, 0.35, nudge_y, 40, None);
                }
            }
        }
    }
    let _ = fs::remove_file(&tmp);

    // Fallback: if software QuickType bar isn't visible (e.g. hardware keyboard active), send DTUHID Cmd+V
    if !pasted_via_ui {
        let bin = ensure_sim_hid_binary()?;
        let paste_out = Command::new(&bin)
            .args(["paste", target])
            .output()
            .context("failed to run ios-eye-sim-hid paste")?;
        if !paste_out.status.success() {
            bail!(
                "DTUHID paste failed: {}",
                String::from_utf8_lossy(&paste_out.stderr).trim()
            );
        }
    }

    // 3. Optional Return key submit
    if submit {
        std::thread::sleep(std::time::Duration::from_millis(120));
        let _ = press_key(target, "return", None)?;
    }

    Ok(TouchResult {
        backend: method.to_string(),
        action: "type".to_string(),
        ok: true,
        detail: format!("chars={} submit={submit}", text.chars().count()),
        matched_text: None,
        settled: None,
        saved_screenshot: None,
        visual: None,
    })
}

/// Sends a single hardware/keyboard key over DTUHID (`return`, `escape`, `backspace`, `tab`, `space`, arrows).
pub fn press_key(target: &str, key: &str, runner_url: Option<&str>) -> Result<TouchResult> {
    if let Some(base) = runner_url {
        let mapped = match key.to_ascii_lowercase().as_str() {
            "return" | "enter" => "\n",
            "tab" => "\t",
            "space" => " ",
            other => bail!("runner /inputText does not support special key '{other}' yet"),
        };
        let url = format!("{}/inputText", base.trim_end_matches('/'));
        post_runner_json(&url, &json!({ "text": mapped, "typingSpeed": 60 }))?;
        return Ok(TouchResult {
            backend: format!("http-runner({base})"),
            action: "key".to_string(),
            ok: true,
            detail: format!("key={key}"),
            matched_text: None,
            settled: None,
            saved_screenshot: None,
            visual: None,
        });
    }

    let bin = ensure_sim_hid_binary()?;
    let output = Command::new(&bin)
        .args(["key", target, key])
        .output()
        .context("failed to run ios-eye-sim-hid key")?;
    if !output.status.success() {
        bail!(
            "DTUHID key '{key}' failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(TouchResult {
        backend: "sim-dtuhid".to_string(),
        action: "key".to_string(),
        ok: true,
        detail: String::from_utf8_lossy(&output.stdout).trim().to_string(),
        matched_text: None,
        settled: None,
        saved_screenshot: None,
        visual: None,
    })
}

/// Executes optional post-action pipeline: wait-static -> save screenshot -> visual blank/anomaly check.
pub fn finalize_post_action(
    target: &str,
    mut res: TouchResult,
    opts: &PostActionOptions,
) -> Result<TouchResult> {
    let insets = ContentInsets::clamped(opts.top_inset, opts.bottom_inset);

    if opts.wait_static {
        let (wait_res, _) = visual::wait_until_static(
            target,
            insets,
            opts.timeout_ms,
            250,
            0.005,
            0.98,
            2,
            false,
        )?;
        res.settled = Some(wait_res);
    }

    if opts.save.is_some() || opts.check {
        let (shot_path, cleanup) = if let Some(p) = &opts.save {
            if let Some(parent) = p.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)?;
            }
            (p.clone(), false)
        } else {
            (
                std::env::temp_dir().join(format!("ios-eye-post-check-{}.png", std::process::id())),
                true,
            )
        };
        device::capture_screenshot(target, &shot_path)?;
        if !cleanup {
            res.saved_screenshot = Some(shot_path.display().to_string());
        }
        if opts.check {
            let metrics = visual::analyze_png_file(&shot_path, insets, opts.blank_threshold)?;
            if !metrics.flags.is_empty() {
                res.ok = false;
            }
            res.visual = Some(metrics);
        }
        if cleanup {
            let _ = fs::remove_file(&shot_path);
        }
    }

    Ok(res)
}

/// Queries the real-device HTTP Runner's `/viewHierarchy` or `/status` endpoint.
pub fn runner_get(runner_url: &str, path: &str) -> Result<String> {
    let url = format!(
        "{}/{}",
        runner_url.trim_end_matches('/'),
        path.trim_start_matches('/')
    );
    let output = Command::new("curl")
        .args(["-sS", "--max-time", "15", &url])
        .output()
        .context("failed to call runner HTTP endpoint")?;
    if !output.status.success() {
        bail!(
            "HTTP Runner GET {url} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

fn post_runner_json(url: &str, body: &serde_json::Value) -> Result<String> {
    let payload = serde_json::to_string(body)?;
    let output = Command::new("curl")
        .args([
            "-sS",
            "--fail-with-body",
            "--max-time",
            "15",
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "-d",
            &payload,
            url,
        ])
        .output()
        .context("failed to POST to runner HTTP endpoint")?;
    if !output.status.success() {
        bail!(
            "HTTP Runner POST {url} failed: {} {}",
            String::from_utf8_lossy(&output.stderr).trim(),
            String::from_utf8_lossy(&output.stdout).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_follows_user_reading_direction() {
        // scroll down => reveal lower content => finger drags from bottom (higher y) to top (lower y)
        let (_, y1, _, y2) = scroll_endpoints("down", 0.42).unwrap();
        assert!(y1 > y2, "scroll down must drag finger bottom->top, got {y1} -> {y2}");

        // scroll up => reveal earlier/higher content => finger drags from top (lower y) to bottom (higher y)
        let (_, y1, _, y2) = scroll_endpoints("up", 0.42).unwrap();
        assert!(y1 < y2, "scroll up must drag finger top->bottom, got {y1} -> {y2}");
    }

    #[test]
    fn ocr_match_prefers_exact_then_substring() {
        let boxes = vec![
            OcrBox {
                text: "最新消息列表".into(),
                confidence: 0.99,
                nx: 0.5,
                ny: 0.2,
                nw: 0.3,
                nh: 0.04,
            },
            OcrBox {
                text: "最新".into(),
                confidence: 0.98,
                nx: 0.87,
                ny: 0.87,
                nw: 0.08,
                nh: 0.04,
            },
        ];
        // Exact match "最新" must beat partial match "最新消息列表"
        let hit = select_ocr_match(&boxes, "最新", false, 0).expect("should match");
        assert_eq!(hit.text, "最新");
        assert!((hit.nx - 0.87).abs() < 0.001);

        // Substring match when no exact match exists
        let sub = select_ocr_match(&boxes, "消息", false, 0).expect("should substring match");
        assert_eq!(sub.text, "最新消息列表");
    }
}
