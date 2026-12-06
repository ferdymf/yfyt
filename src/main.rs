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
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle as ThreadJoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crossterm::cursor::Show;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui_image::picker::{Picker, ProtocolType};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;

use crate::app::{App, AppMessage, Modal, PlaybackOutcome, PlaybackRequest};
use crate::config::{AppConfig, CliOutcome, print_help, write_default_config};
use crate::models::format_duration_secs;
use crate::ui::RenderAreas;
use crate::youtube::build_http_client;

static KITTY_PROTOCOL_ACTIVE: AtomicBool = AtomicBool::new(false);
static MPV_TRACK_SEQ: AtomicU64 = AtomicU64::new(0);

const MPV_POSITION_TRACKER_LUA: &str = r#"
local out_path = os.getenv("YFYT_MPV_POS_FILE")
if not out_path or out_path == "" then
    return
end

local last_pos = 0
local last_dur = 0
local played = false
local finished_eof = false
local last_flush = 0

local function flush()
    local f = io.open(out_path, "w")
    if not f then
        return
    end
    f:write(string.format(
        "pos=%.3f\ndur=%.3f\neof=%d\nplayed=%d\n",
        last_pos,
        last_dur,
        finished_eof and 1 or 0,
        played and 1 or 0
    ))
    f:close()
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

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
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

fn prepare_mpv_tracker() -> Option<(TempFileGuard, TempFileGuard)> {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let seq = MPV_TRACK_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());

    let script_path = dir.join(format!("yfyt_mpv_track_{pid}_{seq}_{nanos}.lua"));
    let pos_path = dir.join(format!("yfyt_mpv_pos_{pid}_{seq}_{nanos}.txt"));

    let mut script_file = create_private_temp_file(&script_path).ok()?;
    if script_file
        .write_all(MPV_POSITION_TRACKER_LUA.as_bytes())
        .is_err()
    {
        let _ = fs::remove_file(&script_path);
        return None;
    }
    drop(script_file);

    if create_private_temp_file(&pos_path).is_err() {
        let _ = fs::remove_file(&script_path);
        return None;
    }

    Some((TempFileGuard(script_path), TempFileGuard(pos_path)))
}

