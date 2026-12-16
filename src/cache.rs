use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use image::DynamicImage;
use ratatui::layout::Size;
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::protocol::StatefulProtocol;
use ratatui_image::{Resize, ResizeEncodeRender};

use crate::config::{CACHE_MAX_BYTES, CACHE_TARGET_BYTES};
use crate::models::{is_safe_cache_id, is_valid_video_id, rename_atomic_replace};

/// Maximum thumbnail response size (10 MiB) to prevent unbounded RAM usage on malformed responses.
const MAX_THUMB_BYTES: usize = 10 * 1024 * 1024;
/// Cap decoded in-RAM thumbnail dimensions to 640×360 (16:9).
/// Terminal preview panes rarely exceed ~400–600px wide, so downscaling once on decode cuts
/// decoded RGBA memory by ~4× (vs. 1280×720) and speeds up post-mpv re-encoding with no visible loss.
const MAX_DECODED_THUMB_WIDTH: u32 = 640;
const MAX_DECODED_THUMB_HEIGHT: u32 = 360;
static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);
static CACHE_WRITE_COUNTER: AtomicU64 = AtomicU64::new(0);

fn downscale_thumbnail(img: DynamicImage) -> DynamicImage {
    if img.width() <= MAX_DECODED_THUMB_WIDTH && img.height() <= MAX_DECODED_THUMB_HEIGHT {
        return img;
    }
    img.resize(
        MAX_DECODED_THUMB_WIDTH,
        MAX_DECODED_THUMB_HEIGHT,
        image::imageops::FilterType::Triangle,
    )
}

fn decode_and_downscale_thumbnail(bytes: &[u8]) -> Option<DynamicImage> {
    let img = image::load_from_memory(bytes).ok()?;
    Some(downscale_thumbnail(img))
}

/// Background cache maintenance:
/// 1. Delete stale `*.part` files older than 5 minutes.
/// 2. If cache exceeds 200 MB, evict oldest thumbnail files until total size drops to <= 180 MB.
pub fn cleanup_cache(cache_dir: &Path) {
    cleanup_cache_with_limits(cache_dir, CACHE_MAX_BYTES, CACHE_TARGET_BYTES);
}

