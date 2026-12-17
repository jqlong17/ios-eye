use crate::device;
use crate::flight_recorder;
use crate::oracle_vlm::{
    self, HostReviewItem, HostReviewPacket, OracleMode, VlmProvider, VlmVerdict,
};
use crate::touch;
use crate::visual::{
    ContentInsets, VisualMetrics, analyze_rgb_image, diff_rgb_images_perceptual, wait_until_static,
    write_contrast_diff_png,
};
use anyhow::{Context, Result, bail};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

// MARK: - Declarative YAML Scenario Schema (Act + Terminal Assert)

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScenarioSpec {
    pub name: String,
    #[serde(default = "default_target")]
    pub target: String,
    pub bundle: Option<String>,
    pub subsystem: Option<String>,
    #[serde(default)]
    pub terminate_first: bool,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default = "default_top_inset")]
    pub top_inset: f32,
    #[serde(default = "default_bottom_inset")]
    pub bottom_inset: f32,
    pub steps: Vec<ScenarioStep>,
}

fn default_target() -> String {
    "booted".to_string()
}
fn default_top_inset() -> f32 {
    0.14
}
fn default_bottom_inset() -> f32 {
    0.14
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ScenarioStep {
    /// Wait fixed milliseconds
    Wait { ms: u64 },
    /// Wait until consecutive frames stabilize (perceptual OKLab diff <= max_diff) or timeout
    #[serde(alias = "wait_until_static")]
    WaitSettled {
        #[serde(default = "default_settle_timeout")]
        timeout_ms: u64,
        #[serde(default = "default_settle_interval")]
        interval_ms: u64,
        #[serde(default = "default_settle_diff")]
        max_diff: f32,
        #[serde(default = "default_perceptual_precision")]
        perceptual_precision: f32,
        #[serde(default = "default_stable_frames")]
        stable_frames: usize,
        #[serde(default = "default_true")]
        require_non_blank: bool,
    },
    /// Simulated user gesture — executes live via Simulator DTUHID (zero XCUITest)
    /// or Real-Device Swift HTTP Runner when `--runner-url` is provided.
    Gesture {
        kind: GestureKind,
        #[serde(default)]
        label: Option<String>,
        /// Normalized X coordinate (0..1) for tap
        #[serde(default)]
        nx: Option<f64>,
        /// Normalized Y coordinate (0..1) for tap
        #[serde(default)]
        ny: Option<f64>,
        /// Normalized drag distance (0.08..0.70) or legacy points (>1.0 auto-scaled by /852)
        #[serde(default)]
        distance_pt: Option<f32>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default = "default_repeat")]
        repeat: usize,
    },
    /// Terminal state assertion combining visual ground-truth + OSLog anchor coordinates
    AssertTerminal(TerminalAssertion),
}

