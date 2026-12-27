//! Vision fallback protocol: prompts, local request building and response
//! parsing for the two candidates compared by the benchmark.
//!
//! The app never calls a cloud API. `local_http` refuses non-loopback origins,
//! and only a single window screenshot is ever attached to a request.

use crate::geometry::Point;
use crate::local_http;
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum VisionModel {
    /// ByteDance-Seed/UI-TARS-2B-SFT, Apache-2.0, served by llama.cpp.
    #[default]
    UiTars2bSft,
    /// Qwen/Qwen3-VL-2B-Instruct, Apache-2.0, served by llama.cpp.
    Qwen3Vl2bInstruct,
}

impl VisionModel {
    pub const ALL: [VisionModel; 2] = [VisionModel::UiTars2bSft, VisionModel::Qwen3Vl2bInstruct];

    pub fn id(self) -> &'static str {
        match self {
            VisionModel::UiTars2bSft => "ui-tars-2b-sft",
            VisionModel::Qwen3Vl2bInstruct => "qwen3-vl-2b-instruct",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            VisionModel::UiTars2bSft => "UI-TARS-2B-SFT",
            VisionModel::Qwen3Vl2bInstruct => "Qwen3-VL-2B-Instruct",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "ui-tars-2b-sft" => Some(VisionModel::UiTars2bSft),
            "qwen3-vl-2b-instruct" => Some(VisionModel::Qwen3Vl2bInstruct),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VisionError {
    #[error("vision response did not contain a usable coordinate: {0}")]
    Parse(String),
    #[error("vision coordinate {0} is outside the requested 0..1000 range")]
    OutOfRange(String),
    #[error("local vision request failed: {0}")]
    Request(String),
}

/// Build the grounding prompt for the selected model. Both prompts pin the
/// coordinate convention to 0..1000 relative to the screenshot so the two
/// candidates are scored on the same scale.
pub fn vision_prompt(model: VisionModel, instruction: &str) -> String {
    match model {
        VisionModel::UiTars2bSft => format!(
            "You are a GUI agent. You are given a screenshot of one application window and an instruction.\n\n\
             ## Output Format\n\
             Action: ...\n\n\
             ## Action Space\n\
             click(start_box='<|box_start|>(x,y)<|box_end|>')\n\n\
             ## Note\n\
             - Use integers x and y in [0, 1000], relative to the screenshot width and height.\n\
             - The point must be the center of the requested control.\n\
             - Choose exactly one target. Do not explain.\n\n\
             ## User Instruction\n\
             {instruction}"
        ),
        VisionModel::Qwen3Vl2bInstruct => format!(
            "You are a precise GUI grounding model. The attached image is a screenshot of one application window. \
             Reply with JSON only, no prose: {{\"x\": <integer 0-1000>, \"y\": <integer 0-1000>}}. \
             (0,0) is the top-left corner of the screenshot and (1000,1000) is the bottom-right corner. \
             The point must be the center of the requested control. \
             Instruction: {instruction}"
        ),
    }
}

/// Instruction text for a vision fallback of a click/focus command.
pub fn vision_instruction(verb: &str, target: &str) -> String {
    format!("Click the \"{target}\" control (verb: {verb}).")
}

/// Build the JSON body for an OpenAI-compatible local chat completions call.
/// `png` is the selected window only. It is base64-encoded in memory.
pub fn build_vision_request_body(model: VisionModel, instruction: &str, png: &[u8]) -> String {
    let prompt = vision_prompt(model, instruction);
    let image_b64 = base64::engine::general_purpose::STANDARD.encode(png);
    let image_uri = format!("data:image/png;base64,{image_b64}");
    let body = serde_json::json!({
        "model": format!("latch-{}", model.id()),
        "temperature": 0,
        "top_p": 1,
        "max_tokens": 96,
        "stream": false,
        "messages": [
            {
                "role": "user",
                "content": [
                    { "type": "text", "text": prompt },
                    { "type": "image_url", "image_url": { "url": image_uri } }
                ]
            }
        ]
    });
    body.to_string()
}

/// Parse the local server's response envelope and extract the assistant text.
pub fn extract_assistant_text(http_body: &str) -> Result<String, VisionError> {
    let value: serde_json::Value = serde_json::from_str(http_body)
        .map_err(|e| VisionError::Parse(format!("server did not return JSON: {e}")))?;
    if let Some(err) = value.get("error") {
        return Err(VisionError::Request(err.to_string()));
    }
    let message = value
        .pointer("/choices/0/message")
        .ok_or_else(|| VisionError::Parse("missing choices[0].message".into()))?;
    match message.get("content") {
        Some(serde_json::Value::String(s)) => Ok(s.clone()),
        Some(serde_json::Value::Array(parts)) => {
            let mut out = String::new();
            for part in parts {
                if let Some(s) = part.get("text").and_then(|v| v.as_str()) {
                    out.push_str(s);
                } else if let Some(s) = part.as_str() {
                    out.push_str(s);
                }
            }
            Ok(out)
        }
        _ => Err(VisionError::Parse("missing message content".into())),
    }
}

/// Convert model output (UI-TARS Action syntax or JSON) into a normalized
/// 0..1000 point, then map it to screenshot pixels.
pub fn parse_vision_point(
    model: VisionModel,
    content: &str,
    image_width_px: u32,
    image_height_px: u32,
) -> Result<Point, VisionError> {
    if image_width_px == 0 || image_height_px == 0 {
        return Err(VisionError::Parse("zero-sized screenshot".into()));
    }
    let (nx, ny) = parse_normalized_point(model, content)?;
    let x = (nx / 1000.0) * image_width_px as f64;
    let y = (ny / 1000.0) * image_height_px as f64;
    Ok(Point::new(
        x.clamp(0.0, image_width_px as f64 - 0.001),
        y.clamp(0.0, image_height_px as f64 - 0.001),
    ))
}

pub fn parse_normalized_point(
    model: VisionModel,
    content: &str,
) -> Result<(f64, f64), VisionError> {
    // 1. JSON object, with or without surrounding prose / code fences.
    if let Some((x, y)) = parse_json_xy(content) {
        return validate_range("json", x, y);
    }
    // 2. Coordinate pair in the model's action syntax or a plain "(x, y)".
    if let Some((x, y)) = find_coordinate_pair(content) {
        return validate_range(model.id(), x, y);
    }
    Err(VisionError::Parse(format!(
        "no coordinate pair found in: {}",
        truncate(content, 160)
    )))
}

fn validate_range(source: &str, x: f64, y: f64) -> Result<(f64, f64), VisionError> {
    if !x.is_finite()
        || !y.is_finite()
        || !(0.0..=1000.0).contains(&x)
        || !(0.0..=1000.0).contains(&y)
    {
        return Err(VisionError::OutOfRange(format!("{source}: ({x}, {y})")));
    }
    Ok((x, y))
}

fn parse_json_xy(content: &str) -> Option<(f64, f64)> {
    let candidates = json_candidates(content);
    for candidate in candidates {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&candidate) {
            if let Some(pair) = xy_from_value(&value) {
                return Some(pair);
            }
        }
    }
    None
}

fn json_candidates(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let (Some(start), Some(end)) = (content.find('{'), content.rfind('}')) {
        if end > start {
            out.push(content[start..=end].to_string());
        }
    }
    out.push(content.trim().to_string());
    out
}

fn xy_from_value(value: &serde_json::Value) -> Option<(f64, f64)> {
    let as_num = |v: &serde_json::Value| -> Option<f64> {
        v.as_f64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
    };
    for obj in [
        Some(value),
        value.get("point"),
        value.get("coordinate"),
        value.get("target"),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(obj) = obj.as_object() {
            let x = obj.get("x").and_then(as_num);
            let y = obj.get("y").and_then(as_num);
            if let (Some(x), Some(y)) = (x, y) {
                return Some((x, y));
            }
            if let Some(arr) = obj.get("point").and_then(|v| v.as_array()) {
                if arr.len() == 2 {
                    if let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64()) {
                        return Some((x, y));
                    }
                }
            }
        }
    }
    None
}

