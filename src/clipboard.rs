use std::env;
use std::io::Write;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::command_exists;

const CLIPBOARD_CMD_TIMEOUT: Duration = Duration::from_millis(500);

/// Outcome of a clipboard copy attempt.
/// `Osc52` carries the formatted terminal escape sequence back to the main TUI thread so
/// it is written strictly between frames and never races with `BufWriter<Stdout>` or `mpv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardOutcome {
    Command(&'static str),
    Osc52(String),
}

/// Copy text to clipboard using native Win32 clipboard / `clip.exe` on Windows,
/// or `wl-copy`, `xclip`, `xsel`, or `pbcopy` on Linux/macOS.
/// Falls back to an OSC 52 terminal clipboard escape sequence (emitted on the main TUI thread)
/// if no active clipboard backend succeeds.
pub fn copy_to_clipboard(text: &str) -> Result<ClipboardOutcome, String> {
    #[cfg(target_os = "windows")]
    {
        if copy_win32_clipboard(text) {
            return Ok(ClipboardOutcome::Command("windows-clipboard"));
        }
        if command_exists("clip") && pipe_to_cmd("clip", &[], text) {
            return Ok(ClipboardOutcome::Command("clip"));
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        let has_wayland = env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        let has_x11 = env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());

        if has_wayland && command_exists("wl-copy") && pipe_to_cmd("wl-copy", &[], text) {
            return Ok(ClipboardOutcome::Command("wl-copy"));
        }
        if has_x11
            && command_exists("xclip")
            && pipe_to_cmd("xclip", &["-selection", "clipboard"], text)
        {
            return Ok(ClipboardOutcome::Command("xclip"));
        }
        if has_x11
            && command_exists("xsel")
            && pipe_to_cmd("xsel", &["--clipboard", "--input"], text)
        {
            return Ok(ClipboardOutcome::Command("xsel"));
        }
        if command_exists("pbcopy") && pipe_to_cmd("pbcopy", &[], text) {
            return Ok(ClipboardOutcome::Command("pbcopy"));
        }
    }

    // OSC 52 fallback (supported natively by Kitty, Ghostty, WezTerm, Windows Terminal, etc.)
    Ok(ClipboardOutcome::Osc52(build_osc52_sequence(text)))
}

#[cfg(target_os = "windows")]
fn copy_win32_clipboard(text: &str) -> bool {
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
    };
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

    struct ClipboardGuard;
    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            // SAFETY: Constructed only immediately after `OpenClipboard` succeeds.
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let Some(byte_len) = utf16.len().checked_mul(std::mem::size_of::<u16>()) else {
        return false;
    };

    let mut opened = false;
    for attempt in 0..5 {
        // SAFETY: Passing null owner HWND associates the clipboard with the current task.
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
            opened = true;
            break;
        }
        if attempt < 4 {
            thread::sleep(Duration::from_millis(10));
        }
    }
    if !opened {
        return false;
    }
    let _guard = ClipboardGuard;

    // SAFETY: Clipboard is open and exclusively owned by this thread until `_guard` drops.
    unsafe {
        if EmptyClipboard() == 0 {
            return false;
        }
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem.is_null() {
            return false;
        }
        let dst = GlobalLock(hmem);
        if dst.is_null() {
            let _ = GlobalFree(hmem);
            return false;
        }
        std::ptr::copy_nonoverlapping(utf16.as_ptr(), dst.cast::<u16>(), utf16.len());
        let _ = GlobalUnlock(hmem);

        if SetClipboardData(u32::from(CF_UNICODETEXT), hmem).is_null() {
            let _ = GlobalFree(hmem);
            return false;
        }
    }
    true
}

fn pipe_to_cmd(cmd: &str, args: &[&str], text: &str) -> bool {
    pipe_to_cmd_with_timeout(cmd, args, text, CLIPBOARD_CMD_TIMEOUT)
}

fn pipe_to_cmd_with_timeout(cmd: &str, args: &[&str], text: &str, timeout: Duration) -> bool {
    let mut command = Command::new(cmd);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let Ok(mut child) = command.spawn() else {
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

fn format_osc52_sequence(text: &str, in_tmux: bool, in_screen: bool) -> String {
    let encoded = base64_encode(text.as_bytes());
    if in_tmux {
        format!("\x1bPtmux;\x1b\x1b]52;c;{encoded}\x07\x1b\\")
    } else if in_screen {
        format!("\x1bP\x1b]52;c;{encoded}\x07\x1b\\")
    } else {
        format!("\x1b]52;c;{encoded}\x07")
    }
}

fn build_osc52_sequence(text: &str) -> String {
    let in_tmux = env::var_os("TMUX").is_some_and(|v| !v.is_empty());
    let in_screen = !in_tmux && env::var_os("STY").is_some_and(|v| !v.is_empty());
    format_osc52_sequence(text, in_tmux, in_screen)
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

    #[test]
    fn test_osc52_passthrough_formatting() {
        let plain = format_osc52_sequence("hi", false, false);
        assert_eq!(plain, "\x1b]52;c;aGk=\x07");

        let tmux = format_osc52_sequence("hi", true, false);
        assert_eq!(tmux, "\x1bPtmux;\x1b\x1b]52;c;aGk=\x07\x1b\\");

        let screen = format_osc52_sequence("hi", false, true);
        assert_eq!(screen, "\x1bP\x1b]52;c;aGk=\x07\x1b\\");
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
