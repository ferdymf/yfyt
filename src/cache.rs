use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use image::DynamicImage;

use crate::config::{CACHE_EVICT_COUNT, CACHE_MAX_BYTES};
use crate::models::is_safe_cache_id;

/// Maximum thumbnail response size (10 MiB) to prevent unbounded RAM usage on malformed responses.
const MAX_THUMB_BYTES: usize = 10 * 1024 * 1024;
static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Background cache maintenance:
/// 1. Delete stale `*.part` files older than 5 minutes.
/// 2. If cache exceeds 200 MB, evict the 20 oldest thumbnail files.
pub fn cleanup_cache(cache_dir: &Path) {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return;
    };

    let now = SystemTime::now();
    let stale_cutoff = Duration::from_secs(5 * 60);
    let mut total_bytes: u64 = 0;
    let mut thumbs: Vec<(SystemTime, PathBuf)> = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();

        if name_str.ends_with(".part") {
            let is_stale = meta
                .modified()
                .ok()
                .and_then(|m| now.duration_since(m).ok())
                .map(|age| age > stale_cutoff)
                .unwrap_or(false);
            if is_stale {
                let _ = fs::remove_file(&path);
            }
            continue;
        }

        total_bytes = total_bytes.saturating_add(meta.len());

        if is_image_path(&path) {
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            thumbs.push((mtime, path));
        }
    }

    if total_bytes > CACHE_MAX_BYTES {
        thumbs.sort_by_key(|(mtime, _)| *mtime);
        for (_, path) in thumbs.into_iter().take(CACHE_EVICT_COUNT) {
            let _ = fs::remove_file(path);
        }
    }
}

fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("jpg")
                || ext.eq_ignore_ascii_case("jpeg")
                || ext.eq_ignore_ascii_case("png")
                || ext.eq_ignore_ascii_case("webp")
        })
}

pub fn thumb_ext_from_url(url: &str) -> &'static str {
    let without_query = url.split('?').next().unwrap_or(url);
    let ext = without_query
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "jpeg" => "jpeg",
        "png" => "png",
        "webp" => "webp",
        _ => "jpg",
    }
}

pub fn thumb_cache_path(cache_dir: &Path, video_id: &str, thumb_url: &str) -> Option<PathBuf> {
    if !is_safe_cache_id(video_id) {
        return None;
    }
    let ext = thumb_ext_from_url(thumb_url);
    Some(cache_dir.join(format!("{video_id}.{ext}")))
}

/// Find any already-cached thumbnail for `video_id` regardless of extension (reuses existing cache!).
pub fn find_existing_cached_thumb(cache_dir: &Path, video_id: &str) -> Option<PathBuf> {
    if !is_safe_cache_id(video_id) {
        return None;
    }
    for ext in ["jpg", "webp", "png", "jpeg"] {
        let p = cache_dir.join(format!("{video_id}.{ext}"));
        if let Ok(meta) = fs::metadata(&p)
            && meta.is_file()
            && meta.len() > 0
        {
            return Some(p);
        }
    }
    None
}

/// Fetch thumbnail (disk cache hit -> instant, otherwise HTTP/2 download -> atomic cache write)
/// and decode into a `DynamicImage` on a blocking thread.
pub async fn load_or_fetch_thumbnail(
    client: reqwest::Client,
    cache_dir: PathBuf,
    video_id: String,
    thumb_url: String,
) -> Option<DynamicImage> {
    if !thumb_url.starts_with("https://") || !is_safe_cache_id(&video_id) {
        return None;
    }

    // 1. Check existing disk cache + read + decode together on the blocking pool
    let cache_dir_lookup = cache_dir.clone();
    let vid_lookup = video_id.clone();
    if let Ok(Some(img)) = tokio::task::spawn_blocking(move || {
        let existing = find_existing_cached_thumb(&cache_dir_lookup, &vid_lookup)?;
        let bytes = fs::read(&existing).ok()?;
        if bytes.is_empty() {
            return None;
        }
        image::load_from_memory(&bytes).ok()
    })
    .await
    {
        return Some(img);
    }

    // 2. Download over pooled HTTP/2 client with strict 10 MiB body cap
    let mut resp = client
        .get(&thumb_url)
        .timeout(Duration::from_secs(4))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    if resp
        .content_length()
        .is_some_and(|len| len == 0 || len > MAX_THUMB_BYTES as u64)
    {
        return None;
    }
    let cap = resp
        .content_length()
        .map_or(32 * 1024, |l| (l as usize).min(MAX_THUMB_BYTES));
    let mut raw = Vec::with_capacity(cap);
    while let Some(chunk) = resp.chunk().await.ok()? {
        if raw.len().saturating_add(chunk.len()) > MAX_THUMB_BYTES {
            return None;
        }
        raw.extend_from_slice(&chunk);
    }
    if raw.is_empty() {
        return None;
    }

    // 3. Atomic write to disk cache (exclusive .part -> rename) + decode on blocking pool
    let target_path = thumb_cache_path(&cache_dir, &video_id, &thumb_url);

    tokio::task::spawn_blocking(move || {
        let img = image::load_from_memory(&raw).ok()?;
        if let Some(path) = target_path {
            let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let mut tmp = path.as_os_str().to_os_string();
            tmp.push(format!(".{pid}.{seq}.part"));
            let tmp_path = PathBuf::from(tmp);
            if let Ok(mut file) = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)
            {
                if file.write_all(&raw).is_ok() {
                    drop(file);
                    if fs::rename(&tmp_path, &path).is_err() {
                        let _ = fs::remove_file(&tmp_path);
                    }
                } else {
                    drop(file);
                    let _ = fs::remove_file(&tmp_path);
                }
            }
        }
        Some(img)
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_thumb_ext_and_path_traversal_guard() {
        let dir = Path::new("/tmp/cache");
        assert_eq!(
            thumb_ext_from_url("https://i.ytimg.com/vi/abc/hq720.webp?sqp=123"),
            "webp"
        );
        assert_eq!(
            thumb_ext_from_url("https://i.ytimg.com/vi/abc/hq720.JPG?rs=abc"),
            "jpg"
        );
        assert_eq!(
            thumb_ext_from_url("https://i.ytimg.com/vi/abc/noext"),
            "jpg"
        );
        // Reject path traversal IDs
        assert!(thumb_cache_path(dir, "../etc/passwd", "https://x/a.jpg").is_none());
        assert!(find_existing_cached_thumb(dir, "../evil").is_none());
        assert!(thumb_cache_path(dir, "5C_HPTJg5ek", "https://x/a.png").is_some());
    }

    #[test]
    fn test_cleanup_cache_preserves_fresh_part_and_non_images() {
        let tmp = std::env::temp_dir().join(format!("yfyt_cache_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let fresh_part = tmp.join("abc.jpg.123.part");
        let hist = tmp.join("search_history");
        fs::write(&fresh_part, b"partial").unwrap();
        fs::write(&hist, b"rust\n").unwrap();

        cleanup_cache(&tmp);
        assert!(fresh_part.exists(), "fresh .part should not be deleted");
        assert!(hist.exists(), "search_history should never be deleted");

        let _ = fs::remove_dir_all(&tmp);
    }
}
