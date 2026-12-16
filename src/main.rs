mod chat;
mod cli;
mod device;
mod doctor;
mod perf;
mod report;
mod scenario;
mod visual;

use anyhow::Result;
use clap::Parser;
use cli::{ChatCommand, Cli, Commands, DeviceCommand, DriverCommand, PerfCommand, VisualCommand};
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
                        "[{verdict}] {}x{} · bg={} · content_blank={:.1}% · bottom_blank={:.1}% · ink={:.1}%",
                        metrics.width,
                        metrics.height,
                        metrics.dominant_bg_hex,
                        metrics.content_uniform_ratio * 100.0,
                        metrics.bottom_half_uniform_ratio * 100.0,
                        metrics.ink_density * 100.0
                    );
                    if !metrics.flags.is_empty() {
                        println!("  Flags: {}", metrics.flags.join(", "));
                    }
                }
                Ok(())
            }
            VisualCommand::Diff(args) => {
                let insets = ContentInsets::clamped(args.top_inset, args.bottom_inset);
                let diff = visual::diff_png_files(&args.before, &args.after, insets, 0.92, 0.65)?;
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&diff)?);
                } else {
                    println!(
                        "content_diff={:.1}% · bottom_diff={:.1}% · blank_to_content_snap={} · sudden_full_jump={}",
                        diff.content_diff_ratio * 100.0,
                        diff.bottom_half_diff_ratio * 100.0,
                        diff.blank_to_content_snap,
                        diff.sudden_full_jump
                    );
                }
                Ok(())
            }
        },

        Commands::Chat { action } => match action {
            ChatCommand::ProbePosition(args) => chat::run_probe_position(args),
            ChatCommand::WatchLog(args) => chat::run_watch_log(args),
        },

        Commands::Run(args) => {
            scenario::run_scenario_file(&args.scenario, &args.out, args.json, args.fail_on_error)
        }

        Commands::Driver { action } => match action {
            DriverCommand::Init { out } => scenario::write_xcuitest_driver_template(&out),
        },

        Commands::Perf { action } => match action {
            PerfCommand::Trace(args) => perf::run_perf_trace(args),
        },
    }
}
