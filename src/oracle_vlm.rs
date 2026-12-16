use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OracleMode {
    /// Default zero-key mode: emit a structured review packet (PNG path + prompt + rubric)
    /// for the host AI agent (Antigravity / Claude Code / Cursor) to inspect with its native vision.
    Host,
    /// Optional headless CI mode: call an OpenAI-compatible or Gemini REST Vision API.
    Api,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostReviewItem {
    pub step_index: usize,
    pub label: String,
    pub screenshot_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff_image_path: Option<String>,
    pub kind: String,
    pub prompt: String,
    pub rubric: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostReviewPacket {
    pub status: String,
    pub instruction: String,
    pub items: Vec<HostReviewItem>,
}

pub fn default_no_defects_prompt() -> &'static str {
    "Inspect this iOS screen for any user-visible UI defects: large unexpected blank areas, cut-off or overlapping text, broken message bubbles, misaligned layout, error banners, or stuck loading spinners."
}

pub fn host_review_rubric() -> &'static str {
    "Treat the screenshot pixels as the SOLE source of truth. If a loading spinner/skeleton or unexpected blank region is visible, FAIL. Never mark PASS if the assertion is not unambiguously visible."
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VlmVerdict {
    pub pass: bool,
    pub loading: bool,
    pub observation: String,
    pub defects: Vec<String>,
    pub model: String,
    pub provider: String,
}

#[derive(Debug, Clone)]
pub enum VlmProvider {
    OpenAiCompat {
        endpoint: String,
        api_key: String,
        model: String,
    },
    GeminiNative {
        api_key: String,
        model: String,
    },
}

impl VlmProvider {
    /// Resolves provider configuration from environment variables or explicit CLI overrides.
    /// Priority:
    /// 1. `XCPROBE_VLM_API_KEY` (+ optional `XCPROBE_VLM_API_URL`, `XCPROBE_VLM_MODEL`) -> OpenAI-compatible Vision API
    /// 2. `OPENAI_API_KEY` -> OpenAI Vision API
    /// 3. `GEMINI_API_KEY` -> Gemini Native REST API
    pub fn resolve(
        model_override: Option<&str>,
        endpoint_override: Option<&str>,
    ) -> Result<Self> {
        if let Ok(key) = std::env::var("IOS_EYE_VLM_API_KEY")
            .or_else(|_| std::env::var("XCPROBE_VLM_API_KEY"))
            && !key.trim().is_empty()
        {
            let endpoint = endpoint_override
                .map(str::to_string)
                .or_else(|| {
                    std::env::var("IOS_EYE_VLM_API_URL")
                        .or_else(|_| std::env::var("XCPROBE_VLM_API_URL"))
                        .ok()
                })
                .unwrap_or_else(|| "https://api.openai.com/v1/chat/completions".to_string());
            let model = model_override
                .map(str::to_string)
                .or_else(|| {
                    std::env::var("IOS_EYE_VLM_MODEL")
                        .or_else(|_| std::env::var("XCPROBE_VLM_MODEL"))
                        .ok()
                })
                .unwrap_or_else(|| "gpt-4o-mini".to_string());
            return Ok(Self::OpenAiCompat {
                endpoint,
                api_key: key,
                model,
            });
        }

        if let Ok(key) = std::env::var("GEMINI_API_KEY")
            && !key.trim().is_empty()
        {
            let model = model_override
                .map(str::to_string)
                .or_else(|| std::env::var("XCPROBE_VLM_MODEL").ok())
                .unwrap_or_else(|| "gemini-2.5-flash".to_string());
            return Ok(Self::GeminiNative {
                api_key: key,
                model,
            });
        }

        if let Ok(key) = std::env::var("OPENAI_API_KEY")
            && !key.trim().is_empty()
        {
            let endpoint = endpoint_override
                .map(str::to_string)
                .or_else(|| std::env::var("XCPROBE_VLM_API_URL").ok())
                .unwrap_or_else(|| "https://api.openai.com/v1/chat/completions".to_string());
            let model = model_override
                .map(str::to_string)
                .or_else(|| std::env::var("XCPROBE_VLM_MODEL").ok())
                .unwrap_or_else(|| "gpt-4o-mini".to_string());
            return Ok(Self::OpenAiCompat {
                endpoint,
                api_key: key,
                model,
            });
        }

        bail!(
            "No VLM API key configured. Set IOS_EYE_VLM_API_KEY (plus optional IOS_EYE_VLM_API_URL & IOS_EYE_VLM_MODEL), GEMINI_API_KEY, or OPENAI_API_KEY."
        )
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::OpenAiCompat { .. } => "openai-compat",
            Self::GeminiNative { .. } => "gemini-native",
        }
    }

    pub fn model(&self) -> &str {
        match self {
            Self::OpenAiCompat { model, .. } | Self::GeminiNative { model, .. } => model,
        }
    }
}

