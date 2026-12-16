use anyhow::Result;
use std::process::Command;

pub fn run_doctor() -> Result<()> {
    println!("xcprobe doctor — iOS toolchain readiness\n");
    check_tool("xcodebuild", &["-version"]);
    check_tool("xcrun simctl", &["simctl", "help"]);
    check_tool("xcrun devicectl", &["devicectl", "--version"]);
    check_tool("xcrun xctrace", &["xctrace", "version"]);

    let booted = crate::device::list_simulators()
        .unwrap_or_default()
        .into_iter()
        .filter(|d| d.state == "Booted")
        .collect::<Vec<_>>();
    println!("\nBooted simulators: {}", booted.len());
    for sim in booted {
        println!("  • {} ({}) [{}]", sim.name, sim.udid, sim.runtime);
    }
    Ok(())
}

fn check_tool(label: &str, args: &[&str]) {
    let (bin, actual_args) = if label.starts_with("xcrun ") {
        ("xcrun", args)
    } else {
        (label, args)
    };
    match Command::new(bin).args(actual_args).output() {
        Ok(out) if out.status.success() => {
            let first_line = String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()
                .unwrap_or("ok")
                .trim()
                .to_string();
            let summary = if first_line.is_empty() {
                "available".to_string()
            } else {
                first_line.chars().take(72).collect()
            };
            println!("  [OK]   {label:<16} {summary}");
        }
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr)
                .lines()
                .next()
                .unwrap_or("non-zero exit")
                .trim()
                .to_string();
            println!("  [WARN] {label:<16} {err}");
        }
        Err(e) => {
            println!("  [MISS] {label:<16} {e}");
        }
    }
}
