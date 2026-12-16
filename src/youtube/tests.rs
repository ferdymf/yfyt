use std::fs;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::json;
use tokio::process::Command;
use tokio::sync::{Semaphore, mpsc, oneshot};

use crate::config::{AudioDownloadFormat, VideoDownloadFormat};
use crate::models::{DownloadStage, DownloadStreamPhase};

use super::download::{
    DOWNLOAD_STAGING_SEQ, cleanup_stale_download_staging_inner, create_staging_dir,
    finalize_staged_downloads, parse_progress_line, read_download_lines_with_limits,
};
use super::innertube::{
    collect_section_list_items, parse_innertube_browse_response, parse_innertube_player_video,
    parse_innertube_playlist_response, parse_video_renderer, post_innertube_json_with_limit,
};
use super::url::{normalize_thumb_url, parse_youtube_timestamp};
use super::ytdlp::{
    parse_ytdlp_format_heights, parse_ytdlp_video_entry, run_ytdlp_output_with_limits,
    run_ytdlp_output_with_timeout,
};
use super::*;

#[test]
fn test_parse_ytdlp_formats() {
    let sample = r#"
[youtube] Extracting URL: https://www.youtube.com/watch?v=5C_HPTJg5ek
ID  EXT   RESOLUTION FPS CH │   FILESIZE   TBR PROTO │ VCODEC        VBR ACODEC
────────────────────────────────────────────────────────────────────────────────
sb2 mhtml 48x27        0    │                  mhtml │ images
251 webm  audio only      2 │    2.40MiB  135k https │ audio only        opus
160 mp4   256x144     30    │    1.01MiB   56k https │ avc1.4d400c   56k video only
248 webm  1920x1080   30    │   14.20MiB  799k https │ vp9          799k video only
399 mp4   1920x1080   30    │   10.10MiB  560k https │ av01.0.08M   560k video only
313 webm  3840x2160   30    │   50.10MiB 2800k https │ vp9         2800k video only
401 mp4   3840x2160   30    │   40.10MiB 2200k https │ av01.0.12M  2200k video only
136 mp4   1280x720    30    │    8.00MiB  450k https │ avc1.4d401f  450k video only
"#;
    let heights = parse_ytdlp_format_heights(sample);
    assert_eq!(
        heights.into_iter().collect::<Vec<_>>(),
        vec![144, 720, 1080, 2160]
    );
}

#[test]
fn test_av01_only_height_excluded() {
    let sample = "401 mp4 3840x2160 30 │ 40MiB │ av01.0.12M video only\n136 mp4 1280x720 30 │ 8MiB │ avc1.4d401f video only\n";
    let heights = parse_ytdlp_format_heights(sample);
    assert_eq!(heights.into_iter().collect::<Vec<_>>(), vec![720]);
}

