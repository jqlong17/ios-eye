use crate::device;
use crate::flight_recorder;
use crate::oracle_vlm::encode_base64;
use crate::touch;
use crate::visual::{self, ContentInsets, VisualMetrics};
use anyhow::{Context, Result, bail};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Instant, SystemTime};

// MARK: - Declarative Performance Stress Matrix YAML Schema

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatrixSpec {
    pub name: String,
    #[serde(default = "default_target")]
    pub target: String,
    pub bundle: String,
    /// Optional OSLog subsystem to capture app-internal `loadMs=` telemetry alongside glass timing
    #[serde(default)]
    pub subsystem: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default = "default_top_inset")]
    pub top_inset: f32,
    #[serde(default = "default_bottom_inset")]
    pub bottom_inset: f32,
    /// Optional shell command executed before all tiers (e.g. backup simulator sandbox)
    #[serde(default)]
    pub setup_cmd: Option<String>,
    /// Optional shell command executed after all tiers (always runs even on failure, e.g. restore backup)
    #[serde(default)]
    pub teardown_cmd: Option<String>,
    /// Shell command executed before each tier with env vars:
    /// IOS_EYE_TIER, IOS_EYE_COUNT, IOS_EYE_TARGET, IOS_EYE_BUNDLE
    pub seed_cmd: String,
    /// Scale tiers (e.g. smoke=2, typical=20, stress=200)
    pub tiers: Vec<MatrixTierSpec>,
    /// Probe sequence executed on every tier after launch+ready
    #[serde(default)]
    pub probes: Vec<MatrixProbeAction>,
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
pub struct MatrixTierSpec {
    /// Human-readable tier name (e.g. "smoke", "typical", "stress")
    pub name: String,
    /// Data scale count passed as IOS_EYE_COUNT (e.g. 2, 20, 200)
    pub count: usize,
    /// Optional max allowed launch-to-ready milliseconds before flagging budget violation
    #[serde(default)]
    pub max_launch_ms: Option<u64>,
    /// Optional max allowed probe step milliseconds before flagging budget violation
    #[serde(default)]
    pub max_probe_ms: Option<u64>,
    /// Launch readiness timeout (default 12000ms for heavy stress tiers)
    #[serde(default = "default_launch_timeout")]
    pub launch_timeout_ms: u64,
}

