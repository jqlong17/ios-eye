use crate::oracle_vlm::encode_base64;
use crate::scenario::ScenarioReport;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrashReportSummary {
    pub file_path: String,
    pub app_name: String,
    pub bundle_id: Option<String>,
    pub timestamp: Option<String>,
    pub exception_type: Option<String>,
    pub exception_subtype: Option<String>,
    pub termination_reason: Option<String>,
    pub crashing_frames: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostmortemArtifacts {
    pub html_path: String,
    pub markdown_path: String,
    pub crashes_found: usize,
    pub oslog_lines: usize,
}

/// Scans macOS / Simulator DiagnosticReports directories for `.ips` crash files modified
/// on or after `since` (with a 10s grace margin), optionally filtered by `bundle_hint`.
pub fn harvest_recent_ips_crashes(
    since: SystemTime,
    bundle_hint: Option<&str>,
) -> Vec<CrashReportSummary> {
    let cutoff = since.checked_sub(Duration::from_secs(10)).unwrap_or(since);
    let mut dirs = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        dirs.push(PathBuf::from(&home).join("Library/Logs/DiagnosticReports"));
        dirs.push(PathBuf::from(&home).join("Library/Logs/DiagnosticReports/Retired"));
    }
    dirs.push(PathBuf::from("/Library/Logs/DiagnosticReports"));

    let hint_lower = bundle_hint.map(|s| s.to_ascii_lowercase());
    let hint_tail = hint_lower
        .as_deref()
        .and_then(|s| s.rsplit('.').next())
        .map(str::to_string);

    let mut crashes = Vec::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("ips") {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let Ok(modified) = meta.modified() else {
                continue;
            };
            if modified < cutoff {
                continue;
            }
            if let Ok(raw) = fs::read_to_string(&path)
                && let Some(summary) = parse_ips_content(&path, &raw)
            {
                if let Some(ref h) = hint_lower {
                    let app_l = summary.app_name.to_ascii_lowercase();
                    let bid_l = summary
                        .bundle_id
                        .as_deref()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let name_match = app_l.contains(h)
                        || bid_l.contains(h)
                        || hint_tail
                            .as_deref()
                            .is_some_and(|t| !t.is_empty() && (app_l.contains(t) || bid_l.contains(t)));
                    if !name_match {
                        continue;
                    }
                }
                crashes.push(summary);
            }
        }
    }
    crashes.truncate(10);
    crashes
}