#[test]
fn test_parse_progress_line_edge_cases() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    parse_progress_line("PROG:dl| NaN% | Unknown B/s | N/A ", &tx);
    let ev = rx.try_recv().unwrap();
    match ev {
        DownloadEvent::Progress(DownloadStage::Downloading {
            percent,
            downloaded,
            speed,
            eta,
            phase,
        }) => {
            assert_eq!(percent, None);
            assert_eq!(downloaded, None);
            assert_eq!(speed, "0B/s");
            assert_eq!(eta, "--:--");
            assert_eq!(phase, None);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    parse_progress_line("PROG:dl| N/A | 5.2MiB/s | N/A | vp9 | none | 42.3MiB ", &tx);
    match rx.try_recv().unwrap() {
        DownloadEvent::Progress(DownloadStage::Downloading {
            percent,
            downloaded,
            speed,
            eta,
            phase,
        }) => {
            assert_eq!(percent, None);
            assert_eq!(downloaded.as_deref(), Some("42.3MiB"));
            assert_eq!(speed, "5.2MiB/s");
            assert_eq!(eta, "--:--");
            assert_eq!(phase, Some(DownloadStreamPhase::Video));
        }
        other => panic!("unexpected event: {other:?}"),
    }

    parse_progress_line(
        "PROG:dl| 42.5% | 5.2MiB/s | 00:12 | vp9 | none | 12.1MiB ",
        &tx,
    );
    match rx.try_recv().unwrap() {
        DownloadEvent::Progress(DownloadStage::Downloading {
            percent,
            downloaded,
            speed,
            eta,
            phase,
        }) => {
            assert!((percent.unwrap() - 42.5).abs() < 1e-6);
            assert_eq!(downloaded.as_deref(), Some("12.1MiB"));
            assert_eq!(speed, "5.2MiB/s");
            assert_eq!(eta, "00:12");
            assert_eq!(phase, Some(DownloadStreamPhase::Video));
        }
        other => panic!("unexpected event: {other:?}"),
    }

    parse_progress_line("PROG:dl| 88.0% | 1.1MiB/s | 00:02 | none | opus ", &tx);
    match rx.try_recv().unwrap() {
        DownloadEvent::Progress(DownloadStage::Downloading { phase, .. }) => {
            assert_eq!(phase, Some(DownloadStreamPhase::Audio));
        }
        other => panic!("unexpected event: {other:?}"),
    }

    parse_progress_line("PROG:dl| 50.0% | 3.0MiB/s | 00:05 | avc1 | mp4a ", &tx);
    match rx.try_recv().unwrap() {
        DownloadEvent::Progress(DownloadStage::Downloading { phase, .. }) => {
            assert_eq!(
                phase, None,
                "muxed stream must not show single-stream phase"
            );
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // Estimated DASH/HLS percentages (`~ 45.2%`) and lowercase `unknown ...` tokens parse cleanly
    parse_progress_line(
        "PROG:dl| ~ 45.2% | unknown B/s | unknown | vp9 | none | unknown B ",
        &tx,
    );
    match rx.try_recv().unwrap() {
        DownloadEvent::Progress(DownloadStage::Downloading {
            percent,
            downloaded,
            speed,
            eta,
            phase,
        }) => {
            assert!((percent.unwrap() - 45.2).abs() < 1e-6);
            assert_eq!(downloaded, None);
            assert_eq!(speed, "0B/s");
            assert_eq!(eta, "--:--");
            assert_eq!(phase, Some(DownloadStreamPhase::Video));
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn test_staging_dir_cancel_never_deletes_unrelated_or_concurrent_files() {
    let tmp = std::env::temp_dir().join(format!("yfyt_staging_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let existing_browser_part = tmp.join("ubuntu.iso.part");
    fs::write(&existing_browser_part, b"browser download").unwrap();

    let guard = create_staging_dir(&tmp).unwrap();
    let staging_path = guard.0.clone();

    // Simulate an unrelated file created in download_dir WHILE yfyt is downloading
    let concurrent_unrelated = tmp.join("invoice.pdf");
    fs::write(&concurrent_unrelated, b"important user file").unwrap();

    // Simulate yt-dlp partial files inside staging dir
    fs::write(staging_path.join("video.f248.webm.part"), b"partial").unwrap();
    fs::write(staging_path.join("video.mkv"), b"partial mkv").unwrap();

    // Cancel drops StagingDirGuard
    drop(guard);

    assert!(
        existing_browser_part.exists(),
        "pre-existing .part file must be preserved"
    );
    assert!(
        concurrent_unrelated.exists(),
        "unrelated file created during download must NEVER be deleted on cancel"
    );
    assert!(
        !staging_path.exists(),
        "staging dir and partial files must be removed"
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn test_finalize_staged_downloads_disambiguates_collisions() {
    let tmp = std::env::temp_dir().join(format!("yfyt_finalize_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let existing = tmp.join("Song.mkv");
    fs::write(&existing, b"720p version").unwrap();

    let guard = create_staging_dir(&tmp).unwrap();
    fs::write(guard.0.join("Song.mkv"), b"1080p version").unwrap();
    fs::write(guard.0.join("Song.mkv.part"), b"stale temp").unwrap();

    let moved = finalize_staged_downloads(&guard.0, &tmp).unwrap();
    drop(guard);

    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0], tmp.join("Song (2).mkv"));
    assert_eq!(fs::read(&existing).unwrap(), b"720p version");
    assert_eq!(fs::read(&moved[0]).unwrap(), b"1080p version");

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn test_parse_ytdlp_vertical_shorts_uses_short_edge() {
    let sample = "\
135 mp4 480x854   30 │ 2MiB │ avc1.4d401e video only
136 mp4 720x1280  30 │ 4MiB │ avc1.4d401f video only
248 webm 1080x1920 30 │ 8MiB │ vp9 video only
";
    let heights = parse_ytdlp_format_heights(sample);
    assert_eq!(
        heights.into_iter().collect::<Vec<_>>(),
        vec![480, 720, 1080]
    );
}

#[test]
fn test_parse_watch_later_and_channel_live_urls() {
    let wl = parse_youtube_input("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=WL")
        .expect("should parse as direct video instead of private WL playlist");
    assert_eq!(
        wl,
        YouTubeTarget::Video {
            video_id: "dQw4w9WgXcQ".to_string(),
            start_secs: None,
        }
    );

    let ch_live = parse_youtube_input("https://www.youtube.com/@rust/live")
        .expect("should parse @channel/live");
    assert_eq!(
        ch_live,
        YouTubeTarget::Channel {
            url: "https://www.youtube.com/@rust/streams".to_string(),
            label: "@rust".to_string(),
        }
    );
}

#[test]
fn test_url_channel_segment_validation_time_continue_and_thumb_upgrade() {
    assert_eq!(
        parse_youtube_input("https://www.youtube.com/@--exec=id"),
        None
    );
    assert_eq!(
        parse_youtube_input("https://www.youtube.com/c/bad;cmd"),
        None
    );
    let tc = parse_youtube_input("https://www.youtube.com/watch?v=dQw4w9WgXcQ&time_continue=95")
        .expect("should parse time_continue");
    assert_eq!(
        tc,
        YouTubeTarget::Video {
            video_id: "dQw4w9WgXcQ".to_string(),
            start_secs: Some(95),
        }
    );

    assert_eq!(
        normalize_thumb_url("http://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg"),
        "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg".to_string()
    );
    assert_eq!(
        normalize_thumb_url("http://evil.example/thumb.jpg"),
        "http://evil.example/thumb.jpg".to_string()
    );
}

#[tokio::test]
#[ignore = "requires live internet access"]
async fn test_live_innertube_search_and_continuation() {
    let client = build_http_client();
    let anchor_ts = crate::models::now_unix_secs();
    let t0 = std::time::Instant::now();
    let p1 = search_innertube_page(&client, "rust programming", None, 0, anchor_ts)
        .await
        .expect("page 1 should succeed");
    let t1 = t0.elapsed();
    println!(
        "Page 1: {} videos in {:?}, continuation={}",
        p1.videos.len(),
        t1,
        p1.continuation.is_some()
    );
    assert!(!p1.videos.is_empty());
    assert!(p1.continuation.is_some());

    let tok = p1.continuation.as_deref().unwrap();
    let p2 = search_innertube_page(
        &client,
        "rust programming",
        Some(tok),
        p1.videos.len(),
        anchor_ts,
    )
    .await
    .expect("page 2 should succeed");
    let t2 = t0.elapsed();
    println!(
        "Page 2: +{} videos (total {}) in {:?} cumulative",
        p2.videos.len(),
        p1.videos.len() + p2.videos.len(),
        t2
    );
    assert!(!p2.videos.is_empty());
}

#[tokio::test]
#[ignore = "requires live internet access and yt-dlp"]
async fn test_live_ytdlp_fallback_formats_and_cancel_cleanup() {
    // 1. Verify yt-dlp fallback search
    let fallback_videos = search_ytdlp("rust in 100 seconds", &[])
        .await
        .expect("yt-dlp fallback should succeed");
    println!("yt-dlp fallback returned {} videos", fallback_videos.len());
    assert!(!fallback_videos.is_empty());

    // 2. Verify live format fetching (`yt-dlp -F`)
    let url = "https://www.youtube.com/watch?v=5C_HPTJg5ek";
    let FormatFetchResult::Ok(formats) = fetch_formats(url, &[], None).await else {
        panic!("expected FormatFetchResult::Ok");
    };
    println!(
        "fetch_formats returned {} options: {:?}",
        formats.len(),
        formats.iter().map(|f| &f.label).collect::<Vec<_>>()
    );
    assert!(formats.len() > 1, "expected multiple resolutions");

    // 3. Verify mid-download cancellation cleans up all partial/new files while keeping existing ones
    let tmp_dir = std::env::temp_dir().join(format!("yfyt_dl_cancel_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).unwrap();
    let keeper = tmp_dir.join("keep_me.txt");
    fs::write(&keeper, b"important").unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let (cancel_tx, cancel_rx) = oneshot::channel();

    let dl_dir = tmp_dir.clone();
    let dl_sem = Arc::new(Semaphore::new(3));
    let handle = tokio::spawn(async move {
        run_download(
            url.to_string(),
            DownloadKind::Video {
                format: "bestvideo[vcodec!*=av01]+bestaudio/best".to_string(),
                label: "Best (auto)".to_string(),
                container: VideoDownloadFormat::Mkv,
            },
            dl_dir,
            4,
            vec![],
            None,
            dl_sem,
            move |ev| {
                let _ = tx.send(ev);
            },
            cancel_rx,
        )
        .await;
    });

    // Wait until download starts or first progress arrives, then cancel immediately
    let mut saw_progress = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await
            && matches!(
                ev,
                DownloadEvent::Progress(DownloadStage::Downloading { .. })
            )
        {
            saw_progress = true;
            break;
        }
    }
    println!("Saw live download progress before cancel: {saw_progress}");
    let _ = cancel_tx.send(());
    handle.await.unwrap();

    let remaining: Vec<_> = fs::read_dir(&tmp_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    println!("Remaining files after cancel: {remaining:?}");
    assert_eq!(remaining, vec!["keep_me.txt"]);

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_parse_youtube_input_variants() {
    // Direct videos
    assert_eq!(
        parse_youtube_input("https://www.youtube.com/watch?v=5C_HPTJg5ek"),
        Some(YouTubeTarget::Video {
            video_id: "5C_HPTJg5ek".into(),
            start_secs: None,
        })
    );
    assert_eq!(
        parse_youtube_input("https://youtu.be/5C_HPTJg5ek?t=1m30s&si=abc"),
        Some(YouTubeTarget::Video {
            video_id: "5C_HPTJg5ek".into(),
            start_secs: Some(90),
        })
    );
    assert_eq!(
        parse_youtube_input("m.youtube.com/watch?v=5C_HPTJg5ek&t=45"),
        Some(YouTubeTarget::Video {
            video_id: "5C_HPTJg5ek".into(),
            start_secs: Some(45),
        })
    );
    assert_eq!(
        parse_youtube_input("https://www.youtube.com/shorts/5C_HPTJg5ek"),
        Some(YouTubeTarget::Video {
            video_id: "5C_HPTJg5ek".into(),
            start_secs: None,
        })
    );
    assert_eq!(
        parse_youtube_input("https://www.youtube.com/live/5C_HPTJg5ek#t=2h1m5s"),
        Some(YouTubeTarget::Video {
            video_id: "5C_HPTJg5ek".into(),
            start_secs: Some(7265),
        })
    );
    // Ephemeral auto-mix RD list on watch URL prefers single video
    assert_eq!(
        parse_youtube_input("https://www.youtube.com/watch?v=5C_HPTJg5ek&list=RD5C_HPTJg5ek"),
        Some(YouTubeTarget::Video {
            video_id: "5C_HPTJg5ek".into(),
            start_secs: None,
        })
    );

    // Playlists (standalone and watch+list with focus video)
    assert_eq!(
        parse_youtube_input(
            "https://www.youtube.com/playlist?list=PL0vfts4VzfNiI1BsIK5u7LpPaIDKMJIDN"
        ),
        Some(YouTubeTarget::Playlist {
            list_id: "PL0vfts4VzfNiI1BsIK5u7LpPaIDKMJIDN".into(),
            focus_video_id: None,
            start_secs: None,
        })
    );
    assert_eq!(
        parse_youtube_input(
            "<https://www.youtube.com/watch?v=5C_HPTJg5ek&list=PL0vfts4VzfNiI1BsIK5u7LpPaIDKMJIDN&t=12s>"
        ),
        Some(YouTubeTarget::Playlist {
            list_id: "PL0vfts4VzfNiI1BsIK5u7LpPaIDKMJIDN".into(),
            focus_video_id: Some("5C_HPTJg5ek".into()),
            start_secs: Some(12),
        })
    );

    // Channels
    assert_eq!(
        parse_youtube_input("https://www.youtube.com/@Fireship"),
        Some(YouTubeTarget::Channel {
            url: "https://www.youtube.com/@Fireship/videos".into(),
            label: "@Fireship".into(),
        })
    );
    assert_eq!(
        parse_youtube_input("https://www.youtube.com/@Fireship/streams"),
        Some(YouTubeTarget::Channel {
            url: "https://www.youtube.com/@Fireship/streams".into(),
            label: "@Fireship".into(),
        })
    );

    // Normal search queries, multi-byte UTF-8 strings, & non-YouTube URLs MUST return None without panicking
    assert_eq!(parse_youtube_input("rust programming tutorial"), None);
    assert_eq!(parse_youtube_input("日本語テスト"), None);
    assert_eq!(parse_youtube_input("🦀🦀🦀🦀"), None);
    assert_eq!(parse_youtube_input("youtube.com"), None);
    assert_eq!(
        parse_youtube_input("https://example.com/watch?v=5C_HPTJg5ek"),
        None
    );
    assert_eq!(parse_youtube_input("https://youtu.be/too_short"), None);
    assert_eq!(
        parse_youtube_input("HTTPS://YOUTU.BE/5C_HPTJg5ek"),
        Some(YouTubeTarget::Video {
            video_id: "5C_HPTJg5ek".into(),
            start_secs: None,
        })
    );
}

#[test]
fn test_parse_youtube_timestamp() {
    assert_eq!(parse_youtube_timestamp("90"), Some(90));
    assert_eq!(parse_youtube_timestamp("90s"), Some(90));
    assert_eq!(parse_youtube_timestamp("1m30s"), Some(90));
    assert_eq!(parse_youtube_timestamp("1h2m3s"), Some(3723));
    assert_eq!(parse_youtube_timestamp("0"), None);
    assert_eq!(parse_youtube_timestamp("abc"), None);
}

#[test]
fn test_parse_innertube_player_and_playlist_schemas() {
    // Past livestream VOD has isLiveContent=true + isLive=false + positive lengthSeconds -> NOT live
    let player_json = json!({
        "videoDetails": {
            "videoId": "3LJqIE4dQdk",
            "title": "Past Stream VOD",
            "author": "Streamer",
            "lengthSeconds": "22455",
            "viewCount": "704000",
            "isLiveContent": true,
            "isLive": false,
            "thumbnail": { "thumbnails": [{ "url": "https://i.ytimg.com/vi/3LJqIE4dQdk/hqdefault.jpg" }] }
        },
        "microformat": {
            "playerMicroformatRenderer": {
                "publishDate": "2025-11-20T08:00:00-08:00"
            }
        }
    });
    let vid = parse_innertube_player_video(&player_json, "3LJqIE4dQdk").unwrap();
    assert_eq!(vid.title, "Past Stream VOD");
    assert!(!vid.is_live);
    assert_eq!(vid.duration, "6:14:15");
    assert_eq!(vid.views_display, "704.0K");
    assert!(vid.upload_ts.is_some());

    // Playlist with lockupViewModel + continuationItemViewModel
    let pl_json = json!({
        "metadata": { "playlistMetadataRenderer": { "title": "100 Seconds of Code" } },
        "contents": {
            "twoColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "content": {
                            "sectionListRenderer": {
                                "contents": [{
                                    "itemSectionRenderer": {
                                        "contents": [
                                            {
                                                "lockupViewModel": {
                                                    "contentId": "DC471a9qrU4",
                                                    "metadata": {
                                                        "lockupMetadataViewModel": {
                                                            "title": { "content": "Array Map in 100 Seconds" },
                                                            "metadata": {
                                                                "contentMetadataViewModel": {
                                                                    "metadataRows": [
                                                                        { "metadataParts": [{ "text": { "content": "Fireship" } }] },
                                                                        { "metadataParts": [
                                                                            { "text": { "content": "441K views" } },
                                                                            { "text": { "content": "6 years ago" } }
                                                                        ]}
                                                                    ]
                                                                }
                                                            }
                                                        }
                                                    },
                                                    "contentImage": {
                                                        "thumbnailViewModel": {
                                                            "image": { "sources": [{ "url": "https://i.ytimg.com/vi/DC471a9qrU4/hqdefault.jpg" }] },
                                                            "overlays": [{
                                                                "thumbnailBottomOverlayViewModel": {
                                                                    "badges": [{
                                                                        "thumbnailBadgeViewModel": { "text": "1:41", "badgeStyle": "THUMBNAIL_OVERLAY_BADGE_STYLE_DEFAULT" }
                                                                    }]
                                                                }
                                                            }]
                                                        }
                                                    }
                                                }
                                            },
                                            {
                                                "continuationItemViewModel": {
                                                    "continuationCommand": {
                                                        "innertubeCommand": {
                                                            "continuationCommand": { "token": "NEXT_TOK_123" }
                                                        }
                                                    }
                                                }
                                            }
                                        ]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        }
    });
    let page = parse_innertube_playlist_response(&pl_json, false, 0).unwrap();
    assert_eq!(page.title.as_deref(), Some("100 Seconds of Code"));
    assert_eq!(page.videos.len(), 1);
    assert_eq!(page.videos[0].id, "DC471a9qrU4");
    assert_eq!(page.videos[0].channel, "Fireship");
    assert_eq!(page.videos[0].duration, "1:41");
    assert_eq!(page.videos[0].views_display, "441.0K");
    assert_eq!(page.continuation.as_deref(), Some("NEXT_TOK_123"));
}

#[test]
fn test_parse_innertube_channel_rich_grid_shorts_and_continuation() {
    let ch_json = json!({
        "metadata": { "channelMetadataRenderer": { "title": "Fireship" } },
        "contents": {
            "twoColumnBrowseResultsRenderer": {
                "tabs": [
                    {
                        "tabRenderer": {
                            "title": "Home",
                            "selected": false
                        }
                    },
                    {
                        "tabRenderer": {
                            "title": "Videos",
                            "selected": true,
                            "content": {
                                "richGridRenderer": {
                                    "contents": [
                                        {
                                            "richItemRenderer": {
                                                "content": {
                                                    "lockupViewModel": {
                                                        "contentId": "jB7dhzsucMs",
                                                        "metadata": {
                                                            "lockupMetadataViewModel": {
                                                                "title": { "content": "Open-weight model benchmark" },
                                                                "metadata": {
                                                                    "contentMetadataViewModel": {
                                                                        "metadataRows": [
                                                                            {
                                                                                "metadataParts": [
                                                                                    { "text": { "content": "1.2M views" } },
                                                                                    { "text": { "content": "2 days ago" } }
                                                                                ]
                                                                            }
                                                                        ]
                                                                    }
                                                                }
                                                            }
                                                        },
                                                        "contentImage": {
                                                            "thumbnailViewModel": {
                                                                "image": {
                                                                    "sources": [{ "url": "https://i.ytimg.com/vi/jB7dhzsucMs/hq720.jpg" }]
                                                                },
                                                                "overlays": [{
                                                                    "thumbnailBottomOverlayViewModel": {
                                                                        "badges": [{
                                                                            "thumbnailBadgeViewModel": { "text": "5:47" }
                                                                        }]
                                                                    }
                                                                }]
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        },
                                        {
                                            "richItemRenderer": {
                                                "content": {
                                                    "shortsLockupViewModel": {
                                                        "entityId": "shorts-shelf-item-fwBIZRq-vzY",
                                                        "onTap": {
                                                            "innertubeCommand": {
                                                                "reelWatchEndpoint": { "videoId": "fwBIZRq-vzY" }
                                                            }
                                                        },
                                                        "overlayMetadata": {
                                                            "primaryText": { "content": "5 Linux tips" },
                                                            "secondaryText": { "content": "1.7M views" }
                                                        }
                                                    }
                                                }
                                            }
                                        },
                                        {
                                            "continuationItemRenderer": {
                                                "continuationEndpoint": {
                                                    "continuationCommand": { "token": "CH_CONT_TOK" }
                                                }
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }
                ]
            }
        }
    });

    let anchor = 1_750_000_000;
    let page = parse_innertube_browse_response(
        &ch_json,
        false,
        0,
        anchor,
        true,
        Some("@Fireship"),
        Some("https://www.youtube.com/@Fireship/videos"),
    )
    .unwrap();
    assert_eq!(page.title.as_deref(), Some("Fireship"));
    assert_eq!(page.videos.len(), 2);
    assert_eq!(page.videos[0].id, "jB7dhzsucMs");
    assert_eq!(page.videos[0].channel, "Fireship");
    assert_eq!(page.videos[0].duration, "5:47");
    assert_eq!(page.videos[0].views_display, "1.2M");
    assert_eq!(page.videos[0].age_display, "2 days ago");
    assert!(page.videos[0].upload_ts.is_some());

    assert_eq!(page.videos[1].id, "fwBIZRq-vzY");
    assert_eq!(page.videos[1].channel, "Fireship");
    assert_eq!(page.videos[1].duration, "SHORT");
    assert_eq!(page.videos[1].views_display, "1.7M");
    assert_eq!(page.continuation.as_deref(), Some("CH_CONT_TOK"));

    let cont_json = json!({
        "onResponseReceivedActions": [{
            "appendContinuationItemsAction": {
                "continuationItems": [{
                    "richItemRenderer": {
                        "content": {
                            "lockupViewModel": {
                                "contentId": "5C_HPTJg5ek",
                                "metadata": {
                                    "lockupMetadataViewModel": {
                                        "title": { "content": "Rust in 100 Seconds" },
                                        "metadata": {
                                            "contentMetadataViewModel": {
                                                "metadataRows": [{
                                                    "metadataParts": [
                                                        { "text": { "content": "2.8M views" } },
                                                        { "text": { "content": "3 years ago" } }
                                                    ]
                                                }]
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }]
            }
        }]
    });
    let page2 = parse_innertube_browse_response(
        &cont_json,
        true,
        2,
        anchor,
        false,
        Some("Fireship"),
        Some("https://www.youtube.com/@Fireship/videos"),
    )
    .unwrap();
    assert_eq!(page2.videos.len(), 1);
    assert_eq!(page2.videos[0].channel, "Fireship");
    assert_eq!(page2.videos[0].relevance_rank, 2);

    // An empty selected tab (e.g. a channel with 0 Live streams) must NOT leak items from unselected Home tab
    let empty_live_tab = json!({
        "metadata": { "channelMetadataRenderer": { "title": "Creator" } },
        "contents": {
            "twoColumnBrowseResultsRenderer": {
                "tabs": [
                    {
                        "tabRenderer": {
                            "title": "Home",
                            "selected": false,
                            "content": {
                                "richGridRenderer": {
                                    "contents": [{
                                        "richItemRenderer": {
                                            "content": {
                                                "lockupViewModel": {
                                                    "contentId": "5C_HPTJg5ek",
                                                    "metadata": {
                                                        "lockupMetadataViewModel": {
                                                            "title": { "content": "Home Featured Video" }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }]
                                }
                            }
                        }
                    },
                    {
                        "tabRenderer": {
                            "title": "Live",
                            "selected": true,
                            "content": { "richGridRenderer": { "contents": [] } }
                        }
                    }
                ]
            }
        }
    });
    let empty_page = parse_innertube_browse_response(
        &empty_live_tab,
        false,
        0,
        anchor,
        true,
        Some("@Creator"),
        None,
    )
    .unwrap();
    assert!(empty_page.videos.is_empty());
}

#[tokio::test]
#[ignore = "requires live internet access"]
async fn test_live_direct_video_and_playlist_fetch() {
    let client = build_http_client();
    let v = fetch_single_video(&client, "5C_HPTJg5ek", false, &[], None)
        .await
        .expect("single video should load");
    println!("Direct video: {} ({}, {})", v.title, v.duration, v.channel);
    assert_eq!(v.id, "5C_HPTJg5ek");
    assert!(v.title.contains("Rust"));

    let anchor_ts = crate::models::now_unix_secs();
    let p = fetch_playlist_innertube_page(
        &client,
        Some("PL0vfts4VzfNiI1BsIK5u7LpPaIDKMJIDN"),
        None,
        0,
        anchor_ts,
    )
    .await
    .expect("playlist should load");
    println!(
        "Playlist {:?}: page 1 = {} videos, continuation = {}",
        p.title,
        p.videos.len(),
        p.continuation.is_some()
    );
    assert!(!p.videos.is_empty());
    assert_eq!(p.title.as_deref(), Some("100 Seconds of Code"));

    if let Some(tok) = p.continuation.as_deref() {
        let p2 = fetch_playlist_innertube_page(&client, None, Some(tok), p.videos.len(), anchor_ts)
            .await
            .expect("playlist page 2 should load");
        println!("Playlist page 2 = +{} videos", p2.videos.len());
        assert!(!p2.videos.is_empty());
    }

    let ch = fetch_channel_innertube_page(
        &client,
        "https://www.youtube.com/@Fireship/videos",
        "@Fireship",
        0,
        anchor_ts,
    )
    .await
    .expect("channel videos should load via InnerTube");
    println!(
        "Channel {:?}: page 1 = {} videos, continuation = {}",
        ch.title,
        ch.videos.len(),
        ch.continuation.is_some()
    );
    assert!(!ch.videos.is_empty());
    assert_eq!(ch.title.as_deref(), Some("Fireship"));
    assert_eq!(ch.videos[0].channel, "Fireship");

    if let Some(tok) = ch.continuation.as_deref() {
        let ch2 = fetch_browse_innertube_page(
            &client,
            None,
            Some(tok),
            ch.videos.len(),
            anchor_ts,
            Some("Fireship"),
            ch.channel_url.as_deref(),
        )
        .await
        .expect("channel page 2 should load");
        println!("Channel page 2 = +{} videos", ch2.videos.len());
        assert!(!ch2.videos.is_empty());
        assert_eq!(ch2.videos[0].channel, "Fireship");
    }
}

#[test]
fn test_channel_url_extraction_across_parsers() {
    assert_eq!(
        normalize_channel_url("/@Fireship").as_deref(),
        Some("https://www.youtube.com/@Fireship/videos")
    );
    assert_eq!(
        normalize_channel_url("https://www.youtube.com/channel/UCsBjURrPoezykLs9EqgamOA")
            .as_deref(),
        Some("https://www.youtube.com/channel/UCsBjURrPoezykLs9EqgamOA/videos")
    );
    assert!(normalize_channel_url("https://evil.example/@Fireship").is_none());
    assert!(normalize_channel_url("https://www.youtube.com/@Bad Space").is_none());

    let vr = json!({
        "videoId": "5C_HPTJg5ek",
        "title": { "runs": [{ "text": "Rust in 100 Seconds" }] },
        "ownerText": {
            "runs": [{
                "text": "Fireship",
                "navigationEndpoint": {
                    "browseEndpoint": {
                        "browseId": "UCsBjURrPoezykLs9EqgamOA",
                        "canonicalBaseUrl": "/@Fireship"
                    }
                }
            }]
        }
    });
    let v_search = parse_video_renderer(&vr, 0, 1_750_000_000).expect("parsed videoRenderer");
    assert_eq!(
        v_search.channel_url.as_deref(),
        Some("https://www.youtube.com/@Fireship/videos")
    );

    let player = json!({
        "videoDetails": {
            "videoId": "5C_HPTJg5ek",
            "title": "Rust in 100 Seconds",
            "author": "Fireship",
            "channelId": "UCsBjURrPoezykLs9EqgamOA",
            "lengthSeconds": "155"
        }
    });
    let v_player = parse_innertube_player_video(&player, "5C_HPTJg5ek").expect("player video");
    assert_eq!(
        v_player.channel_url.as_deref(),
        Some("https://www.youtube.com/channel/UCsBjURrPoezykLs9EqgamOA/videos")
    );

    let ytdlp_entry = json!({
        "id": "5C_HPTJg5ek",
        "title": "Rust in 100 Seconds",
        "uploader": "Fireship",
        "uploader_url": "https://www.youtube.com/@Fireship"
    });
    let v_ytdlp = parse_ytdlp_video_entry(&ytdlp_entry, 0).expect("ytdlp video");
    assert_eq!(
        v_ytdlp.channel_url.as_deref(),
        Some("https://www.youtube.com/@Fireship/videos")
    );
}

#[test]
fn test_cleanup_stale_download_staging_safety() {
    let tmp = std::env::temp_dir().join(format!(
        "yfyt_stale_staging_{}_{}",
        std::process::id(),
        DOWNLOAD_STAGING_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let self_dir = tmp.join(format!(".yfyt-dl-{}-1", std::process::id()));
    let dead_dir = tmp.join(".yfyt-dl-99999999-1");
    let user_dir = tmp.join("my_videos");
    let keep_target = tmp.join("real_target");
    fs::create_dir_all(&self_dir).unwrap();
    fs::create_dir_all(&dead_dir).unwrap();
    fs::write(dead_dir.join("video.part"), b"partial").unwrap();
    fs::create_dir_all(&user_dir).unwrap();
    fs::create_dir_all(&keep_target).unwrap();

    #[cfg(unix)]
    let link_path = tmp.join(".yfyt-dl-99999998-2");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&keep_target, &link_path).unwrap();

    cleanup_stale_download_staging_inner(&tmp, Duration::ZERO, Duration::from_secs(86_400));

    assert!(self_dir.is_dir(), "own process staging dir must remain");
    assert!(user_dir.is_dir(), "unrelated dir must remain");
    assert!(keep_target.is_dir(), "symlink target must remain untouched");
    #[cfg(any(unix, windows))]
    assert!(
        !dead_dir.exists(),
        "dead PID staging dir must be cleaned up"
    );
    #[cfg(unix)]
    assert!(
        fs::symlink_metadata(&link_path).is_ok(),
        "symlink must never be followed or deleted"
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn test_run_download_queues_and_cancels_before_spawning() {
    let sem = Arc::new(Semaphore::new(1));
    let _held = sem.clone().acquire_owned().await.unwrap();

    let tmp = std::env::temp_dir().join(format!("yfyt_dl_queue_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);

    let (tx, mut rx) = mpsc::unbounded_channel();
    let (cancel_tx, cancel_rx) = oneshot::channel();
    let dl_dir = tmp.clone();

    let handle = tokio::spawn(async move {
        run_download(
            "https://www.youtube.com/watch?v=5C_HPTJg5ek".to_string(),
            DownloadKind::Audio {
                format: AudioDownloadFormat::Mp3,
            },
            dl_dir,
            4,
            vec![],
            None,
            sem,
            move |ev| {
                let _ = tx.send(ev);
            },
            cancel_rx,
        )
        .await;
    });

    let ev1 = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("queued event timed out")
        .expect("channel closed");
    assert!(matches!(
        ev1,
        DownloadEvent::Progress(DownloadStage::Queued)
    ));

    let _ = cancel_tx.send(());
    let ev2 = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("cancel event timed out")
        .expect("channel closed");
    assert!(matches!(ev2, DownloadEvent::Cancelled));
    handle.await.unwrap();
    assert!(
        !tmp.exists(),
        "queued cancelled download must not create staging dir"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_ytdlp_timeout_helper_terminates_stalled_child() {
    let mut cmd = Command::new("sleep");
    cmd.arg("5");
    let start = std::time::Instant::now();
    let res = run_ytdlp_output_with_timeout(cmd, Duration::from_millis(80)).await;
    assert!(res.is_err());
    assert!(res.unwrap_err().contains("timed out"));
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[cfg(unix)]
#[tokio::test]
async fn test_process_group_guard_kills_subprocesses_on_abort() {
    let pid_file = std::env::temp_dir().join(format!(
        "yfyt_pgid_abort_{}_{}.pid",
        std::process::id(),
        DOWNLOAD_STAGING_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_file(&pid_file);

    let script = format!("sleep 30 & echo $! > \"{}\"; wait", pid_file.display());
    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(script);

    let handle = tokio::spawn(async move {
        let _ = run_ytdlp_output_with_timeout(cmd, Duration::from_secs(10)).await;
    });

    // Wait until the grandchild `sleep 30` PID is written
    let mut grandchild_pid: Option<libc::pid_t> = None;
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        if let Ok(content) = fs::read_to_string(&pid_file)
            && let Ok(pid) = content.trim().parse::<libc::pid_t>()
            && pid > 0
        {
            grandchild_pid = Some(pid);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let grandchild_pid = grandchild_pid.expect("grandchild sleep PID should be recorded");
    // SAFETY: `kill(pid, 0)` checks process existence without delivering a signal.
    assert_eq!(unsafe { libc::kill(grandchild_pid, 0) }, 0);

    // Abort the outer task: ProcessGroupChild::drop must SIGKILL `-pgid`, including `sleep 30`
    handle.abort();
    let _ = handle.await;

    let mut reaped = false;
    let kill_deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < kill_deadline {
        // SAFETY: `kill(pid, 0)` checks process existence without delivering a signal.
        let rc = unsafe { libc::kill(grandchild_pid, 0) };
        if rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            reaped = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _ = fs::remove_file(&pid_file);
    assert!(
        reaped,
        "grandchild process {grandchild_pid} must be terminated when owning task is aborted"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_ytdlp_output_bounds_reject_large_stdout_and_drain_large_stderr() {
    // 1. Oversized stdout fails cleanly without allocating unbounded memory
    let mut big_out = Command::new("sh");
    big_out.args(["-c", "head -c 4096 /dev/zero"]);
    let err = run_ytdlp_output_with_limits(big_out, Duration::from_secs(5), 1024, 256)
        .await
        .expect_err("oversized stdout must fail");
    assert!(err.contains("exceeded size limit"), "unexpected err: {err}");

    // 2. Oversized stderr is capped and drained without stalling child stdout
    let mut big_err = Command::new("sh");
    big_err.args(["-c", "head -c 131072 /dev/zero >&2; printf ok"]);
    let out = run_ytdlp_output_with_limits(big_err, Duration::from_secs(5), 1024, 256)
        .await
        .expect("large stderr must drain cleanly without hanging");
    assert!(out.status.success());
    assert_eq!(out.stdout, b"ok");
    assert_eq!(out.stderr.len(), 256);
}

#[cfg(windows)]
#[tokio::test]
async fn test_windows_ytdlp_timeout_and_job_object_cleanup() {
    let mut cmd = Command::new("cmd");
    cmd.args(["/C", "ping -n 6 127.0.0.1 >NUL"]);
    let start = std::time::Instant::now();
    let res = run_ytdlp_output_with_timeout(cmd, Duration::from_millis(150)).await;
    assert!(res.is_err());
    assert!(res.unwrap_err().contains("timed out"));
    assert!(start.elapsed() < Duration::from_secs(3));

    let mut big_out = Command::new("cmd");
    big_out.args(["/C", "for /L %i in (1,1,400) do @echo 0123456789"]);
    let err = run_ytdlp_output_with_limits(big_out, Duration::from_secs(5), 512, 256)
        .await
        .expect_err("oversized stdout must fail on Windows");
    assert!(err.contains("exceeded size limit"), "unexpected err: {err}");
}

#[tokio::test]
async fn test_innertube_post_retries_5xx_skips_4xx_and_enforces_size_limit() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;

    fn spawn_mock_http(
        responses: Vec<(&'static str, String)>,
    ) -> (String, Arc<AtomicUsize>, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = hits.clone();
        let handle = std::thread::spawn(move || {
            for (status, body) in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                hits_bg.fetch_add(1, Ordering::SeqCst);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut req_buf = [0u8; 4096];
                let _ = stream.read(&mut req_buf);
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        (format!("http://{addr}/test"), hits, handle)
    }

    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let payload = json!({"query": "rust"});

    // 1. 503 followed by 200 -> succeeds via 1x fast retry
    let (url1, hits1, t1) = spawn_mock_http(vec![
        ("503 Service Unavailable", "{}".to_string()),
        ("200 OK", r#"{"ok":true}"#.to_string()),
    ]);
    let val =
        post_innertube_json_with_limit(&client, &url1, &payload, "YouTube HTTP", "test", 4096)
            .await
            .expect("503 should retry once and succeed");
    assert_eq!(val["ok"], json!(true));
    assert_eq!(hits1.load(Ordering::SeqCst), 2);
    t1.join().unwrap();

    // 2. 400 Bad Request -> fails immediately without retrying
    let (url2, hits2, t2) = spawn_mock_http(vec![("400 Bad Request", "{}".to_string())]);
    let err400 =
        post_innertube_json_with_limit(&client, &url2, &payload, "YouTube HTTP", "test", 4096)
            .await
            .expect_err("400 must fail");
    assert_eq!(err400, "YouTube HTTP 400");
    assert_eq!(hits2.load(Ordering::SeqCst), 1);
    t2.join().unwrap();

    // 3. Oversized JSON response -> rejected immediately by cap
    let oversized = format!(r#"{{"pad":"{}"}}"#, "a".repeat(2048));
    let (url3, hits3, t3) = spawn_mock_http(vec![("200 OK", oversized)]);
    let err_big =
        post_innertube_json_with_limit(&client, &url3, &payload, "YouTube HTTP", "test", 512)
            .await
            .expect_err("oversized body must fail");
    assert!(
        err_big.contains("exceeded size limit"),
        "unexpected err: {err_big}"
    );
    assert_eq!(hits3.load(Ordering::SeqCst), 1);
    t3.join().unwrap();
}

#[tokio::test]
async fn test_read_download_lines_handles_non_utf8_cr_oversize_and_throttling() {
    use std::io::Cursor;

    let mut raw: Vec<u8> = Vec::new();
    // 1. Invalid UTF-8 bytes must NOT abort reading or close the pipe
    raw.extend_from_slice(b"ffmpeg metadata \xff\xfe\x80 garbage\n");
    // 2. CR-only progress frames (like ffmpeg / yt-dlp without LF)
    raw.extend_from_slice(b"PROG:dl| 10.0% | 2.0MiB/s | 00:40\r");
    // 3. Burst within throttle interval -> intermediate 15%/25% coalesced
    raw.extend_from_slice(b"PROG:dl| 15.0% | 2.5MiB/s | 00:35\r");
    raw.extend_from_slice(b"PROG:dl| 25.0% | 3.0MiB/s | 00:30\r");
    // 4. Oversized line (> 64 bytes limit) drained cleanly without losing the next line
    raw.extend(std::iter::repeat_n(b'x', 512));
    raw.push(b'\n');
    raw.extend_from_slice(b"ERROR: non-fatal test diagnostic\n");
    // 5. 100% and PostProcessing bypass throttle and flush immediately
    raw.extend_from_slice(b"PROG:dl| 100.0% | 5.0MiB/s | 00:00\n");
    raw.extend_from_slice(b"PROG:post|started\n");

    let events = std::sync::Mutex::new(Vec::new());
    read_download_lines_with_limits(
        Some(Cursor::new(raw)),
        &|ev| events.lock().unwrap().push(ev),
        64,
        Duration::from_secs(5),
    )
    .await;

    let events = events.into_inner().unwrap();
    // Expected: Downloading(10%), ErrorLine(...), Downloading(100%), PostProcessing
    // (15% and 25% were coalesced and superseded by 100%)
    assert_eq!(events.len(), 4, "unexpected events: {events:?}");
    assert!(matches!(
        &events[0],
        DownloadEvent::Progress(DownloadStage::Downloading {
            percent: Some(p), ..
        }) if (*p - 10.0).abs() < 1e-6
    ));
    assert!(matches!(
        &events[1],
        DownloadEvent::ErrorLine(msg) if msg.contains("non-fatal test diagnostic")
    ));
    assert!(matches!(
        &events[2],
        DownloadEvent::Progress(DownloadStage::Downloading {
            percent: Some(p), ..
        }) if (*p - 100.0).abs() < 1e-6
    ));
    assert!(matches!(
        &events[3],
        DownloadEvent::Progress(DownloadStage::PostProcessing)
    ));

    // Coalesced pending progress flushes on EOF so the last update is never lost
    let tail_raw = b"PROG:dl| 10.0% | 1MiB/s | 00:50\nPROG:dl| 42.0% | 4MiB/s | 00:10\n".to_vec();
    let tail_events = std::sync::Mutex::new(Vec::new());
    read_download_lines_with_limits(
        Some(Cursor::new(tail_raw)),
        &|ev| tail_events.lock().unwrap().push(ev),
        256,
        Duration::from_secs(5),
    )
    .await;
    let tail_events = tail_events.into_inner().unwrap();
    assert_eq!(tail_events.len(), 2);
    assert!(matches!(
        &tail_events[1],
        DownloadEvent::Progress(DownloadStage::Downloading {
            percent: Some(p), ..
        }) if (*p - 42.0).abs() < 1e-6
    ));
}

#[test]
fn test_search_section_parses_video_lockup_and_ignores_playlist_lockup() {
    let sections = vec![json!({
        "itemSectionRenderer": {
            "contents": [
                {
                    "lockupViewModel": {
                        "contentId": "5C_HPTJg5ek",
                        "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
                        "metadata": {
                            "lockupMetadataViewModel": {
                                "title": { "content": "Rust in 100 Seconds" },
                                "metadata": {
                                    "contentMetadataViewModel": {
                                        "metadataRows": [
                                            { "metadataParts": [{ "text": { "content": "Fireship" } }] },
                                            { "metadataParts": [
                                                { "text": { "content": "2.8M views" } },
                                                { "text": { "content": "3 years ago" } }
                                            ]}
                                        ]
                                    }
                                }
                            }
                        }
                    }
                },
                {
                    "lockupViewModel": {
                        "contentId": "dQw4w9WgXcQ",
                        "contentType": "LOCKUP_CONTENT_TYPE_PLAYLIST",
                        "metadata": {
                            "lockupMetadataViewModel": {
                                "title": { "content": "Playlist Lockup Must Skip" }
                            }
                        }
                    }
                }
            ]
        }
    })];
    let mut seen = std::collections::HashSet::new();
    let mut videos = Vec::new();
    let mut cont = None;
    let anchor = 1_750_000_000;
    collect_section_list_items(&sections, 0, anchor, &mut seen, &mut videos, &mut cont);
    assert_eq!(videos.len(), 1);
    assert_eq!(videos[0].id, "5C_HPTJg5ek");
    assert_eq!(videos[0].channel, "Fireship");
    assert_eq!(videos[0].upload_ts, Some(anchor - 3 * 31_536_000));
}

#[test]
fn test_lockup_channel_classification_and_channel_grid_shelf_fallback() {
    let anchor = 1_750_000_000;
    let make_lockup = |id: &str, ch: &str, views: &str, age: &str| {
        json!({
            "lockupViewModel": {
                "contentId": id,
                "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
                "metadata": {
                    "lockupMetadataViewModel": {
                        "title": { "content": format!("Video by {ch}") },
                        "metadata": {
                            "contentMetadataViewModel": {
                                "metadataRows": [
                                    { "metadataParts": [{ "text": { "content": ch } }] },
                                    { "metadataParts": [
                                        { "text": { "content": views } },
                                        { "text": { "content": age } }
                                    ]}
                                ]
                            }
                        }
                    }
                }
            }
        })
    };

    let sections = vec![json!({
        "itemSectionRenderer": {
            "contents": [
                make_lockup("aaaaaaaaaaa", "The View", "1.2M views", "2 days ago"),
                make_lockup("bbbbbbbbbbb", "123 Review", "42K watching", "Streamed yesterday"),
                make_lockup("ccccccccccc", "5 Minute Crafts", "No views", "moments ago"),
                make_lockup("ddddddddddd", "24 Hours News", "500 views", "3 hours ago"),
                make_lockup("eeeeeeeeeee", "Moment", "1 view", "1 week ago"),
                make_lockup("fffffffffff", "Street View 360", "9.5K views", "Just now")
            ]
        }
    })];
    let mut seen = std::collections::HashSet::new();
    let mut videos = Vec::new();
    let mut cont = None;
    collect_section_list_items(&sections, 0, anchor, &mut seen, &mut videos, &mut cont);
    assert_eq!(videos.len(), 6);
    assert_eq!(videos[0].channel, "The View");
    assert_eq!(videos[0].view_count, Some(1_200_000));
    assert_eq!(videos[0].upload_ts, Some(anchor - 2 * 86_400));
    assert_eq!(videos[1].channel, "123 Review");
    assert!(videos[1].is_live);
    assert_eq!(videos[1].view_count, Some(42_000));
    assert_eq!(videos[2].channel, "5 Minute Crafts");
    assert_eq!(videos[2].view_count, Some(0));
    assert_eq!(videos[2].upload_ts, Some(anchor));
    assert_eq!(videos[3].channel, "24 Hours News");
    assert_eq!(videos[3].upload_ts, Some(anchor - 3 * 3_600));
    assert_eq!(videos[4].channel, "Moment");
    assert_eq!(videos[4].view_count, Some(1));
    assert_eq!(videos[5].channel, "Street View 360");
    assert_eq!(videos[5].upload_ts, Some(anchor));

    // Channel Home fallback: gridRenderer + shelfRenderer/horizontalListRenderer + gridVideoRenderer overlays
    let home_json = json!({
        "metadata": {
            "channelMetadataRenderer": {
                "title": "Legacy Channel",
                "vanityChannelUrl": "https://www.youtube.com/@LegacyChannel"
            }
        },
        "contents": {
            "twoColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "selected": true,
                        "content": {
                            "sectionListRenderer": {
                                "contents": [
                                    {
                                        "itemSectionRenderer": {
                                            "contents": [{
                                                "shelfRenderer": {
                                                    "content": {
                                                        "horizontalListRenderer": {
                                                            "items": [{
                                                                "gridVideoRenderer": {
                                                                    "videoId": "11111111111",
                                                                    "title": { "simpleText": "Shelf Video" },
                                                                    "viewCountText": { "simpleText": "12K views" },
                                                                    "publishedTimeText": { "simpleText": "4 days ago" },
                                                                    "thumbnailOverlays": [{
                                                                        "thumbnailOverlayTimeStatusRenderer": {
                                                                            "style": "DEFAULT",
                                                                            "text": { "simpleText": "14:22" }
                                                                        }
                                                                    }]
                                                                }
                                                            }]
                                                        }
                                                    }
                                                }
                                            }]
                                        }
                                    },
                                    {
                                        "itemSectionRenderer": {
                                            "contents": [{
                                                "shelfRenderer": {
                                                    "content": {
                                                        "verticalListRenderer": {
                                                            "items": [{
                                                                "videoRenderer": {
                                                                    "videoId": "33333333333",
                                                                    "title": { "simpleText": "Vertical Shelf Video" },
                                                                    "lengthText": { "simpleText": "3:21" }
                                                                }
                                                            }]
                                                        }
                                                    }
                                                }
                                            }]
                                        }
                                    },
                                    {
                                        "itemSectionRenderer": {
                                            "contents": [{
                                                "gridRenderer": {
                                                    "items": [
                                                        {
                                                            "gridVideoRenderer": {
                                                                "videoId": "22222222222",
                                                                "title": { "simpleText": "Grid Live Stream" },
                                                                "thumbnailOverlays": [{
                                                                    "thumbnailOverlayTimeStatusRenderer": {
                                                                        "style": "LIVE",
                                                                        "text": { "simpleText": "LIVE" }
                                                                    }
                                                                }]
                                                            }
                                                        },
                                                        {
                                                            "continuationItemRenderer": {
                                                                "continuationEndpoint": {
                                                                    "continuationCommand": { "token": "GRID_NEXT" }
                                                                }
                                                            }
                                                        }
                                                    ]
                                                }
                                            }]
                                        }
                                    }
                                ]
                            }
                        }
                    }
                }]
            }
        }
    });
    let home = parse_innertube_browse_response(
        &home_json,
        false,
        0,
        anchor,
        true,
        Some("@LegacyChannel"),
        None,
    )
    .unwrap();
    assert_eq!(home.videos.len(), 3);
    assert_eq!(home.videos[0].id, "11111111111");
    assert_eq!(home.videos[0].channel, "Legacy Channel");
    assert_eq!(home.videos[0].duration, "14:22");
    assert_eq!(home.videos[0].upload_ts, Some(anchor - 4 * 86_400));
    assert_eq!(home.videos[1].id, "33333333333");
    assert_eq!(home.videos[1].channel, "Legacy Channel");
    assert_eq!(home.videos[1].duration, "3:21");
    assert_eq!(home.videos[2].id, "22222222222");
    assert!(home.videos[2].is_live);
    assert_eq!(home.videos[2].duration, "LIVE");
    assert_eq!(home.continuation.as_deref(), Some("GRID_NEXT"));
}
