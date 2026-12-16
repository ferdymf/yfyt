use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::models::{
    Video, format_age_from_ts, format_duration_secs, is_valid_video_id, now_unix_secs,
    parse_duration_str_to_secs, sanitize_text, write_private_atomic_fast,
};
use crate::youtube::normalize_channel_url;

pub const WATCH_HISTORY_MAX: usize = 200;
pub const MIN_RESUME_SECS: f64 = 5.0;
const COMPLETE_RATIO: f64 = 0.95;
const COMPLETE_TAIL_SECS: f64 = 10.0;
const COMPLETE_TAIL_MIN_DUR: f64 = 60.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchEntry {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub channel_url: Option<String>,
    #[serde(default)]
    pub duration: String,
    #[serde(default)]
    pub is_live: bool,
    #[serde(default)]
    pub view_count: Option<u64>,
    #[serde(default)]
    pub views_display: String,
    #[serde(default)]
    pub age_display: String,
    #[serde(default)]
    pub upload_ts: Option<i64>,
    #[serde(default)]
    pub thumb_url: Option<String>,
    pub url: String,
    #[serde(default)]
    pub position_secs: f64,
    #[serde(default)]
    pub duration_secs: Option<f64>,
    #[serde(default)]
    pub completed: bool,
    #[serde(default)]
    pub last_watched: i64,
}