/// Evaluates a natural-language terminal assertion against a PNG screenshot using a VLM.
pub fn ai_assert(
    image_path: &Path,
    assertion: &str,
    provider: &VlmProvider,
) -> Result<VlmVerdict> {
    let system_prompt = build_assert_system_prompt();
    let user_prompt = format!(
        "Evaluate the following terminal UI assertion strictly based on what is visible in the screenshot:\n\n<ASSERTION>\n{}\n</ASSERTION>\n\nReturn ONLY the required XML tags.",
        assertion.trim()
    );
    run_vlm_query(image_path, &system_prompt, &user_prompt, provider)
}

/// General visual defect patrol (inspired by Maestro's `assertNoDefectsWithAI`):
/// checks for blank regions, clipped/overlapping text, broken layouts, or frozen loading indicators.
pub fn ai_no_defects(image_path: &Path, provider: &VlmProvider) -> Result<VlmVerdict> {
    let system_prompt = build_assert_system_prompt();
    let user_prompt = "Inspect this iOS screen for any user-visible UI defects: large unexpected blank areas, cut-off or overlapping text, broken message bubbles, misaligned layout, error banners, or stuck loading spinners. If NO defects exist, set <pass>true</pass> and <defects>[]</defects>. Otherwise set <pass>false</pass> and list each concrete visual defect in <defects>. Return ONLY the required XML tags.";
    run_vlm_query(image_path, &system_prompt, user_prompt, provider)
}

fn build_assert_system_prompt() -> String {
    r#"You are a strict iOS UI visual QA oracle.
Treat the provided screenshot as the SOLE source of truth for what is currently visible on the screen.
Never assume or hallucinate elements that are not clearly rendered in the pixels.

Rules:
1. First write a concise, factual visual <observation> (under 150 words) describing what is actually visible on screen.
2. If the screen is still loading (e.g. visible spinner, skeleton placeholder, or half-rendered blank body), set <loading>true</loading> and <pass>false</pass>.
3. Set <pass>true</pass> ONLY if the screenshot unambiguously satisfies the assertion with zero visual defects. When in doubt, prefer <pass>false</pass> over a false green pass.
4. List any observed defects or unmet conditions as a JSON string array inside <defects>.

Return strictly in this XML format:
<observation>factual visual evidence from the screenshot</observation>
<loading>false</loading>
<pass>true</pass>
<defects>[]</defects>"#
        .to_string()
}

fn run_vlm_query(
    image_path: &Path,
    system_prompt: &str,
    user_prompt: &str,
    provider: &VlmProvider,
) -> Result<VlmVerdict> {
    let png_bytes = fs::read(image_path)
        .with_context(|| format!("failed to read screenshot {}", image_path.display()))?;
    let b64 = encode_base64(&png_bytes);

    let (url, auth_header, payload) = match provider {
        VlmProvider::OpenAiCompat {
            endpoint,
            api_key,
            model,
        } => {
            let body = json!({
                "model": model,
                "temperature": 0.0,
                "messages": [
                    { "role": "system", "content": system_prompt },
                    {
                        "role": "user",
                        "content": [
                            { "type": "text", "text": user_prompt },
                            {
                                "type": "image_url",
                                "image_url": {
                                    "url": format!("data:image/png;base64,{b64}")
                                }
                            }
                        ]
                    }
                ]
            });
            (
                endpoint.clone(),
                Some(format!("Authorization: Bearer {api_key}")),
                body,
            )
        }
        VlmProvider::GeminiNative { api_key, model } => {
            let url = format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
            );
            let body = json!({
                "systemInstruction": {
                    "parts": [{ "text": system_prompt }]
                },
                "contents": [{
                    "role": "user",
                    "parts": [
                        { "text": user_prompt },
                        {
                            "inlineData": {
                                "mimeType": "image/png",
                                "data": b64
                            }
                        }
                    ]
                }],
                "generationConfig": {
                    "temperature": 0.0
                }
            });
            (url, Some(format!("x-goog-api-key: {api_key}")), body)
        }
    };

    let response_text = post_json_via_curl(&url, auth_header.as_deref(), &payload)?;
    let raw_content = extract_model_text(&response_text, provider)?;
    Ok(parse_vlm_verdict(
        &raw_content,
        provider.model(),
        provider.name(),
    ))
}