/// Parses Apple's modern two-part `.ips` format (line 1 JSON header + remaining JSON payload).
pub fn parse_ips_content(path: &Path, raw: &str) -> Option<CrashReportSummary> {
    let mut lines = raw.lines();
    let header_line = lines.next()?.trim();
    let header: Value = serde_json::from_str(header_line).ok()?;
    let body_str: String = lines.collect::<Vec<_>>().join("\n");
    let body: Value = serde_json::from_str(&body_str).unwrap_or(Value::Null);

    let app_name = header
        .get("app_name")
        .and_then(Value::as_str)
        .or_else(|| body.get("procName").and_then(Value::as_str))
        .unwrap_or("unknown")
        .to_string();
    let bundle_id = header
        .get("bundleID")
        .and_then(Value::as_str)
        .or_else(|| body.pointer("/coalitionName").and_then(Value::as_str))
        .map(str::to_string);
    let timestamp = header
        .get("timestamp")
        .and_then(Value::as_str)
        .map(str::to_string);

    let exception_type = body
        .pointer("/exception/type")
        .and_then(Value::as_str)
        .map(str::to_string);
    let exception_subtype = body
        .pointer("/exception/subtype")
        .and_then(Value::as_str)
        .map(str::to_string);
    let termination_reason = body
        .pointer("/termination/indicator")
        .and_then(Value::as_str)
        .or_else(|| body.pointer("/termination/reason").and_then(Value::as_str))
        .map(str::to_string);

    let mut crashing_frames = Vec::new();
    let fault_idx = body
        .get("faultingThread")
        .and_then(Value::as_u64)
        .map(|u| u as usize);
    if let (Some(idx), Some(threads)) = (fault_idx, body.get("threads").and_then(Value::as_array))
        && let Some(thread) = threads.get(idx)
        && let Some(frames) = thread.get("frames").and_then(Value::as_array)
    {
        let images = body.get("usedImages").and_then(Value::as_array);
        for (i, frame) in frames.iter().take(8).enumerate() {
            let sym = frame
                .get("symbol")
                .and_then(Value::as_str)
                .unwrap_or("<stripped>");
            let img_name = frame
                .get("imageIndex")
                .and_then(Value::as_u64)
                .and_then(|ii| images.and_then(|arr| arr.get(ii as usize)))
                .and_then(|im| im.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("?");
            let offset = frame
                .get("symbolLocation")
                .and_then(Value::as_u64)
                .map(|o| format!(" + {o}"))
                .unwrap_or_default();
            crashing_frames.push(format!("#{i} {img_name} :: {sym}{offset}"));
        }
    }

    Some(CrashReportSummary {
        file_path: path.display().to_string(),
        app_name,
        bundle_id,
        timestamp,
        exception_type,
        exception_subtype,
        termination_reason,
        crashing_frames,
    })
}

/// Writes both a self-contained single-file HTML (`postmortem.html`, with embedded base64 PNGs)
/// and a clean Markdown (`postmortem.md`) post-mortem report into `out_dir`.
pub fn write_postmortem_bundle(
    out_dir: &Path,
    report: &ScenarioReport,
    crashes: &[CrashReportSummary],
    oslog_lines: &[String],
) -> Result<PostmortemArtifacts> {
    fs::create_dir_all(out_dir)?;
    let html_path = out_dir.join("postmortem.html");
    let md_path = out_dir.join("postmortem.md");

    let md = render_postmortem_markdown(report, crashes, oslog_lines);
    fs::write(&md_path, md)?;

    let html = render_postmortem_html(out_dir, report, crashes, oslog_lines);
    fs::write(&html_path, html)?;

    Ok(PostmortemArtifacts {
        html_path: html_path.display().to_string(),
        markdown_path: md_path.display().to_string(),
        crashes_found: crashes.len(),
        oslog_lines: oslog_lines.len(),
    })
}

fn render_postmortem_markdown(
    report: &ScenarioReport,
    crashes: &[CrashReportSummary],
    oslog_lines: &[String],
) -> String {
    let mut md = String::new();
    md.push_str(&format!("# xcprobe Flight Recorder Post-Mortem — {}\n\n", report.scenario_name));
    md.push_str(&format!(
        "- **Status**: `{}` ({}/{} steps passed)\n- **Target**: `{}`\n- **Generated**: `{}`\n- **Tool**: `{}`\n- **Harvested `.ips` Crashes**: {}\n- **Captured OSLog Lines**: {}\n\n",
        report.status,
        report.total_steps - report.failed_steps,
        report.total_steps,
        report.target,
        report.generated_at,
        report.tool,
        crashes.len(),
        oslog_lines.len()
    ));

    md.push_str("## Step Timeline & Terminal Evidence\n\n");
    for s in &report.steps {
        let icon = if s.passed { "PASS" } else { "FAIL" };
        md.push_str(&format!(
            "### [{}] Step #{} — {} (+{}ms)\n\n",
            icon, s.step_index, s.label, s.elapsed_ms
        ));
        if !s.failures.is_empty() {
            md.push_str("**Failures:**\n");
            for f in &s.failures {
                md.push_str(&format!("- `{f}`\n"));
            }
            md.push('\n');
        }
        if let Some(v) = &s.visual {
            md.push_str(&format!(
                "- Visual: `{}x{}` · bg `{}` · content_blank `{:.1}%` · bottom_blank `{:.1}%` · ink `{:.1}%`\n",
                v.width,
                v.height,
                v.dominant_bg_hex,
                v.content_uniform_ratio * 100.0,
                v.bottom_half_uniform_ratio * 100.0,
                v.ink_density * 100.0
            ));
        }
        if let Some(a) = &s.anchor {
            md.push_str(&format!(
                "- Anchor: `dist_from_bottom={:.1}pt` · `top_y={:?}` · `bottom_y={:?}` · `viewport_h={:?}`\n",
                a.dist_from_bottom, a.last_msg_top_y, a.last_msg_bottom_y, a.viewport_h
            ));
        }
        if let Some(shot) = &s.screenshot {
            md.push_str(&format!("\n![Step {} Screenshot](./{})\n", s.step_index, shot));
        }
        if let Some(diff) = &s.diff_image {
            md.push_str(&format!("\n![Step {} Highlight Diff](./{})\n", s.step_index, diff));
        }
        md.push('\n');
    }

    if !crashes.is_empty() {
        md.push_str("## Harvested `.ips` Crash Reports\n\n");
        for c in crashes {
            md.push_str(&format!("### {} ({})\n", c.app_name, c.file_path));
            if let Some(et) = &c.exception_type {
                md.push_str(&format!(
                    "- Exception: `{et}` ({})\n",
                    c.exception_subtype.as_deref().unwrap_or("-")
                ));
            }
            if let Some(tr) = &c.termination_reason {
                md.push_str(&format!("- Termination: `{tr}`\n"));
            }
            if !c.crashing_frames.is_empty() {
                md.push_str("```\n");
                for frame in &c.crashing_frames {
                    md.push_str(frame);
                    md.push('\n');
                }
                md.push_str("```\n");
            }
            md.push('\n');
        }
    }

    if !oslog_lines.is_empty() {
        md.push_str("## Synchronized OSLog Tail\n\n```text\n");
        let start = oslog_lines.len().saturating_sub(120);
        for line in &oslog_lines[start..] {
            md.push_str(line);
            md.push('\n');
        }
        md.push_str("```\n");
    }

    md
}

fn render_postmortem_html(
    out_dir: &Path,
    report: &ScenarioReport,
    crashes: &[CrashReportSummary],
    oslog_lines: &[String],
) -> String {
    let badge_color = match report.status.as_str() {
        "PASS" => "#15803d",
        "NEEDS_HOST_REVIEW" => "#b45309",
        _ => "#b91c1c",
    };

    let mut steps_html = String::new();
    for s in &report.steps {
        let status_cls = if s.passed { "pass" } else { "fail" };
        let status_txt = if s.passed { "OK" } else { "FAIL" };
        let mut fail_html = String::new();
        if !s.failures.is_empty() {
            fail_html.push_str("<ul class=\"failures\">");
            for f in &s.failures {
                fail_html.push_str(&format!("<li>{}</li>", escape_html(f)));
            }
            fail_html.push_str("</ul>");
        }
        let mut meta_parts = Vec::new();
        if let Some(v) = &s.visual {
            meta_parts.push(format!(
                "{}x{} · bg {} · bottom_blank {:.1}% · ink {:.1}%",
                v.width,
                v.height,
                v.dominant_bg_hex,
                v.bottom_half_uniform_ratio * 100.0,
                v.ink_density * 100.0
            ));
        }
        if let Some(a) = &s.anchor {
            meta_parts.push(format!(
                "anchor dist_bottom={:.1}pt top_y={:?} bottom_y={:?}",
                a.dist_from_bottom, a.last_msg_top_y, a.last_msg_bottom_y
            ));
        }
        let meta_html = if meta_parts.is_empty() {
            String::new()
        } else {
            format!("<div class=\"meta\">{}</div>", escape_html(&meta_parts.join(" | ")))
        };

        let mut imgs_html = String::new();
        if let Some(rel) = &s.screenshot
            && let Some(data_uri) = embed_png_data_uri(&out_dir.join(rel))
        {
            imgs_html.push_str(&format!(
                "<figure><img src=\"{data_uri}\" alt=\"screenshot\"/><figcaption>Terminal Screenshot ({})</figcaption></figure>",
                escape_html(rel)
            ));
        }
        if let Some(rel) = &s.diff_image
            && let Some(data_uri) = embed_png_data_uri(&out_dir.join(rel))
        {
            imgs_html.push_str(&format!(
                "<figure><img src=\"{data_uri}\" alt=\"diff\"/><figcaption>Contrast-Stretched OKLab Diff ({})</figcaption></figure>",
                escape_html(rel)
            ));
        }
        let media_block = if imgs_html.is_empty() {
            String::new()
        } else {
            format!("<div class=\"media\">{imgs_html}</div>")
        };

        steps_html.push_str(&format!(
            "<section class=\"step {status_cls}\"><div class=\"step-hdr\"><span class=\"pill {status_cls}\">{status_txt}</span><strong>#{} {}</strong><span class=\"elapsed\">+{}ms</span></div>{meta_html}{fail_html}{media_block}</section>",
            s.step_index,
            escape_html(&s.label),
            s.elapsed_ms
        ));
    }

    let crashes_html = if crashes.is_empty() {
        "<p class=\"muted\">No `.ips` crash reports detected during this run.</p>".to_string()
    } else {
        let mut out = String::new();
        for c in crashes {
            let frames = c
                .crashing_frames
                .iter()
                .map(|f| escape_html(f))
                .collect::<Vec<_>>()
                .join("\n");
            out.push_str(&format!(
                "<div class=\"crash\"><strong>{}</strong> · {}<br/><span class=\"muted\">Exception: {} ({}) · Termination: {}</span><pre>{}</pre></div>",
                escape_html(&c.app_name),
                escape_html(&c.file_path),
                escape_html(c.exception_type.as_deref().unwrap_or("-")),
                escape_html(c.exception_subtype.as_deref().unwrap_or("-")),
                escape_html(c.termination_reason.as_deref().unwrap_or("-")),
                frames
            ));
        }
        out
    };

    let log_tail_html = if oslog_lines.is_empty() {
        "<p class=\"muted\">No OSLog lines captured (set `subsystem` in scenario YAML to record).</p>".to_string()
    } else {
        let start = oslog_lines.len().saturating_sub(120);
        let body = oslog_lines[start..]
            .iter()
            .map(|l| escape_html(l))
            .collect::<Vec<_>>()
            .join("\n");
        format!("<pre class=\"logs\">{body}</pre>")
    };

    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width,initial-scale=1"/>
<title>xcprobe Post-Mortem — {title}</title>
<style>
  body {{ font-family: -apple-system, BlinkMacSystemFont, "SF Pro Text", sans-serif; margin: 0; padding: 24px; background: #f6f6f3; color: #1f2328; }}
  .wrap {{ max-width: 1080px; margin: 0 auto; }}
  header {{ background: #fff; border: 1px solid #e5e5df; border-radius: 12px; padding: 20px 24px; margin-bottom: 20px; display: flex; justify-content: space-between; align-items: center; gap: 16px; }}
  .badge {{ background: {badge_color}; color: #fff; font-weight: 700; padding: 6px 14px; border-radius: 999px; font-size: 13px; }}
  .muted {{ color: #656d76; font-size: 13px; }}
  .step {{ background: #fff; border: 1px solid #e5e5df; border-left: 4px solid #15803d; border-radius: 10px; padding: 16px 20px; margin-bottom: 14px; }}
  .step.fail {{ border-left-color: #b91c1c; background: #fffafa; }}
  .step-hdr {{ display: flex; align-items: center; gap: 10px; }}
  .pill {{ font-size: 11px; font-weight: 700; padding: 2px 8px; border-radius: 6px; color: #fff; }}
  .pill.pass {{ background: #15803d; }}
  .pill.fail {{ background: #b91c1c; }}
  .elapsed {{ margin-left: auto; color: #656d76; font-size: 12px; font-family: ui-monospace, monospace; }}
  .meta {{ margin-top: 8px; font-size: 12px; color: #57606a; font-family: ui-monospace, monospace; }}
  .failures {{ margin: 10px 0 0; padding-left: 20px; color: #b91c1c; font-size: 13px; }}
  .media {{ display: flex; flex-wrap: wrap; gap: 16px; margin-top: 14px; }}
  figure {{ margin: 0; max-width: 300px; }}
  figure img {{ width: 100%; border-radius: 8px; border: 1px solid #d8d8d0; display: block; }}
  figcaption {{ font-size: 11px; color: #656d76; margin-top: 4px; text-align: center; }}
  .card {{ background: #fff; border: 1px solid #e5e5df; border-radius: 12px; padding: 18px 22px; margin-top: 20px; }}
  pre {{ background: #161b22; color: #e6edf3; padding: 14px; border-radius: 8px; overflow-x: auto; font-size: 12px; line-height: 1.45; }}
  .crash {{ margin-bottom: 14px; }}
</style>
</head>
<body>
<div class="wrap">
  <header>
    <div>
      <h1 style="margin:0 0 6px;font-size:20px;">{title}</h1>
      <div class="muted">Target: {target} · {passed}/{total} checks passed · Generated {gen} · {tool}</div>
    </div>
    <span class="badge">{status}</span>
  </header>
  {steps_html}
  <div class="card">
    <h2 style="margin-top:0;font-size:16px;">Harvested .ips Crash Reports ({crash_count})</h2>
    {crashes_html}
  </div>
  <div class="card">
    <h2 style="margin-top:0;font-size:16px;">Synchronized OSLog Tail ({log_count} lines captured)</h2>
    {log_tail_html}
  </div>
</div>
</body>
</html>"#,
        title = escape_html(&report.scenario_name),
        target = escape_html(&report.target),
        passed = report.total_steps - report.failed_steps,
        total = report.total_steps,
        gen = escape_html(&report.generated_at),
        tool = escape_html(&report.tool),
        status = escape_html(&report.status),
        crash_count = crashes.len(),
        log_count = oslog_lines.len(),
    )
}

fn embed_png_data_uri(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    Some(format!("data:image/png;base64,{}", encode_base64(&bytes)))
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_apple_two_part_ips_crash_log() {
        let sample = r#"{"app_name":"PobBot","timestamp":"2026-12-16 23:55:00 +0800","bundleID":"com.ruska.pobbot.dev"}
{"procName":"PobBot","exception":{"type":"EXC_BAD_ACCESS","subtype":"SIGSEGV"},"termination":{"indicator":"Namespace SIGNAL, Code 11"},"faultingThread":0,"usedImages":[{"name":"PobBot"}],"threads":[{"frames":[{"imageIndex":0,"symbol":"ChatView.body.getter","symbolLocation":48}]}]}"#;
        let parsed = parse_ips_content(Path::new("/tmp/PobBot-2026.ips"), sample)
            .expect("should parse .ips");
        assert_eq!(parsed.app_name, "PobBot");
        assert_eq!(parsed.bundle_id.as_deref(), Some("com.ruska.pobbot.dev"));
        assert_eq!(parsed.exception_type.as_deref(), Some("EXC_BAD_ACCESS"));
        assert_eq!(parsed.crashing_frames.len(), 1);
        assert!(parsed.crashing_frames[0].contains("ChatView.body.getter"));
    }
}
