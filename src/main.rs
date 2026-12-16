mod app;
mod cache;
mod clipboard;
mod config;
mod cookies;
mod history;
mod models;
mod ui;
mod watch_history;
mod youtube;

use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle as ThreadJoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyEventKind,
};
use crossterm::style::{
    Attribute as CrosstermAttribute, Color as CrosstermColor, Colors as CrosstermColors, Print,
    SetAttribute, SetBackgroundColor, SetColors, SetForegroundColor,
};
use crossterm::terminal::{
    BeginSynchronizedUpdate, Clear as CrosstermClear, ClearType as CrosstermClearType,
    EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
    enable_raw_mode, size as terminal_size, window_size as terminal_window_size,
};
use crossterm::{execute, queue};
use ratatui::Terminal;
use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Size};
use ratatui::style::{Color, Modifier};
use ratatui_image::picker::{Picker, ProtocolType};
use tokio::process::{Child as TokioChild, Command as TokioCommand};
use tokio::sync::mpsc;
use unicode_width::UnicodeWidthStr;

use crate::app::{App, AppMessage, PlaybackOutcome, PlaybackRequest};
use crate::config::{AppConfig, CliOutcome, print_help, write_default_config};
use crate::models::{format_duration_secs, sanitize_text};
use crate::ui::RenderAreas;
use crate::youtube::build_http_client;

static KITTY_PROTOCOL_ACTIVE: AtomicBool = AtomicBool::new(false);
static MPV_TRACK_SEQ: AtomicU64 = AtomicU64::new(0);

const MPV_POSITION_TRACKER_LUA: &str = r#"
local out_path = os.getenv("YFYT_MPV_POS_FILE")
if not out_path or out_path == "" then
    return
end

local tmp_path = out_path .. ".tmp"
local is_windows = package.config and package.config:sub(1, 1) == "\\"
local last_pos = 0
local last_dur = 0
local played = false
local finished_eof = false
local last_flush = 0

local function flush()
    local f = io.open(tmp_path, "w")
    if not f then
        return
    end
    local ok = f:write(string.format(
        "pos=%.3f\ndur=%.3f\neof=%d\nplayed=%d\n",
        last_pos,
        last_dur,
        finished_eof and 1 or 0,
        played and 1 or 0
    ))
    local closed = f:close()
    if ok and closed then
        if not os.rename(tmp_path, out_path) then
            if is_windows then
                os.remove(out_path)
                if not os.rename(tmp_path, out_path) then
                    os.remove(tmp_path)
                end
            else
                os.remove(tmp_path)
            end
        end
    else
        os.remove(tmp_path)
    end
end

mp.observe_property("time-pos", "number", function(_, val)
    if val and val > 0 then
        last_pos = val
        played = true
        local now = mp.get_time()
        if now - last_flush >= 10 then
            last_flush = now
            flush()
        end
    end
end)

mp.observe_property("duration", "number", function(_, val)
    if val and val > 0 then
        last_dur = val
    end
end)

mp.observe_property("pause", "bool", function(_, paused)
    if paused and played then
        flush()
    end
end)

mp.register_event("seek", function()
    if played then
        local pos = mp.get_property_number("time-pos")
        if pos and pos >= 0 then
            last_pos = pos
        end
        flush()
    end
end)

mp.register_event("end-file", function(ev)
    if ev and ev.reason == "eof" then
        finished_eof = true
        played = true
    end
    if played then
        flush()
    end
end)

mp.register_event("shutdown", function()
    local pos = mp.get_property_number("time-pos")
    if pos and pos > 0 then
        last_pos = pos
        played = true
    end
    local dur = mp.get_property_number("duration")
    if dur and dur > 0 then
        last_dur = dur
    end
    if played then
        flush()
    end
end)
"#;

struct MpvTrackerGuard {
    dir: PathBuf,
    script_path: PathBuf,
    pos_path: PathBuf,
}

impl Drop for MpvTrackerGuard {
    fn drop(&mut self) {
        #[cfg(not(windows))]
        {
            let _ = fs::remove_dir_all(&self.dir);
        }
        #[cfg(windows)]
        {
            for attempt in 0..3 {
                if fs::remove_dir_all(&self.dir).is_ok() || !self.dir.exists() {
                    break;
                }
                if attempt < 2 {
                    thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }
}

#[cfg(unix)]
fn create_private_temp_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(not(unix))]
fn create_private_temp_dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().create(path)
}

#[cfg(unix)]
fn create_private_temp_file(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn create_private_temp_file(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

fn prepare_mpv_tracker() -> Option<MpvTrackerGuard> {
    let base_dir = std::env::temp_dir();
    let pid = std::process::id();
    let seq = MPV_TRACK_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());

    let tracker_dir = base_dir.join(format!("yfyt_mpv_{pid}_{seq}_{nanos}"));
    create_private_temp_dir(&tracker_dir).ok()?;

    let guard = MpvTrackerGuard {
        script_path: tracker_dir.join("track.lua"),
        pos_path: tracker_dir.join("pos.txt"),
        dir: tracker_dir,
    };

    let mut script_file = create_private_temp_file(&guard.script_path).ok()?;
    script_file
        .write_all(MPV_POSITION_TRACKER_LUA.as_bytes())
        .ok()?;
    drop(script_file);

    create_private_temp_file(&guard.pos_path).ok()?;

    Some(guard)
}

fn parse_mpv_tracker_output(
    path: &Path,
    exit_code: Option<i32>,
    spawn_failed: bool,
) -> PlaybackOutcome {
    let mut outcome = PlaybackOutcome {
        exit_code,
        spawn_failed,
        ..PlaybackOutcome::default()
    };
    let Ok(content) = fs::read_to_string(path) else {
        return outcome;
    };
    for line in content.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "pos" => {
                    if let Ok(n) = v.trim().parse::<f64>()
                        && n.is_finite()
                        && n >= 0.0
                    {
                        outcome.position_secs = Some(n);
                    }
                }
                "dur" => {
                    if let Ok(n) = v.trim().parse::<f64>()
                        && n.is_finite()
                        && n > 0.0
                    {
                        outcome.duration_secs = Some(n);
                    }
                }
                "eof" => {
                    outcome.eof = v.trim() == "1";
                }
                "played" => {
                    outcome.played = v.trim() == "1";
                }
                _ => {}
            }
        }
    }
    outcome
}

struct InputReader {
    stop: Arc<AtomicBool>,
    #[cfg(unix)]
    wake_wr: Option<libc::c_int>,
    #[cfg(windows)]
    wake_ev: Option<SendHandle>,
    handle: Option<ThreadJoinHandle<()>>,
}

