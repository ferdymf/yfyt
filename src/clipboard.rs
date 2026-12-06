use std::env;
use std::io::Write;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::command_exists;

const CLIPBOARD_CMD_TIMEOUT: Duration = Duration::from_millis(500);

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
    pipe_to_cmd_with_timeout(cmd, args, text, CLIPBOARD_CMD_TIMEOUT)
}

fn pipe_to_cmd_with_timeout(cmd: &str, args: &[&str], text: &str, timeout: Duration) -> bool {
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

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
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
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_base64_encode_rfc4648() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(
            base64_encode(b"https://www.youtube.com/watch?v=5C_HPTJg5ek"),
            "aHR0cHM6Ly93d3cueW91dHViZS5jb20vd2F0Y2g/dj01Q19IUFRKZzVlaw=="
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_pipe_to_cmd_timeout_does_not_hang() {
        let start = Instant::now();
        let ok = pipe_to_cmd_with_timeout("sleep", &["5"], "test", Duration::from_millis(80));
        assert!(!ok);
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
