//! On-demand single-window screenshot capture via the system `screencapture`
//! tool (`-l <CGWindowID>`). Only the selected window is captured, the PNG
//! exists briefly in the per-user temp directory, is read into memory and is
//! removed immediately. Nothing is written to disk persistently.

use crate::workspace::WindowInfo;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug)]
pub struct CapturedImage {
    pub png: Vec<u8>,
    pub width_px: u32,
    pub height_px: u32,
}

/// PNG dimensions from the IHDR chunk without decoding the image.
pub fn png_dimensions(png: &[u8]) -> Option<(u32, u32)> {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if png.len() < 24 || &png[..8] != SIG || &png[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    if w == 0 || h == 0 {
        None
    } else {
        Some((w, h))
    }
}

/// Capture exactly `window.window_id`. Requires Screen Recording permission;
/// called only when the optional vision fallback is enabled and AX could not
/// resolve a target.
pub fn capture_window(window: &WindowInfo) -> Result<CapturedImage, String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path: PathBuf = std::env::temp_dir().join(format!(
        "latch-window-{}-{}-{}.png",
        window.window_id,
        std::process::id(),
        nanos
    ));
    let _ = fs::remove_file(&path);

    let output = Command::new("/usr/sbin/screencapture")
        .arg("-x")
        .arg("-o")
        .arg("-t")
        .arg("png")
        .arg("-l")
        .arg(window.window_id.to_string())
        .arg(&path)
        .output()
        .map_err(|e| format!("could not start screencapture: {e}"))?;

    let png_result = (|| -> Result<Vec<u8>, String> {
        if !output.status.success() {
            return Err(format!(
                "screencapture failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let data = fs::read(&path).map_err(|e| {
            format!(
                "screencapture produced no readable image (grant Screen Recording to Latch): {e}"
            )
        })?;
        if data.is_empty() {
            return Err("screencapture produced an empty image".into());
        }
        Ok(data)
    })();

    // Delete the temporary PNG regardless of outcome.
    let _ = fs::remove_file(&path);
    let png = png_result?;
    let (width_px, height_px) = png_dimensions(&png)
        .ok_or_else(|| "screencapture output was not a valid PNG".to_string())?;
    Ok(CapturedImage {
        png,
        width_px,
        height_px,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_png_header() {
        let mut png = vec![0u8; 33];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[8..12].copy_from_slice(&13u32.to_be_bytes());
        png[12..16].copy_from_slice(b"IHDR");
        png[16..20].copy_from_slice(&1280u32.to_be_bytes());
        png[20..24].copy_from_slice(&720u32.to_be_bytes());
        assert_eq!(png_dimensions(&png), Some((1280, 720)));
        assert_eq!(png_dimensions(b"not a png"), None);
    }
}
