use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::{Semaphore, oneshot};

use crate::config::{AudioDownloadFormat, VideoDownloadFormat};
use crate::cookies::{CookieSource, is_cookie_read_error};
use crate::models::{DownloadStage, DownloadStreamPhase, sanitize_text};

use super::ytdlp::ProcessGroupChild;

/// Hard per-line RAM cap when draining `yt-dlp`/`ffmpeg` stdout/stderr pipes.
const MAX_DOWNLOAD_LINE_BYTES: usize = 16 * 1024;
/// Minimum interval between consecutive `Downloading` progress events per job (~10 Hz).
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone)]
pub enum DownloadKind {
    Video {
        format: String,
        label: String,
        container: VideoDownloadFormat,
    },
    Audio {
        format: AudioDownloadFormat,
    },
}

#[derive(Debug, Clone)]
pub enum DownloadEvent {
    Progress(DownloadStage),
    ErrorLine(String),
    Finished {
        exit_code: i32,
        saved_name: Option<String>,
    },
    Cancelled,
    SpawnFailed(String),
}

pub(super) static DOWNLOAD_STAGING_SEQ: AtomicU64 = AtomicU64::new(1);
const STALE_STAGING_GRACE: Duration = Duration::from_secs(5);
const STALE_STAGING_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Best-effort background cleanup of orphaned `.yfyt-dl-<pid>-<seq>` staging directories
/// left behind by previous crashes or `SIGKILL`. Never follows symlinks and never touches
/// directories belonging to the current running process.
pub fn cleanup_stale_download_staging(download_dir: &Path) {
    cleanup_stale_download_staging_inner(download_dir, STALE_STAGING_GRACE, STALE_STAGING_MAX_AGE);
}

fn parse_staging_dir_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix(".yfyt-dl-")?;
    let (pid_str, seq_str) = rest.split_once('-')?;
    if pid_str.is_empty()
        || seq_str.is_empty()
        || !pid_str.bytes().all(|b| b.is_ascii_digit())
        || !seq_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    pid_str.parse::<u32>().ok().filter(|&p| p > 0)
}

#[cfg(unix)]
fn is_pid_definitely_dead(pid: u32) -> bool {
    let Ok(raw) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if raw <= 0 {
        return false;
    }
    // SAFETY: `kill(pid, 0)` checks process existence without delivering a signal.
    let rc = unsafe { libc::kill(raw, 0) };
    if rc == 0 {
        return false;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(windows)]
fn is_pid_definitely_dead(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_INVALID_PARAMETER, FALSE, GetLastError, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // SAFETY: Query-only OpenProcess checks whether `pid` exists without modifying it.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid) };
    if handle.is_null() {
        // SAFETY: `GetLastError` reads the calling thread's error code set by `OpenProcess`.
        return unsafe { GetLastError() } == ERROR_INVALID_PARAMETER;
    }
    let mut exit_code: u32 = 0;
    // SAFETY: `handle` is valid and opened with `PROCESS_QUERY_LIMITED_INFORMATION`.
    let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
    // SAFETY: `handle` is uniquely owned here and closed once.
    unsafe {
        let _ = CloseHandle(handle);
    }
    ok != 0 && exit_code != (STILL_ACTIVE as u32)
}

#[cfg(not(any(unix, windows)))]
fn is_pid_definitely_dead(_pid: u32) -> bool {
    false
}

pub(super) fn cleanup_stale_download_staging_inner(
    download_dir: &Path,
    dead_pid_grace: Duration,
    max_age: Duration,
) {
    let Ok(entries) = fs::read_dir(download_dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    let self_pid = std::process::id();

    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Some(pid) = parse_staging_dir_pid(name_str) else {
            continue;
        };
        if pid == self_pid {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_dir() {
            continue;
        }
        let age = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .unwrap_or_default();

        let should_remove =
            (is_pid_definitely_dead(pid) && age >= dead_pid_grace) || age >= max_age;
        if should_remove {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// Owns a per-download hidden staging directory inside `download_dir` so cancellation or
/// failure removes ONLY files created by this download and can never touch unrelated user files.
pub(super) struct StagingDirGuard(pub(super) PathBuf);

impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        #[cfg(not(windows))]
        {
            let _ = fs::remove_dir_all(&self.0);
        }
        #[cfg(windows)]
        {
            for attempt in 0..4 {
                if fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() {
                    break;
                }
                if attempt < 3 {
                    std::thread::sleep(Duration::from_millis(25));
                }
            }
        }
    }
}

pub(super) fn create_staging_dir(download_dir: &Path) -> std::io::Result<StagingDirGuard> {
    fs::create_dir_all(download_dir)?;
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = DOWNLOAD_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = download_dir.join(format!(".yfyt-dl-{pid}-{seq}"));
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(StagingDirGuard(dir)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "Could not allocate unique download staging directory",
    ))
}

fn move_file_unique(src: &Path, dest_dir: &Path) -> std::io::Result<PathBuf> {
    let file_name = src
        .file_name()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "Missing filename"))?;
    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("download");
    let ext = src.extension().and_then(|e| e.to_str());

    for n in 1u32..=9999 {
        let candidate = if n == 1 {
            dest_dir.join(file_name)
        } else if let Some(ext) = ext {
            dest_dir.join(format!("{stem} ({n}).{ext}"))
        } else {
            dest_dir.join(format!("{stem} ({n})"))
        };

        // Atomic non-clobbering link + unlink on POSIX; falls back gracefully on filesystems
        // without hard-link support (e.g. FAT32/exFAT).
        match fs::hard_link(src, &candidate) {
            Ok(()) => {
                let _ = fs::remove_file(src);
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => {
                if candidate.try_exists().unwrap_or(true) {
                    continue;
                }
                fs::rename(src, &candidate)?;
                return Ok(candidate);
            }
        }
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "Too many duplicate filenames in download directory",
    ))
}

