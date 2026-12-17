mod chat;
mod cli;
mod device;
mod doctor;
mod flight_recorder;
mod matrix;
mod oracle_vlm;
mod perf;
mod report;
mod scenario;
mod touch;
mod visual;

use anyhow::Result;
use clap::Parser;
use cli::{
    AppCommand, ChatCommand, Cli, Commands, DeviceCommand, DriverCommand, MatrixCommand,
    OracleModeArg, PerfCommand, PostTouchArgs, TouchCommand, UiCommand, VisualCommand,
};
use std::path::PathBuf;
use visual::ContentInsets;

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Doctor => doctor::run_doctor(),

        Commands::Device { action } => match action {
            DeviceCommand::List { json } => device::run_device_list(json),
            DeviceCommand::Boot { target } => device::boot_simulator(&target),
        },

        Commands::App { action } => match action {
            AppCommand::Launch(args) => {
                if args.terminate_first {
                    device::terminate_app(&args.target, &args.bundle);
                }
                let envs: Vec<(String, String)> = args
                    .envs
                    .iter()
                    .filter_map(|e| e.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
                    .collect();
                device::launch_app(&args.target, &args.bundle, &envs)?;

                let insets = ContentInsets::clamped(args.top_inset, args.bottom_inset);
                let settled = if args.wait_ready {
                    let (res, _) = visual::wait_until_static(
                        &args.target,
                        insets,
                        args.timeout_ms,
                        250,
                        0.005,
                        0.98,
                        2,
                        true,
                    )?;
                    Some(res)
                } else {
                    None
                };

                let saved = if let Some(p) = &args.save {
                    if let Some(parent) = p.parent()
                        && !parent.as_os_str().is_empty()
                    {
                        std::fs::create_dir_all(parent)?;
                    }
                    device::capture_screenshot(&args.target, p)?;
                    Some(p.display().to_string())
                } else {
                    None
                };

                let ready_ok = settled.as_ref().map(|s| s.settled).unwrap_or(true);
                if args.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "ok": ready_ok,
                            "bundle": args.bundle,
                            "target": args.target,
                            "settled": settled,
                            "saved_screenshot": saved,
                        }))?
                    );
                } else {
                    let tag = if ready_ok { "READY" } else { "TIMEOUT" };
                    println!("[{tag}] launched {} on {}", args.bundle, args.target);
                    if let Some(s) = &settled {
                        println!(
                            "  Settled: {} ({}ms, {} samples, match={:.1}%)",
                            s.settled, s.elapsed_ms, s.samples, s.last_match_percent
                        );
                    }
                    if let Some(p) = &saved {
                        println!("  Saved:   {p}");
                    }
                }
                if args.wait_ready && !ready_ok {
                    anyhow::bail!(
                        "app {} did not reach a settled non-blank frame within {}ms",
                        args.bundle,
                        args.timeout_ms
                    );
                }
                Ok(())
            }
            AppCommand::Logs(args) => {
                let mut preds = Vec::new();
                if let Some(sub) = &args.subsystem {
                    preds.push(format!("subsystem == \"{sub}\""));
                }
                if let Some(proc) = &args.process {
                    preds.push(format!("process == \"{proc}\""));
                }
                let mut cmd = std::process::Command::new("xcrun");
                cmd.args(["simctl", "spawn", &args.target, "log", "stream", "--style", "compact"]);
                if !preds.is_empty() {
                    cmd.args(["--predicate", &preds.join(" OR ")]);
                }
                let mut child = cmd
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .spawn()?;
                let matched = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
                let filter = args.filter.clone();
                let stream_live = !args.json;
                if let Some(stdout) = child.stdout.take() {
                    let slot = std::sync::Arc::clone(&matched);
                    std::thread::spawn(move || {
                        use std::io::{BufRead, BufReader};
                        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                            let ok = filter
                                .as_deref()
                                .map(|f| line.contains(f))
                                .unwrap_or(true);
                            if ok {
                                if stream_live {
                                    println!("{line}");
                                }
                                if let Ok(mut g) = slot.lock() {
                                    g.push(line);
                                }
                            }
                        }
                    });
                }
                std::thread::sleep(std::time::Duration::from_secs(args.duration.max(1)));
                let _ = child.kill();
                let _ = child.wait();
                if args.json {
                    let lines = matched.lock().map(|g| g.clone()).unwrap_or_default();
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "target": args.target,
                            "duration_s": args.duration,
                            "filter": args.filter,
                            "count": lines.len(),
                            "lines": lines,
                        }))?
                    );
                }
                Ok(())
            }
        },

        Commands::Visual { action } => match action {
            VisualCommand::Check(args) => {
                let insets = ContentInsets::clamped(args.top_inset, args.bottom_inset);
                let temp_path: Option<PathBuf>;
                let path = if let Some(f) = args.file {
                    if let Some(save_p) = &args.save {
                        if let Some(parent) = save_p.parent()
                            && !parent.as_os_str().is_empty()
                        {
                            std::fs::create_dir_all(parent)?;
                        }
                        std::fs::copy(&f, save_p)?;
                    }
                    temp_path = None;
                    f
                } else if let Some(save_p) = &args.save {
                    if let Some(parent) = save_p.parent()
                        && !parent.as_os_str().is_empty()
                    {
                        std::fs::create_dir_all(parent)?;
                    }
                    device::capture_screenshot(&args.target, save_p)?;
                    temp_path = None;
                    save_p.clone()
                } else {
                    let p = std::env::temp_dir().join("xcprobe-visual-check.png");
                    device::capture_screenshot(&args.target, &p)?;
                    temp_path = Some(p.clone());
                    p
                };
                let metrics = visual::analyze_png_file(&path, insets, args.blank_threshold)?;
                if let Some(p) = temp_path {
                    let _ = std::fs::remove_file(p);
                }
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&metrics)?);
                } else {
                    let verdict = if metrics.flags.is_empty() { "OK" } else { "ANOMALY" };
                    println!(
                        "[{verdict}] {}x{} · bg={} · content_blank={:.1}% · bottom_blank={:.1}% · edge={:.2}% · flat_tiles={:.0}%",
                        metrics.width,
                        metrics.height,
                        metrics.dominant_bg_hex,
                        metrics.content_uniform_ratio * 100.0,
                        metrics.bottom_half_uniform_ratio * 100.0,
                        metrics.content_edge_density * 100.0,
                        metrics.flat_tile_ratio * 100.0
                    );
                    if let Some(save_p) = &args.save {
                        println!("  Saved: {}", save_p.display());
                    }
                    if !metrics.flags.is_empty() {
                        println!("  Flags: {}", metrics.flags.join(", "));
                    }
                }
                if !metrics.flags.is_empty() && !args.allow_anomaly {
                    std::process::exit(2);
                }
                Ok(())
            }
            VisualCommand::Diff(args) => {
                let insets = ContentInsets::clamped(args.top_inset, args.bottom_inset);
                let diff = visual::diff_png_files_perceptual(
                    &args.before,
                    &args.after,
                    insets,
                    0.92,
                    0.65,
                    args.perceptual_precision,
                    args.diff_out.as_deref(),
                )?;
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&diff)?);
                } else {
                    println!(
                        "match={:.2}% (exact={}) · content_diff={:.2}% · bottom_diff={:.2}% · max_delta_e={:.2} · blank_to_content_snap={} · sudden_full_jump={}",
                        diff.match_percent,
                        diff.exact_match,
                        diff.content_diff_ratio * 100.0,
                        diff.bottom_half_diff_ratio * 100.0,
                        diff.max_delta_e,
                        diff.blank_to_content_snap,
                        diff.sudden_full_jump
                    );
                    if let Some(p) = &diff.diff_image {
                        println!("  Diff PNG: {p}");
                    }
                }
                Ok(())
            }
            VisualCommand::WaitStatic(args) => {
                let insets = ContentInsets::clamped(args.top_inset, args.bottom_inset);
                let (res, _) = visual::wait_until_static(
                    &args.target,
                    insets,
                    args.timeout_ms,
                    args.interval_ms,
                    args.max_diff,
                    args.perceptual_precision,
                    args.stable_frames,
                    args.require_non_blank,
                )?;
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    let tag = if res.settled { "SETTLED" } else { "TIMEOUT" };
                    println!(
                        "[{tag}] elapsed={}ms · samples={} · match={:.2}% (exact={})",
                        res.elapsed_ms, res.samples, res.last_match_percent, res.exact_match
                    );
                }
                if !res.settled {
                    anyhow::bail!("screen did not settle within {}ms", args.timeout_ms);
                }
                Ok(())
            }
            VisualCommand::AiAssert(args) => {
                let path = if let Some(f) = args.file {
                    f
                } else {
                    device::capture_screenshot(&args.target, &args.out)?;
                    args.out
                };
                let abs = std::fs::canonicalize(&path).unwrap_or(path);
                match args.oracle {
                    OracleModeArg::Host => {
                        let packet = oracle_vlm::HostReviewPacket {
                            status: "NEEDS_HOST_REVIEW".to_string(),
                            instruction: "Host AI: inspect the screenshot PNG with your built-in vision tool and decide PASS/FAIL strictly from the visible pixels.".to_string(),
                            items: vec![oracle_vlm::HostReviewItem {
                                step_index: 1,
                                label: "ai_assert".to_string(),
                                screenshot_path: abs.display().to_string(),
                                diff_image_path: None,
                                kind: "ai_assert".to_string(),
                                prompt: args.prompt,
                                rubric: oracle_vlm::host_review_rubric().to_string(),
                            }],
                        };
                        if args.json {
                            println!("{}", serde_json::to_string_pretty(&packet)?);
                        } else {
                            println!("[NEEDS_HOST_REVIEW] (zero-key Host AI vision mode)");
                            println!("  Screenshot: {}", abs.display());
                            println!("  Assertion:  {}", packet.items[0].prompt);
                            println!("  Rubric:     {}", packet.items[0].rubric);
                        }
                        Ok(())
                    }
                    OracleModeArg::Api => {
                        let provider = oracle_vlm::VlmProvider::resolve(
                            args.model.as_deref(),
                            args.endpoint.as_deref(),
                        )?;
                        let verdict = oracle_vlm::ai_assert(&abs, &args.prompt, &provider)?;
                        if args.json {
                            println!("{}", serde_json::to_string_pretty(&verdict)?);
                        } else {
                            let tag = if verdict.pass { "PASS" } else { "FAIL" };
                            println!(
                                "[{tag}] ({}/{}) loading={} · {}",
                                verdict.provider, verdict.model, verdict.loading, verdict.observation
                            );
                            for d in &verdict.defects {
                                println!("  -> {d}");
                            }
                        }
                        if args.fail_on_error && !verdict.pass {
                            anyhow::bail!("VLM assertion failed");
                        }
                        Ok(())
                    }
                }
            }
            VisualCommand::AiNoDefects(args) => {
                let path = if let Some(f) = args.file {
                    f
                } else {
                    device::capture_screenshot(&args.target, &args.out)?;
                    args.out
                };
                let abs = std::fs::canonicalize(&path).unwrap_or(path);
                match args.oracle {
                    OracleModeArg::Host => {
                        let packet = oracle_vlm::HostReviewPacket {
                            status: "NEEDS_HOST_REVIEW".to_string(),
                            instruction: "Host AI: inspect the screenshot PNG with your built-in vision tool and report any user-visible UI defects.".to_string(),
                            items: vec![oracle_vlm::HostReviewItem {
                                step_index: 1,
                                label: "ai_no_defects".to_string(),
                                screenshot_path: abs.display().to_string(),
                                diff_image_path: None,
                                kind: "ai_no_defects".to_string(),
                                prompt: oracle_vlm::default_no_defects_prompt().to_string(),
                                rubric: oracle_vlm::host_review_rubric().to_string(),
                            }],
                        };
                        if args.json {
                            println!("{}", serde_json::to_string_pretty(&packet)?);
                        } else {
                            println!("[NEEDS_HOST_REVIEW] (zero-key Host AI vision mode)");
                            println!("  Screenshot: {}", abs.display());
                            println!("  Check:      {}", packet.items[0].prompt);
                            println!("  Rubric:     {}", packet.items[0].rubric);
                        }
                        Ok(())
                    }
                    OracleModeArg::Api => {
                        let provider = oracle_vlm::VlmProvider::resolve(
                            args.model.as_deref(),
                            args.endpoint.as_deref(),
                        )?;
                        let verdict = oracle_vlm::ai_no_defects(&abs, &provider)?;
                        if args.json {
                            println!("{}", serde_json::to_string_pretty(&verdict)?);
                        } else {
                            let tag = if verdict.pass { "PASS" } else { "FAIL" };
                            println!(
                                "[{tag}] ({}/{}) loading={} · {}",
                                verdict.provider, verdict.model, verdict.loading, verdict.observation
                            );
                            for d in &verdict.defects {
                                println!("  -> {d}");
                            }
                        }
                        if args.fail_on_error && !verdict.pass {
                            anyhow::bail!("VLM detected visual defect(s)");
                        }
                        Ok(())
                    }
                }
            }
        },

        Commands::Ui { action } => match action {
            UiCommand::Inspect { file, target, json } => {
                let (path, cleanup) = if let Some(f) = file {
                    (f, false)
                } else {
                    let p = std::env::temp_dir().join(format!(
                        "ios-eye-ui-inspect-{}.png",
                        std::process::id()
                    ));
                    device::capture_screenshot(&target, &p)?;
                    (p, true)
                };
                let boxes = touch::ocr_image(&path)?;
                if cleanup {
                    let _ = std::fs::remove_file(&path);
                }
                if json {
                    println!("{}", serde_json::to_string_pretty(&boxes)?);
                } else {
                    println!("{:<4} {:>6} {:>6} {:>6}  TEXT", "#", "NX", "NY", "CONF");
                    for (i, b) in boxes.iter().enumerate() {
                        println!(
                            "{:<4} {:>6.3} {:>6.3} {:>5.0}%  {}",
                            i,
                            b.nx,
                            b.ny,
                            b.confidence * 100.0,
                            b.text
                        );
                    }
                }
                Ok(())
            }
        },

        Commands::Chat { action } => match action {
            ChatCommand::ProbePosition(args) => chat::run_probe_position(args),
            ChatCommand::WatchLog(args) => chat::run_watch_log(args),
        },

        Commands::Run(args) => {
            let mode = match args.oracle {
                OracleModeArg::Host => oracle_vlm::OracleMode::Host,
                OracleModeArg::Api => oracle_vlm::OracleMode::Api,
            };
            scenario::run_scenario_file(
                &args.scenario,
                &args.out,
                mode,
                args.runner_url.as_deref(),
                args.log_filter.as_deref(),
                args.json,
                args.fail_on_error,
            )
        }

        Commands::Matrix { action } => match action {
            MatrixCommand::Run {
                matrix,
                out,
                runner_url,
                json,
                fail_on_error,
            } => matrix::run_matrix_file(
                &matrix,
                &out,
                runner_url.as_deref(),
                json,
                fail_on_error,
            ),
            MatrixCommand::Init { out } => matrix::write_matrix_template(&out),
        },

        Commands::Touch { action } => match action {
            TouchCommand::Tap {
                nx,
                ny,
                target,
                hold_ms,
                runner_url,
                post,
                json,
            } => {
                let res = touch::tap(&target, nx, ny, hold_ms, runner_url.as_deref())?;
                let res = touch::finalize_post_action(&target, res, &to_post_opts(&post))?;
                print_touch_result(&res, json)
            }
            TouchCommand::TapText {
                text,
                exact,
                index,
                target,
                hold_ms,
                runner_url,
                post,
                json,
            } => {
                let res =
                    touch::tap_text(&target, &text, exact, index, hold_ms, runner_url.as_deref())?;
                let res = touch::finalize_post_action(&target, res, &to_post_opts(&post))?;
                print_touch_result(&res, json)
            }
            TouchCommand::Swipe {
                x1,
                y1,
                x2,
                y2,
                target,
                duration_ms,
                steps,
                runner_url,
                post,
                json,
            } => {
                let res = touch::swipe(
                    &target,
                    x1,
                    y1,
                    x2,
                    y2,
                    duration_ms,
                    steps,
                    runner_url.as_deref(),
                )?;
                let res = touch::finalize_post_action(&target, res, &to_post_opts(&post))?;
                print_touch_result(&res, json)
            }
            TouchCommand::Scroll {
                direction,
                target,
                distance,
                duration_ms,
                runner_url,
                post,
                json,
            } => {
                let res = touch::scroll(
                    &target,
                    &direction,
                    distance,
                    duration_ms,
                    runner_url.as_deref(),
                )?;
                let res = touch::finalize_post_action(&target, res, &to_post_opts(&post))?;
                print_touch_result(&res, json)
            }
            TouchCommand::Type {
                text,
                submit,
                target,
                runner_url,
                post,
                json,
            } => {
                let res = touch::type_text(&target, &text, submit, runner_url.as_deref())?;
                let res = touch::finalize_post_action(&target, res, &to_post_opts(&post))?;
                print_touch_result(&res, json)
            }
            TouchCommand::Key {
                key,
                target,
                runner_url,
                post,
                json,
            } => {
                let res = touch::press_key(&target, &key, runner_url.as_deref())?;
                let res = touch::finalize_post_action(&target, res, &to_post_opts(&post))?;
                print_touch_result(&res, json)
            }
        },

        Commands::Driver { action } => match action {
            DriverCommand::Init { out } => scenario::write_xcuitest_driver_template(&out),
            DriverCommand::Status { runner_url } => {
                let body = touch::runner_get(&runner_url, "/status")?;
                println!("{body}");
                Ok(())
            }
            DriverCommand::Hierarchy { runner_url } => {
                let body = touch::runner_get(&runner_url, "/viewHierarchy")?;
                println!("{body}");
                Ok(())
            }
        },

        Commands::Perf { action } => match action {
            PerfCommand::Trace(args) => perf::run_perf_trace(args),
        },
    }
}

