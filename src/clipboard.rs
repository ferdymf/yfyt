use std::env;
use std::io::Write;
use std::process::{Command, Stdio};

use crate::config::command_exists;

/// Copy text to clipboard using wl-copy, xclip, xsel, or pbcopy (macOS).
/// Falls back to OSC 52 terminal clipboard escape sequence if none are available.
pub fn copy_to_clipboard(text: &str) -> Result<&'static str, String> {
    let has_wayland = env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let has_x11 = env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());

    if has_wayland && command_exists("wl-copy") && pipe_to_cmd("wl-copy", &[], text) {
        return Ok("wl-copy");
    }
    if has_x11
        && command_exists("xclip")
        && pipe_to_cmd("xclip", &["-selection", "clipboard"], text)
    {
        return Ok("xclip");
    }
    if has_x11 && command_exists("xsel") && pipe_to_cmd("xsel", &["--clipboard", "--input"], text) {
        return Ok("xsel");
    }
    if command_exists("pbcopy") && pipe_to_cmd("pbcopy", &[], text) {
        return Ok("pbcopy");
    }

    // OSC 52 fallback (supported natively by Kitty, Ghostty, WezTerm, etc.)
    if write_osc52(text).is_ok() {
        return Ok("OSC 52");
    }

    Err("Copy failed. Install wl-copy, xclip, xsel, or pbcopy.".to_string())
}

fn pipe_to_cmd(cmd: &str, args: &[&str], text: &str) -> bool {
    let Ok(mut child) = Command::new(cmd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };

    if let Some(mut stdin) = child.stdin.take()
        && stdin.write_all(text.as_bytes()).is_err()
    {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    }

    child.wait().map(|s| s.success()).unwrap_or(false)
}

fn write_osc52(text: &str) -> std::io::Result<()> {
    let encoded = base64_encode(text.as_bytes());
    let mut stdout = std::io::stdout();
    write!(stdout, "\x1b]52;c;{encoded}\x07")?;
    stdout.flush()
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}