fn is_temp_partial_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name.ends_with(".part") || name.ends_with(".ytdl")
}

/// Move finished media file(s) from `staging_dir` into `download_dir` without overwriting
/// pre-existing files.
pub(super) fn finalize_staged_downloads(
    staging_dir: &Path,
    download_dir: &Path,
) -> std::io::Result<Vec<PathBuf>> {
    let mut staged_files: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(staging_dir)?.flatten() {
        let path = entry.path();
        if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file())
            && !is_temp_partial_file(&path)
        {
            staged_files.push(path);
        }
    }
    staged_files.sort();

    let mut moved = Vec::with_capacity(staged_files.len());
    for src in staged_files {
        moved.push(move_file_unique(&src, download_dir)?);
    }
    Ok(moved)
}

#[allow(clippy::too_many_arguments)]
pub async fn run_download<F>(
    url: String,
    kind: DownloadKind,
    download_dir: PathBuf,
    download_fragments: u8,
    ytdlp_js_args: Vec<String>,
    cookie_source: Option<CookieSource>,
    download_sem: Arc<Semaphore>,
    emit: F,
    mut cancel_rx: oneshot::Receiver<()>,
) where
    F: Fn(DownloadEvent),
{
    let _permit = match download_sem.clone().try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => {
            emit(DownloadEvent::Progress(DownloadStage::Queued));
            tokio::select! {
                res = download_sem.acquire_owned() => match res {
                    Ok(permit) => permit,
                    Err(_) => {
                        emit(DownloadEvent::Cancelled);
                        return;
                    }
                },
                _ = &mut cancel_rx => {
                    emit(DownloadEvent::Cancelled);
                    return;
                }
            }
        }
    };
    emit(DownloadEvent::Progress(DownloadStage::Starting));

    let dir_init = download_dir.clone();
    let prep = tokio::task::spawn_blocking(move || create_staging_dir(&dir_init)).await;

    let staging_guard = match prep {
        Ok(Ok(guard)) => guard,
        Ok(Err(e)) => {
            emit(DownloadEvent::SpawnFailed(format!(
                "Cannot create download directory: {e}"
            )));
            return;
        }
        Err(e) => {
            emit(DownloadEvent::SpawnFailed(format!(
                "Failed to prepare download directory: {e}"
            )));
            return;
        }
    };

    // Cap title bytes + `--trim-filenames` so long CJK/emoji titles never hit POSIX 255-byte
    // NAME_MAX or Windows 260-char MAX_PATH once `.fXXX.ext.part` or ` (2)` is added.
    #[cfg(windows)]
    const MAX_TITLE_BYTES: &str = "150";
    #[cfg(not(windows))]
    const MAX_TITLE_BYTES: &str = "180";

    let output_tmpl = staging_guard
        .0
        .join(format!("%(title).{MAX_TITLE_BYTES}B.%(ext)s"))
        .to_string_lossy()
        .into_owned();

    let mut cmd = Command::new("yt-dlp");
    cmd.args([
        "--no-playlist",
        "--socket-timeout",
        "20",
        "--retries",
        "5",
        "--fragment-retries",
        "5",
        "--progress",
        "--newline",
        "--trim-filenames",
        MAX_TITLE_BYTES,
        "--progress-template",
        "download:PROG:dl|%(progress._percent_str)s|%(progress._speed_str)s|%(progress._eta_str)s|%(info.vcodec)s|%(info.acodec)s|%(progress._downloaded_bytes_str)s",
        "--progress-template",
        "postprocess:PROG:post|%(progress.status)s",
    ]);
    let fragments = download_fragments.clamp(1, 16);
    if fragments > 1 {
        cmd.args(["--concurrent-fragments", &fragments.to_string()]);
    }
    if cookie_source.is_none() {
        cmd.arg("--no-warnings");
    }
    cmd.args(&ytdlp_js_args);
    if let Some(src) = &cookie_source {
        cmd.args(src.ytdlp_args());
    }

    match &kind {
        DownloadKind::Video {
            format, container, ..
        } => {
            if let Some(sort_order) = container.ytdlp_format_sort() {
                cmd.args(["-S", sort_order]);
            }
            cmd.args([
                "-f",
                format,
                "--merge-output-format",
                container.merge_output_format(),
                "--no-overwrites",
                "-o",
                &output_tmpl,
                "--",
                &url,
            ]);
        }
        DownloadKind::Audio { format } => {
            cmd.args([
                "-x",
                "--audio-format",
                format.as_ytdlp_ext(),
                "--audio-quality",
                "0",
                "--no-overwrites",
                "-o",
                &output_tmpl,
                "--",
                &url,
            ]);
        }
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);

    let mut child = match cmd.spawn() {
        Ok(c) => ProcessGroupChild::new(c),
        Err(e) => {
            let _ = tokio::task::spawn_blocking(move || drop(staging_guard)).await;
            emit(DownloadEvent::SpawnFailed(format!(
                "Failed to start yt-dlp: {e}"
            )));
            return;
        }
    };

    emit(DownloadEvent::Progress(DownloadStage::Starting));

    let stdout = child.inner_mut().stdout.take();
    let stderr = child.inner_mut().stderr.take();

    let status_res = tokio::select! {
        res = async {
            let (status_res, (), ()) = tokio::join!(
                child.inner_mut().wait(),
                read_download_lines(stdout, &emit),
                read_download_lines(stderr, &emit),
            );
            status_res
        } => Some(res),
        _ = &mut cancel_rx => None,
    };

    match status_res {
        Some(status_res) => {
            let code = status_res.ok().and_then(|s| s.code()).unwrap_or(1);
            if code == 0 {
                let dest = download_dir.clone();
                let finalized = tokio::task::spawn_blocking(move || {
                    let res = finalize_staged_downloads(&staging_guard.0, &dest);
                    drop(staging_guard);
                    res
                })
                .await;
                match finalized {
                    Ok(Ok(moved)) if !moved.is_empty() => {
                        let saved_name = moved
                            .first()
                            .and_then(|p| p.file_name())
                            .map(|n| sanitize_text(&n.to_string_lossy()))
                            .filter(|s| !s.is_empty());
                        emit(DownloadEvent::Finished {
                            exit_code: 0,
                            saved_name,
                        });
                    }
                    Ok(Ok(_)) => {
                        emit(DownloadEvent::ErrorLine(
                            "yt-dlp finished without writing an output file.".to_string(),
                        ));
                        emit(DownloadEvent::Finished {
                            exit_code: 1,
                            saved_name: None,
                        });
                    }
                    Ok(Err(e)) => {
                        emit(DownloadEvent::ErrorLine(format!(
                            "Failed to save downloaded file: {e}"
                        )));
                        emit(DownloadEvent::Finished {
                            exit_code: 1,
                            saved_name: None,
                        });
                    }
                    Err(e) => {
                        emit(DownloadEvent::ErrorLine(format!(
                            "Download finalization failed: {e}"
                        )));
                        emit(DownloadEvent::Finished {
                            exit_code: 1,
                            saved_name: None,
                        });
                    }
                }
            } else {
                let _ = tokio::task::spawn_blocking(move || drop(staging_guard)).await;
                emit(DownloadEvent::Finished {
                    exit_code: code,
                    saved_name: None,
                });
            }
        }
        None => {
            child.terminate().await;
            let _ = tokio::task::spawn_blocking(move || drop(staging_guard)).await;
            emit(DownloadEvent::Cancelled);
        }
    }
}