fn default_launch_timeout() -> u64 {
    12000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum MatrixProbeAction {
    /// Directional scroll in user reading direction (`down` | `up` | `left` | `right`)
    Scroll {
        label: String,
        direction: String,
        #[serde(default = "default_distance")]
        distance: f64,
        #[serde(default = "default_repeat")]
        repeat: usize,
    },
    /// Tap by visible text via macOS Vision OCR
    TapText {
        label: String,
        text: String,
        #[serde(default)]
        exact: bool,
    },
    /// Tap normalized coordinates (0.0..1.0)
    Tap {
        label: String,
        nx: f64,
        ny: f64,
    },
}

fn default_distance() -> f64 {
    0.45
}
fn default_repeat() -> usize {
    1
}

// MARK: - Matrix Report Data Structures

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeMeasurement {
    pub label: String,
    pub action: String,
    pub elapsed_ms: u64,
    /// Optional app-reported internal load latency parsed from OSLog (`loadMs=<float>`)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_load_ms: Option<f64>,
    pub settled: bool,
    pub visual_flags: Vec<String>,
    pub screenshot: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TierResult {
    pub name: String,
    pub count: usize,
    pub seed_ms: u64,
    pub launch_ready_ms: u64,
    pub launch_settled: bool,
    pub launch_screenshot: Option<String>,
    pub launch_visual: Option<VisualMetrics>,
    pub probes: Vec<ProbeMeasurement>,
    pub crashes_found: usize,
    pub budget_violations: Vec<String>,
    pub passed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScalingSummary {
    pub baseline_tier: String,
    pub baseline_count: usize,
    pub stress_tier: String,
    pub stress_count: usize,
    pub launch_ratio: f64,
    pub probe_ratios: BTreeMap<String, f64>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatrixReport {
    pub tool: String,
    pub matrix_name: String,
    pub generated_at: String,
    pub target: String,
    pub bundle: String,
    pub passed: bool,
    pub tiers: Vec<TierResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scaling: Option<ScalingSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html_report: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub markdown_report: Option<String>,
}

// MARK: - Execution Engine

pub fn run_matrix_file(
    matrix_path: &Path,
    out_dir: &Path,
    runner_url: Option<&str>,
    as_json: bool,
    fail_on_error: bool,
) -> Result<()> {
    let raw = fs::read_to_string(matrix_path)
        .with_context(|| format!("failed to read matrix YAML {}", matrix_path.display()))?;
    let spec: MatrixSpec = serde_yaml_ng::from_str(&raw)
        .with_context(|| format!("failed to parse matrix YAML {}", matrix_path.display()))?;

    if spec.tiers.is_empty() {
        bail!("matrix YAML must define at least one tier");
    }

    let frames_dir = out_dir.join("frames");
    fs::create_dir_all(&frames_dir)?;

    if let Some(setup) = &spec.setup_cmd {
        run_shell_hook("setup_cmd", setup, &spec.target, &spec.bundle, "setup", 0)?;
    }

    let run_result = execute_all_tiers(&spec, out_dir, runner_url);

    // Always run teardown_cmd so simulator state is safely restored even if a tier errors out
    if let Some(teardown) = &spec.teardown_cmd {
        if let Err(e) = run_shell_hook("teardown_cmd", teardown, &spec.target, &spec.bundle, "teardown", 0) {
            eprintln!("[warn] teardown_cmd failed: {e}");
        }
    }

    let tier_results = run_result?;
    let scaling = compute_scaling_summary(&tier_results);
    let all_passed = tier_results.iter().all(|t| t.passed);

    let mut report = MatrixReport {
        tool: format!("ios-eye {}", env!("CARGO_PKG_VERSION")),
        matrix_name: spec.name.clone(),
        generated_at: Utc::now().to_rfc3339(),
        target: spec.target.clone(),
        bundle: spec.bundle.clone(),
        passed: all_passed,
        tiers: tier_results,
        scaling,
        html_report: None,
        markdown_report: None,
    };

    let md_path = out_dir.join("matrix-report.md");
    fs::write(&md_path, render_matrix_markdown(&report))?;
    report.markdown_report = Some(md_path.display().to_string());

    let html_path = out_dir.join("matrix-report.html");
    fs::write(&html_path, render_matrix_html(out_dir, &report))?;
    report.html_report = Some(html_path.display().to_string());

    let json_path = out_dir.join("matrix-report.json");
    fs::write(&json_path, serde_json::to_string_pretty(&report)?)?;

    if as_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_matrix_table(&report, &json_path);
    }

    if fail_on_error && !report.passed {
        bail!("stress matrix failed one or more tier budgets/checks");
    }
    Ok(())
}

fn execute_all_tiers(
    spec: &MatrixSpec,
    out_dir: &Path,
    runner_url: Option<&str>,
) -> Result<Vec<TierResult>> {
    let insets = ContentInsets::clamped(spec.top_inset, spec.bottom_inset);
    let envs: Vec<(String, String)> = spec
        .env
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    let mut results = Vec::new();
    for tier in &spec.tiers {
        let tier_wall_start = SystemTime::now();
        device::terminate_app(&spec.target, &spec.bundle);

        // Optional background OSLog listener to capture app-internal `loadMs=` telemetry
        let latest_load_ms: Arc<Mutex<Option<f64>>> = Arc::new(Mutex::new(None));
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
                    let slot = Arc::clone(&latest_load_ms);
                    thread::spawn(move || {
                        use std::io::{BufRead, BufReader};
                        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                            if let Some(ms) = parse_load_ms_from_log(&line)
                                && let Ok(mut guard) = slot.lock()
                            {
                                *guard = Some(ms);
                            }
                        }
                    });
                }
                oslog_child = Some(child);
            }
        }

        // 1. Seed fixture data for this scale tier
        let seed_t0 = Instant::now();
        run_shell_hook(
            "seed_cmd",
            &spec.seed_cmd,
            &spec.target,
            &spec.bundle,
            &tier.name,
            tier.count,
        )?;
        let seed_ms = seed_t0.elapsed().as_millis() as u64;

        // 2. Cold launch app and measure time to first settled non-full-blank frame
        let launch_t0 = Instant::now();
        device::launch_app(&spec.target, &spec.bundle, &envs)?;
        let (wait_res, _) = visual::wait_until_static(
            &spec.target,
            insets,
            tier.launch_timeout_ms,
            250,
            0.005,
            0.98,
            2,
            true,
        )?;
        let launch_ready_ms = launch_t0.elapsed().as_millis() as u64;

        let launch_rel = format!("frames/{}_launch.png", sanitize_id(&tier.name));
        let launch_abs = out_dir.join(&launch_rel);
        device::capture_screenshot(&spec.target, &launch_abs)?;
        let launch_visual = visual::analyze_png_file(&launch_abs, insets, 0.92).ok();

        let mut violations = Vec::new();
        if !wait_res.settled {
            violations.push(format!(
                "LAUNCH_NOT_SETTLED (timeout={}ms)",
                tier.launch_timeout_ms
            ));
        }
        if let Some(v) = &launch_visual
            && v.flags.iter().any(|f| f == "BLANK_FULL_CONTENT")
        {
            violations.push("LAUNCH_BLANK_FULL_CONTENT".to_string());
        }
        if let Some(budget) = tier.max_launch_ms
            && launch_ready_ms > budget
        {
            violations.push(format!(
                "LAUNCH_BUDGET_EXCEEDED ({launch_ready_ms}ms > {budget}ms)"
            ));
        }

        // 3. Run probe actions for this tier
        let mut probe_results = Vec::new();
        for (p_idx, probe) in spec.probes.iter().enumerate() {
            if let Ok(mut g) = latest_load_ms.lock() {
                *g = None;
            }
            let p_t0 = Instant::now();
            let (label, action_name, act_res) = match probe {
                MatrixProbeAction::Scroll {
                    label,
                    direction,
                    distance,
                    repeat,
                } => {
                    let mut last_err = None;
                    for _ in 0..(*repeat).max(1) {
                        if let Err(e) =
                            touch::scroll(&spec.target, direction, *distance, 260, runner_url)
                        {
                            last_err = Some(e);
                            break;
                        }
                    }
                    (
                        label.clone(),
                        format!("scroll-{direction}"),
                        last_err.map_or(Ok(()), Err),
                    )
                }
                MatrixProbeAction::TapText { label, text, exact } => (
                    label.clone(),
                    format!("tap-text(\"{text}\")"),
                    touch::tap_text(&spec.target, text, *exact, 0, 40, runner_url).map(|_| ()),
                ),
                MatrixProbeAction::Tap { label, nx, ny } => (
                    label.clone(),
                    format!("tap({nx:.2},{ny:.2})"),
                    touch::tap(&spec.target, *nx, *ny, 40, runner_url).map(|_| ()),
                ),
            };

            let mut error_msg = None;
            let mut settled = false;
            let mut visual_flags = Vec::new();
            let mut shot_rel = None;

            if let Err(e) = act_res {
                error_msg = Some(e.to_string());
                violations.push(format!("PROBE_FAILED[{label}]: {e}"));
            } else {
                let (pw, _) = visual::wait_until_static(
                    &spec.target,
                    insets,
                    6000,
                    250,
                    0.005,
                    0.98,
                    2,
                    false,
                )?;
                settled = pw.settled;
                let rel = format!(
                    "frames/{}_probe_{:02}.png",
                    sanitize_id(&tier.name),
                    p_idx + 1
                );
                let abs = out_dir.join(&rel);
                if device::capture_screenshot(&spec.target, &abs).is_ok() {
                    if let Ok(vm) = visual::analyze_png_file(&abs, insets, 0.92) {
                        if vm.flags.iter().any(|f| f == "BLANK_FULL_CONTENT") {
                            violations.push(format!("PROBE_BLANK_FULL[{label}]"));
                        }
                        visual_flags = vm.flags;
                    }
                    shot_rel = Some(rel);
                }
            }

            let elapsed_ms = p_t0.elapsed().as_millis() as u64;
            if let Some(budget) = tier.max_probe_ms
                && elapsed_ms > budget
            {
                violations.push(format!(
                    "PROBE_BUDGET_EXCEEDED[{label}] ({elapsed_ms}ms > {budget}ms)"
                ));
            }

            let app_load_ms = latest_load_ms.lock().ok().and_then(|g| *g);
            probe_results.push(ProbeMeasurement {
                label,
                action: action_name,
                elapsed_ms,
                app_load_ms,
                settled,
                visual_flags,
                screenshot: shot_rel,
                error: error_msg,
            });
        }

        if let Some(mut child) = oslog_child {
            let _ = child.kill();
            let _ = child.wait();
        }

        let crashes =
            flight_recorder::harvest_recent_ips_crashes(tier_wall_start, Some(&spec.bundle));
        if !crashes.is_empty() {
            violations.push(format!("CRASHES_DETECTED ({})", crashes.len()));
        }

        let passed = violations.is_empty();
        results.push(TierResult {
            name: tier.name.clone(),
            count: tier.count,
            seed_ms,
            launch_ready_ms,
            launch_settled: wait_res.settled,
            launch_screenshot: Some(launch_rel),
            launch_visual,
            probes: probe_results,
            crashes_found: crashes.len(),
            budget_violations: violations,
            passed,
        });
    }

    Ok(results)
}

