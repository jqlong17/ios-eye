use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::process::Command;

const SIM_HID_SWIFT_SRC: &str = include_str!("../helpers/sim-hid/xcprobe-sim-hid.swift");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TouchResult {
    pub backend: String,
    pub action: String,
    pub ok: bool,
    pub detail: String,
}

/// Ensures the standalone Swift DTUHID helper binary is compiled and cached under
/// `~/.cache/xcprobe/xcprobe-sim-hid-<hash>`. Compiles once (~1s), then instant forever.
pub fn ensure_sim_hid_binary() -> Result<PathBuf> {
    let mut hasher = DefaultHasher::new();
    SIM_HID_SWIFT_SRC.hash(&mut hasher);
    let hash = hasher.finish();

    let cache_dir = std::env::var("HOME")
        .map(|h| PathBuf::from(h).join(".cache/xcprobe"))
        .unwrap_or_else(|_| std::env::temp_dir().join("xcprobe-cache"));
    fs::create_dir_all(&cache_dir)?;

    let bin_path = cache_dir.join(format!("xcprobe-sim-hid-{hash:016x}"));
    if bin_path.exists() {
        return Ok(bin_path);
    }

    let src_path = cache_dir.join(format!("xcprobe-sim-hid-{hash:016x}.swift"));
    fs::write(&src_path, SIM_HID_SWIFT_SRC)?;

    let status = Command::new("swiftc")
        .args([
            "-O",
            src_path.to_str().unwrap_or(""),
            "-o",
            bin_path.to_str().unwrap_or(""),
        ])
        .status()
        .context("failed to invoke swiftc to build xcprobe-sim-hid helper")?;

    let _ = fs::remove_file(&src_path);
    if !status.success() {
        bail!("swiftc failed to compile xcprobe-sim-hid helper");
    }
    Ok(bin_path)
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
        .context("failed to run xcprobe-sim-hid tap")?;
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
        .context("failed to run xcprobe-sim-hid swipe")?;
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
    })
}

/// Convenience directional scroll (`up` drags finger down→up to reveal lower content;
/// `down` drags finger up→down to scroll back up to older content).
pub fn scroll(
    target: &str,
    direction: &str,
    distance_ratio: f64,
    duration_ms: u64,
    runner_url: Option<&str>,
) -> Result<TouchResult> {
    let d = distance_ratio.clamp(0.08, 0.70);
    let half = d / 2.0;
    let (x1, y1, x2, y2) = match direction.to_ascii_lowercase().as_str() {
        "up" => (0.5, 0.5 + half, 0.5, 0.5 - half),
        "down" => (0.5, 0.5 - half, 0.5, 0.5 + half),
        "left" => (0.5 + half, 0.5, 0.5 - half, 0.5),
        "right" => (0.5 - half, 0.5, 0.5 + half, 0.5),
        other => bail!("unsupported scroll direction '{other}' (expected up|down|left|right)"),
    };
    swipe(target, x1, y1, x2, y2, duration_ms, 18, runner_url)
}

/// Queries the real-device HTTP Runner's `/viewHierarchy` or `/status` endpoint.
pub fn runner_get(runner_url: &str, path: &str) -> Result<String> {
    let url = format!("{}/{}", runner_url.trim_end_matches('/'), path.trim_start_matches('/'));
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