impl WatchEntry {
    pub fn to_video(&self, rank: usize) -> Video {
        let thumb_url = self.thumb_url.clone().or_else(|| {
            if is_valid_video_id(&self.id) {
                Some(format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", self.id))
            } else {
                None
            }
        });
        let channel = if self.channel.is_empty() {
            "Unknown".to_string()
        } else {
            self.channel.clone()
        };
        let duration = if !self.duration.is_empty() {
            self.duration.clone()
        } else if self.is_live {
            "LIVE".to_string()
        } else if let Some(d) = self.duration_secs {
            format_duration_secs(d)
        } else {
            "N/A".to_string()
        };
        let views_display = if self.views_display.is_empty() {
            "N/A".to_string()
        } else {
            self.views_display.clone()
        };
        let age_display = if let Some(ts) = self.upload_ts {
            format_age_from_ts(Some(ts))
        } else if self.age_display.is_empty() {
            "N/A".to_string()
        } else {
            self.age_display.clone()
        };

        Video {
            id: self.id.clone(),
            title: self.title.clone(),
            channel,
            channel_url: self.channel_url.clone(),
            duration,
            is_live: self.is_live,
            view_count: self.view_count,
            views_display,
            age_display,
            upload_ts: self.upload_ts,
            thumb_url,
            url: self.url.clone(),
            relevance_rank: rank,
        }
    }

    pub fn resume_position(&self) -> Option<f64> {
        if self.is_live
            || self.completed
            || !self.position_secs.is_finite()
            || self.position_secs < MIN_RESUME_SECS
        {
            return None;
        }
        Some(self.position_secs)
    }

    pub fn status(&self) -> WatchStatus {
        if let Some(pos) = self.resume_position() {
            let pct = self
                .duration_secs
                .filter(|d| d.is_finite() && *d > 0.0)
                .map(|d| ((pos / d) * 100.0).clamp(1.0, 99.0).round() as u8);
            WatchStatus::InProgress {
                position_secs: pos,
                duration_secs: self.duration_secs.filter(|d| d.is_finite() && *d > 0.0),
                percent: pct,
                last_watched: self.last_watched,
            }
        } else if self.completed {
            WatchStatus::Completed {
                last_watched: self.last_watched,
            }
        } else {
            WatchStatus::Watched {
                last_watched: self.last_watched,
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WatchStatus {
    InProgress {
        position_secs: f64,
        duration_secs: Option<f64>,
        percent: Option<u8>,
        last_watched: i64,
    },
    Completed {
        last_watched: i64,
    },
    Watched {
        last_watched: i64,
    },
}

#[derive(Debug, Clone)]
pub struct WatchHistory {
    path: PathBuf,
    entries: Vec<WatchEntry>,
    index: HashMap<String, usize>,
}

impl WatchHistory {
    #[cfg(test)]
    pub fn load(path: PathBuf) -> Self {
        Self::load_with_warning(path).0
    }

    pub fn load_with_warning(path: PathBuf) -> (Self, Option<String>) {
        let mut warning: Option<String> = None;
        let entries = match fs::read(&path) {
            Ok(raw_bytes) if !raw_bytes.iter().all(u8::is_ascii_whitespace) => {
                match serde_json::from_slice::<Vec<WatchEntry>>(&raw_bytes) {
                    Ok(raw) => {
                        let mut seen = HashSet::new();
                        let mut out = Vec::new();
                        for mut entry in raw {
                            entry.id = sanitize_text(&entry.id);
                            entry.title = sanitize_text(&entry.title);
                            entry.channel = sanitize_text(&entry.channel);
                            entry.channel_url = entry
                                .channel_url
                                .map(|u| sanitize_text(&u))
                                .and_then(|u| normalize_channel_url(&u));
                            entry.duration = sanitize_text(&entry.duration);
                            entry.views_display = sanitize_text(&entry.views_display);
                            entry.age_display = sanitize_text(&entry.age_display);
                            entry.url = sanitize_text(&entry.url);
                            entry.thumb_url =
                                entry.thumb_url.map(|u| sanitize_text(&u)).filter(|u| {
                                    u.starts_with("https://") && !u.chars().any(char::is_whitespace)
                                });
                            let valid_http_url = (entry.url.starts_with("https://")
                                || entry.url.starts_with("http://"))
                                && !entry.url.chars().any(char::is_whitespace);
                            if entry.id.is_empty() || entry.title.is_empty() || !valid_http_url {
                                continue;
                            }
                            if !entry.position_secs.is_finite() || entry.position_secs < 0.0 {
                                entry.position_secs = 0.0;
                            }
                            if entry
                                .duration_secs
                                .is_some_and(|d| !d.is_finite() || d <= 0.0)
                            {
                                entry.duration_secs = None;
                            }
                            if seen.insert(entry.id.clone()) {
                                out.push(entry);
                                if out.len() >= WATCH_HISTORY_MAX {
                                    break;
                                }
                            }
                        }
                        out
                    }
                    Err(_) => {
                        let mut bak_os = path.as_os_str().to_os_string();
                        bak_os.push(".bak");
                        let bak_path = PathBuf::from(bak_os);
                        let bak_name = bak_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("watch_history.json.bak");
                        if write_private_atomic_fast(&bak_path, &raw_bytes).is_ok() {
                            warning =
                                Some(format!("Corrupt watch history backed up to {bak_name}"));
                        } else {
                            warning = Some("Corrupt watch history could not be parsed".to_string());
                        }
                        Vec::new()
                    }
                }
            }
            _ => Vec::new(),
        };
        let index = Self::build_index(&entries);
        (
            Self {
                path,
                entries,
                index,
            },
            warning,
        )
    }

    fn build_index(entries: &[WatchEntry]) -> HashMap<String, usize> {
        let mut map = HashMap::with_capacity(entries.len());
        for (i, e) in entries.iter().enumerate() {
            map.insert(e.id.clone(), i);
        }
        map
    }

    fn rebuild_index(&mut self) {
        self.index.clear();
        self.index.reserve(self.entries.len());
        for (i, e) in self.entries.iter().enumerate() {
            self.index.insert(e.id.clone(), i);
        }
    }

    pub fn entries(&self) -> &[WatchEntry] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, video_id: &str) -> Option<&WatchEntry> {
        self.index
            .get(video_id)
            .and_then(|&idx| self.entries.get(idx))
    }

    pub fn resume_position(&self, video_id: &str) -> Option<f64> {
        self.get(video_id).and_then(WatchEntry::resume_position)
    }

    pub fn status(&self, video_id: &str) -> Option<WatchStatus> {
        self.get(video_id).map(WatchEntry::status)
    }

    pub fn to_videos(&self) -> Vec<Video> {
        self.entries
            .iter()
            .enumerate()
            .map(|(i, e)| e.to_video(i))
            .collect()
    }

    /// Record or update a video playback session in MRU order and persist atomically.
    pub fn record_playback(
        &mut self,
        video: &Video,
        position_secs: Option<f64>,
        duration_secs: Option<f64>,
        eof: bool,
    ) {
        if video.id.trim().is_empty() || video.url.trim().is_empty() {
            return;
        }

        let prev = self.get(&video.id).cloned();

        let clean_pos = position_secs
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        let clean_dur = duration_secs
            .filter(|v| v.is_finite() && *v > 0.0)
            .or_else(|| parse_duration_str_to_secs(&video.duration))
            .or_else(|| prev.as_ref().and_then(|p| p.duration_secs));

        let (stored_pos, completed) = if video.is_live {
            (0.0, false)
        } else if position_secs.is_none() && !eof {
            // Preserve existing progress if mpv exited before emitting a position (e.g. closed during buffering)
            prev.as_ref()
                .map_or((0.0, false), |p| (p.position_secs, p.completed))
        } else {
            let near_end = clean_dur.is_some_and(|dur| {
                (clean_pos / dur) >= COMPLETE_RATIO
                    || (dur >= COMPLETE_TAIL_MIN_DUR
                        && dur.saturating_sub_f64(clean_pos) <= COMPLETE_TAIL_SECS)
            });
            if eof || near_end {
                (0.0, true)
            } else if clean_pos >= MIN_RESUME_SECS {
                (clean_pos, false)
            } else {
                // Closing within the first few seconds (or before mpv finishes seeking --start)
                // should not wipe previously saved resume progress or completed status.
                prev.as_ref()
                    .map_or((0.0, false), |p| (p.position_secs, p.completed))
            }
        };

        let duration_label = if !video.duration.is_empty() && video.duration != "N/A" {
            video.duration.clone()
        } else if video.is_live {
            "LIVE".to_string()
        } else if let Some(d) = clean_dur {
            format_duration_secs(d)
        } else {
            prev.as_ref()
                .map(|p| p.duration.clone())
                .unwrap_or_else(|| "N/A".to_string())
        };

        let thumb_url = video
            .thumb_url
            .clone()
            .or_else(|| prev.as_ref().and_then(|p| p.thumb_url.clone()))
            .or_else(|| {
                if is_valid_video_id(&video.id) {
                    Some(format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", video.id))
                } else {
                    None
                }
            });

        let entry = WatchEntry {
            id: video.id.clone(),
            title: sanitize_text(&video.title),
            channel: sanitize_text(&video.channel),
            channel_url: video
                .channel_url
                .clone()
                .or_else(|| prev.as_ref().and_then(|p| p.channel_url.clone())),
            duration: duration_label,
            is_live: video.is_live,
            view_count: video
                .view_count
                .or_else(|| prev.as_ref().and_then(|p| p.view_count)),
            views_display: if video.views_display != "N/A" && !video.views_display.is_empty() {
                video.views_display.clone()
            } else {
                prev.as_ref()
                    .map(|p| p.views_display.clone())
                    .unwrap_or_else(|| "N/A".to_string())
            },
            age_display: if video.age_display != "N/A" && !video.age_display.is_empty() {
                video.age_display.clone()
            } else {
                prev.as_ref()
                    .map(|p| p.age_display.clone())
                    .unwrap_or_else(|| "N/A".to_string())
            },
            upload_ts: video
                .upload_ts
                .or_else(|| prev.as_ref().and_then(|p| p.upload_ts)),
            thumb_url,
            url: video.url.clone(),
            position_secs: stored_pos,
            duration_secs: if video.is_live { None } else { clean_dur },
            completed,
            last_watched: now_unix_secs(),
        };

        self.entries.retain(|e| e.id != entry.id);
        self.entries.insert(0, entry);
        if self.entries.len() > WATCH_HISTORY_MAX {
            self.entries.truncate(WATCH_HISTORY_MAX);
        }
        self.rebuild_index();
        let _ = self.save_atomic();
    }

    pub fn remove(&mut self, video_id: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.id != video_id);
        if self.entries.len() != before {
            self.rebuild_index();
            let _ = self.save_atomic();
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) -> usize {
        let count = self.entries.len();
        if count > 0 {
            self.entries.clear();
            self.index.clear();
            let _ = self.save_atomic();
        }
        count
    }

    fn save_atomic(&self) -> std::io::Result<()> {
        let json = serde_json::to_string_pretty(&self.entries)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        write_private_atomic_fast(&self.path, json.as_bytes())
    }
}

trait F64SaturatingSub {
    fn saturating_sub_f64(self, rhs: Self) -> Self;
}

impl F64SaturatingSub for f64 {
    fn saturating_sub_f64(self, rhs: Self) -> Self {
        (self - rhs).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_video(id: &str, title: &str, dur: &str, is_live: bool) -> Video {
        Video {
            id: id.into(),
            title: title.into(),
            channel: "Fireship".into(),
            channel_url: None,
            duration: dur.into(),
            is_live,
            view_count: Some(123_456),
            views_display: "123.5K".into(),
            age_display: "2 days ago".into(),
            upload_ts: Some(1_700_000_000),
            thumb_url: None,
            url: format!("https://www.youtube.com/watch?v={id}"),
            relevance_rank: 0,
        }
    }

    #[test]
    fn test_watch_history_record_resume_complete_and_persist() {
        let tmp = std::env::temp_dir().join(format!(
            "yfyt_watch_hist_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        let _ = fs::remove_file(&tmp);

        let mut wh = WatchHistory::load(tmp.clone());
        assert!(wh.is_empty());

        let v1 = sample_video("aaaaaaaaaaa", "Rust Tutorial", "10:00", false);
        let v2 = sample_video("bbbbbbbbbbb", "Live Stream", "LIVE", true);
        let v3 = sample_video("ccccccccccc", "Short Clip", "0:40", false);

        // 1. Mid-video stop (120s / 600s) -> resumable at 20%
        wh.record_playback(&v1, Some(120.0), Some(600.0), false);
        assert_eq!(wh.resume_position("aaaaaaaaaaa"), Some(120.0));
        match wh.status("aaaaaaaaaaa") {
            Some(WatchStatus::InProgress {
                position_secs,
                percent,
                ..
            }) => {
                assert!((position_secs - 120.0).abs() < 1e-6);
                assert_eq!(percent, Some(20));
            }
            other => panic!("expected InProgress, got {other:?}"),
        }

        // 2. Live stream -> recorded in MRU without resume position or completed flag
        wh.record_playback(&v2, Some(500.0), None, false);
        assert_eq!(wh.resume_position("bbbbbbbbbbb"), None);
        assert!(matches!(
            wh.status("bbbbbbbbbbb"),
            Some(WatchStatus::Watched { .. })
        ));
        assert_eq!(wh.entries()[0].id, "bbbbbbbbbbb");

        // 3. Watched < 5s -> recorded as Watched without resume
        wh.record_playback(&v3, Some(3.2), Some(40.0), false);
        assert_eq!(wh.resume_position("ccccccccccc"), None);
        assert!(matches!(
            wh.status("ccccccccccc"),
            Some(WatchStatus::Watched { .. })
        ));

        // 4. Closing mpv during buffering (position=None, eof=false) preserves saved resume position
        wh.record_playback(&v1, None, Some(600.0), false);
        assert_eq!(wh.resume_position("aaaaaaaaaaa"), Some(120.0));

        // 4b. Closing within <5s (e.g. mpv emitted 1.5s before user closed) preserves saved resume position
        wh.record_playback(&v1, Some(1.5), Some(600.0), false);
        assert_eq!(wh.resume_position("aaaaaaaaaaa"), Some(120.0));

        // 5. Reload from disk preserves MRU order & resume progress; to_video recomputes dynamic age
        let reloaded = WatchHistory::load(tmp.clone());
        assert_eq!(reloaded.entries().len(), 3);
        assert_eq!(reloaded.entries()[0].id, "aaaaaaaaaaa");
        assert_eq!(reloaded.resume_position("aaaaaaaaaaa"), Some(120.0));
        let recomputed = reloaded.to_videos();
        assert_ne!(
            recomputed[0].age_display, "2 days ago",
            "age_display must recompute dynamically from upload_ts instead of staying frozen"
        );

        // 5b. Watching v1 to >= 95% (575s / 600s) marks completed & clears resume position
        wh.record_playback(&v1, Some(575.0), Some(600.0), false);
        assert_eq!(wh.resume_position("aaaaaaaaaaa"), None);
        assert!(matches!(
            wh.status("aaaaaaaaaaa"),
            Some(WatchStatus::Completed { .. })
        ));
        assert_eq!(wh.entries()[0].id, "aaaaaaaaaaa");

        // 5c. Briefly reopening a completed video (<5s) preserves Completed status
        wh.record_playback(&v1, Some(2.0), Some(600.0), false);
        assert!(matches!(
            wh.status("aaaaaaaaaaa"),
            Some(WatchStatus::Completed { .. })
        ));

        // 6. Watching v3 to EOF marks completed
        wh.record_playback(&v3, Some(20.0), Some(40.0), true);
        assert!(matches!(
            wh.status("ccccccccccc"),
            Some(WatchStatus::Completed { .. })
        ));

        // 7. Remove & clear
        assert!(wh.remove("bbbbbbbbbbb"));
        assert!(!wh.remove("nonexistent"));
        assert_eq!(wh.entries().len(), 2);
        assert_eq!(wh.clear(), 2);
        assert!(wh.is_empty());

        // 8. Corrupt JSON backs up the original file to .bak and surfaces a startup warning
        fs::write(&tmp, "{not valid json").unwrap();
        let (corrupt, warn) = WatchHistory::load_with_warning(tmp.clone());
        assert!(corrupt.is_empty());
        assert!(
            warn.as_deref().is_some_and(|w| w.contains(".bak")),
            "expected backup warning, got {warn:?}"
        );
        let mut bak_os = tmp.as_os_str().to_os_string();
        bak_os.push(".bak");
        let bak_path = PathBuf::from(bak_os);
        assert_eq!(fs::read_to_string(&bak_path).unwrap(), "{not valid json");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&bak_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // 9. Corrupt binary/non-UTF-8 file also backs up raw bytes to .bak and surfaces warning
        let binary_garbage = [0xffu8, 0xfe, 0x00, 0x80];
        fs::write(&tmp, binary_garbage).unwrap();
        let (bin_corrupt, bin_warn) = WatchHistory::load_with_warning(tmp.clone());
        assert!(bin_corrupt.is_empty());
        assert!(
            bin_warn.as_deref().is_some_and(|w| w.contains(".bak")),
            "expected backup warning for non-UTF-8 file, got {bin_warn:?}"
        );
        assert_eq!(fs::read(&bak_path).unwrap(), binary_garbage);

        let _ = fs::remove_file(&tmp);
        let _ = fs::remove_file(&bak_path);
    }

    #[test]
    fn test_watch_history_rejects_crafted_url_flag_injection() {
        let tmp = std::env::temp_dir().join(format!(
            "yfyt_watch_sec_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        let crafted = r#"[
          {
            "id": "eeeeeeeeeee",
            "title": "Injected Flag Entry",
            "url": "--exec=touch_pwned"
          },
          {
            "id": "fffffffffff",
            "title": "Whitespace URL Entry",
            "url": "https://www.youtube.com/watch?v=fffffffffff --bad"
          },
          {
            "id": "dQw4w9WgXcQ",
            "title": "Safe\u001b[31mTitle",
            "channel": "Rick",
            "duration": "3:32",
            "is_live": false,
            "view_count": 100,
            "views_display": "100",
            "age_display": "1d ago",
            "upload_ts": 1700000000,
            "thumb_url": "file:///etc/passwd",
            "url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "last_watched": 1700000100,
            "position_secs": 42.0,
            "duration_secs": 212.0,
            "completed": false
          }
        ]"#;
        fs::write(&tmp, crafted).unwrap();

        let wh = WatchHistory::load(tmp.clone());
        assert_eq!(wh.entries().len(), 1);
        let entry = &wh.entries()[0];
        assert_eq!(entry.id, "dQw4w9WgXcQ");
        assert_eq!(entry.url, "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
        assert_eq!(entry.thumb_url, None);
        assert!(!entry.title.contains('\x1b'));

        let _ = fs::remove_file(&tmp);
    }
}