pub fn compute_scaling_summary(tiers: &[TierResult]) -> Option<ScalingSummary> {
    if tiers.len() < 2 {
        return None;
    }
    let first = tiers.first()?;
    let last = tiers.last()?;
    let base_launch = first.launch_ready_ms.max(1) as f64;
    let launch_ratio = (last.launch_ready_ms as f64) / base_launch;

    let mut probe_ratios = BTreeMap::new();
    let mut warnings = Vec::new();
    if launch_ratio >= 2.0 {
        warnings.push(format!(
            "Launch latency scaled {:.2}x from {} ({}) to {} ({})",
            launch_ratio, first.name, first.count, last.name, last.count
        ));
    }

    for (p0, p_last) in first.probes.iter().zip(last.probes.iter()) {
        let ratio = (p_last.elapsed_ms as f64) / (p0.elapsed_ms.max(1) as f64);
        probe_ratios.insert(p0.label.clone(), (ratio * 100.0).round() / 100.0);
        if ratio >= 2.0 {
            warnings.push(format!(
                "Probe \"{}\" scaled {:.2}x ({}ms -> {}ms) between {} and {}",
                p0.label, ratio, p0.elapsed_ms, p_last.elapsed_ms, first.name, last.name
            ));
        }
    }

    Some(ScalingSummary {
        baseline_tier: first.name.clone(),
        baseline_count: first.count,
        stress_tier: last.name.clone(),
        stress_count: last.count,
        launch_ratio: (launch_ratio * 100.0).round() / 100.0,
        probe_ratios,
        warnings,
    })
}