fn to_post_opts(p: &PostTouchArgs) -> touch::PostActionOptions {
    touch::PostActionOptions {
        wait_static: p.wait_static,
        timeout_ms: p.wait_timeout_ms,
        save: p.save.clone(),
        check: p.check,
        top_inset: p.top_inset,
        bottom_inset: p.bottom_inset,
        blank_threshold: p.blank_threshold,
    }
}

fn print_touch_result(res: &touch::TouchResult, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(res)?);
    } else {
        let tag = if res.ok { "OK" } else { "ANOMALY" };
        println!("[{tag}] {} {} ({})", res.backend, res.action, res.detail);
        if let Some(s) = &res.settled {
            println!(
                "  Settled: {} ({}ms, {} samples, match={:.1}%)",
                s.settled, s.elapsed_ms, s.samples, s.last_match_percent
            );
        }
        if let Some(p) = &res.saved_screenshot {
            println!("  Saved:   {p}");
        }
        if let Some(v) = &res.visual {
            let vtag = if v.flags.is_empty() { "OK" } else { "ANOMALY" };
            println!(
                "  Visual:  [{vtag}] edge={:.2}% · flat_tiles={:.0}% · flags={:?}",
                v.content_edge_density * 100.0,
                v.flat_tile_ratio * 100.0,
                v.flags
            );
        }
    }
    Ok(())
}