#[cfg(windows)]
struct SendHandle(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
// SAFETY: Win32 console and event HANDLEs are process-wide kernel handles safe to pass across threads.
unsafe impl Send for SendHandle {}

#[cfg(unix)]
struct OwnedFd(libc::c_int);

#[cfg(unix)]
impl Drop for OwnedFd {
    fn drop(&mut self) {
        if self.0 >= 0 {
            // SAFETY: OwnedFd uniquely owns this pipe file descriptor.
            unsafe {
                let _ = libc::close(self.0);
            }
        }
    }
}

#[cfg(unix)]
fn create_wake_pipe() -> Option<(OwnedFd, libc::c_int)> {
    let mut fds = [-1 as libc::c_int; 2];
    // SAFETY: `fds` is a valid 2-element array for `pipe`.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return None;
    }
    let rd = OwnedFd(fds[0]);
    let wr = OwnedFd(fds[1]);
    for fd in [rd.0, wr.0] {
        // SAFETY: `fd` is a valid open pipe descriptor; set FD_CLOEXEC and O_NONBLOCK.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags < 0 || libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) < 0 {
                return None;
            }
            let fl = libc::fcntl(fd, libc::F_GETFL);
            if fl < 0 || libc::fcntl(fd, libc::F_SETFL, fl | libc::O_NONBLOCK) < 0 {
                return None;
            }
        }
    }
    let wr_fd = wr.0;
    std::mem::forget(wr);
    Some((rd, wr_fd))
}

