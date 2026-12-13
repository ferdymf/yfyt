use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use tokio::sync::{Semaphore, mpsc, oneshot};

use crate::cookies::{CookieSource, is_cookie_read_error};
use crate::models::{DownloadStage, sanitize_text};

use super::ytdlp::{ProcessGroupChild, terminate_child};

#[derive(Debug, Clone)]
pub enum DownloadKind {
    Video { format: String, label: String },
    AudioMp3,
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

#[cfg(not(unix))]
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
        let _ = fs::remove_dir_all(&self.0);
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
pub async fn run_download(
    url: String,
    kind: DownloadKind,
    download_dir: PathBuf,
    ytdlp_js_args: Vec<String>,
    cookie_source: Option<CookieSource>,
    download_sem: Arc<Semaphore>,
    tx: mpsc::UnboundedSender<DownloadEvent>,
    mut cancel_rx: oneshot::Receiver<()>,
) {
    let _permit = match download_sem.clone().try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => {
            let _ = tx.send(DownloadEvent::Progress(DownloadStage::Queued));
            tokio::select! {
                res = download_sem.acquire_owned() => match res {
                    Ok(permit) => permit,
                    Err(_) => {
                        let _ = tx.send(DownloadEvent::Cancelled);
                        return;
                    }
                },
                _ = &mut cancel_rx => {
                    let _ = tx.send(DownloadEvent::Cancelled);
                    return;
                }
            }
        }
    };
    let _ = tx.send(DownloadEvent::Progress(DownloadStage::Starting));

    let dir_init = download_dir.clone();
    let prep = tokio::task::spawn_blocking(move || create_staging_dir(&dir_init)).await;

    let staging_guard = match prep {
        Ok(Ok(guard)) => guard,
        Ok(Err(e)) => {
            let _ = tx.send(DownloadEvent::SpawnFailed(format!(
                "Cannot create download directory: {e}"
            )));
            return;
        }
        Err(e) => {
            let _ = tx.send(DownloadEvent::SpawnFailed(format!(
                "Failed to prepare download directory: {e}"
            )));
            return;
        }
    };

    let output_tmpl = staging_guard
        .0
        .join("%(title)s.%(ext)s")
        .to_string_lossy()
        .into_owned();

    let mut cmd = Command::new("yt-dlp");
    cmd.args([
        "--progress",
        "--newline",
        "--progress-template",
        "download:PROG:dl|%(progress._percent_str)s|%(progress._speed_str)s|%(progress._eta_str)s",
        "--progress-template",
        "postprocess:PROG:post|%(progress.status)s",
    ]);
    if cookie_source.is_none() {
        cmd.arg("--no-warnings");
    }
    cmd.args(&ytdlp_js_args);
    if let Some(src) = &cookie_source {
        cmd.args(src.ytdlp_args());
    }

    match &kind {
        DownloadKind::Video { format, .. } => {
            cmd.args([
                "-f",
                format,
                "--merge-output-format",
                "mkv",
                "--no-overwrites",
                "-o",
                &output_tmpl,
                "--",
                &url,
            ]);
        }
        DownloadKind::AudioMp3 => {
            cmd.args([
                "-x",
                "--audio-format",
                "mp3",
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

    let mut child = match cmd.spawn() {
        Ok(c) => ProcessGroupChild::new(c),
        Err(e) => {
            let _ = tokio::task::spawn_blocking(move || drop(staging_guard)).await;
            let _ = tx.send(DownloadEvent::SpawnFailed(format!(
                "Failed to start yt-dlp: {e}"
            )));
            return;
        }
    };

    let _ = tx.send(DownloadEvent::Progress(DownloadStage::Starting));

    let stdout = child.inner_mut().stdout.take();
    let stderr = child.inner_mut().stderr.take();

    let status_res = tokio::select! {
        res = async {
            let (status_res, (), ()) = tokio::join!(
                child.inner_mut().wait(),
                read_download_lines(stdout, &tx),
                read_download_lines(stderr, &tx),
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
                        let _ = tx.send(DownloadEvent::Finished {
                            exit_code: 0,
                            saved_name,
                        });
                    }
                    Ok(Ok(_)) => {
                        let _ = tx.send(DownloadEvent::ErrorLine(
                            "yt-dlp finished without writing an output file.".to_string(),
                        ));
                        let _ = tx.send(DownloadEvent::Finished {
                            exit_code: 1,
                            saved_name: None,
                        });
                    }
                    Ok(Err(e)) => {
                        let _ = tx.send(DownloadEvent::ErrorLine(format!(
                            "Failed to save downloaded file: {e}"
                        )));
                        let _ = tx.send(DownloadEvent::Finished {
                            exit_code: 1,
                            saved_name: None,
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(DownloadEvent::ErrorLine(format!(
                            "Download finalization failed: {e}"
                        )));
                        let _ = tx.send(DownloadEvent::Finished {
                            exit_code: 1,
                            saved_name: None,
                        });
                    }
                }
            } else {
                let _ = tokio::task::spawn_blocking(move || drop(staging_guard)).await;
                let _ = tx.send(DownloadEvent::Finished {
                    exit_code: code,
                    saved_name: None,
                });
            }
        }
        None => {
            terminate_child(child.inner_mut()).await;
            let _ = tokio::task::spawn_blocking(move || drop(staging_guard)).await;
            let _ = tx.send(DownloadEvent::Cancelled);
        }
    }
}

async fn read_download_lines<R: AsyncRead + Unpin>(
    pipe: Option<R>,
    tx: &mpsc::UnboundedSender<DownloadEvent>,
) {
    if let Some(stream) = pipe {
        let mut reader = BufReader::new(stream).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            parse_progress_line(&line, tx);
        }
    }
}

pub(super) fn parse_progress_line(line: &str, tx: &mpsc::UnboundedSender<DownloadEvent>) {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("PROG:dl|") {
        let mut parts = rest.split('|');
        let pct_raw = parts.next().unwrap_or("0");
        let speed_raw = parts.next().unwrap_or("").trim();
        let eta_raw = parts.next().unwrap_or("").trim();

        let pct_clean = pct_raw.replace(['%', ' '], "");
        let percent = pct_clean
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
            .clamp(0.0, 100.0);
        let speed_clean = sanitize_text(speed_raw);
        let speed = if speed_clean.is_empty()
            || speed_clean.eq_ignore_ascii_case("unknown")
            || speed_clean.starts_with("Unknown")
            || speed_clean == "NA"
            || speed_clean == "N/A"
        {
            "0B/s".to_string()
        } else {
            speed_clean
        };
        let eta_clean = sanitize_text(eta_raw);
        let eta = if eta_clean.is_empty()
            || eta_clean.eq_ignore_ascii_case("unknown")
            || eta_clean.starts_with("Unknown")
            || eta_clean == "NA"
            || eta_clean == "N/A"
        {
            "--:--".to_string()
        } else {
            eta_clean
        };

        let _ = tx.send(DownloadEvent::Progress(DownloadStage::Downloading {
            percent,
            speed,
            eta,
        }));
    } else if trimmed.starts_with("PROG:post") {
        let _ = tx.send(DownloadEvent::Progress(DownloadStage::PostProcessing));
    } else if trimmed.starts_with("ERROR:")
        || (trimmed.starts_with("WARNING:") && is_cookie_read_error(trimmed))
    {
        let _ = tx.send(DownloadEvent::ErrorLine(sanitize_text(trimmed)));
    }
}