fn default_settle_timeout() -> u64 {
    5000
}
fn default_settle_interval() -> u64 {
    300
}
fn default_settle_diff() -> f32 {
    0.01
}
fn default_perceptual_precision() -> f32 {
    0.98
}
fn default_stable_frames() -> usize {
    2
}
fn default_repeat() -> usize {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GestureKind {
    Tap,
    TapText,
    TypeText,
    /// Finger swipes bottom->top (= scroll down to reveal lower content)
    #[serde(alias = "scroll_down")]
    SwipeUp,
    /// Finger swipes top->bottom (= scroll up to reveal higher/older content)
    #[serde(alias = "scroll_up")]
    SwipeDown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalAssertion {
    /// Optional human-readable label for this assertion checkpoint
    #[serde(default)]
    pub label: Option<String>,
    /// Assert the bottom half of the chat viewport is NOT blank
    #[serde(default = "default_true")]
    pub not_blank_bottom: bool,
    /// Assert the full content viewport is NOT blank
    #[serde(default = "default_true")]
    pub not_blank_full: bool,
    /// Uniform background threshold for blank detection (default 0.92)
    #[serde(default = "default_blank_threshold")]
    pub blank_threshold: f32,
    /// Assert frame diff from previous checkpoint does not exceed this ratio (catches unexpected snap)
    #[serde(default)]
    pub max_diff_from_prev: Option<f32>,
    /// Assert via OSLog `xcprobe.anchor` that viewport is anchored at bottom (dist_from_bottom <= max_dist_pt)
    #[serde(default)]
    pub max_dist_from_bottom_pt: Option<f64>,
    /// Assert via OSLog `xcprobe.anchor` that last message did NOT snap to top of bubble after scroll
    #[serde(default)]
    pub no_snap_to_bubble_top: bool,
    /// Perceptual precision for frame diff (0.0..1.0; default 0.98 => OKLab Delta-E <= 2.0)
    #[serde(default = "default_perceptual_precision")]
    pub perceptual_precision: f32,
    /// Optional natural-language VLM semantic assertion (Midscene-style Glass-Truth oracle)
    #[serde(default)]
    pub ai_assert: Option<String>,
    /// Optional VLM general visual defect patrol (Maestro-style assertNoDefectsWithAI)
    #[serde(default)]
    pub ai_no_defects: bool,
}

fn default_true() -> bool {
    true
}
fn default_blank_threshold() -> f32 {
    0.92
}

/// Standard lightweight anchor telemetry line parsed from OSLog:
/// `xcprobe.anchor dist_from_bottom=0 last_msg_top_y=-1420 last_msg_bottom_y=790 viewport_h=852`
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AnchorTelemetry {
    pub dist_from_bottom: f64,
    pub last_msg_top_y: Option<f64>,
    pub last_msg_bottom_y: Option<f64>,
    pub viewport_h: Option<f64>,
}

impl AnchorTelemetry {
    pub fn parse_from_log_line(line: &str) -> Option<Self> {
        let (pos, marker_len) = line
            .find("ioseye.anchor")
            .map(|p| (p, "ioseye.anchor".len()))
            .or_else(|| line.find("xcprobe.anchor").map(|p| (p, "xcprobe.anchor".len())))?;
        let tail = &line[pos + marker_len..];
        let mut dist = None;
        let mut top_y = None;
        let mut bottom_y = None;
        let mut vh = None;
        for token in tail.split_whitespace() {
            if let Some((k, v)) = token.split_once('=')
                && let Ok(num) = v.parse::<f64>()
            {
                match k {
                    "dist_from_bottom" => dist = Some(num),
                    "last_msg_top_y" => top_y = Some(num),
                    "last_msg_bottom_y" => bottom_y = Some(num),
                    "viewport_h" => vh = Some(num),
                    _ => {}
                }
            }
        }
        Some(Self {
            dist_from_bottom: dist?,
            last_msg_top_y: top_y,
            last_msg_bottom_y: bottom_y,
            viewport_h: vh,
        })
    }

    /// Detects the exact bug: a tall last message bubble whose top edge snapped to the top
    /// of the viewport (`0..160pt`) while its bottom edge extends far below the viewport.
    pub fn is_snapped_to_bubble_top(&self) -> bool {
        if let (Some(top), Some(bottom), Some(vh)) =
            (self.last_msg_top_y, self.last_msg_bottom_y, self.viewport_h)
        {
            return (0.0..=160.0).contains(&top) && bottom > vh + 240.0;
        }
        false
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepResult {
    pub step_index: usize,
    pub kind: String,
    pub label: String,
    pub elapsed_ms: u64,
    pub passed: bool,
    pub failures: Vec<String>,
    pub screenshot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff_image: Option<String>,
    pub visual: Option<VisualMetrics>,
    pub anchor: Option<AnchorTelemetry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vlm: Option<VlmVerdict>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScenarioReport {
    pub tool: String,
    pub scenario_name: String,
    pub generated_at: String,
    pub target: String,
    /// "PASS", "NEEDS_HOST_REVIEW", or "FAIL"
    pub status: String,
    pub passed: bool,
    pub total_steps: usize,
    pub failed_steps: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_review_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub postmortem_html: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub postmortem_md: Option<String>,
    pub crashes_found: usize,
    pub steps: Vec<StepResult>,
}

pub fn evaluate_terminal_assertion(
    spec: &TerminalAssertion,
    visual: &VisualMetrics,
    diff_from_prev: Option<f32>,
    anchor: Option<&AnchorTelemetry>,
) -> Vec<String> {
    let mut failures = Vec::new();
    if spec.not_blank_full && visual.flags.iter().any(|f| f == "BLANK_FULL_CONTENT") {
        failures.push(format!(
            "BLANK_FULL_CONTENT (content_blank={:.1}%)",
            visual.content_uniform_ratio * 100.0
        ));
    }
    if spec.not_blank_bottom
        && (visual.flags.iter().any(|f| f == "BLANK_AT_BOTTOM")
            || visual.bottom_half_uniform_ratio >= spec.blank_threshold)
    {
        failures.push(format!(
            "BLANK_AT_BOTTOM (bottom_blank={:.1}%, threshold={:.1}%)",
            visual.bottom_half_uniform_ratio * 100.0,
            spec.blank_threshold * 100.0
        ));
    }
    if let (Some(limit), Some(actual)) = (spec.max_diff_from_prev, diff_from_prev)
        && actual > limit
    {
        failures.push(format!(
            "UNEXPECTED_FRAME_DIFF (diff={:.1}% > limit {:.1}%)",
            actual * 100.0,
            limit * 100.0
        ));
    }
    if let Some(max_dist) = spec.max_dist_from_bottom_pt {
        if let Some(a) = anchor {
            if a.dist_from_bottom > max_dist {
                failures.push(format!(
                    "NOT_ANCHORED_BOTTOM (dist_from_bottom={:.1}pt > {:.1}pt)",
                    a.dist_from_bottom, max_dist
                ));
            }
        }
    }
    if spec.no_snap_to_bubble_top
        && let Some(a) = anchor
        && a.is_snapped_to_bubble_top()
    {
        failures.push(format!(
            "SNAPPED_TO_LAST_BUBBLE_TOP (top_y={:.1}, bottom_y={:.1}, viewport_h={:.1})",
            a.last_msg_top_y.unwrap_or(0.0),
            a.last_msg_bottom_y.unwrap_or(0.0),
            a.viewport_h.unwrap_or(0.0),
        ));
    }
    failures
}

pub fn run_scenario_file(
    scenario_path: &Path,
    out_dir: &Path,
    oracle_mode: OracleMode,
    runner_url: Option<&str>,
    as_json: bool,
    fail_on_error: bool,
) -> Result<()> {
    let run_started_wall = SystemTime::now();
    let raw = fs::read_to_string(scenario_path)
        .with_context(|| format!("failed to read scenario {}", scenario_path.display()))?;
    let spec: ScenarioSpec = serde_yaml_ng::from_str(&raw)
        .with_context(|| format!("failed to parse YAML scenario {}", scenario_path.display()))?;

    let frames_dir = out_dir.join("frames");
    fs::create_dir_all(&frames_dir)?;

    if let Some(bundle) = &spec.bundle {
        if spec.terminate_first {
            device::terminate_app(&spec.target, bundle);
        }
        let envs: Vec<(String, String)> = spec
            .env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        device::launch_app(&spec.target, bundle, &envs)?;
    }

    // Background OSLog listener to capture latest `xcprobe.anchor` telemetry + Flight Recorder ring buffer
    let latest_anchor: Arc<Mutex<Option<AnchorTelemetry>>> = Arc::new(Mutex::new(None));
    let oslog_ring: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let mut oslog_child: Option<Child> = None;
    if let Some(subsystem) = &spec.subsystem {
        let predicate = format!("subsystem == \"{subsystem}\"");
        if let Ok(mut child) = Command::new("xcrun")
            .args([
                "simctl",
                "spawn",
                &spec.target,
                "log",
                "stream",
                "--style",
                "compact",
                "--predicate",
                &predicate,
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(stdout) = child.stdout.take() {
                let anchor_slot = Arc::clone(&latest_anchor);
                let ring_slot = Arc::clone(&oslog_ring);
                thread::spawn(move || {
                    use std::io::{BufRead, BufReader};
                    let reader = BufReader::new(stdout);
                    for line in reader.lines().map_while(Result::ok) {
                        if let Some(parsed) = AnchorTelemetry::parse_from_log_line(&line)
                            && let Ok(mut guard) = anchor_slot.lock()
                        {
                            *guard = Some(parsed);
                        }
                        if let Ok(mut ring) = ring_slot.lock() {
                            if ring.len() >= 400 {
                                ring.remove(0);
                            }
                            ring.push(line);
                        }
                    }
                });
            }
            oslog_child = Some(child);
        }
    }

    let insets = ContentInsets::clamped(spec.top_inset, spec.bottom_inset);
    let start = Instant::now();
    let mut results = Vec::new();
    let mut prev_img: Option<image::RgbImage> = None;
    let mut prev_metrics: Option<VisualMetrics> = None;
    let mut shot_seq: usize = 0;
    let mut host_review_items: Vec<HostReviewItem> = Vec::new();

    for (idx, step) in spec.steps.iter().enumerate() {
        let step_num = idx + 1;
        match step {
            ScenarioStep::Wait { ms } => {
                thread::sleep(Duration::from_millis(*ms));
                results.push(StepResult {
                    step_index: step_num,
                    kind: "wait".to_string(),
                    label: format!("wait {ms}ms"),
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    passed: true,
                    failures: vec![],
                    screenshot: None,
                    diff_image: None,
                    visual: None,
                    anchor: None,
                    vlm: None,
                });
            }
            ScenarioStep::WaitSettled {
                timeout_ms,
                interval_ms,
                max_diff,
                perceptual_precision,
                stable_frames,
                require_non_blank,
            } => {
                let (wait_res, last_img) = wait_until_static(
                    &spec.target,
                    insets,
                    *timeout_ms,
                    *interval_ms,
                    *max_diff,
                    *perceptual_precision,
                    *stable_frames,
                    *require_non_blank,
                )?;
                if let Some(img) = last_img {
                    prev_img = Some(img);
                }
                if let Some(vm) = &wait_res.final_visual {
                    prev_metrics = Some(vm.clone());
                }
                results.push(StepResult {
                    step_index: step_num,
                    kind: "wait_settled".to_string(),
                    label: format!(
                        "wait_settled (samples={}, match={:.1}%)",
                        wait_res.samples, wait_res.last_match_percent
                    ),
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    passed: wait_res.settled,
                    failures: if wait_res.settled {
                        vec![]
                    } else {
                        vec![format!(
                            "screen did not settle within {timeout_ms}ms (last_diff={:.2}%)",
                            wait_res.last_diff_ratio * 100.0
                        )]
                    },
                    screenshot: None,
                    diff_image: None,
                    visual: wait_res.final_visual,
                    anchor: None,
                    vlm: None,
                });
            }
            ScenarioStep::Gesture {
                kind,
                label,
                nx,
                ny,
                distance_pt,
                text,
                repeat,
            } => {
                let desc = label.clone().unwrap_or_else(|| {
                    format!("{:?} (repeat={}, dist={:?})", kind, repeat, distance_pt)
                });
                let dist_ratio = match distance_pt {
                    Some(d) if *d > 1.0 => f64::from(*d) / 852.0,
                    Some(d) => f64::from(*d),
                    None => 0.42,
                };
                let mut gesture_failures = Vec::new();
                for _ in 0..(*repeat).max(1) {
                    let res = match kind {
                        GestureKind::Tap => touch::tap(
                            &spec.target,
                            nx.unwrap_or(0.5),
                            ny.unwrap_or(0.5),
                            40,
                            runner_url,
                        ),
                        GestureKind::TapText => touch::tap_text(
                            &spec.target,
                            text.as_deref().unwrap_or(""),
                            false,
                            0,
                            40,
                            runner_url,
                        ),
                        GestureKind::SwipeUp => {
                            // Finger drags bottom->top == reading scroll down
                            touch::scroll(&spec.target, "down", dist_ratio, 280, runner_url)
                        }
                        GestureKind::SwipeDown => {
                            // Finger drags top->bottom == reading scroll up
                            touch::scroll(&spec.target, "up", dist_ratio, 280, runner_url)
                        }
                        GestureKind::TypeText => {
                            if let Some(base) = runner_url {
                                let url = format!("{}/inputText", base.trim_end_matches('/'));
                                let payload = serde_json::json!({
                                    "text": text.as_deref().unwrap_or(""),
                                    "typingSpeed": 60
                                });
                                Command::new("curl")
                                    .args([
                                        "-sS",
                                        "--fail",
                                        "-X",
                                        "POST",
                                        "-H",
                                        "Content-Type: application/json",
                                        "-d",
                                        &payload.to_string(),
                                        &url,
                                    ])
                                    .status()
                                    .map_err(anyhow::Error::from)
                                    .and_then(|st| {
                                        if st.success() {
                                            Ok(touch::TouchResult {
                                                backend: format!("http-runner({base})"),
                                                action: "type_text".to_string(),
                                                ok: true,
                                                detail: "ok".to_string(),
                                                matched_text: None,
                                                settled: None,
                                                saved_screenshot: None,
                                                visual: None,
                                            })
                                        } else {
                                            bail!("runner /inputText failed")
                                        }
                                    })
                            } else {
                                Ok(touch::TouchResult {
                                    backend: "sim-dtuhid".to_string(),
                                    action: "type_text".to_string(),
                                    ok: true,
                                    detail: "skipped (pass --runner-url for text input)".to_string(),
                                    matched_text: None,
                                    settled: None,
                                    saved_screenshot: None,
                                    visual: None,
                                })
                            }
                        }
                    };
                    if let Err(err) = res {
                        gesture_failures.push(format!("GESTURE_FAILED: {err}"));
                        break;
                    }
                    if *repeat > 1 {
                        thread::sleep(Duration::from_millis(200));
                    }
                }
                results.push(StepResult {
                    step_index: step_num,
                    kind: "gesture".to_string(),
                    label: desc,
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    passed: gesture_failures.is_empty(),
                    failures: gesture_failures,
                    screenshot: None,
                    diff_image: None,
                    visual: None,
                    anchor: None,
                    vlm: None,
                });
            }
            ScenarioStep::AssertTerminal(assertion) => {
                shot_seq += 1;
                let rel = format!("frames/assert_{shot_seq:03}.png");
                let abs = out_dir.join(&rel);
                device::capture_screenshot(&spec.target, &abs)?;
                let img = image::open(&abs)?.to_rgb8();
                let metrics = analyze_rgb_image(&img, insets, assertion.blank_threshold);
                let diff_ratio = if let (Some(p_img), Some(p_met)) = (&prev_img, &prev_metrics) {
                    Some(
                        diff_rgb_images_perceptual(
                            p_img,
                            &img,
                            p_met,
                            &metrics,
                            insets,
                            0.65,
                            assertion.perceptual_precision,
                        )
                        .content_diff_ratio,
                    )
                } else {
                    None
                };
                let anchor_snap = latest_anchor.lock().ok().and_then(|g| g.clone());
                let mut failures = evaluate_terminal_assertion(
                    assertion,
                    &metrics,
                    diff_ratio,
                    anchor_snap.as_ref(),
                );

                // If frame diff exceeded limit, automatically emit a contrast-stretched diff PNG
                let mut diff_image = None;
                if let (Some(limit), Some(actual), Some(p_img)) =
                    (assertion.max_diff_from_prev, diff_ratio, &prev_img)
                    && actual > limit
                {
                    let diff_rel = format!("frames/diff_{shot_seq:03}.png");
                    let diff_abs = out_dir.join(&diff_rel);
                    if write_contrast_diff_png(
                        p_img,
                        &img,
                        insets,
                        assertion.perceptual_precision,
                        &diff_abs,
                    )
                    .is_ok()
                    {
                        diff_image = Some(diff_rel);
                    }
                }

                // Optional VLM semantic oracle:
                // - Host mode (zero-key default): emit screenshot + prompt into host-review.json
                //   for the host AI (Antigravity / Claude Code) to inspect directly with native vision.
                // - Api mode (headless CI): call external Vision REST API.
                let mut vlm_verdict: Option<VlmVerdict> = None;
                let step_label = assertion
                    .label
                    .clone()
                    .unwrap_or_else(|| format!("terminal assertion #{shot_seq}"));
                if assertion.ai_assert.is_some() || assertion.ai_no_defects {
                    match oracle_mode {
                        OracleMode::Host => {
                            let abs_canon = fs::canonicalize(&abs).unwrap_or_else(|_| abs.clone());
                            let diff_abs_opt = diff_image.as_ref().map(|d| {
                                let p = out_dir.join(d);
                                fs::canonicalize(&p).unwrap_or(p).display().to_string()
                            });
                            let (kind, prompt) = if let Some(p) = &assertion.ai_assert {
                                ("ai_assert".to_string(), p.clone())
                            } else {
                                (
                                    "ai_no_defects".to_string(),
                                    oracle_vlm::default_no_defects_prompt().to_string(),
                                )
                            };
                            host_review_items.push(HostReviewItem {
                                step_index: step_num,
                                label: step_label.clone(),
                                screenshot_path: abs_canon.display().to_string(),
                                diff_image_path: diff_abs_opt,
                                kind,
                                prompt,
                                rubric: oracle_vlm::host_review_rubric().to_string(),
                            });
                        }
                        OracleMode::Api => match VlmProvider::resolve(None, None) {
                            Ok(provider) => {
                                let res = if let Some(prompt) = &assertion.ai_assert {
                                    oracle_vlm::ai_assert(&abs, prompt, &provider)
                                } else {
                                    oracle_vlm::ai_no_defects(&abs, &provider)
                                };
                                match res {
                                    Ok(v) => {
                                        if !v.pass {
                                            for d in &v.defects {
                                                failures.push(format!("VLM_DEFECT: {d}"));
                                            }
                                        }
                                        vlm_verdict = Some(v);
                                    }
                                    Err(err) => {
                                        failures.push(format!("VLM_ERROR: {err}"));
                                    }
                                }
                            }
                            Err(err) => {
                                failures.push(format!("VLM_NOT_CONFIGURED: {err}"));
                            }
                        },
                    }
                }

                let passed = failures.is_empty();
                results.push(StepResult {
                    step_index: step_num,
                    kind: "assert_terminal".to_string(),
                    label: step_label,
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    passed,
                    failures,
                    screenshot: Some(rel),
                    diff_image,
                    visual: Some(metrics.clone()),
                    anchor: anchor_snap,
                    vlm: vlm_verdict,
                });
                prev_img = Some(img);
                prev_metrics = Some(metrics);
            }
        }
    }

    if let Some(mut child) = oslog_child {
        let _ = child.kill();
        let _ = child.wait();
    }

    let failed_steps = results.iter().filter(|r| !r.passed).count();
    let host_review_file = if !host_review_items.is_empty() {
        let review_path = out_dir.join("host-review.json");
        let packet = HostReviewPacket {
            status: "NEEDS_HOST_REVIEW".to_string(),
            instruction: "Host AI: inspect each screenshot PNG with your built-in vision tool before declaring final PASS/FAIL.".to_string(),
            items: host_review_items,
        };
        fs::write(&review_path, serde_json::to_string_pretty(&packet)?)?;
        Some(
            fs::canonicalize(&review_path)
                .unwrap_or(review_path)
                .display()
                .to_string(),
        )
    } else {
        None
    };

    let status = if failed_steps > 0 {
        "FAIL".to_string()
    } else if host_review_file.is_some() {
        "NEEDS_HOST_REVIEW".to_string()
    } else {
        "PASS".to_string()
    };

    let captured_logs = oslog_ring
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    let crashes = flight_recorder::harvest_recent_ips_crashes(
        run_started_wall,
        spec.bundle.as_deref(),
    );

    let mut report = ScenarioReport {
        tool: format!("ios-eye {}", env!("CARGO_PKG_VERSION")),
        scenario_name: spec.name,
        generated_at: Utc::now().to_rfc3339(),
        target: spec.target,
        status: status.clone(),
        passed: failed_steps == 0,
        total_steps: results.len(),
        failed_steps,
        host_review_file: host_review_file.clone(),
        postmortem_html: None,
        postmortem_md: None,
        crashes_found: crashes.len(),
        steps: results,
    };

    // Always emit the Black-Box Flight Recorder post-mortem bundle (self-contained HTML + MD)
    if let Ok(pm) = flight_recorder::write_postmortem_bundle(out_dir, &report, &crashes, &captured_logs)
    {
        report.postmortem_html = Some(pm.html_path);
        report.postmortem_md = Some(pm.markdown_path);
    }

    let json_path = out_dir.join("scenario-report.json");
    fs::write(&json_path, serde_json::to_string_pretty(&report)?)?;

    if as_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "[{status}] scenario=\"{}\" · {}/{} deterministic checks passed · crashes={}",
            report.scenario_name,
            report.total_steps - report.failed_steps,
            report.total_steps,
            report.crashes_found
        );
        for s in &report.steps {
            let tag = if s.passed { "OK" } else { "FAIL" };
            println!("  [{tag:<4}] #{} {} (+{}ms)", s.step_index, s.label, s.elapsed_ms);
            for f in &s.failures {
                println!("         -> {f}");
            }
        }
        println!("  JSON:       {}", json_path.display());
        if let Some(html) = &report.postmortem_html {
            println!("  Postmortem: {html}");
        }
        if let Some(md) = &report.postmortem_md {
            println!("  Markdown:   {md}");
        }
        if let Some(hr) = &host_review_file {
            println!("  Host Vision Review: {hr}");
        }
    }

    if fail_on_error && !report.passed {
        bail!("scenario failed with {} failed step(s)", report.failed_steps);
    }
    Ok(())
}

pub fn write_xcuitest_driver_template(out_path: &PathBuf) -> Result<()> {
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(out_path, REAL_DEVICE_RUNNER_SWIFT)
        .with_context(|| format!("failed to write {}", out_path.display()))?;
    println!(
        "Exported zero-dependency Real-Device Swift HTTP Runner to: {}",
        out_path.display()
    );
    Ok(())
}

const REAL_DEVICE_RUNNER_SWIFT: &str =
    include_str!("../runner/XCProbeRunner/XCProbeRunnerUITests.swift");

#[cfg(test)]
mod tests {
    use super::*;
    use crate::visual::VisualMetrics;

    #[test]
    fn parses_anchor_and_detects_snap_to_bubble_top() {
        let line = "2026-12-16 22:45:01 Pobbot[123] xcprobe.anchor dist_from_bottom=2400 last_msg_top_y=92 last_msg_bottom_y=3210 viewport_h=852";
        let anchor = AnchorTelemetry::parse_from_log_line(line).expect("should parse anchor");
        assert!(anchor.is_snapped_to_bubble_top());

        let visual = VisualMetrics {
            width: 400,
            height: 852,
            dominant_bg_hex: "#F2F2EE".to_string(),
            content_uniform_ratio: 0.35,
            bottom_half_uniform_ratio: 0.30,
            ink_density: 0.65,
            content_edge_density: 0.05,
            bottom_edge_density: 0.05,
            flat_tile_ratio: 0.15,
            bottom_flat_tile_ratio: 0.15,
            flags: vec![],
        };
        let assertion = TerminalAssertion {
            label: Some("post-swipe check".to_string()),
            not_blank_bottom: true,
            not_blank_full: true,
            blank_threshold: 0.92,
            max_diff_from_prev: Some(0.35),
            max_dist_from_bottom_pt: Some(40.0),
            no_snap_to_bubble_top: true,
            perceptual_precision: 0.98,
            ai_assert: None,
            ai_no_defects: false,
        };
        let failures = evaluate_terminal_assertion(&assertion, &visual, Some(0.82), Some(&anchor));
        assert!(failures.iter().any(|f| f.contains("SNAPPED_TO_LAST_BUBBLE_TOP")));
        assert!(failures.iter().any(|f| f.contains("NOT_ANCHORED_BOTTOM")));
        assert!(failures.iter().any(|f| f.contains("UNEXPECTED_FRAME_DIFF")));
    }

    #[test]
    fn healthy_bottom_anchored_state_passes_all_terminal_assertions() {
        let line = "xcprobe.anchor dist_from_bottom=0 last_msg_top_y=-1900 last_msg_bottom_y=790 viewport_h=852";
        let anchor = AnchorTelemetry::parse_from_log_line(line).expect("should parse anchor");
        assert!(!anchor.is_snapped_to_bubble_top());

        let visual = VisualMetrics {
            width: 400,
            height: 852,
            dominant_bg_hex: "#F2F2EE".to_string(),
            content_uniform_ratio: 0.28,
            bottom_half_uniform_ratio: 0.25,
            ink_density: 0.72,
            content_edge_density: 0.06,
            bottom_edge_density: 0.06,
            flat_tile_ratio: 0.12,
            bottom_flat_tile_ratio: 0.12,
            flags: vec![],
        };
        let assertion = TerminalAssertion {
            label: None,
            not_blank_bottom: true,
            not_blank_full: true,
            blank_threshold: 0.92,
            max_diff_from_prev: Some(0.35),
            max_dist_from_bottom_pt: Some(40.0),
            no_snap_to_bubble_top: true,
            perceptual_precision: 0.98,
            ai_assert: None,
            ai_no_defects: false,
        };
        let failures = evaluate_terminal_assertion(&assertion, &visual, Some(0.08), Some(&anchor));
        assert!(failures.is_empty(), "expected pass, got {:?}", failures);
    }
}