async fn read_download_lines<R, F>(pipe: Option<R>, emit: &F)
where
    R: AsyncRead + Unpin,
    F: Fn(DownloadEvent),
{
    read_download_lines_with_limits(pipe, emit, MAX_DOWNLOAD_LINE_BYTES, PROGRESS_EMIT_INTERVAL)
        .await;
}

/// Drain a download child's stdout/stderr pipe safely:
/// - Splits on both `\n` and `\r` (handling `ffmpeg` carriage-return progress frames)
/// - Decodes lossily as UTF-8 so non-UTF-8 bytes never close the pipe or trigger `SIGPIPE`
/// - Caps per-line memory at `max_line_bytes` while continuing to drain excess bytes
/// - Coalesces rapid `Downloading` progress lines to at most once per `progress_interval`
pub(super) async fn read_download_lines_with_limits<R, F>(
    pipe: Option<R>,
    emit: &F,
    max_line_bytes: usize,
    progress_interval: Duration,
) where
    R: AsyncRead + Unpin,
    F: Fn(DownloadEvent),
{
    let Some(mut stream) = pipe else {
        return;
    };
    let mut chunk = [0u8; 4096];
    let mut line_buf: Vec<u8> = Vec::with_capacity(256.min(max_line_bytes));
    let mut truncated = false;
    let mut last_dl_progress: Option<Instant> = None;
    let mut last_dl_phase: Option<DownloadStreamPhase> = None;
    let mut pending_dl_progress: Option<DownloadEvent> = None;

    loop {
        let read_res = if let Some(last) = last_dl_progress
            && pending_dl_progress.is_some()
        {
            let flush_at = tokio::time::Instant::from_std(last + progress_interval);
            tokio::select! {
                res = stream.read(&mut chunk) => Some(res),
                _ = tokio::time::sleep_until(flush_at) => {
                    if let Some(ev) = pending_dl_progress.take() {
                        if let DownloadEvent::Progress(DownloadStage::Downloading { phase, .. }) = &ev {
                            last_dl_phase = *phase;
                        }
                        last_dl_progress = Some(Instant::now());
                        emit(ev);
                    }
                    None
                }
            }
        } else {
            Some(stream.read(&mut chunk).await)
        };

        let Some(res) = read_res else {
            continue;
        };

        match res {
            Ok(0) => {
                if !line_buf.is_empty() {
                    let line = String::from_utf8_lossy(&line_buf);
                    dispatch_download_line(
                        &line,
                        emit,
                        &mut last_dl_progress,
                        &mut last_dl_phase,
                        &mut pending_dl_progress,
                        progress_interval,
                    );
                    line_buf.clear();
                }
                if let Some(ev) = pending_dl_progress.take() {
                    emit(ev);
                }
                break;
            }
            Ok(n) => {
                for &b in &chunk[..n] {
                    if b == b'\n' || b == b'\r' {
                        if !line_buf.is_empty() {
                            let line = String::from_utf8_lossy(&line_buf);
                            dispatch_download_line(
                                &line,
                                emit,
                                &mut last_dl_progress,
                                &mut last_dl_phase,
                                &mut pending_dl_progress,
                                progress_interval,
                            );
                            line_buf.clear();
                        }
                        truncated = false;
                    } else if !truncated {
                        if line_buf.len() < max_line_bytes {
                            line_buf.push(b);
                        } else {
                            truncated = true;
                        }
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

fn dispatch_download_line<F: Fn(DownloadEvent)>(
    line: &str,
    emit: &F,
    last_dl_progress: &mut Option<Instant>,
    last_dl_phase: &mut Option<DownloadStreamPhase>,
    pending_dl_progress: &mut Option<DownloadEvent>,
    progress_interval: Duration,
) {
    let Some(ev) = parse_download_line(line) else {
        return;
    };
    match ev {
        DownloadEvent::Progress(DownloadStage::Downloading { percent, phase, .. }) => {
            let phase_changed = phase != *last_dl_phase;
            let due = progress_interval.is_zero()
                || percent.is_some_and(|p| p >= 100.0)
                || phase_changed
                || last_dl_progress.is_none_or(|t| t.elapsed() >= progress_interval);
            if due {
                *pending_dl_progress = None;
                *last_dl_progress = Some(Instant::now());
                *last_dl_phase = phase;
                emit(ev);
            } else {
                *pending_dl_progress = Some(ev);
            }
        }
        DownloadEvent::Progress(DownloadStage::PostProcessing) => {
            *pending_dl_progress = None;
            emit(ev);
        }
        other => {
            emit(other);
        }
    }
}

#[cfg(test)]
pub(super) fn parse_progress_line(
    line: &str,
    tx: &tokio::sync::mpsc::UnboundedSender<DownloadEvent>,
) {
    if let Some(ev) = parse_download_line(line) {
        let _ = tx.send(ev);
    }
}

fn is_present_codec(raw: Option<&str>) -> Option<bool> {
    let s = raw?.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("NA") || s.eq_ignore_ascii_case("N/A") {
        return None;
    }
    Some(!s.eq_ignore_ascii_case("none"))
}

fn parse_stream_phase(vcodec: Option<&str>, acodec: Option<&str>) -> Option<DownloadStreamPhase> {
    match (is_present_codec(vcodec), is_present_codec(acodec)) {
        (Some(true), Some(false)) => Some(DownloadStreamPhase::Video),
        (Some(false), Some(true)) => Some(DownloadStreamPhase::Audio),
        _ => None,
    }
}

fn is_unknown_metric(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("na")
        || trimmed.eq_ignore_ascii_case("n/a")
        || trimmed
            .as_bytes()
            .get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"unknown"))
}

fn parse_download_line(line: &str) -> Option<DownloadEvent> {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("PROG:dl|") {
        let mut parts = rest.split('|');
        let pct_raw = parts.next().unwrap_or("");
        let speed_raw = parts.next().unwrap_or("").trim();
        let eta_raw = parts.next().unwrap_or("").trim();
        let phase = parse_stream_phase(parts.next(), parts.next());
        let downloaded_raw = parts.next().unwrap_or("").trim();

        let pct_clean = pct_raw.replace(['%', ' ', '~'], "");
        let percent = pct_clean
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 100.0));
        let dl_clean = sanitize_text(downloaded_raw);
        let downloaded = if is_unknown_metric(&dl_clean) {
            None
        } else {
            Some(dl_clean)
        };
        let speed_clean = sanitize_text(speed_raw);
        let speed = if is_unknown_metric(&speed_clean) {
            "0B/s".to_string()
        } else {
            speed_clean
        };
        let eta_clean = sanitize_text(eta_raw);
        let eta = if is_unknown_metric(&eta_clean) {
            "--:--".to_string()
        } else {
            eta_clean
        };

        Some(DownloadEvent::Progress(DownloadStage::Downloading {
            percent,
            downloaded,
            speed,
            eta,
            phase,
        }))
    } else if trimmed.starts_with("PROG:post") {
        Some(DownloadEvent::Progress(DownloadStage::PostProcessing))
    } else if trimmed.starts_with("ERROR:")
        || (trimmed.starts_with("WARNING:") && is_cookie_read_error(trimmed))
    {
        Some(DownloadEvent::ErrorLine(sanitize_text(trimmed)))
    } else {
        None
    }
}
