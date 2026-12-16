use crate::cli::{ChatProbeArgs, ChatWatchLogArgs, ReportFormat};
use crate::device;
use crate::report::{
    ChatProbeReport, ProbeAnomaly, ProbeFrameRecord, write_html_report, write_json_report,
};
use crate::visual::{ContentInsets, analyze_rgb_image, diff_rgb_images};
use anyhow::{Context, Result};
use chrono::Utc;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};

pub fn run_probe_position(args: ChatProbeArgs) -> Result<()> {
    let frames_dir = args.out.join("frames");
    fs::create_dir_all(&frames_dir)
        .with_context(|| format!("failed to create output dir {}", frames_dir.display()))?;

    if let Some(bundle) = &args.bundle {
        if args.terminate_first {
            device::terminate_app(&args.target, bundle);
        }
        let parsed_envs: Vec<(String, String)> = args
            .envs
            .iter()
            .filter_map(|raw| {
                let (k, v) = raw.split_once('=')?;
                Some((k.trim().to_string(), v.trim().to_string()))
            })
            .collect();
        device::launch_app(&args.target, bundle, &parsed_envs)?;
        let wait_ms = if args.warmup_ms > 0 {
            args.warmup_ms
        } else {
            800
        };
        thread::sleep(Duration::from_millis(wait_ms));
    } else if args.warmup_ms > 0 {
        thread::sleep(Duration::from_millis(args.warmup_ms));
    }

    // Optional concurrent OSLog capture
    let log_line_count = Arc::new(AtomicUsize::new(0));
    let mut oslog_child: Option<Child> = None;
    let mut oslog_file_rel: Option<String> = None;
    if let Some(subsystem) = &args.subsystem {
        let log_path = args.out.join("oslog.txt");
        let predicate = format!("subsystem == \"{subsystem}\"");
        if let Ok(mut child) = Command::new("xcrun")
            .args([
                "simctl",
                "spawn",
                &args.target,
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
                let counter = Arc::clone(&log_line_count);
                let log_path_bg = log_path.clone();
                thread::spawn(move || {
                    if let Ok(mut f) = File::create(&log_path_bg) {
                        let reader = BufReader::new(stdout);
                        for line in reader.lines().map_while(Result::ok) {
                            let _ = writeln!(f, "{line}");
                            counter.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                });
            }
            oslog_child = Some(child);
            oslog_file_rel = Some("oslog.txt".to_string());
        }
    }

    let insets = ContentInsets::clamped(args.top_inset, args.bottom_inset);
    let start = Instant::now();
    let total_dur = Duration::from_secs(args.duration.max(1));
    let interval = Duration::from_millis(args.interval_ms.max(150));

    let mut frames: Vec<ProbeFrameRecord> = Vec::new();
    let mut anomalies: Vec<ProbeAnomaly> = Vec::new();
    let mut prev_img: Option<image::RgbImage> = None;
    let mut prev_metrics: Option<crate::visual::VisualMetrics> = None;

    if !args.json {
        eprintln!(
            "xcprobe chat probe-position: target={} duration={}s interval={}ms",
            args.target, args.duration, args.interval_ms
        );
    }

    let mut idx: usize = 0;
    while start.elapsed() < total_dur {
        let loop_start = Instant::now();
        idx += 1;
        let rel_file = format!("frames/frame_{idx:04}.png");
        let abs_file = args.out.join(&rel_file);

        device::capture_screenshot(&args.target, &abs_file)?;
        let elapsed_ms = start.elapsed().as_millis() as u64;

        let img = image::open(&abs_file)
            .with_context(|| format!("failed to decode captured frame {}", abs_file.display()))?
            .to_rgb8();
        let metrics = analyze_rgb_image(&img, insets, args.blank_threshold);

        let diff = if let (Some(p_img), Some(p_met)) = (&prev_img, &prev_metrics) {
            Some(diff_rgb_images(
                p_img,
                &img,
                p_met,
                &metrics,
                insets,
                args.jump_threshold,
            ))
        } else {
            None
        };

        for flag in &metrics.flags {
            anomalies.push(ProbeAnomaly {
                frame_index: idx,
                elapsed_ms,
                kind: flag.clone(),
                detail: format!(
                    "bottom_blank={:.1}%, content_blank={:.1}%, edge_density={:.4}",
                    metrics.bottom_half_uniform_ratio * 100.0,
                    metrics.content_uniform_ratio * 100.0,
                    metrics.bottom_edge_density
                ),
                frame_file: rel_file.clone(),
            });
        }
        if let Some(d) = &diff {
            if d.blank_to_content_snap {
                anomalies.push(ProbeAnomaly {
                    frame_index: idx,
                    elapsed_ms,
                    kind: "BLANK_TO_CONTENT_SNAP".to_string(),
                    detail: format!(
                        "blank viewport suddenly snapped to content (bottom_diff={:.1}%)",
                        d.bottom_half_diff_ratio * 100.0
                    ),
                    frame_file: rel_file.clone(),
                });
            } else if d.sudden_full_jump {
                anomalies.push(ProbeAnomaly {
                    frame_index: idx,
                    elapsed_ms,
                    kind: "SUDDEN_FULL_JUMP".to_string(),
                    detail: format!(
                        "abrupt full-viewport jump in single sample (content_diff={:.1}%)",
                        d.content_diff_ratio * 100.0
                    ),
                    frame_file: rel_file.clone(),
                });
            }
        }

        frames.push(ProbeFrameRecord {
            index: idx,
            elapsed_ms,
            file: rel_file,
            visual: metrics.clone(),
            diff_from_prev: diff,
        });

        prev_img = Some(img);
        prev_metrics = Some(metrics);

        let spent = loop_start.elapsed();
        if spent < interval && start.elapsed() < total_dur {
            thread::sleep(interval - spent);
        }
    }

    if let Some(mut child) = oslog_child {
        let _ = child.kill();
        let _ = child.wait();
    }

    let report = ChatProbeReport {
        tool: format!("xcprobe {}", env!("CARGO_PKG_VERSION")),
        generated_at: Utc::now().to_rfc3339(),
        target: args.target,
        bundle: args.bundle,
        duration_secs: args.duration,
        interval_ms: args.interval_ms,
        total_frames: frames.len(),
        passed: anomalies.is_empty(),
        anomaly_count: anomalies.len(),
        anomalies,
        frames,
        oslog_lines_captured: log_line_count.load(Ordering::Relaxed),
        oslog_file: oslog_file_rel,
    };

    let json_path = if matches!(args.report, ReportFormat::Json | ReportFormat::Both) {
        Some(write_json_report(&report, &args.out)?)
    } else {
        None
    };
    let html_path = if matches!(args.report, ReportFormat::Html | ReportFormat::Both) {
        Some(write_html_report(&report, &args.out)?)
    } else {
        None
    };

    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        let verdict = if report.passed { "PASS" } else { "FAIL" };
        println!(
            "\n[{verdict}] sampled {} frames · {} anomalies · {} oslog lines",
            report.total_frames, report.anomaly_count, report.oslog_lines_captured
        );
        for a in &report.anomalies {
            println!(
                "  ! frame #{} (+{}ms) [{}] {}",
                a.frame_index, a.elapsed_ms, a.kind, a.detail
            );
        }
        if let Some(p) = json_path {
            println!("  JSON report: {p}");
        }
        if let Some(p) = html_path {
            println!("  HTML report: {p}");
        }
    }

    if args.fail_on_anomaly && !report.passed {
        std::process::exit(2);
    }

    Ok(())
}

pub fn run_watch_log(args: ChatWatchLogArgs) -> Result<()> {
    let mut predicate = format!("subsystem == \"{}\"", args.subsystem);
    if let Some(cat) = &args.category {
        predicate.push_str(&format!(" AND category == \"{cat}\""));
    }

    let mut child = Command::new("xcrun")
        .args([
            "simctl",
            "spawn",
            &args.target,
            "log",
            "stream",
            "--style",
            "compact",
            "--predicate",
            &predicate,
        ])
        .stdout(Stdio::piped())
        .spawn()
        .context("failed to spawn `xcrun simctl spawn ... log stream`")?;

    let start = Instant::now();
    if let Some(stdout) = child.stdout.take() {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            println!("{line}");
            if args.duration > 0 && start.elapsed().as_secs() >= args.duration {
                break;
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Ok(())
}