impl InputReader {
    fn start(tx: mpsc::UnboundedSender<Event>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();

        #[cfg(unix)]
        let (wake_rd, wake_wr) = {
            // Only poll STDIN_FILENO directly when stdin is a TTY (matching crossterm's tty_fd).
            let stdin_is_tty = unsafe { libc::isatty(libc::STDIN_FILENO) == 1 };
            if stdin_is_tty {
                match create_wake_pipe() {
                    Some((rd, wr)) => (Some(rd), Some(wr)),
                    None => (None, None),
                }
            } else {
                (None, None)
            }
        };

        #[cfg(windows)]
        let (win_wait_handles, wake_ev) = {
            use windows_sys::Win32::Foundation::{FALSE, INVALID_HANDLE_VALUE, TRUE};
            use windows_sys::Win32::System::Console::{
                GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE,
            };
            use windows_sys::Win32::System::Threading::CreateEventW;

            let stdin_h = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
            let mut mode: u32 = 0;
            let stdin_is_console = !stdin_h.is_null()
                && stdin_h != INVALID_HANDLE_VALUE
                && unsafe { GetConsoleMode(stdin_h, &mut mode) != 0 };
            if stdin_is_console {
                // SAFETY: Anonymous manual-reset event initialized to non-signaled.
                let ev = unsafe { CreateEventW(std::ptr::null(), TRUE, FALSE, std::ptr::null()) };
                if !ev.is_null() {
                    (
                        Some((SendHandle(stdin_h), SendHandle(ev))),
                        Some(SendHandle(ev)),
                    )
                } else {
                    (None, None)
                }
            } else {
                (None, None)
            }
        };

        let handle = thread::spawn(move || {
            #[cfg(unix)]
            if let Some(wake_rd_guard) = wake_rd {
                let wake_fd = wake_rd_guard.0;
                'outer: while !stop_flag.load(Ordering::Relaxed) {
                    // Drain any already-buffered crossterm events before sleeping in the kernel
                    while !stop_flag.load(Ordering::Relaxed) {
                        match event::poll(Duration::ZERO) {
                            Ok(true) => {
                                if stop_flag.load(Ordering::Relaxed) {
                                    break 'outer;
                                }
                                match event::read() {
                                    Ok(ev) => {
                                        if tx.send(ev).is_err() {
                                            break 'outer;
                                        }
                                    }
                                    Err(_) => break 'outer,
                                }
                            }
                            Ok(false) => break,
                            Err(_) => break 'outer,
                        }
                    }
                    if stop_flag.load(Ordering::Relaxed) {
                        break;
                    }

                    // Sleep with 0 idle wakeups until stdin has input or stop() writes to wake_pipe
                    let mut pfds = [
                        libc::pollfd {
                            fd: libc::STDIN_FILENO,
                            events: libc::POLLIN,
                            revents: 0,
                        },
                        libc::pollfd {
                            fd: wake_fd,
                            events: libc::POLLIN,
                            revents: 0,
                        },
                    ];
                    // SAFETY: `pfds` is a valid 2-element pollfd array.
                    let rc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, -1) };
                    if rc < 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }
                    if (pfds[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0
                        || stop_flag.load(Ordering::Relaxed)
                    {
                        break;
                    }
                    if (pfds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0
                        && (pfds[0].revents & libc::POLLIN) == 0
                    {
                        break;
                    }
                    if (pfds[0].revents & libc::POLLIN) != 0 {
                        match event::poll(Duration::from_millis(15)) {
                            Ok(true) => {
                                if stop_flag.load(Ordering::Relaxed) {
                                    break;
                                }
                                match event::read() {
                                    Ok(ev) => {
                                        if tx.send(ev).is_err() {
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                            Ok(false) => {}
                            Err(_) => break,
                        }
                    }
                }
                return;
            }

            #[cfg(windows)]
            if let Some((stdin_h, wake_ev_h)) = win_wait_handles {
                use windows_sys::Win32::Foundation::{FALSE, WAIT_OBJECT_0};
                use windows_sys::Win32::System::Threading::{INFINITE, WaitForMultipleObjects};

                let handles = [stdin_h.0, wake_ev_h.0];
                'outer: while !stop_flag.load(Ordering::Relaxed) {
                    // Drain any already-buffered crossterm events before sleeping in the kernel
                    while !stop_flag.load(Ordering::Relaxed) {
                        match event::poll(Duration::ZERO) {
                            Ok(true) => {
                                if stop_flag.load(Ordering::Relaxed) {
                                    break 'outer;
                                }
                                match event::read() {
                                    Ok(ev) => {
                                        if tx.send(ev).is_err() {
                                            break 'outer;
                                        }
                                    }
                                    Err(_) => break 'outer,
                                }
                            }
                            Ok(false) => break,
                            Err(_) => break 'outer,
                        }
                    }
                    if stop_flag.load(Ordering::Relaxed) {
                        break;
                    }

                    // Sleep with 0 idle wakeups until console input arrives or stop() signals wake_ev
                    // SAFETY: `handles` holds valid console input and manual-reset event handles.
                    let rc =
                        unsafe { WaitForMultipleObjects(2, handles.as_ptr(), FALSE, INFINITE) };
                    if rc == WAIT_OBJECT_0 + 1 || stop_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    if rc == WAIT_OBJECT_0 {
                        match event::poll(Duration::from_millis(15)) {
                            Ok(true) => {
                                if stop_flag.load(Ordering::Relaxed) {
                                    break;
                                }
                                match event::read() {
                                    Ok(ev) => {
                                        if tx.send(ev).is_err() {
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                            Ok(false) => {}
                            Err(_) => break,
                        }
                    } else {
                        break;
                    }
                }
                return;
            }

            while !stop_flag.load(Ordering::Relaxed) {
                match event::poll(Duration::from_millis(25)) {
                    Ok(true) => {
                        if stop_flag.load(Ordering::Relaxed) {
                            break;
                        }
                        if let Ok(ev) = event::read()
                            && tx.send(ev).is_err()
                        {
                            break;
                        }
                    }
                    Ok(false) => {}
                    Err(_) => break,
                }
            }
        });
        Self {
            stop,
            #[cfg(unix)]
            wake_wr,
            #[cfg(windows)]
            wake_ev,
            handle: Some(handle),
        }
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        #[cfg(unix)]
        if let Some(wr) = self.wake_wr {
            let byte: u8 = 1;
            // SAFETY: `wr` is a valid non-blocking pipe write end owned by Self.
            unsafe {
                let _ = libc::write(wr, (&raw const byte).cast(), 1);
            }
        }
        #[cfg(windows)]
        if let Some(ref ev) = self.wake_ev {
            use windows_sys::Win32::System::Threading::SetEvent;
            // SAFETY: `ev.0` is a valid event handle owned by Self.
            unsafe {
                let _ = SetEvent(ev.0);
            }
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        #[cfg(unix)]
        if let Some(wr) = self.wake_wr.take() {
            // SAFETY: Reader thread has exited; close write end exactly once.
            unsafe {
                let _ = libc::close(wr);
            }
        }
        #[cfg(windows)]
        if let Some(ev) = self.wake_ev.take() {
            use windows_sys::Win32::Foundation::CloseHandle;
            // SAFETY: Reader thread has exited; close wake event handle exactly once.
            unsafe {
                let _ = CloseHandle(ev.0);
            }
        }
    }
}

impl Drop for InputReader {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Custom crossterm backend that prevents terminal cursor-desync ghost characters on Kitty,
/// Ghostty, WezTerm, Alacritty, and legacy terminals:
/// 1. Fixes the `ratatui-core 0.1.2` + `ratatui-crossterm 0.1.2` VS16 (`U+FE0F`) emoji bug where
///    printing the trailing blank cell *after* a width-2 VS16 emoji shifts the entire row right
///    by +1 (or erases half of the emoji) — instead clears `(x + 1, y)` *before* drawing `(x, y)`.
/// 2. Only assumes implicit cursor advance (`x == p.x + 1`) after single printable ASCII bytes
///    and bare Kitty `U+10EEEE` continuation cells; forces an explicit `MoveTo(x, y)` after any
///    other non-ASCII glyph (emoji, CJK, Nerd Font, symbols) so any width disagreement between
///    `unicode-width` and the terminal can never shift trailing letters off-column.
struct SafeCrosstermBackend<W: Write> {
    writer: W,
    #[cfg(test)]
    force_ansi: bool,
}

impl<W: Write> SafeCrosstermBackend<W> {
    fn new(writer: W) -> Self {
        Self {
            writer,
            #[cfg(test)]
            force_ansi: false,
        }
    }

    #[cfg(test)]
    fn new_ansi(writer: W) -> Self {
        Self {
            writer,
            force_ansi: true,
        }
    }

    #[inline]
    fn queue_cmd(&mut self, cmd: impl crossterm::Command) -> io::Result<()> {
        #[cfg(test)]
        if self.force_ansi {
            struct IoFmtAdapter<'a, W: Write>(&'a mut W, io::Result<()>);
            impl<W: Write> std::fmt::Write for IoFmtAdapter<'_, W> {
                fn write_str(&mut self, s: &str) -> std::fmt::Result {
                    if let Err(e) = self.0.write_all(s.as_bytes()) {
                        self.1 = Err(e);
                        return Err(std::fmt::Error);
                    }
                    Ok(())
                }
            }
            let mut adapter = IoFmtAdapter(&mut self.writer, Ok(()));
            let fmt_res = cmd.write_ansi(&mut adapter);
            adapter.1?;
            return fmt_res.map_err(|_| io::Error::other("ANSI formatting error"));
        }
        queue!(self.writer, cmd)
    }

    fn queue_modifier_diff(&mut self, from: Modifier, to: Modifier) -> io::Result<()> {
        let removed = from - to;
        if removed.contains(Modifier::REVERSED) {
            self.queue_cmd(SetAttribute(CrosstermAttribute::NoReverse))?;
        }
        let reset_intensity = removed.contains(Modifier::BOLD) || removed.contains(Modifier::DIM);
        if reset_intensity {
            self.queue_cmd(SetAttribute(CrosstermAttribute::NormalIntensity))?;
            if to.contains(Modifier::DIM) {
                self.queue_cmd(SetAttribute(CrosstermAttribute::Dim))?;
            }
            if to.contains(Modifier::BOLD) {
                self.queue_cmd(SetAttribute(CrosstermAttribute::Bold))?;
            }
        }
        if removed.contains(Modifier::ITALIC) {
            self.queue_cmd(SetAttribute(CrosstermAttribute::NoItalic))?;
        }
        if removed.contains(Modifier::UNDERLINED) {
            self.queue_cmd(SetAttribute(CrosstermAttribute::NoUnderline))?;
        }
        if removed.contains(Modifier::CROSSED_OUT) {
            self.queue_cmd(SetAttribute(CrosstermAttribute::NotCrossedOut))?;
        }
        if removed.contains(Modifier::HIDDEN) {
            self.queue_cmd(SetAttribute(CrosstermAttribute::NoHidden))?;
        }
        if removed.contains(Modifier::SLOW_BLINK) || removed.contains(Modifier::RAPID_BLINK) {
            self.queue_cmd(SetAttribute(CrosstermAttribute::NoBlink))?;
        }

        let added = to - from;
        if added.contains(Modifier::REVERSED) {
            self.queue_cmd(SetAttribute(CrosstermAttribute::Reverse))?;
        }
        if added.contains(Modifier::BOLD) && !reset_intensity {
            self.queue_cmd(SetAttribute(CrosstermAttribute::Bold))?;
        }
        if added.contains(Modifier::ITALIC) {
            self.queue_cmd(SetAttribute(CrosstermAttribute::Italic))?;
        }
        if added.contains(Modifier::UNDERLINED) {
            self.queue_cmd(SetAttribute(CrosstermAttribute::Underlined))?;
        }
        if added.contains(Modifier::DIM) && !reset_intensity {
            self.queue_cmd(SetAttribute(CrosstermAttribute::Dim))?;
        }
        if added.contains(Modifier::CROSSED_OUT) {
            self.queue_cmd(SetAttribute(CrosstermAttribute::CrossedOut))?;
        }
        if added.contains(Modifier::HIDDEN) {
            self.queue_cmd(SetAttribute(CrosstermAttribute::Hidden))?;
        }
        if added.contains(Modifier::SLOW_BLINK) {
            self.queue_cmd(SetAttribute(CrosstermAttribute::SlowBlink))?;
        }
        if added.contains(Modifier::RAPID_BLINK) {
            self.queue_cmd(SetAttribute(CrosstermAttribute::RapidBlink))?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_cell(
        &mut self,
        x: u16,
        y: u16,
        cell: &Cell,
        fg: &mut Color,
        bg: &mut Color,
        modifier: &mut Modifier,
        last_pos: &mut Option<Position>,
    ) -> io::Result<()> {
        if !matches!(*last_pos, Some(p) if x == p.x.saturating_add(1) && y == p.y) {
            self.queue_cmd(MoveTo(x, y))?;
        }

        if cell.modifier != *modifier {
            self.queue_modifier_diff(*modifier, cell.modifier)?;
            *modifier = cell.modifier;
        }
        if cell.fg != *fg || cell.bg != *bg {
            self.queue_cmd(SetColors(CrosstermColors::new(
                color_to_crossterm(cell.fg),
                color_to_crossterm(cell.bg),
            )))?;
            *fg = cell.fg;
            *bg = cell.bg;
        }

        let sym = cell.symbol();
        self.queue_cmd(Print(sym))?;

        // Only trust implicit +1 cursor advancement for single printable ASCII bytes or bare Kitty
        // U+10EEEE continuation placeholders; any other non-ASCII glyph forces MoveTo on the next cell.
        let predictable_unit_advance =
            (sym.len() == 1 && matches!(sym.as_bytes()[0], 0x20..=0x7E)) || sym == "\u{10EEEE}";
        *last_pos = if predictable_unit_advance {
            Some(Position { x, y })
        } else {
            None
        };

        Ok(())
    }
}

impl<W: Write> Write for SafeCrosstermBackend<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.writer.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

fn color_to_crossterm(color: Color) -> CrosstermColor {
    match color {
        Color::Reset => CrosstermColor::Reset,
        Color::Black => CrosstermColor::Black,
        Color::Red => CrosstermColor::DarkRed,
        Color::Green => CrosstermColor::DarkGreen,
        Color::Yellow => CrosstermColor::DarkYellow,
        Color::Blue => CrosstermColor::DarkBlue,
        Color::Magenta => CrosstermColor::DarkMagenta,
        Color::Cyan => CrosstermColor::DarkCyan,
        Color::Gray => CrosstermColor::Grey,
        Color::DarkGray => CrosstermColor::DarkGrey,
        Color::LightRed => CrosstermColor::Red,
        Color::LightGreen => CrosstermColor::Green,
        Color::LightBlue => CrosstermColor::Blue,
        Color::LightYellow => CrosstermColor::Yellow,
        Color::LightMagenta => CrosstermColor::Magenta,
        Color::LightCyan => CrosstermColor::Cyan,
        Color::White => CrosstermColor::White,
        Color::Indexed(i) => CrosstermColor::AnsiValue(i),
        Color::Rgb(r, g, b) => CrosstermColor::Rgb { r, g, b },
    }
}

impl<W: Write> Backend for SafeCrosstermBackend<W> {
    type Error = io::Error;

    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let mut fg = Color::Reset;
        let mut bg = Color::Reset;
        let mut modifier = Modifier::empty();
        let mut last_pos: Option<Position> = None;

        let mut iter = content.peekable();
        while let Some((x, y, cell)) = iter.next() {
            let sym = cell.symbol();

            // Clear trailing blank cell BEFORE printing a width-2 VS16 emoji so we neither shift
            // the line right by +1 (without MoveTo) nor overwrite half the emoji (with MoveTo).
            if sym.contains('\u{FE0F}')
                && UnicodeWidthStr::width(sym) > 1
                && let Some(&(nx, ny, next_cell)) = iter.peek()
                && ny == y
                && nx == x.saturating_add(1)
                && next_cell.symbol() == " "
            {
                let (nx, ny, next_cell) = iter.next().expect("peeked trailing cell");
                self.emit_cell(
                    nx,
                    ny,
                    next_cell,
                    &mut fg,
                    &mut bg,
                    &mut modifier,
                    &mut last_pos,
                )?;
                last_pos = None;
            }

            self.emit_cell(x, y, cell, &mut fg, &mut bg, &mut modifier, &mut last_pos)?;
        }

        self.queue_cmd(SetForegroundColor(CrosstermColor::Reset))?;
        self.queue_cmd(SetBackgroundColor(CrosstermColor::Reset))?;
        self.queue_cmd(SetAttribute(CrosstermAttribute::Reset))
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        queue!(self.writer, Hide)
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        queue!(self.writer, Show)
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        crossterm::cursor::position()
            .map(|(x, y)| Position { x, y })
            .map_err(io::Error::other)
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        let Position { x, y } = position.into();
        queue!(self.writer, MoveTo(x, y))
    }

    fn clear(&mut self) -> io::Result<()> {
        self.clear_region(ClearType::All)
    }

    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        queue!(
            self.writer,
            CrosstermClear(match clear_type {
                ClearType::All => CrosstermClearType::All,
                ClearType::AfterCursor => CrosstermClearType::FromCursorDown,
                ClearType::BeforeCursor => CrosstermClearType::FromCursorUp,
                ClearType::CurrentLine => CrosstermClearType::CurrentLine,
                ClearType::UntilNewLine => CrosstermClearType::UntilNewLine,
            })
        )
    }

    fn append_lines(&mut self, n: u16) -> io::Result<()> {
        for _ in 0..n {
            queue!(self.writer, Print("\n"))?;
        }
        self.writer.flush()
    }

    fn size(&self) -> io::Result<Size> {
        let (width, height) = terminal_size()?;
        Ok(Size { width, height })
    }

    fn window_size(&mut self) -> io::Result<WindowSize> {
        let crossterm::terminal::WindowSize {
            columns,
            rows,
            width,
            height,
        } = terminal_window_size()?;
        Ok(WindowSize {
            columns_rows: Size {
                width: columns,
                height: rows,
            },
            pixels: Size { width, height },
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

#[cfg(windows)]
struct WindowsConsoleGuard {
    orig_output_cp: Option<u32>,
    orig_stdout_mode: Option<(windows_sys::Win32::Foundation::HANDLE, u32)>,
    orig_stderr_mode: Option<(windows_sys::Win32::Foundation::HANDLE, u32)>,
}

#[cfg(windows)]
impl WindowsConsoleGuard {
    fn init() -> Self {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Console::{
            ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetConsoleOutputCP, GetStdHandle,
            STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetConsoleMode, SetConsoleOutputCP,
        };

        const CP_UTF8: u32 = 65001;

        // SAFETY: Sets console output codepage to UTF-8 so Unicode symbols render cleanly.
        let orig_output_cp = unsafe {
            let cp = GetConsoleOutputCP();
            if cp != 0 && cp != CP_UTF8 && SetConsoleOutputCP(CP_UTF8) != 0 {
                Some(cp)
            } else {
                None
            }
        };

        let enable_vt = |std_handle: u32| -> Option<(windows_sys::Win32::Foundation::HANDLE, u32)> {
            // SAFETY: `std_handle` is a standard Win32 STD_*_HANDLE constant.
            let h = unsafe { GetStdHandle(std_handle) };
            if h.is_null() || h == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut mode: u32 = 0;
            if unsafe { GetConsoleMode(h, &mut mode) } == 0 {
                return None;
            }
            if (mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING) == 0 {
                let _ = unsafe { SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) };
                Some((h, mode))
            } else {
                None
            }
        };

        Self {
            orig_output_cp,
            orig_stdout_mode: enable_vt(STD_OUTPUT_HANDLE),
            orig_stderr_mode: enable_vt(STD_ERROR_HANDLE),
        }
    }
}

#[cfg(windows)]
impl Drop for WindowsConsoleGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Console::{SetConsoleMode, SetConsoleOutputCP};
        if let Some((h, mode)) = self.orig_stdout_mode {
            unsafe {
                let _ = SetConsoleMode(h, mode);
            }
        }
        if let Some((h, mode)) = self.orig_stderr_mode {
            unsafe {
                let _ = SetConsoleMode(h, mode);
            }
        }
        if let Some(cp) = self.orig_output_cp {
            unsafe {
                let _ = SetConsoleOutputCP(cp);
            }
        }
    }
}

#[cfg(windows)]
fn ensure_windows_vt_output() {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_OUTPUT_HANDLE,
        SetConsoleMode,
    };
    unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        if !h.is_null() && h != INVALID_HANDLE_VALUE {
            let mut mode: u32 = 0;
            if GetConsoleMode(h, &mut mode) != 0 && (mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING) == 0
            {
                let _ = SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
            }
        }
    }
}

enum SignalEvent {
    Terminate(i32),
    Interrupt,
    #[cfg(unix)]
    Resize,
}

#[cfg(unix)]
struct SignalHandlers {
    sigterm: Option<tokio::signal::unix::Signal>,
    sighup: Option<tokio::signal::unix::Signal>,
    sigint: Option<tokio::signal::unix::Signal>,
    sigwinch: Option<tokio::signal::unix::Signal>,
}

#[cfg(unix)]
impl SignalHandlers {
    fn register() -> Self {
        use tokio::signal::unix::{SignalKind, signal};
        Self {
            sigterm: signal(SignalKind::terminate()).ok(),
            sighup: signal(SignalKind::hangup()).ok(),
            sigint: signal(SignalKind::interrupt()).ok(),
            sigwinch: signal(SignalKind::window_change()).ok(),
        }
    }

    async fn wait_terminate(&mut self) -> i32 {
        tokio::select! {
            _ = async {
                match self.sigterm.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => 143,
            _ = async {
                match self.sighup.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => 129,
        }
    }

    async fn next_event(&mut self) -> SignalEvent {
        tokio::select! {
            _ = async {
                match self.sigwinch.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => SignalEvent::Resize,
            _ = async {
                match self.sigterm.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => SignalEvent::Terminate(143),
            _ = async {
                match self.sighup.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => SignalEvent::Terminate(129),
            _ = async {
                match self.sigint.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => SignalEvent::Interrupt,
        }
    }

    fn drain_pending_interrupts(&mut self) {
        if let Some(ref mut si) = self.sigint {
            while si.recv().now_or_never_noop() {}
        }
    }
}

#[cfg(windows)]
struct SignalHandlers {
    ctrl_c: Option<tokio::signal::windows::CtrlC>,
    ctrl_break: Option<tokio::signal::windows::CtrlBreak>,
    ctrl_close: Option<tokio::signal::windows::CtrlClose>,
    ctrl_shutdown: Option<tokio::signal::windows::CtrlShutdown>,
    ctrl_logoff: Option<tokio::signal::windows::CtrlLogoff>,
}

#[cfg(windows)]
impl SignalHandlers {
    fn register() -> Self {
        use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close, ctrl_logoff, ctrl_shutdown};
        Self {
            ctrl_c: ctrl_c().ok(),
            ctrl_break: ctrl_break().ok(),
            ctrl_close: ctrl_close().ok(),
            ctrl_shutdown: ctrl_shutdown().ok(),
            ctrl_logoff: ctrl_logoff().ok(),
        }
    }

    async fn wait_terminate(&mut self) -> i32 {
        tokio::select! {
            _ = async {
                match self.ctrl_close.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => 143,
            _ = async {
                match self.ctrl_shutdown.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => 143,
            _ = async {
                match self.ctrl_logoff.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => 129,
            _ = async {
                match self.ctrl_break.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => 130,
        }
    }

    async fn next_event(&mut self) -> SignalEvent {
        tokio::select! {
            _ = async {
                match self.ctrl_close.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => SignalEvent::Terminate(143),
            _ = async {
                match self.ctrl_shutdown.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => SignalEvent::Terminate(143),
            _ = async {
                match self.ctrl_logoff.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => SignalEvent::Terminate(129),
            _ = async {
                match self.ctrl_break.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => SignalEvent::Terminate(130),
            _ = async {
                match self.ctrl_c.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => SignalEvent::Interrupt,
        }
    }

    fn drain_pending_interrupts(&mut self) {
        if let Some(ref mut si) = self.ctrl_c {
            while si.recv().now_or_never_noop() {}
        }
    }
}

fn flush_stdin() {
    #[cfg(unix)]
    // SAFETY: `tcflush` on STDIN_FILENO with TCIFLUSH discards unread terminal input bytes
    // (e.g., stray keys pressed while `mpv` exited or trailing terminal capability replies).
    unsafe {
        let _ = libc::tcflush(libc::STDIN_FILENO, libc::TCIFLUSH);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Console::{
            FlushConsoleInputBuffer, GetStdHandle, STD_INPUT_HANDLE,
        };
        // SAFETY: Discards unread console input records after capability probing or `mpv` exit.
        unsafe {
            let h = GetStdHandle(STD_INPUT_HANDLE);
            if !h.is_null() && h != INVALID_HANDLE_VALUE {
                let _ = FlushConsoleInputBuffer(h);
            }
        }
        while event::poll(Duration::ZERO).unwrap_or(false) {
            if event::read().is_err() {
                break;
            }
        }
    }
}

fn clear_kitty_graphics() {
    if !KITTY_PROTOCOL_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let mut stdout = io::stdout();
    let _ = write!(stdout, "\x1b_Ga=d,d=A\x1b\\");
    let _ = stdout.flush();
}

fn restore_terminal() {
    clear_kitty_graphics();
    let _ = disable_raw_mode();
    #[cfg(windows)]
    ensure_windows_vt_output();
    let mut stdout = io::stdout();
    let _ = execute!(
        stdout,
        EndSynchronizedUpdate,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen,
        Show
    );
    let _ = stdout.flush();
}

fn enter_tui() -> io::Result<Terminal<SafeCrosstermBackend<BufWriter<io::Stdout>>>> {
    enable_raw_mode()?;
    let init = (|| -> io::Result<Terminal<SafeCrosstermBackend<BufWriter<io::Stdout>>>> {
        let mut stdout = io::stdout();
        execute!(
            stdout,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste
        )?;
        // Coalesce an entire frame's cell & synchronized-update escape sequences into a single
        // lock-free 64 KiB userspace buffer flushed once per frame.
        let backend = SafeCrosstermBackend::new(BufWriter::with_capacity(64 * 1024, stdout));
        let mut terminal = Terminal::new(backend)?;
        terminal.clear()?;
        Ok(terminal)
    })();
    if init.is_err() {
        restore_terminal();
    }
    init
}

fn spawn_mpv_playback(
    req: &PlaybackRequest,
    config: &AppConfig,
) -> (Option<TokioChild>, Option<MpvTrackerGuard>) {
    let url = &req.video.url;
    let safe_url = sanitize_text(url);
    let sep = "─".repeat((safe_url.chars().count() + 3).min(76));
    println!();
    println!("  \x1b[90m{sep}\x1b[0m");
    println!("  \x1b[90m›\x1b[0m  \x1b[2;37m{safe_url}\x1b[0m");
    println!("  \x1b[90m{sep}\x1b[0m");
    println!();

    let cookie_args = req
        .cookie_source
        .as_ref()
        .map(cookies::CookieSource::mpv_args)
        .unwrap_or_default();
    let cookie_suffix = req
        .cookie_source
        .as_ref()
        .map(|s| format!("  \x1b[90m·  {} cookies\x1b[0m", s.display_label()))
        .unwrap_or_default();

    let start_secs = req
        .start_secs
        .filter(|s| s.is_finite() && *s >= 1.0 && !req.video.is_live);
    let resume_suffix = start_secs
        .map(|s| {
            let verb = if req.from_url_timestamp {
                "Starting at"
            } else {
                "Resuming at"
            };
            format!("  \x1b[90m·  {verb} {}\x1b[0m", format_duration_secs(s))
        })
        .unwrap_or_default();

    let tracker = prepare_mpv_tracker();

    let mut cmd = TokioCommand::new("mpv");
    cmd.arg("--no-resume-playback");
    if let Some(secs) = start_secs {
        cmd.arg(format!("--start={:.0}", secs.floor()));
    }
    if let Some(ref guard) = tracker {
        cmd.arg(format!("--script={}", guard.script_path.display()))
            .env("YFYT_MPV_POS_FILE", &guard.pos_path);
    }

    if req.audio_only {
        println!(
            "  \x1b[1;97m♪\x1b[0m  \x1b[90mPlaying audio...\x1b[0m{resume_suffix}{cookie_suffix}"
        );
        println!();
        cmd.args(["--no-video", "--ytdl-format=bestaudio"])
            .args(&config.mpv_js_args)
            .args(&cookie_args)
            .args(&config.mpv_extra_args)
            .arg("--")
            .arg(url);
    } else {
        let label = sanitize_text(req.format_label.as_deref().unwrap_or("Best (auto)"));
        let fmt = req
            .format
            .as_deref()
            .unwrap_or(crate::models::BEST_AUTO_FORMAT);
        println!(
            "  \x1b[1;97m▶\x1b[0m  Playing  \x1b[90m·\x1b[0m  \x1b[97m{label}\x1b[0m{resume_suffix}{cookie_suffix}"
        );
        println!();
        cmd.arg("--hwdec=auto-safe")
            .arg(format!("--ytdl-format={fmt}"))
            .args(&config.mpv_js_args)
            .args(&cookie_args)
            .args(&config.mpv_extra_args)
            .arg("--")
            .arg(url);
    }

    let child = cmd
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .ok();

    (child, tracker)
}

async fn stop_mpv_gracefully(child: &mut TokioChild) {
    #[cfg(unix)]
    {
        if let Some(pid) = child.id()
            && let Ok(raw_pid) = libc::pid_t::try_from(pid)
            && raw_pid > 0
        {
            // SAFETY: `child` has not been reaped (`id()` returned `Some`), so `raw_pid` is still
            // our direct `mpv` child; `SIGTERM` lets mpv's Lua `shutdown` hook flush resume position.
            unsafe {
                libc::kill(raw_pid, libc::SIGTERM);
            }
        }
        if tokio::time::timeout(Duration::from_millis(500), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(300), child.wait()).await;
        }
    }
    #[cfg(not(unix))]
    {
        // Give `mpv` a brief window to react to console close and flush its Lua `shutdown` hook
        // before forcibly terminating it.
        if tokio::time::timeout(Duration::from_millis(350), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(300), child.wait()).await;
        }
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    #[cfg(windows)]
    let console_guard = WindowsConsoleGuard::init();

    let exit_code = run().await;

    #[cfg(windows)]
    drop(console_guard);

    if exit_code != 0 {
        std::process::exit(exit_code);
    }
}

async fn run() -> i32 {
    let raw_args: Vec<String> = std::env::args().collect();
    let bin_name = raw_args
        .first()
        .and_then(|s| Path::new(s).file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("yfyt")
        .to_string();

    let mut config = match AppConfig::from_args(raw_args) {
        Ok(CliOutcome::Help) => {
            print_help(&bin_name);
            return 0;
        }
        Ok(CliOutcome::Version) => {
            println!("yfyt {}", env!("CARGO_PKG_VERSION"));
            return 0;
        }
        Ok(CliOutcome::InitConfig(path)) => match write_default_config(&path) {
            Ok(true) => {
                println!(
                    "  \x1b[1;32m✓\x1b[0m  Created config file: {}",
                    path.display()
                );
                return 0;
            }
            Ok(false) => {
                println!(
                    "  \x1b[90m›\x1b[0m  Config file already exists: {}",
                    path.display()
                );
                return 0;
            }
            Err(err) => {
                eprintln!(
                    "  \x1b[1;31m✗\x1b[0m  Failed to create config file ({}): {err}",
                    path.display()
                );
                return 1;
            }
        },
        Ok(CliOutcome::Run(cfg)) => *cfg,
        Err(err) => {
            eprintln!("  \x1b[1;31m✗\x1b[0m  {err}");
            return 1;
        }
    };

    if let Err(err) = config.check_deps() {
        eprintln!("  \x1b[1;31m✗\x1b[0m  {err}");
        return 1;
    }

    if let Err(err) = config.ensure_dirs() {
        eprintln!("  \x1b[1;31m✗\x1b[0m  Failed to create cache/download directories: {err}");
        return 1;
    }

    // Background cache & orphaned download staging maintenance (never blocks startup)
    let cache_dir_bg = config.cache_dir.clone();
    let download_dir_bg = config.download_dir.clone();
    tokio::task::spawn_blocking(move || {
        cache::cleanup_cache(&cache_dir_bg);
        youtube::cleanup_stale_download_staging(&download_dir_bg);
    });

    // Query Kitty / Sixel / iTerm2 graphics capabilities BEFORE entering raw mode or spawning input thread
    let picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
    KITTY_PROTOCOL_ACTIVE.store(
        picker.protocol_type() == ProtocolType::Kitty,
        Ordering::Relaxed,
    );
    // Discard any late/unread terminal capability response bytes before InputReader starts
    flush_stdin();

    // Ensure panics always restore the user's terminal cleanly
    let orig_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        orig_hook(info);
    }));

    // Register OS termination, interrupt, and resize signal handlers (so closing the terminal
    // window still cancels downloads & removes staging directories cleanly).
    let mut signals = SignalHandlers::register();

    let mut terminal = match enter_tui() {
        Ok(t) => Some(t),
        Err(err) => {
            eprintln!("  \x1b[1;31m✗\x1b[0m  Failed to initialize terminal: {err}");
            return 1;
        }
    };

    let http_client = build_http_client();
    let (app_tx, mut app_rx) = mpsc::unbounded_channel::<AppMessage>();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<Event>();
    let mut input_reader = InputReader::start(ev_tx.clone());

    let mut app = App::new(config, http_client, picker, app_tx);
    if let Some(term) = terminal.as_ref()
        && let Ok(sz) = term.size()
    {
        let right_pct: u32 = if sz.width >= 100 { 40 } else { 42 };
        let est_w = ((u32::from(sz.width) * right_pct) / 100).saturating_sub(6) as u16;
        let est_h = sz.height.saturating_sub(14);
        if est_w >= 4 && est_h >= 2 {
            app.preview_thumb_size = ratatui::layout::Size::new(est_w, est_h);
        }
    }
    let mut last_areas = RenderAreas::default();
    let mut last_screen = app.screen;
    // 33ms (~30 FPS) smooth animation clock; gated by `has_visible_spinner()` so idle CPU stays 0%.
    let mut tick_interval = tokio::time::interval(Duration::from_millis(33));
    tick_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut was_animating = false;

    let mut needs_redraw = true;
    let mut terminated_exit_code: Option<i32> = None;

    loop {
        // Sync animation phase before drawing so newly started loading states always begin cleanly
        // at frame 0 without first-frame timer stutter.
        let animating_now = app.has_visible_spinner();
        if animating_now && !was_animating {
            app.reset_animation_phase();
            tick_interval.reset();
        }
        was_animating = animating_now;

        if needs_redraw && let Some(term) = terminal.as_mut() {
            let screen_changed = app.screen != last_screen;
            let _ = queue!(term.backend_mut(), BeginSynchronizedUpdate);
            if screen_changed {
                let _ = term.clear();
                last_screen = app.screen;
            }
            if term
                .draw(|f| {
                    last_areas = ui::render(f, &mut app);
                })
                .is_ok()
            {
                needs_redraw = false;
            }
            let _ = execute!(term.backend_mut(), EndSynchronizedUpdate);
        }

        // Emit any pending OSC 52 clipboard escape strictly between frames on the main thread
        if let Some(seq) = app.pending_osc52.take()
            && let Some(term) = terminal.as_mut()
        {
            let backend = term.backend_mut();
            let _ = Write::write_all(backend, seq.as_bytes());
            let _ = Write::flush(backend);
        }

        // Prefetch after layout/draw so `preview_thumb_size` reflects exact rendered cells
        app.flush_thumbnail_prefetch();
        app.sync_format_prewarm_schedule();

        if app.should_quit {
            break;
        }

        // Handle mpv playback handoff cleanly outside alternate screen while continuing to drain
        // background download events (`app_rx`) and handling `SIGTERM`/`SIGHUP` immediately.
        if let Some(req) = app.pending_playback.take() {
            app.abort_format_prewarm();
            if let Some(h) = app.probe_task.take() {
                h.abort();
            }
            input_reader.stop();
            drop(terminal.take());
            restore_terminal();

            let (mut mpv_child, tracker) = spawn_mpv_playback(&req, &app.config);
            let mut terminated_during_mpv = false;
            let (exit_code, spawn_failed) = match mpv_child.as_mut() {
                Some(child) => loop {
                    tokio::select! {
                        status_res = child.wait() => {
                            let code = status_res.ok().and_then(|s| s.code());
                            break (code, false);
                        }
                        Some(msg) = app_rx.recv() => {
                            app.handle_message(msg);
                            while let Ok(more) = app_rx.try_recv() {
                                app.handle_message(more);
                            }
                        }
                        code = signals.wait_terminate() => {
                            terminated_exit_code = Some(code);
                            terminated_during_mpv = true;
                            stop_mpv_gracefully(child).await;
                            break (None, false);
                        }
                    }
                },
                None => (None, true),
            };

            let outcome = match tracker {
                Some(guard) => parse_mpv_tracker_output(&guard.pos_path, exit_code, spawn_failed),
                None => PlaybackOutcome {
                    exit_code,
                    spawn_failed,
                    ..PlaybackOutcome::default()
                },
            };

            if terminated_during_mpv {
                if outcome.played || outcome.eof {
                    app.watch_history.record_playback(
                        &req.video,
                        outcome.position_secs,
                        outcome.duration_secs,
                        outcome.eof,
                    );
                }
                app.should_quit = true;
                break;
            }

            signals.drain_pending_interrupts();

            while ev_rx.try_recv().is_ok() {}
            flush_stdin();

            match enter_tui() {
                Ok(t) => terminal = Some(t),
                Err(_) => break,
            }
            input_reader = InputReader::start(ev_tx.clone());
            app.reset_protocols_after_mpv();
            app.on_mpv_exit(req, outcome);
            last_screen = app.screen;
            was_animating = false;
            needs_redraw = true;
            continue;
        }

        let is_animating = app.has_visible_spinner();
        if is_animating && !was_animating {
            app.reset_animation_phase();
            tick_interval.reset();
        }
        was_animating = is_animating;

        tokio::select! {
            Some(ev) = ev_rx.recv() => {
                match ev {
                    Event::Key(key) if key.kind != KeyEventKind::Release => {
                        app.handle_key(key);
                        needs_redraw = true;
                    }
                    Event::Paste(text) => {
                        if app.handle_paste(&text) {
                            needs_redraw = true;
                        }
                    }
                    Event::Mouse(mouse) => {
                        if app.handle_mouse(mouse, &last_areas) {
                            needs_redraw = true;
                        }
                    }
                    Event::Resize(_, _) => {
                        needs_redraw = true;
                    }
                    _ => {}
                }
                // Coalesce bursts of queued input events before prefetching & redrawing
                while let Ok(ev) = ev_rx.try_recv() {
                    match ev {
                        Event::Key(key) if key.kind != KeyEventKind::Release => {
                            app.handle_key(key);
                            needs_redraw = true;
                        }
                        Event::Paste(text) => {
                            if app.handle_paste(&text) {
                                needs_redraw = true;
                            }
                        }
                        Event::Mouse(mouse) => {
                            if app.handle_mouse(mouse, &last_areas) {
                                needs_redraw = true;
                            }
                        }
                        Event::Resize(_, _) => {
                            needs_redraw = true;
                        }
                        _ => {}
                    }
                    if app.should_quit || app.pending_playback.is_some() {
                        break;
                    }
                }
            }
            Some(msg) = app_rx.recv() => {
                let mut changed = app.handle_message(msg);
                while let Ok(more) = app_rx.try_recv() {
                    if app.handle_message(more) {
                        changed = true;
                    }
                }
                if changed {
                    needs_redraw = true;
                }
            }
            _ = tick_interval.tick(), if is_animating => {
                if app.on_tick() {
                    needs_redraw = true;
                }
            }
            _ = async {
                match app.next_prewarm_deadline() {
                    Some(deadline) => {
                        tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                    }
                    None => std::future::pending::<()>().await,
                }
            } => {
                app.trigger_format_prewarm_if_due();
            }
            _ = async {
                match app.next_toast_expiry() {
                    Some(deadline) => {
                        tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                    }
                    None => std::future::pending::<()>().await,
                }
            } => {
                if app.expire_toast_if_due() {
                    needs_redraw = true;
                }
            }
            sig = signals.next_event() => match sig {
                #[cfg(unix)]
                SignalEvent::Resize => {
                    needs_redraw = true;
                }
                SignalEvent::Terminate(code) => {
                    terminated_exit_code = Some(code);
                    app.should_quit = true;
                }
                SignalEvent::Interrupt => {
                    app.should_quit = true;
                }
            }
        }
    }

    app.cancel_active_tasks().await;
    input_reader.stop();
    drop(terminal);
    restore_terminal();

    if let Some(code) = terminated_exit_code {
        return code;
    }

    println!("  \x1b[90mExiting.\x1b[0m\n");
    0
}

trait NowOrNeverExt {
    fn now_or_never_noop(self) -> bool;
}

impl<F: std::future::Future> NowOrNeverExt for F {
    fn now_or_never_noop(self) -> bool {
        use std::task::{Context, Poll, Waker};
        let mut cx = Context::from_waker(Waker::noop());
        let mut pinned = std::pin::pin!(self);
        matches!(pinned.as_mut().poll(&mut cx), Poll::Ready(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mpv_tracker_prepare_parse_and_cleanup() {
        let guard = prepare_mpv_tracker().expect("tracker directory and files created");
        let tracker_dir = guard.dir.clone();
        let script_path = guard.script_path.clone();
        let pos_path = guard.pos_path.clone();
        let tmp_path = pos_path.with_extension("txt.tmp");
        assert!(tracker_dir.is_dir());
        assert!(script_path.is_file());
        assert!(pos_path.is_file());
        let lua = fs::read_to_string(&script_path).unwrap();
        assert!(lua.contains("os.rename(tmp_path, out_path)"));
        assert!(lua.contains("if is_windows then"));
        assert!(lua.contains("os.remove(out_path)"));

        fs::write(&pos_path, "pos=123.450\ndur=600.000\neof=0\nplayed=1\n").unwrap();
        fs::write(&tmp_path, "partial-temp-file").unwrap();
        let out = parse_mpv_tracker_output(&pos_path, Some(0), false);
        assert_eq!(out.exit_code, Some(0));
        assert!((out.position_secs.unwrap() - 123.45).abs() < 1e-3);
        assert!((out.duration_secs.unwrap() - 600.0).abs() < 1e-3);
        assert!(!out.eof);
        assert!(out.played);

        drop(guard);
        assert!(!tracker_dir.exists());
        assert!(!script_path.exists());
        assert!(!pos_path.exists());
        assert!(!tmp_path.exists());
    }

    #[test]
    fn test_safe_backend_prevents_vs16_and_non_ascii_cursor_desync() {
        use ratatui::buffer::Buffer;
        use ratatui::layout::Rect;
        use ratatui::style::Style;

        // Simulate prev="ABCD" replaced by next="❤️XY" (the exact ratatui-core 0.1.2 VS16 case)
        let rect = Rect::new(0, 0, 4, 1);
        let mut prev = Buffer::empty(rect);
        prev.set_string(0, 0, "ABCD", Style::default());

        let mut next = Buffer::empty(rect);
        next.set_string(0, 0, "❤️XY", Style::default());

        let mut backend = SafeCrosstermBackend::new_ansi(Vec::<u8>::new());
        backend.draw(prev.diff(&next).into_iter()).unwrap();
        let out = String::from_utf8(backend.writer).unwrap();

        // Trailing blank at col 1 (ANSI 1-based col 2) MUST be cleared BEFORE printing "❤️" at col 0 (ANSI col 1)
        let clear_col1 = out
            .find("\x1b[1;2H ")
            .expect("trailing col 1 cleared first");
        let draw_heart = out.find("\x1b[1;1H❤️").expect("VS16 heart drawn at col 0");
        let draw_x = out
            .find("\x1b[1;3HX")
            .expect("explicit MoveTo(2,0) emitted for 'X' after non-ASCII heart");
        assert!(clear_col1 < draw_heart);
        assert!(draw_heart < draw_x);
        // Consecutive ASCII 'Y' streams right after 'X' without redundant MoveTo
        assert!(out.contains("\x1b[1;3HXY"));

        // Non-ASCII single-width icon (e.g. Nerd Font / arrow) also forces explicit MoveTo for next cell
        let mut prev2 = Buffer::empty(Rect::new(0, 0, 5, 1));
        prev2.set_string(0, 0, "12345", Style::default());
        let mut next2 = Buffer::empty(Rect::new(0, 0, 5, 1));
        next2.set_string(0, 0, "▶abc", Style::default());
        let mut backend2 = SafeCrosstermBackend::new_ansi(Vec::<u8>::new());
        backend2.draw(prev2.diff(&next2).into_iter()).unwrap();
        let out2 = String::from_utf8(backend2.writer).unwrap();
        assert!(out2.contains("\x1b[1;1H▶"));
        assert!(
            out2.contains("\x1b[1;2Habc"),
            "must re-sync cursor after non-ASCII glyph: {out2:?}"
        );
    }
}