fn run_shell_hook(
    hook_name: &str,
    cmd: &str,
    target: &str,
    bundle: &str,
    tier: &str,
    count: usize,
) -> Result<()> {
    let output = Command::new("sh")
        .args(["-c", cmd])
        .env("IOS_EYE_TARGET", target)
        .env("IOS_EYE_BUNDLE", bundle)
        .env("IOS_EYE_TIER", tier)
        .env("IOS_EYE_COUNT", count.to_string())
        .output()
        .with_context(|| format!("failed to spawn {hook_name}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        bail!(
            "{hook_name} failed for tier={tier} count={count}: {} {}",
            stderr.trim(),
            stdout.trim()
        );
    }
    Ok(())
}

fn sanitize_id(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

pub fn parse_load_ms_from_log(line: &str) -> Option<f64> {
    let idx = line.find("loadMs=")?;
    let tail = &line[idx + "loadMs=".len()..];
    let token = tail.split(|c: char| !c.is_ascii_digit() && c != '.').next()?;
    token.parse::<f64>().ok()
}

fn print_matrix_table(report: &MatrixReport, json_path: &Path) {
    let tag = if report.passed { "PASS" } else { "FAIL" };
    println!(
        "[{tag}] Stress Matrix: \"{}\" ({} tiers)",
        report.matrix_name,
        report.tiers.len()
    );
    println!(
        "{:<10} {:>6} {:>9} {:>11} {:>8}  {}",
        "TIER", "COUNT", "SEED_MS", "LAUNCH_MS", "CRASHES", "PROBES / STATUS"
    );
    for t in &report.tiers {
        let probe_str = t
            .probes
            .iter()
            .map(|p| {
                if let Some(ms) = p.app_load_ms {
                    format!("{}={}ms(app={:.1}ms)", p.label, p.elapsed_ms, ms)
                } else {
                    format!("{}={}ms", p.label, p.elapsed_ms)
                }
            })
            .collect::<Vec<_>>()
            .join(" | ");
        let st = if t.passed { "OK" } else { "FAIL" };
        println!(
            "{:<10} {:>6} {:>9} {:>11} {:>8}  [{}] {}",
            t.name, t.count, t.seed_ms, t.launch_ready_ms, t.crashes_found, st, probe_str
        );
        for v in &t.budget_violations {
            println!("           -> {v}");
        }
    }
    if let Some(sc) = &report.scaling {
        println!(
            "  Scaling ({}:{} -> {}:{}): launch={:.2}x",
            sc.baseline_tier, sc.baseline_count, sc.stress_tier, sc.stress_count, sc.launch_ratio
        );
        for w in &sc.warnings {
            println!("  [WARN] {w}");
        }
    }
    println!("  JSON:     {}", json_path.display());
    if let Some(h) = &report.html_report {
        println!("  HTML:     {h}");
    }
    if let Some(m) = &report.markdown_report {
        println!("  Markdown: {m}");
    }
}

fn render_matrix_markdown(report: &MatrixReport) -> String {
    let mut md = format!("# ios-eye Performance Stress Matrix — {}\n\n", report.matrix_name);
    md.push_str(&format!(
        "- **Status**: `{}` | **Target**: `{}` | **Bundle**: `{}` | **Generated**: `{}`\n\n",
        if report.passed { "PASS" } else { "FAIL" },
        report.target,
        report.bundle,
        report.generated_at
    ));
    md.push_str("| Tier | Scale | Seed (ms) | Launch Ready (ms) | Crashes | Probes | Verdict |\n");
    md.push_str("| --- | ---: | ---: | ---: | ---: | --- | --- |\n");
    for t in &report.tiers {
        let probes = t
            .probes
            .iter()
            .map(|p| format!("{}: `{}ms`", p.label, p.elapsed_ms))
            .collect::<Vec<_>>()
            .join("<br>");
        let verdict = if t.passed {
            "PASS".to_string()
        } else {
            format!("FAIL ({})", t.budget_violations.join("; "))
        };
        md.push_str(&format!(
            "| **{}** | {} | {} | {} | {} | {} | {} |\n",
            t.name, t.count, t.seed_ms, t.launch_ready_ms, t.crashes_found, probes, verdict
        ));
    }
    if let Some(sc) = &report.scaling {
        md.push_str(&format!(
            "\n## Scaling Factor ({}: {} -> {}: {})\n\n- Launch Ready Ratio: **{:.2}x**\n",
            sc.baseline_tier, sc.baseline_count, sc.stress_tier, sc.stress_count, sc.launch_ratio
        ));
        for (k, v) in &sc.probe_ratios {
            md.push_str(&format!("- Probe `{k}` Ratio: **{v:.2}x**\n"));
        }
        for w in &sc.warnings {
            md.push_str(&format!("- Warning: {w}\n"));
        }
    }
    md
}

fn render_matrix_html(out_dir: &Path, report: &MatrixReport) -> String {
    let mut rows = String::new();
    for t in &report.tiers {
        let cls = if t.passed { "pass" } else { "fail" };
        let probes_html = t
            .probes
            .iter()
            .map(|p| format!("<div><strong>{}</strong>: {} ms</div>", p.label, p.elapsed_ms))
            .collect::<Vec<_>>()
            .join("");
        let img_html = t
            .launch_screenshot
            .as_ref()
            .and_then(|rel| fs::read(out_dir.join(rel)).ok())
            .map(|b| {
                format!(
                    "<img src=\"data:image/png;base64,{}\" style=\"width:120px;border-radius:6px;border:1px solid #ddd\"/>",
                    encode_base64(&b)
                )
            })
            .unwrap_or_default();
        rows.push_str(&format!(
            "<tr class=\"{cls}\"><td><strong>{}</strong></td><td>{}</td><td>{} ms</td><td><strong>{} ms</strong></td><td>{}</td><td>{}</td><td>{}</td></tr>",
            t.name, t.count, t.seed_ms, t.launch_ready_ms, t.crashes_found, probes_html, img_html
        ));
    }
    format!(
        r#"<!doctype html>
<html><head><meta charset="utf-8"/><title>ios-eye Matrix — {}</title>
<style>
body{{font-family:-apple-system,sans-serif;padding:24px;background:#f6f6f3;color:#1f2328}}
table{{width:100%;border-collapse:collapse;background:#fff;border-radius:10px;overflow:hidden;border:1px solid #e5e5df}}
th,td{{padding:12px 14px;border-bottom:1px solid #ecece6;text-align:left;vertical-align:top;font-size:13px}}
th{{background:#fafaf7;font-weight:600}}
tr.fail{{background:#fff5f5}}
</style></head>
<body>
<h1>ios-eye Stress Matrix — {}</h1>
<p>Target: {} · Bundle: {} · Generated: {}</p>
<table>
<thead><tr><th>Tier</th><th>Scale</th><th>Seed</th><th>Launch Ready</th><th>Crashes</th><th>Probes</th><th>Launch Frame</th></tr></thead>
<tbody>{}</tbody>
</table>
</body></html>"#,
        report.matrix_name,
        report.matrix_name,
        report.target,
        report.bundle,
        report.generated_at,
        rows
    )
}

pub fn write_matrix_template(out_path: &Path) -> Result<()> {
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(out_path, MATRIX_TEMPLATE_YAML)
        .with_context(|| format!("failed to write {}", out_path.display()))?;
    println!("Generated 3-tier stress matrix template at: {}", out_path.display());
    Ok(())
}

const MATRIX_TEMPLATE_YAML: &str = r#"name: "iOS List & Navigation 3-Tier Performance Matrix"
target: booted
bundle: com.example.myapp
top_inset: 0.14
bottom_inset: 0.14

# Optional: backup & restore app container before/after stress seeding
# setup_cmd: "./scripts/backup-sim-data.sh"
# teardown_cmd: "./scripts/restore-sim-data.sh"

# Executed before each tier with IOS_EYE_TIER, IOS_EYE_COUNT, IOS_EYE_TARGET, IOS_EYE_BUNDLE
seed_cmd: "./scripts/seed-items.py --count $IOS_EYE_COUNT"

tiers:
  - name: smoke
    count: 2
    max_launch_ms: 5000
    max_probe_ms: 4000
  - name: typical
    count: 20
    max_launch_ms: 6000
    max_probe_ms: 4500
  - name: stress
    count: 200
    max_launch_ms: 10000
    max_probe_ms: 6000

probes:
  - action: scroll
    label: "list_scroll_down"
    direction: down
    distance: 0.50
    repeat: 2
  - action: scroll
    label: "list_scroll_up"
    direction: up
    distance: 0.50
    repeat: 2
  - action: tap
    label: "open_first_item"
    nx: 0.35
    ny: 0.20
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_scaling_ratio_and_flags_degradation() {
        let make_tier = |name: &str, count: usize, launch: u64, probe: u64| TierResult {
            name: name.into(),
            count,
            seed_ms: 10,
            launch_ready_ms: launch,
            launch_settled: true,
            launch_screenshot: None,
            launch_visual: None,
            probes: vec![ProbeMeasurement {
                label: "open_chat".into(),
                action: "tap".into(),
                elapsed_ms: probe,
                app_load_ms: None,
                settled: true,
                visual_flags: vec![],
                screenshot: None,
                error: None,
            }],
            crashes_found: 0,
            budget_violations: vec![],
            passed: true,
        };
        let tiers = vec![
            make_tier("smoke", 2, 1000, 500),
            make_tier("typical", 20, 1400, 700),
            make_tier("stress", 200, 3200, 1800),
        ];
        let summary = compute_scaling_summary(&tiers).expect("should compute scaling");
        assert_eq!(summary.launch_ratio, 3.2);
        assert_eq!(summary.probe_ratios.get("open_chat"), Some(&3.6));
        assert_eq!(summary.warnings.len(), 2);
    }
}