fn post_json_via_curl(
    url: &str,
    auth_header: Option<&str>,
    payload: &Value,
) -> Result<String> {
    let pid = std::process::id();
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let payload_path = std::env::temp_dir().join(format!("xcprobe-vlm-body-{pid}-{ts}.json"));
    let cfg_path = std::env::temp_dir().join(format!("xcprobe-vlm-cfg-{pid}-{ts}.curl"));

    fs::write(&payload_path, serde_json::to_vec(payload)?)?;

    // Keep auth headers inside a 0600 curl config file so API keys never appear in `ps` args.
    let mut cfg = String::from("header = \"Content-Type: application/json\"\n");
    if let Some(h) = auth_header {
        let escaped = h.replace('\\', "\\\\").replace('"', "\\\"");
        cfg.push_str(&format!("header = \"{escaped}\"\n"));
    }
    fs::write(&cfg_path, cfg)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&cfg_path, fs::Permissions::from_mode(0o600));
    }

    let output = Command::new("curl")
        .args([
            "-sS",
            "--max-time",
            "60",
            "-X",
            "POST",
            "-K",
            cfg_path.to_str().unwrap_or(""),
            "--data-binary",
            &format!("@{}", payload_path.display()),
            url,
        ])
        .output()
        .context("failed to invoke curl for VLM request")?;

    let _ = fs::remove_file(&payload_path);
    let _ = fs::remove_file(&cfg_path);

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("VLM HTTP request failed: {}", stderr.trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

fn extract_model_text(raw_json: &str, provider: &VlmProvider) -> Result<String> {
    let v: Value = serde_json::from_str(raw_json)
        .with_context(|| format!("VLM returned non-JSON response: {}", truncate(raw_json, 300)))?;

    if let Some(err) = v.get("error") {
        bail!("VLM API error: {}", truncate(&err.to_string(), 400));
    }

    match provider {
        VlmProvider::OpenAiCompat { .. } => {
            let text = v
                .pointer("/choices/0/message/content")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "unexpected OpenAI-compat response shape: {}",
                        truncate(raw_json, 300)
                    )
                })?;
            Ok(text.to_string())
        }
        VlmProvider::GeminiNative { .. } => {
            let text = v
                .pointer("/candidates/0/content/parts/0/text")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "unexpected Gemini response shape: {}",
                        truncate(raw_json, 300)
                    )
                })?;
            Ok(text.to_string())
        }
    }
}

/// Parses Midscene-style `<observation>`, `<loading>`, `<pass>`, `<defects>` XML response.
/// Enforces Glass-Truth safety: if `<loading>` is true, `pass` is forced to `false`.
pub fn parse_vlm_verdict(raw: &str, model: &str, provider: &str) -> VlmVerdict {
    let observation = extract_xml_tag(raw, "observation")
        .unwrap_or_else(|| raw.trim().to_string());
    let loading = extract_xml_tag(raw, "loading")
        .map(|s| s.trim().eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let mut pass = extract_xml_tag(raw, "pass")
        .map(|s| s.trim().eq_ignore_ascii_case("true"))
        .unwrap_or(false);

    let mut defects: Vec<String> = extract_xml_tag(raw, "defects")
        .and_then(|s| serde_json::from_str::<Vec<String>>(s.trim()).ok())
        .unwrap_or_default();

    if loading {
        pass = false;
        if defects.is_empty() {
            defects.push("SCREEN_STILL_LOADING".to_string());
        }
    }
    if !pass && defects.is_empty() {
        defects.push(format!("VLM assertion failed: {}", truncate(&observation, 180)));
    }

    VlmVerdict {
        pass,
        loading,
        observation,
        defects,
        model: model.to_string(),
        provider: provider.to_string(),
    }
}

fn extract_xml_tag(text: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&close)? + start;
    Some(text[start..end].trim().to_string())
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push_str("...");
    }
    out
}

/// Minimal dependency-free standard Base64 encoder for PNG payloads.
pub(crate) fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_passing_xml_verdict() {
        let raw = r#"
<observation>The bottom chat bubble is completely visible above the composer with crisp text.</observation>
<loading>false</loading>
<pass>true</pass>
<defects>[]</defects>
"#;
        let v = parse_vlm_verdict(raw, "gemini-2.5-flash", "gemini-native");
        assert!(v.pass);
        assert!(!v.loading);
        assert!(v.defects.is_empty());
        assert!(v.observation.contains("bottom chat bubble"));
    }

    #[test]
    fn loading_screen_forces_fail_even_if_model_says_pass() {
        let raw = r#"
<observation>A loading spinner is visible in the center of the chat view.</observation>
<loading>true</loading>
<pass>true</pass>
<defects>[]</defects>
"#;
        let v = parse_vlm_verdict(raw, "gpt-4o-mini", "openai-compat");
        assert!(!v.pass);
        assert!(v.loading);
        assert_eq!(v.defects, vec!["SCREEN_STILL_LOADING"]);
    }

    #[test]
    fn parses_failing_defects_array() {
        let raw = r#"
<observation>The lower half of the viewport is empty gray background.</observation>
<loading>false</loading>
<pass>false</pass>
<defects>["Large blank area at bottom of chat", "Last bubble clipped"]</defects>
"#;
        let v = parse_vlm_verdict(raw, "gpt-4o-mini", "openai-compat");
        assert!(!v.pass);
        assert_eq!(v.defects.len(), 2);
        assert_eq!(v.defects[0], "Large blank area at bottom of chat");
    }

    #[test]
    fn base64_encodes_rfc4648_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }
}