/// Scan for the first `(<number>, <number>)` pair. Handles nested action
/// syntax such as `click(start_box='<|box_start|>(495,30)<|box_end|>')`.
fn find_coordinate_pair(content: &str) -> Option<(f64, f64)> {
    let chars: Vec<char> = content.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '(' {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        let x_start = j;
        while j < chars.len() && (chars[j].is_ascii_digit() || chars[j] == '.' || chars[j] == '-') {
            j += 1;
        }
        let x_str: String = chars[x_start..j].iter().collect();
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        if j >= chars.len() || chars[j] != ',' {
            i += 1;
            continue;
        }
        j += 1;
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        let y_start = j;
        while j < chars.len() && (chars[j].is_ascii_digit() || chars[j] == '.' || chars[j] == '-') {
            j += 1;
        }
        let y_str: String = chars[y_start..j].iter().collect();
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        if j < chars.len() && chars[j] == ')' {
            if let (Ok(x), Ok(y)) = (x_str.parse::<f64>(), y_str.parse::<f64>()) {
                return Some((x, y));
            }
        }
        i += 1;
    }
    None
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}

/// Ask a loopback-only OpenAI-compatible server (for example llama-server) to
/// ground `instruction` in the provided single-window PNG screenshot.
pub fn ground_window_with_local_server(
    server_url: &str,
    model: VisionModel,
    instruction: &str,
    png: &[u8],
    image_width_px: u32,
    image_height_px: u32,
    timeout: Duration,
) -> Result<Point, VisionError> {
    // Validate before reading the image or touching the network.
    let base = local_http::validate_base_url(server_url).map_err(VisionError::Request)?;
    let body = build_vision_request_body(model, instruction, png);
    let response_body = local_http::post_json(&base, "/v1/chat/completions", &body, timeout)
        .map_err(VisionError::Request)?;
    let content = extract_assistant_text(&response_body)?;
    parse_vision_point(model, &content, image_width_px, image_height_px)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ui_tars_action_syntax() {
        let raw = "Thought: Click the archive control.\nAction: click(start_box='<|box_start|>(495,30)<|box_end|>')";
        let p = parse_normalized_point(VisionModel::UiTars2bSft, raw).unwrap();
        assert_eq!(p, (495.0, 30.0));
        let px = parse_vision_point(VisionModel::UiTars2bSft, raw, 1000, 500).unwrap();
        assert_eq!(px, Point::new(495.0, 15.0));
    }

    #[test]
    fn parses_json_and_fenced_prose() {
        let raw = "```json\n{\"x\": 250, \"y\": 750}\n```";
        let p = parse_normalized_point(VisionModel::Qwen3Vl2bInstruct, raw).unwrap();
        assert_eq!(p, (250.0, 750.0));
        let px = parse_vision_point(VisionModel::Qwen3Vl2bInstruct, raw, 800, 600).unwrap();
        assert_eq!(px, Point::new(200.0, 450.0));
    }

    #[test]
    fn parses_plain_pair() {
        let p =
            parse_normalized_point(VisionModel::Qwen3Vl2bInstruct, "Target: (120, 340)").unwrap();
        assert_eq!(p, (120.0, 340.0));
    }

    #[test]
    fn rejects_out_of_range_and_missing_coordinates() {
        assert!(matches!(
            parse_normalized_point(VisionModel::Qwen3Vl2bInstruct, "{\"x\": 1200, \"y\": 10}"),
            Err(VisionError::OutOfRange(_))
        ));
        assert!(matches!(
            parse_normalized_point(VisionModel::UiTars2bSft, "Action: finished()"),
            Err(VisionError::Parse(_))
        ));
    }

    #[test]
    fn extracts_openai_style_response() {
        let body =
            r#"{"choices":[{"message":{"role":"assistant","content":"{\"x\":10,\"y\":20}"}}]}"#;
        assert_eq!(extract_assistant_text(body).unwrap(), "{\"x\":10,\"y\":20}");
    }

    #[test]
    fn request_body_embeds_prompt_and_png_only() {
        let body = build_vision_request_body(VisionModel::UiTars2bSft, "Click \"Save\".", b"PNG");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["temperature"], 0);
        let content = v["messages"][0]["content"].as_array().unwrap();
        assert!(content[0]["text"]
            .as_str()
            .unwrap()
            .contains("Click \"Save\""));
        assert_eq!(content[1]["image_url"]["url"], "data:image/png;base64,UE5H");
    }

    #[test]
    fn vision_runtime_refuses_non_loopback_before_any_request() {
        let err = ground_window_with_local_server(
            "https://example.com",
            VisionModel::Qwen3Vl2bInstruct,
            "Click \"Save\".",
            b"PNG",
            10,
            10,
            Duration::from_millis(10),
        )
        .unwrap_err();
        assert!(matches!(err, VisionError::Request(_)));
    }
}