fn cleanup_cache_with_limits(cache_dir: &Path, max_bytes: u64, target_bytes: u64) {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return;
    };

    let now = SystemTime::now();
    let stale_cutoff = Duration::from_secs(5 * 60);
    let mut total_bytes: u64 = 0;
    let mut thumbs: Vec<(SystemTime, u64, PathBuf)> = Vec::new();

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

        let len = meta.len();
        total_bytes = total_bytes.saturating_add(len);

        if is_image_path(&path) {
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            thumbs.push((mtime, len, path));
        }
    }

    if total_bytes > max_bytes {
        thumbs.sort_by_key(|(mtime, _, _)| *mtime);
        for (_, len, path) in thumbs {
            if total_bytes <= target_bytes {
                break;
            }
            if fs::remove_file(path).is_ok() {
                total_bytes = total_bytes.saturating_sub(len);
            }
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
#[cfg(test)]
pub fn find_existing_cached_thumb(cache_dir: &Path, video_id: &str) -> Option<PathBuf> {
    find_existing_cached_thumb_with_hint(cache_dir, video_id, "jpg")
}

fn find_existing_cached_thumb_with_hint(
    cache_dir: &Path,
    video_id: &str,
    preferred_ext: &str,
) -> Option<PathBuf> {
    if !is_safe_cache_id(video_id) {
        return None;
    }
    let check_ext = |ext: &str| -> Option<PathBuf> {
        let p = cache_dir.join(format!("{video_id}.{ext}"));
        let meta = fs::symlink_metadata(&p).ok()?;
        if meta.file_type().is_file() && meta.len() > 0 {
            Some(p)
        } else {
            None
        }
    };
    if let Some(hit) = check_ext(preferred_ext) {
        return Some(hit);
    }
    for ext in ["jpg", "webp", "png", "jpeg"] {
        if ext != preferred_ext
            && let Some(hit) = check_ext(ext)
        {
            return Some(hit);
        }
    }
    None
}

fn encode_thumbnail_protocol(
    picker: &Picker,
    img: DynamicImage,
    target_size: Size,
) -> (Option<Arc<DynamicImage>>, StatefulProtocol) {
    // Only keep a separate `DynamicImage` copy for Kitty (whose GPU memory is cleared via
    // `a=d,d=A` during mpv playback); other protocols avoid the duplicate pixel buffer entirely
    // and decode from OS-cached disk files if needed.
    let keep_decoded = picker.protocol_type() == ProtocolType::Kitty;
    let cached_img = keep_decoded.then(|| Arc::new(img.clone()));
    let mut proto = picker.new_resize_protocol(img);
    if target_size.width >= 4
        && target_size.height >= 2
        && let Some(sz) = proto.needs_resize(&Resize::Fit(None), target_size)
    {
        proto.resize_encode(&Resize::Fit(None), sz);
    }
    (cached_img, proto)
}

fn write_cached_thumb_bytes(cache_dir: &Path, target_path: &Path, raw: &[u8]) {
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let mut tmp = target_path.as_os_str().to_os_string();
    tmp.push(format!(".{pid}.{seq}.part"));
    let tmp_path = PathBuf::from(tmp);
    if let Ok(mut file) = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
    {
        if file.write_all(raw).is_ok() {
            drop(file);
            if rename_atomic_replace(&tmp_path, target_path).is_ok() {
                let writes = CACHE_WRITE_COUNTER.fetch_add(1, Ordering::Relaxed) + 1;
                if writes.is_multiple_of(64) {
                    let bg_dir = cache_dir.to_path_buf();
                    tokio::task::spawn_blocking(move || cleanup_cache(&bg_dir));
                }
            } else {
                let _ = fs::remove_file(&tmp_path);
            }
        } else {
            drop(file);
            let _ = fs::remove_file(&tmp_path);
        }
    }
}

pub(crate) fn fallback_thumb_url(video_id: &str, primary_url: &str) -> Option<String> {
    if !is_valid_video_id(video_id) {
        return None;
    }
    let fallback = format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg");
    if primary_url == fallback {
        return None;
    }
    Some(fallback)
}

async fn fetch_thumb_bytes(
    client: &reqwest::Client,
    url: &str,
    gen_counter: &AtomicU64,
    generation: u64,
) -> Option<Vec<u8>> {
    if !url.starts_with("https://") {
        return None;
    }
    let mut resp = client
        .get(url)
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
    if raw.is_empty() || gen_counter.load(Ordering::Acquire) != generation {
        return None;
    }
    Some(raw)
}

#[allow(clippy::too_many_arguments)]
async fn download_and_encode_url(
    client: &reqwest::Client,
    cache_dir: &Path,
    video_id: &str,
    url: &str,
    picker: &Arc<Picker>,
    target_size: Size,
    gen_counter: &Arc<AtomicU64>,
    generation: u64,
) -> Option<(Option<Arc<DynamicImage>>, StatefulProtocol)> {
    let raw = fetch_thumb_bytes(client, url, gen_counter, generation).await?;
    let target_path = thumb_cache_path(cache_dir, video_id, url);
    let cache_dir = cache_dir.to_path_buf();
    let picker = picker.clone();
    let gen_counter = gen_counter.clone();

    tokio::task::spawn_blocking(move || {
        let img = decode_and_downscale_thumbnail(&raw)?;
        if let Some(path) = target_path {
            tokio::task::spawn_blocking(move || write_cached_thumb_bytes(&cache_dir, &path, &raw));
        }
        if gen_counter.load(Ordering::Acquire) != generation {
            return None;
        }
        Some(encode_thumbnail_protocol(&picker, img, target_size))
    })
    .await
    .ok()
    .flatten()
}

/// Fetch thumbnail (disk cache hit -> single-hop decode+encode; cache miss -> HTTP/2 download ->
/// single-hop decode+encode with parallel background disk cache write and automatic fallback to
/// `hqdefault.jpg` if a signed InnerTube `?sqp=` URL expired).
#[allow(clippy::too_many_arguments)]
pub async fn load_or_fetch_and_encode_thumbnail(
    client: reqwest::Client,
    cache_dir: PathBuf,
    video_id: String,
    thumb_url: String,
    picker: Arc<Picker>,
    target_size: Size,
    gen_counter: Arc<AtomicU64>,
    generation: u64,
) -> Option<(Option<Arc<DynamicImage>>, StatefulProtocol)> {
    if !thumb_url.starts_with("https://") || !is_safe_cache_id(&video_id) {
        return None;
    }

    // 1. Check existing disk cache & encode protocol in a single blocking-pool hop
    let preferred_ext = thumb_ext_from_url(&thumb_url);
    let cache_dir_lookup = cache_dir.clone();
    let vid_lookup = video_id.clone();
    let picker_hit = picker.clone();
    let gen_hit = gen_counter.clone();
    if let Ok(Some(encoded)) = tokio::task::spawn_blocking(move || {
        if gen_hit.load(Ordering::Acquire) != generation {
            return None;
        }
        let existing =
            find_existing_cached_thumb_with_hint(&cache_dir_lookup, &vid_lookup, preferred_ext)?;
        let bytes = fs::read(&existing).ok()?;
        if bytes.is_empty() {
            return None;
        }
        let img = decode_and_downscale_thumbnail(&bytes)?;
        if gen_hit.load(Ordering::Acquire) != generation {
            return None;
        }
        Some(encode_thumbnail_protocol(&picker_hit, img, target_size))
    })
    .await
    {
        return Some(encoded);
    }

    if gen_counter.load(Ordering::Acquire) != generation {
        return None;
    }

    // 2. Download over pooled HTTP/2 client with strict 10 MiB body cap
    if let Some(encoded) = download_and_encode_url(
        &client,
        &cache_dir,
        &video_id,
        &thumb_url,
        &picker,
        target_size,
        &gen_counter,
        generation,
    )
    .await
    {
        return Some(encoded);
    }

    if gen_counter.load(Ordering::Acquire) != generation {
        return None;
    }

    // 3. Fallback to unsigned `hqdefault.jpg` when a persisted `?sqp=` URL expired (e.g. Watch History)
    if let Some(fallback_url) = fallback_thumb_url(&video_id, &thumb_url) {
        return download_and_encode_url(
            &client,
            &cache_dir,
            &video_id,
            &fallback_url,
            &picker,
            target_size,
            &gen_counter,
            generation,
        )
        .await;
    }

    None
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

        // Preferred extension lookup finds webp/png cleanly and ignores symlinks
        let webp_file = tmp.join("5C_HPTJg5ek.webp");
        fs::write(&webp_file, b"webpdata").unwrap();
        assert_eq!(
            find_existing_cached_thumb_with_hint(&tmp, "5C_HPTJg5ek", "webp"),
            Some(webp_file.clone())
        );
        assert_eq!(
            find_existing_cached_thumb(&tmp, "5C_HPTJg5ek"),
            Some(webp_file)
        );

        #[cfg(unix)]
        {
            let link = tmp.join("dQw4w9WgXcQ.jpg");
            std::os::unix::fs::symlink("/etc/hosts", &link).unwrap();
            assert_eq!(find_existing_cached_thumb(&tmp, "dQw4w9WgXcQ"), None);
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_cleanup_cache_size_based_eviction_reaches_target_watermark() {
        let tmp =
            std::env::temp_dir().join(format!("yfyt_cache_evict_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let mut created = Vec::new();
        for i in 0..5u32 {
            let p = tmp.join(format!("vid_{i:02}.jpg"));
            fs::write(&p, vec![b'x'; 100]).unwrap();
            created.push(p);
            std::thread::sleep(Duration::from_millis(25));
        }

        // Total = 500 bytes > max 350 -> evict oldest until <= target 220 (must remove 3, leave 2)
        cleanup_cache_with_limits(&tmp, 350, 220);

        assert!(!created[0].exists());
        assert!(!created[1].exists());
        assert!(!created[2].exists());
        assert!(created[3].exists());
        assert!(created[4].exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_downscale_thumbnail_caps_large_images_and_preserves_small() {
        // 1280x720 (16:9) -> downscaled cleanly to 640x360 (~4x less RGBA RAM)
        let hd = DynamicImage::new_rgba8(1280, 720);
        let scaled_hd = downscale_thumbnail(hd);
        assert_eq!(scaled_hd.width(), 640);
        assert_eq!(scaled_hd.height(), 360);

        // 1080x1920 vertical Short -> aspect ratio preserved within 640x360
        let vertical = DynamicImage::new_rgba8(1080, 1920);
        let scaled_vert = downscale_thumbnail(vertical);
        assert_eq!(scaled_vert.height(), 360);
        assert!(scaled_vert.width() < scaled_vert.height());
        assert!(scaled_vert.width() >= 200 && scaled_vert.width() <= 204);

        // 480x360 (hqdefault) -> already within bounds, untouched
        let small = DynamicImage::new_rgba8(480, 360);
        let kept = downscale_thumbnail(small);
        assert_eq!(kept.width(), 480);
        assert_eq!(kept.height(), 360);
    }

    #[test]
    fn test_fallback_thumb_url_handles_expired_signed_urls() {
        assert_eq!(
            fallback_thumb_url(
                "5C_HPTJg5ek",
                "https://i.ytimg.com/vi/5C_HPTJg5ek/hq720.jpg?sqp=-oaymwEc"
            )
            .as_deref(),
            Some("https://i.ytimg.com/vi/5C_HPTJg5ek/hqdefault.jpg")
        );
        assert_eq!(
            fallback_thumb_url(
                "5C_HPTJg5ek",
                "https://i.ytimg.com/vi/5C_HPTJg5ek/hqdefault.jpg"
            ),
            None
        );
        assert_eq!(
            fallback_thumb_url("../evil", "https://i.ytimg.com/vi/x/hq720.jpg"),
            None
        );
    }
}
