mod chat;
mod cli;
mod device;
mod doctor;
mod flight_recorder;
mod oracle_vlm;
mod perf;
mod report;
mod scenario;
mod touch;
mod visual;

use anyhow::Result;
use clap::Parser;
use cli::{
    ChatCommand, Cli, Commands, DeviceCommand, DriverCommand, OracleModeArg, PerfCommand,
    TouchCommand, VisualCommand,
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

        Commands::Visual { action } => match action {
            VisualCommand::Check(args) => {
                let insets = ContentInsets::clamped(args.top_inset, args.bottom_inset);
                let temp_path: Option<PathBuf>;
                let path = if let Some(f) = args.file {
                    temp_path = None;
                    f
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
                    if !metrics.flags.is_empty() {
                        println!("  Flags: {}", metrics.flags.join(", "));
                    }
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
                args.json,
                args.fail_on_error,
            )
        }

        Commands::Touch { action } => match action {
            TouchCommand::Tap {
                nx,
                ny,
                target,
                hold_ms,
                runner_url,
                json,
            } => {
                let res = touch::tap(&target, nx, ny, hold_ms, runner_url.as_deref())?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!("[OK] {} {} ({})", res.backend, res.action, res.detail);
                }
                Ok(())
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
                if json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!("[OK] {} {} ({})", res.backend, res.action, res.detail);
                }
                Ok(())
            }
            TouchCommand::Scroll {
                direction,
                target,
                distance,
                duration_ms,
                runner_url,
                json,
            } => {
                let res = touch::scroll(
                    &target,
                    &direction,
                    distance,
                    duration_ms,
                    runner_url.as_deref(),
                )?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!("[OK] {} {} ({})", res.backend, res.action, res.detail);
                }
                Ok(())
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
