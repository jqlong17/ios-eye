use crate::visual::{FrameDiffMetrics, VisualMetrics};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeAnomaly {
    pub frame_index: usize,
    pub elapsed_ms: u64,
    pub kind: String,
    pub detail: String,
    pub frame_file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeFrameRecord {
    pub index: usize,
    pub elapsed_ms: u64,
    pub file: String,
    pub visual: VisualMetrics,
    pub diff_from_prev: Option<FrameDiffMetrics>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatProbeReport {
    pub tool: String,
    pub generated_at: String,
    pub target: String,
    pub bundle: Option<String>,
    pub duration_secs: u64,
    pub interval_ms: u64,
    pub total_frames: usize,
    pub passed: bool,
    pub anomaly_count: usize,
    pub anomalies: Vec<ProbeAnomaly>,
    pub frames: Vec<ProbeFrameRecord>,
    pub oslog_lines_captured: usize,
    pub oslog_file: Option<String>,
}

pub fn write_json_report(report: &ChatProbeReport, out_dir: &Path) -> Result<String> {
    let path = out_dir.join("report.json");
    let json = serde_json::to_string_pretty(report)?;
    fs::write(&path, json).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(path.display().to_string())
}

pub fn write_html_report(report: &ChatProbeReport, out_dir: &Path) -> Result<String> {
    let path = out_dir.join("report.html");
    let status_class = if report.passed { "pass" } else { "fail" };
    let status_text = if report.passed {
        "PASS — No Positioning Anomalies"
    } else {
        "FAIL — Positioning Anomalies Detected"
    };

    let mut anomaly_rows = String::new();
    if report.anomalies.is_empty() {
        anomaly_rows.push_str(
            "<p class=\"muted\">Zero blank-screen or sudden-jump anomalies detected across all sampled frames.</p>",
        );
    } else {
        anomaly_rows.push_str("<table><thead><tr><th>Frame</th><th>Time</th><th>Anomaly</th><th>Detail</th></tr></thead><tbody>");
        for a in &report.anomalies {
            anomaly_rows.push_str(&format!(
                "<tr><td>#{}</td><td>+{}ms</td><td><span class=\"badge fail\">{}</span></td><td>{}</td></tr>",
                a.frame_index,
                a.elapsed_ms,
                escape_html(&a.kind),
                escape_html(&a.detail)
            ));
        }
        anomaly_rows.push_str("</tbody></table>");
    }

    let mut frame_cards = String::new();
    for f in &report.frames {
        let diff_pct = f
            .diff_from_prev
            .as_ref()
            .map(|d| format!("{:.1}%", d.content_diff_ratio * 100.0))
            .unwrap_or_else(|| "—".to_string());
        let has_flag = !f.visual.flags.is_empty()
            || f.diff_from_prev
                .as_ref()
                .map(|d| d.blank_to_content_snap || d.sudden_full_jump)
                .unwrap_or(false);
        let card_class = if has_flag { "frame-card flagged" } else { "frame-card" };
        let flag_html = if f.visual.flags.is_empty() {
            String::new()
        } else {
            format!(
                "<div class=\"flags\">{}</div>",
                escape_html(&f.visual.flags.join(" · "))
            )
        };
        frame_cards.push_str(&format!(
            r#"<div class="{card_class}">
  <a href="{file}" target="_blank"><img src="{file}" loading="lazy" alt="frame #{idx}"></a>
  <div class="meta">
    <div><strong>#{idx}</strong> <span>+{ms}ms</span></div>
    <div>Bottom blank: <strong>{blank:.1}%</strong></div>
    <div>Ink: {ink:.1}% · Diff: {diff}</div>
    {flag_html}
  </div>
</div>"#,
            idx = f.index,
            ms = f.elapsed_ms,
            file = escape_html(&f.file),
            blank = f.visual.bottom_half_uniform_ratio * 100.0,
            ink = f.visual.ink_density * 100.0,
            diff = diff_pct,
            flag_html = flag_html,
        ));
    }

    let html = format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>ios-eye Chat Position Report</title>
<style>
  body {{ font-family: -apple-system, BlinkMacSystemFont, "SF Pro Text", sans-serif; margin: 0; background: #f4f4f1; color: #1d1e1c; }}
  .wrap {{ max-width: 1120px; margin: 0 auto; padding: 28px 20px 60px; }}
  .header {{ display: flex; justify-content: space-between; align-items: center; gap: 16px; border-bottom: 1px solid #dcdcd6; padding-bottom: 16px; margin-bottom: 20px; }}
  h1 {{ margin: 0; font-size: 20px; font-weight: 600; }}
  .sub {{ font-size: 13px; color: #666760; margin-top: 4px; }}
  .badge {{ display: inline-block; padding: 4px 10px; border-radius: 4px; font-size: 12px; font-weight: 600; }}
  .badge.pass {{ background: #e6efe6; color: #2d5a34; }}
  .badge.fail {{ background: #f7e4e4; color: #a32a2a; }}
  .section {{ background: #ffffff; border: 1px solid #e2e2dc; border-radius: 6px; padding: 16px 18px; margin-bottom: 18px; }}
  .section h2 {{ margin: 0 0 12px; font-size: 15px; }}
  .muted {{ color: #6b6c65; font-size: 13px; }}
  table {{ width: 100%; border-collapse: collapse; font-size: 13px; }}
  th, td {{ text-align: left; padding: 8px 10px; border-bottom: 1px solid #ecece7; }}
  th {{ color: #666760; font-weight: 500; }}
  .grid {{ display: grid; grid-template-columns: repeat(auto-fill, minmax(185px, 1fr)); gap: 12px; }}
  .frame-card {{ background: #fafaf8; border: 1px solid #e2e2dc; border-radius: 5px; overflow: hidden; }}
  .frame-card.flagged {{ border-color: #c24141; box-shadow: 0 0 0 1px #c2414133; }}
  .frame-card img {{ width: 100%; display: block; background: #ecece8; }}
  .frame-card .meta {{ padding: 8px 10px; font-size: 12px; line-height: 1.5; color: #464742; }}
  .flags {{ margin-top: 4px; color: #a32a2a; font-weight: 600; font-size: 11px; }}
</style>
</head>
<body>
<div class="wrap">
  <div class="header">
    <div>
      <h1>ios-eye · Chat Positioning Report</h1>
      <div class="sub">Target: {target} · Frames: {frames} · Interval: {interval}ms · Generated: {ts}</div>
    </div>
    <span class="badge {status_class}">{status_text}</span>
  </div>
  <div class="section">
    <h2>Detected Anomalies ({anomaly_count})</h2>
    {anomaly_rows}
  </div>
  <div class="section">
    <h2>Frame Timeline</h2>
    <div class="grid">{frame_cards}</div>
  </div>
</div>
</body>
</html>
"#,
        target = escape_html(&report.target),
        frames = report.total_frames,
        interval = report.interval_ms,
        ts = escape_html(&report.generated_at),
        status_class = status_class,
        status_text = status_text,
        anomaly_count = report.anomaly_count,
        anomaly_rows = anomaly_rows,
        frame_cards = frame_cards,
    );

    fs::write(&path, html).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(path.display().to_string())
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
