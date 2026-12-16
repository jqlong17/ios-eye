use crate::cli::PerfTraceArgs;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs;
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerfTraceReport {
    pub tool: String,
    pub target: String,
    pub bundle: String,
    pub template: String,
    pub duration_secs: u64,
    pub trace_path: String,
    pub hitch_count: usize,
    pub total_hitch_ms: f64,
    pub max_hitch_ms: f64,
    pub hitch_ms_per_sec: f64,
    pub passed: bool,
    pub raw_tables: Vec<String>,
}

pub fn run_perf_trace(args: PerfTraceArgs) -> Result<()> {
    fs::create_dir_all(&args.out)
        .with_context(|| format!("failed to create output dir {}", args.out.display()))?;
    let trace_path = args.out.join("capture.trace");
    if trace_path.exists() {
        let _ = fs::remove_dir_all(&trace_path);
    }

    // Resolve target UDID and detect whether target is an iOS Simulator
    let sims = crate::device::list_simulators().unwrap_or_default();
    let (device_arg, is_simulator) = if args.target == "booted" {
        let udid = sims
            .iter()
            .find(|s| s.state == "Booted")
            .map(|s| s.udid.clone())
            .ok_or_else(|| anyhow::anyhow!("no booted simulator found"))?;
        (udid, true)
    } else {
        let is_sim = sims.iter().any(|s| s.udid == args.target);
        (args.target.clone(), is_sim)
    };

    let template = if args.template.eq_ignore_ascii_case("auto") {
        if is_simulator {
            "Time Profiler".to_string()
        } else {
            "Animation Hitches".to_string()
        }
    } else {
        args.template.clone()
    };

    // Launch (or locate running PID of) the target bundle on simulator
    let pid = resolve_or_launch_pid(&device_arg, &args.bundle)?;

    if !args.json {
        eprintln!(
            "xcprobe perf trace: template=\"{}\" target={} (simulator={}) pid={} duration={}s",
            template, device_arg, is_simulator, pid, args.duration
        );
    }

    let time_limit = format!("{}s", args.duration.max(3));
    let record_out = Command::new("xcrun")
        .args([
            "xctrace",
            "record",
            "--template",
            &template,
            "--device",
            &device_arg,
            "--attach",
            &pid,
            "--time-limit",
            &time_limit,
            "--output",
        ])
        .arg(&trace_path)
        .output()
        .context("failed to run `xcrun xctrace record`")?;

    if !record_out.status.success() {
        bail!(
            "xctrace record failed: {}",
            String::from_utf8_lossy(&record_out.stderr).trim()
        );
    }

    // Inspect TOC to discover available tables (e.g. hitches)
    let toc_out = Command::new("xcrun")
        .args(["xctrace", "export", "--input"])
        .arg(&trace_path)
        .arg("--toc")
        .output()
        .context("failed to export xctrace TOC")?;
    let toc_xml = String::from_utf8_lossy(&toc_out.stdout).to_string();
    let raw_tables = extract_table_schemas(&toc_xml);

    // Export hitches table if present
    let mut hitch_durations_ms: Vec<f64> = Vec::new();
    for schema in ["hitches", "core-animation-hitches", "hang-risks"] {
        if raw_tables.iter().any(|t| t == schema) {
            let xpath = format!("/trace-toc/run[@number=\"1\"]/data/table[@schema=\"{schema}\"]");
            if let Ok(exp) = Command::new("xcrun")
                .args(["xctrace", "export", "--input"])
                .arg(&trace_path)
                .args(["--xpath", &xpath])
                .output()
                && exp.status.success()
            {
                let xml = String::from_utf8_lossy(&exp.stdout);
                hitch_durations_ms.extend(extract_duration_ms_values(&xml));
                break;
            }
        }
    }

    let hitch_count = hitch_durations_ms.len();
    let total_hitch_ms: f64 = hitch_durations_ms.iter().sum();
    let max_hitch_ms: f64 = hitch_durations_ms
        .iter()
        .copied()
        .fold(0.0_f64, f64::max);
    let hitch_ms_per_sec = total_hitch_ms / (args.duration.max(1) as f64);
    let passed = hitch_ms_per_sec <= args.max_hitch_ms_per_sec;

    let report = PerfTraceReport {
        tool: format!("xcprobe {}", env!("CARGO_PKG_VERSION")),
        target: device_arg,
        bundle: args.bundle,
        template,
        duration_secs: args.duration,
        trace_path: trace_path.display().to_string(),
        hitch_count,
        total_hitch_ms,
        max_hitch_ms,
        hitch_ms_per_sec,
        passed,
        raw_tables,
    };

    let json_path = args.out.join("perf-report.json");
    fs::write(&json_path, serde_json::to_string_pretty(&report)?)?;

    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        let verdict = if report.passed { "PASS" } else { "FAIL" };
        println!(
            "[{verdict}] hitches={} · total={:.2}ms · max={:.2}ms · ratio={:.2} ms/s (limit {:.2} ms/s)",
            report.hitch_count,
            report.total_hitch_ms,
            report.max_hitch_ms,
            report.hitch_ms_per_sec,
            args.max_hitch_ms_per_sec
        );
        println!("  Trace: {}", report.trace_path);
        println!("  JSON:  {}", json_path.display());
    }

    if args.fail_on_hitch && !passed {
        std::process::exit(2);
    }
    Ok(())
}

fn resolve_or_launch_pid(device_udid: &str, bundle_id: &str) -> Result<String> {
    let out = Command::new("xcrun")
        .args(["simctl", "launch", device_udid, bundle_id])
        .output()
        .context("failed to launch bundle on simulator")?;
    if !out.status.success() {
        bail!(
            "simctl launch failed for {bundle_id}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    // Output format: "<bundle_id>: <pid>"
    let stdout = String::from_utf8_lossy(&out.stdout);
    let pid = stdout
        .split(':')
        .next_back()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
        .ok_or_else(|| anyhow::anyhow!("could not parse PID from simctl launch output: {stdout}"))?;
    Ok(pid.to_string())
}

fn extract_table_schemas(toc_xml: &str) -> Vec<String> {
    let mut schemas = Vec::new();
    let needle = "schema=\"";
    let mut rest = toc_xml;
    while let Some(pos) = rest.find(needle) {
        let after = &rest[pos + needle.len()..];
        if let Some(end) = after.find('"') {
            let name = &after[..end];
            if !schemas.iter().any(|s| s == name) {
                schemas.push(name.to_string());
            }
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    schemas
}

/// Parses `<duration ... fmt="33.42 ms">33420000</duration>` entries from xctrace XML.
fn extract_duration_ms_values(xml: &str) -> Vec<f64> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(pos) = rest.find("<duration ") {
        let after = &rest[pos..];
        if let Some(gt) = after.find('>') {
            let body = &after[gt + 1..];
            if let Some(close) = body.find("</duration>") {
                let raw = body[..close].trim();
                if let Ok(ns) = raw.parse::<f64>()
                    && ns > 0.0
                {
                    out.push(ns / 1_000_000.0);
                }
                rest = &body[close + 11..];
                continue;
            }
        }
        break;
    }
    out
}
