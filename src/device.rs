use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimulatorInfo {
    pub udid: String,
    pub name: String,
    pub state: String,
    pub runtime: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceListOutput {
    pub simulators: Vec<SimulatorInfo>,
}

#[derive(Debug, Deserialize)]
struct SimctlListResponse {
    devices: BTreeMap<String, Vec<SimctlDeviceRaw>>,
}

#[derive(Debug, Deserialize)]
struct SimctlDeviceRaw {
    udid: String,
    name: String,
    state: String,
    #[serde(rename = "isAvailable")]
    is_available: Option<bool>,
}

pub fn list_simulators() -> Result<Vec<SimulatorInfo>> {
    let out = Command::new("xcrun")
        .args(["simctl", "list", "devices", "--json"])
        .output()
        .context("failed to run `xcrun simctl list devices --json`")?;
    if !out.status.success() {
        bail!(
            "xcrun simctl failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let parsed: SimctlListResponse =
        serde_json::from_slice(&out.stdout).context("failed to parse simctl JSON output")?;

    let mut list = Vec::new();
    for (runtime_key, devices) in parsed.devices {
        if !runtime_key.contains("iOS") {
            continue;
        }
        let runtime = runtime_key
            .rsplit('.')
            .next()
            .unwrap_or(&runtime_key)
            .replace('-', " ");
        for d in devices {
            if d.is_available == Some(false) {
                continue;
            }
            list.push(SimulatorInfo {
                udid: d.udid,
                name: d.name,
                state: d.state,
                runtime: runtime.clone(),
            });
        }
    }
    list.sort_by(|a, b| {
        let a_boot = a.state == "Booted";
        let b_boot = b.state == "Booted";
        b_boot
            .cmp(&a_boot)
            .then_with(|| b.runtime.cmp(&a.runtime))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(list)
}

pub fn run_device_list(as_json: bool) -> Result<()> {
    let sims = list_simulators()?;
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&DeviceListOutput { simulators: sims })?
        );
        return Ok(());
    }
    if sims.is_empty() {
        println!("No available iOS simulators found.");
        return Ok(());
    }
    println!("{:<10} {:<26} {:<12} {}", "STATE", "NAME", "RUNTIME", "UDID");
    for s in sims {
        println!("{:<10} {:<26} {:<12} {}", s.state, s.name, s.runtime, s.udid);
    }
    Ok(())
}

pub fn boot_simulator(target: &str) -> Result<()> {
    let sims = list_simulators()?;
    let resolved = sims
        .iter()
        .find(|s| s.udid == target || s.name.eq_ignore_ascii_case(target))
        .map(|s| s.udid.clone())
        .unwrap_or_else(|| target.to_string());

    let out = Command::new("xcrun")
        .args(["simctl", "boot", &resolved])
        .output()
        .context("failed to run `xcrun simctl boot`")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if !stderr.contains("Unable to boot device in current state: Booted") {
            bail!("simctl boot failed: {}", stderr.trim());
        }
    }
    let _ = Command::new("open").args(["-a", "Simulator"]).status();
    println!("Booted simulator: {resolved}");
    Ok(())
}

pub fn terminate_app(target: &str, bundle_id: &str) {
    let _ = Command::new("xcrun")
        .args(["simctl", "terminate", target, bundle_id])
        .output();
}

pub fn launch_app(target: &str, bundle_id: &str, envs: &[(String, String)]) -> Result<()> {
    let mut cmd = Command::new("xcrun");
    cmd.args(["simctl", "launch", target, bundle_id]);
    for (k, v) in envs {
        let key = if k.starts_with("SIMCTL_CHILD_") {
            k.clone()
        } else {
            format!("SIMCTL_CHILD_{k}")
        };
        cmd.env(key, v);
    }
    let out = cmd
        .output()
        .context("failed to run `xcrun simctl launch`")?;
    if !out.status.success() {
        bail!(
            "simctl launch failed for {bundle_id}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

pub fn capture_screenshot(target: &str, out_path: &Path) -> Result<()> {
    let out = Command::new("xcrun")
        .args(["simctl", "io", target, "screenshot", "--type=png"])
        .arg(out_path)
        .output()
        .context("failed to run `xcrun simctl io screenshot`")?;
    if !out.status.success() {
        bail!(
            "screenshot capture failed on target '{target}': {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}