fn parse_mpv_tracker_output(path: &Path, exit_code: Option<i32>) -> PlaybackOutcome {
    let mut outcome = PlaybackOutcome {
        exit_code,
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
    handle: Option<ThreadJoinHandle<()>>,
}

impl InputReader {
    fn start(tx: mpsc::UnboundedSender<Event>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let handle = thread::spawn(move || {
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
            handle: Some(handle),
        }
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for InputReader {
    fn drop(&mut self) {
        self.stop();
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
    let mut stdout = io::stdout();
    let _ = execute!(
        stdout,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen,
        Show
    );
    let _ = stdout.flush();
}

fn enter_tui() -> io::Result<Terminal<CrosstermBackend<io::Stdout>>> {
    enable_raw_mode()?;
    let init = (|| -> io::Result<Terminal<CrosstermBackend<io::Stdout>>> {
        let mut stdout = io::stdout();
        execute!(
            stdout,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste
        )?;
        let backend = CrosstermBackend::new(stdout);
        let mut terminal = Terminal::new(backend)?;
        terminal.clear()?;
        Ok(terminal)
    })();
    if init.is_err() {
        restore_terminal();
    }
    init
}

fn run_mpv_playback(req: &PlaybackRequest, config: &AppConfig) -> PlaybackOutcome {
    let url = &req.video.url;
    let sep = "─".repeat((url.len() + 3).min(76));
    println!();
    println!("  \x1b[90m{sep}\x1b[0m");
    println!("  \x1b[90m›\x1b[0m  \x1b[2;37m{url}\x1b[0m");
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

    let mut cmd = StdCommand::new("mpv");
    cmd.arg("--no-resume-playback");
    if let Some(secs) = start_secs {
        cmd.arg(format!("--start={:.0}", secs.floor()));
    }
    if let Some((ref script_guard, ref pos_guard)) = tracker {
        cmd.arg(format!("--script={}", script_guard.0.display()))
            .env("YFYT_MPV_POS_FILE", &pos_guard.0);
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
            .arg(url);
    } else {
        let label = req.format_label.as_deref().unwrap_or("Best (auto)");
        let fmt = req
            .format
            .as_deref()
            .unwrap_or("bestvideo[vcodec!*=av01]+bestaudio/best");
        println!(
            "  \x1b[1;97m▶\x1b[0m  Playing  \x1b[90m·\x1b[0m  \x1b[97m{label}\x1b[0m{resume_suffix}{cookie_suffix}"
        );
        println!();
        cmd.arg("--hwdec=auto-safe")
            .arg(format!("--ytdl-format={fmt}"))
            .args(&config.mpv_js_args)
            .args(&cookie_args)
            .args(&config.mpv_extra_args)
            .arg(url);
    }

    let exit_code = cmd
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .ok()
        .and_then(|s| s.code());

    match tracker {
        Some((_, pos_guard)) => parse_mpv_tracker_output(&pos_guard.0, exit_code),
        None => PlaybackOutcome {
            exit_code,
            ..PlaybackOutcome::default()
        },
    }
}

#[tokio::main]
async fn main() {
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
            return;
        }
        Ok(CliOutcome::Version) => {
            println!("yfyt {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        Ok(CliOutcome::InitConfig(path)) => match write_default_config(&path) {
            Ok(true) => {
                println!(
                    "  \x1b[1;32m✓\x1b[0m  Created config file: {}",
                    path.display()
                );
                return;
            }
            Ok(false) => {
                println!(
                    "  \x1b[90m›\x1b[0m  Config file already exists: {}",
                    path.display()
                );
                return;
            }
            Err(err) => {
                eprintln!(
                    "  \x1b[1;31m✗\x1b[0m  Failed to create config file ({}): {err}",
                    path.display()
                );
                std::process::exit(1);
            }
        },
        Ok(CliOutcome::Run(cfg)) => *cfg,
        Err(err) => {
            eprintln!("  \x1b[1;31m✗\x1b[0m  {err}");
            std::process::exit(1);
        }
    };

    if let Err(err) = config.check_deps() {
        eprintln!("  \x1b[1;31m✗\x1b[0m  {err}");
        std::process::exit(1);
    }

    if let Err(err) = config.ensure_dirs() {
        eprintln!("  \x1b[1;31m✗\x1b[0m  Failed to create cache/download directories: {err}");
        std::process::exit(1);
    }

    // Background cache maintenance (never blocks startup)
    let cache_dir_bg = config.cache_dir.clone();
    tokio::task::spawn_blocking(move || cache::cleanup_cache(&cache_dir_bg));

    // Query Kitty / Sixel / iTerm2 graphics capabilities BEFORE entering raw mode or spawning input thread
    let picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
    KITTY_PROTOCOL_ACTIVE.store(
        picker.protocol_type() == ProtocolType::Kitty,
        Ordering::Relaxed,
    );

    // Ensure panics always restore the user's terminal cleanly
    let orig_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        orig_hook(info);
    }));

    // Register SIGINT & SIGTERM handlers (so child `mpv` gets SIG_DFL and Ctrl+C stops mpv, not us!)
    let mut sigterm = signal(SignalKind::terminate()).ok();
    let mut sigint = signal(SignalKind::interrupt()).ok();

    let mut terminal = match enter_tui() {
        Ok(t) => Some(t),
        Err(err) => {
            eprintln!("  \x1b[1;31m✗\x1b[0m  Failed to initialize terminal: {err}");
            std::process::exit(1);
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
    let mut tick_interval = tokio::time::interval(Duration::from_millis(80));
    tick_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut needs_redraw = true;
    let mut terminated_by_signal = false;

    loop {
        if needs_redraw
            && let Some(term) = terminal.as_mut()
            && term
                .draw(|f| {
                    last_areas = ui::render(f, &mut app);
                })
                .is_ok()
        {
            needs_redraw = false;
        }

        // Prefetch after layout/draw so `preview_thumb_size` reflects exact rendered cells
        app.flush_thumbnail_prefetch();

        if app.should_quit {
            break;
        }

        // Handle mpv playback handoff cleanly outside alternate screen
        if let Some(req) = app.pending_playback.take() {
            input_reader.stop();
            drop(terminal.take());
            restore_terminal();

            let cfg_clone = app.config.clone();
            let req_for_mpv = req.clone();
            let mpv_task =
                tokio::task::spawn_blocking(move || run_mpv_playback(&req_for_mpv, &cfg_clone));
            let outcome = mpv_task.await.unwrap_or_default();

            if let Some(ref mut si) = sigint {
                while si.recv().now_or_never_noop() {}
            }

            while ev_rx.try_recv().is_ok() {}

            match enter_tui() {
                Ok(t) => terminal = Some(t),
                Err(_) => break,
            }
            input_reader = InputReader::start(ev_tx.clone());
            app.reset_protocols_after_mpv();
            app.on_mpv_exit(req, outcome);
            needs_redraw = true;
            continue;
        }

        let is_animating = app.is_searching
            || app.is_loading_more
            || app.probe_task.is_some()
            || app.toast.is_some()
            || !app.thumbs_in_flight.is_empty()
            || app.has_active_downloads()
            || matches!(app.modal, Some(Modal::Resolution { loading: true, .. }));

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
                app.handle_message(msg);
                while let Ok(more) = app_rx.try_recv() {
                    app.handle_message(more);
                }
                needs_redraw = true;
            }
            _ = tick_interval.tick(), if is_animating => {
                if app.on_tick() {
                    needs_redraw = true;
                }
            }
            _ = async {
                match sigterm.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => {
                terminated_by_signal = true;
                app.should_quit = true;
            }
            _ = async {
                match sigint.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => {
                app.should_quit = true;
            }
        }
    }

    app.cancel_active_tasks().await;
    input_reader.stop();
    drop(terminal);
    restore_terminal();

    if terminated_by_signal {
        std::process::exit(143);
    }

    println!("  \x1b[90mExiting.\x1b[0m\n");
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
        let (script_guard, pos_guard) = prepare_mpv_tracker().expect("tracker files created");
        let script_path = script_guard.0.clone();
        let pos_path = pos_guard.0.clone();
        assert!(script_path.is_file());
        assert!(pos_path.is_file());

        fs::write(&pos_path, "pos=123.450\ndur=600.000\neof=0\nplayed=1\n").unwrap();
        let out = parse_mpv_tracker_output(&pos_path, Some(0));
        assert_eq!(out.exit_code, Some(0));
        assert!((out.position_secs.unwrap() - 123.45).abs() < 1e-3);
        assert!((out.duration_secs.unwrap() - 600.0).abs() < 1e-3);
        assert!(!out.eof);
        assert!(out.played);

        drop(script_guard);
        drop(pos_guard);
        assert!(!script_path.exists());
        assert!(!pos_path.exists());
    }
}
