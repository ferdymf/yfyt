use super::*;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui_image::picker::Picker;
use tokio::sync::mpsc;

use crate::app::{AppMessage, Modal, ResolutionPurpose, Screen};
use crate::config::{AppConfig, AudioDownloadFormat, CliOutcome, VideoDownloadFormat};
use crate::models::{DownloadStage, DownloadStreamPhase, FormatOption, Video};
use crate::youtube::{DownloadKind, build_http_client};

fn make_test_app() -> App {
    let CliOutcome::Run(mut cfg) =
        AppConfig::from_args_no_default_config(["yfyt".to_string()]).unwrap()
    else {
        panic!("expected Run");
    };
    let unique = format!(
        "yfyt_ui_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos()
    );
    let tmp_base = std::env::temp_dir().join(unique);
    cfg.history_file = tmp_base.with_extension("search_history");
    cfg.watch_history_file = tmp_base.with_extension("watch_history.json");
    cfg.cookie_pref_file = tmp_base.with_extension("cookie_browser");
    let (tx, _rx) = mpsc::unbounded_channel::<AppMessage>();
    App::new(*cfg, build_http_client(), Picker::halfblocks(), tx)
}

fn render_with_areas(app: &mut App, w: u16, h: u16) -> RenderAreas {
    let backend = TestBackend::new(w, h);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut areas = RenderAreas::default();
    terminal
        .draw(|f| {
            areas = render(f, app);
        })
        .unwrap();
    areas
}

fn render_to_string(app: &mut App, w: u16, h: u16) -> String {
    let backend = TestBackend::new(w, h);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let _ = render(f, app);
        })
        .unwrap();
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..h {
        for x in 0..w {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[test]
fn test_render_all_screens_modals_and_responsive_breakpoints() {
    let mut app = make_test_app();
    app.search_input = "rust".into();
    app.search_cursor = 4;

    // 1. Search screen (wide & compact) + live URL badge detection
    let s1 = render_to_string(&mut app, 120, 32);
    assert!(s1.contains("yfyt"));
    assert!(s1.contains("Search"));
    let _s1_small = render_to_string(&mut app, 72, 20);

    app.search_input =
        "https://www.youtube.com/playlist?list=PL0vfts4VzfNiI1BsIK5u7LpPaIDKMJIDN".into();
    app.search_cursor = app.search_input.chars().count();
    let s1_pl = render_to_string(&mut app, 120, 32);
    assert!(s1_pl.contains("Playlist URL"));
    assert!(s1_pl.contains("Open Playlist"));

    // 2. ConfirmClearHistory & ConfirmClearWatchHistory modals
    app.modal = Some(Modal::ConfirmClearHistory { count: 5 });
    let s_clr = render_to_string(&mut app, 120, 32);
    assert!(s_clr.contains("Clear Search History"));
    assert!(s_clr.contains("Delete all 5 saved history entries?"));
    app.modal = Some(Modal::ConfirmClearWatchHistory { count: 3 });
    let s_clr_wh = render_to_string(&mut app, 120, 32);
    assert!(s_clr_wh.contains("Clear Watch History"));
    assert!(s_clr_wh.contains("Delete all 3 watch history entries"));
    app.modal = None;

    // 3. Browse screen with Unicode / Emoji / CJK + Watch History badge + fuzzy filter
    app.screen = Screen::Browse;
    app.browse_source = BrowseSource::Search("rust programming".into());
    app.active_query = "rust programming".into();
    app.videos = vec![
        Video {
            id: "5C_HPTJg5ek".into(),
            title: "Learn Rust Programming 🦀 日本語テスト Complete Course".into(),
            channel: "Fireship".into(),
            channel_url: None,
            duration: "2:29".into(),
            is_live: false,
            view_count: Some(2_727_698),
            views_display: "2.7M".into(),
            age_display: "5 years ago".into(),
            upload_ts: Some(1_600_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=5C_HPTJg5ek".into(),
            relevance_rank: 0,
        },
        Video {
            id: "BpPEoZW5IiY".into(),
            title: "Live Coding Rust TUI".into(),
            channel: "Live Channel".into(),
            channel_url: None,
            duration: "LIVE".into(),
            is_live: true,
            view_count: Some(1_234),
            views_display: "1.2K".into(),
            age_display: "Live now".into(),
            upload_ts: None,
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=BpPEoZW5IiY".into(),
            relevance_rank: 1,
        },
    ];
    app.watch_history
        .record_playback(&app.videos[0], Some(90.0), Some(149.0), false);
    app.filter_input = "rust".into();
    app.rebuild_filtered(None);

    // Wide split-pane (>= 100 cols)
    let s2 = render_to_string(&mut app, 120, 32);
    assert!(s2.contains("Fireship"));
    assert!(s2.contains("2.7M views"));
    assert!(s2.contains("2:29"));
    assert!(s2.contains("Resume 1:30"));

    // Standard 80-col Kitty split-pane (72..99 cols — STILL shows preview pane!)
    let s2_std = render_to_string(&mut app, 80, 24);
    assert!(s2_std.contains("rust programming"));
    assert!(s2_std.contains("2.7M views"));
    assert!(s2_std.contains('│'));

    // Very narrow (< 72 cols) compact single-column + bottom preview strip
    let s2_narrow = render_to_string(&mut app, 64, 22);
    assert!(s2_narrow.contains("2.7M views"));

    // Ultra-compact (< 16 rows)
    let _s2_tiny = render_to_string(&mut app, 64, 12);

    // 4. Resolution picker modal with Resume row
    let vid = app.videos[0].clone();
    app.modal = Some(Modal::Resolution {
        req_id: 1,
        video: vid.clone(),
        purpose: ResolutionPurpose::Play,
        loading: false,
        loading_msg: String::new(),
        used_cookies: None,
        resume_secs: Some(90.0),
        resume_enabled: true,
        from_url_timestamp: false,
        options: vec![FormatOption::best_auto(), FormatOption::for_height(1080)],
        selected: 1,
        scroll: 0,
        task: None,
    });
    let s3 = render_to_string(&mut app, 120, 32);
    assert!(s3.contains("Resolution ❯"));
    assert!(s3.contains("1080p  · Full HD"));
    assert!(s3.contains("Resumes at 1:30"));
    assert!(s3.contains("[0] From 0:00"));

    // 5. Download progress modal with braille bar + Video stream phase + top-bar Progress Pill
    app.downloads.push(DownloadJob {
        id: 1,
        video: vid.clone(),
        kind: DownloadKind::Video {
            format: "best".into(),
            label: "1080p  · Full HD".into(),
            container: VideoDownloadFormat::Mkv,
        },
        used_cookies: None,
        stage: DownloadStage::Downloading {
            percent: Some(62.5),
            downloaded: Some("25.0MiB".into()),
            speed: "12.4MiB/s".into(),
            eta: "00:08".into(),
            phase: Some(DownloadStreamPhase::Video),
        },
        display_percent: None,
        cancelling: false,
        finished_msg: None,
        last_error: None,
        cancel_tx: None,
        task: None,
    });
    app.modal = Some(Modal::Download {
        selected: 0,
        scroll: 0,
    });
    let s4 = render_to_string(&mut app, 120, 32);
    assert!(s4.contains("Video"));
    assert!(s4.contains("62.5%"));
    assert!(s4.contains("12.4MiB/s"));
    assert!(s4.contains('⣿'));
    assert!(s4.contains("Background"));
    assert!(s4.contains("↓ 63%"));

    // 6. Cookie consent modal (age-restricted video)
    app.modal = Some(Modal::CookieConsent {
        action: crate::app::PendingCookieAction::Resolution {
            video: vid,
            purpose: ResolutionPurpose::Play,
            resume_enabled: true,
        },
        reason: "This video is age-restricted and requires an age-verified YouTube account.".into(),
        error_note: None,
        browsers: vec![
            crate::cookies::DetectedBrowser {
                label: "Firefox".into(),
                spec: "firefox".into(),
                note: "recommended",
            },
            crate::cookies::DetectedBrowser {
                label: "Brave".into(),
                spec: "brave".into(),
                note: "may use keyring",
            },
        ],
        selected: 0,
        scroll: 0,
        has_saved_pref: false,
    });
    let s5 = render_to_string(&mut app, 100, 28);
    assert!(s5.contains("Age-Restricted"));
    assert!(s5.contains("Firefox"));
    assert!(s5.contains("Remember"));

    // 7. Quick Help overlay (wide 2-column & compact 1-column scrollable)
    app.modal = Some(Modal::Help { scroll: 0 });
    let s6_wide = render_to_string(&mut app, 120, 32);
    assert!(s6_wide.contains("Quick Help & Shortcuts"));
    assert!(s6_wide.contains("Browse & Playback"));
    assert!(s6_wide.contains("Watch History & Resume"));
    assert!(s6_wide.contains("Search & Direct URLs"));
    assert_eq!(app.help_max_scroll, 0);

    let s6_compact = render_to_string(&mut app, 80, 20);
    assert!(s6_compact.contains("Quick Help & Shortcuts"));
    assert!(s6_compact.contains("Scroll"));
    assert!(app.help_max_scroll > 0);
    let _ = std::fs::remove_file(&app.config.watch_history_file);

    // 8. Horizontal scroll window keeps long inputs & Unicode cursors visible
    let (vis, col) = visible_input_window("abcdefghijklmnopqrstuvwxyz", 26, 10);
    assert_eq!(vis, "qrstuvwxyz");
    assert_eq!(col, 10);
    let (vis2, col2) = visible_input_window("🦀rust🦀", 3, 5);
    assert_eq!(col2, 4); // 🦀(2) + r(1) + u(1)
    assert!(UnicodeWidthStr::width(vis2.as_str()) <= 5);
    // Never start visible slice on an orphaned zero-width combining accent
    let (vis3, _) = visible_input_window("e\u{0301}abcdefghij", 12, 8);
    assert!(
        !vis3.starts_with('\u{0301}'),
        "visible slice must not start with orphaned combining mark"
    );

    // 9. Responsive footer keeps Help & Esc visible even on 80-col terminals,
    // swaps [?] -> [F1] when filter is non-empty, and hides [Ctrl+L] More without continuation
    app.modal = None;
    app.screen = Screen::Browse;
    app.continuation = None;
    app.filter_input.clear();
    let browse_80 = render_to_string(&mut app, 80, 24);
    assert!(browse_80.contains("[?] Help"));
    assert!(browse_80.contains("[Esc] Search"));
    assert!(!browse_80.contains("[Ctrl+L] More"));

    app.filter_input = "rust".into();
    let browse_80_filtered = render_to_string(&mut app, 80, 24);
    assert!(browse_80_filtered.contains("[F1] Help"));
    assert!(browse_80_filtered.contains("[Esc] Clear"));

    // 10. Plain icon mode renders clean ASCII/Unicode metadata with zero Nerd Font PUA glyphs
    app.filter_input.clear();
    app.config.nerd_icons = false;
    let browse_plain = render_to_string(&mut app, 120, 32);
    assert!(!browse_plain.contains('󰀓'));
    assert!(!browse_plain.contains('󰔛'));
    assert!(!browse_plain.contains('󰈈'));
    assert!(!browse_plain.contains('󰃰'));
    assert!(browse_plain.contains("@  Fireship"));

    // 11. Compact 1-column Help modal includes Direct URLs info & tiny terminal never panics
    app.modal = Some(Modal::Help { scroll: 99 });
    let help_1col_bottom = render_to_string(&mut app, 72, 20);
    assert!(help_1col_bottom.contains("Direct URLs:"));
    let _tiny = render_to_string(&mut app, 24, 8);
}

#[test]
fn test_render_background_download_pill_and_multi_modal() {
    let mut app = make_test_app();
    let v1 = Video {
        id: "11111111111".into(),
        title: "Rust Async Deep Dive".into(),
        channel: "Fireship".into(),
        channel_url: None,
        duration: "12:00".into(),
        is_live: false,
        view_count: Some(50_000),
        views_display: "50.0K".into(),
        age_display: "2 days ago".into(),
        upload_ts: Some(1_700_000_000),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=11111111111".into(),
        relevance_rank: 0,
    };
    let v2 = Video {
        id: "22222222222".into(),
        title: "Lofi Beats Study Mix".into(),
        channel: "ChilledCow".into(),
        channel_url: None,
        duration: "45:00".into(),
        is_live: false,
        view_count: Some(100_000),
        views_display: "100.0K".into(),
        age_display: "1 week ago".into(),
        upload_ts: Some(1_701_000_000),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=22222222222".into(),
        relevance_rank: 1,
    };
    app.screen = Screen::Browse;
    app.browse_source = BrowseSource::Search("rust programming".into());
    app.videos = vec![v1.clone(), v2.clone()];
    app.rebuild_filtered(None);

    // Active background download renders clickable Progress Pill on both 80 & 120 cols
    app.downloads.push(DownloadJob {
        id: 2,
        video: v2.clone(),
        kind: DownloadKind::Audio {
            format: AudioDownloadFormat::Mp3,
        },
        used_cookies: None,
        stage: DownloadStage::Downloading {
            percent: Some(64.0),
            downloaded: Some("8.0MiB".into()),
            speed: "5.2MiB/s".into(),
            eta: "00:09".into(),
            phase: Some(DownloadStreamPhase::Audio),
        },
        display_percent: None,
        cancelling: false,
        finished_msg: None,
        last_error: None,
        cancel_tx: None,
        task: None,
    });

    let mut areas_80 = RenderAreas::default();
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            areas_80 = render(f, &mut app);
        })
        .unwrap();
    assert!(
        areas_80.download_pill_area.width > 0,
        "Progress Pill must remain visible and clickable at 80 cols"
    );
    let s_80 = render_to_string(&mut app, 80, 24);
    assert!(s_80.contains("↓ 64%"));

    let s_120 = render_to_string(&mut app, 120, 32);
    assert!(s_120.contains("↓ 64%"));
    assert!(s_120.contains("5.2MiB/s"));
    assert!(s_120.contains("[Ctrl+T]"));

    // Second download -> multi-job pill & multi-downloads modal
    app.downloads.push(DownloadJob {
        id: 1,
        video: v1.clone(),
        kind: DownloadKind::Video {
            format: "best".into(),
            label: "1080p  · Full HD".into(),
            container: VideoDownloadFormat::Mkv,
        },
        used_cookies: None,
        stage: DownloadStage::PostProcessing,
        display_percent: None,
        cancelling: false,
        finished_msg: Some((
            ToastKind::Ok,
            "Saved: Rust Async.mkv → ~/Videos/yfyt".into(),
        )),
        last_error: None,
        cancel_tx: None,
        task: None,
    });
    app.modal = Some(Modal::Download {
        selected: 0,
        scroll: 0,
    });
    let s_multi = render_to_string(&mut app, 100, 28);
    assert!(s_multi.contains("Downloads · 1 active · 1 done"));
    assert!(s_multi.contains("Lofi Beats Study Mix"));
    assert!(s_multi.contains("Rust Async Deep Dive"));
    assert!(s_multi.contains("Clear done"));

    // ConfirmQuitDownloads modal renders cleanly
    app.modal = Some(Modal::ConfirmQuitDownloads { active_count: 1 });
    let s_quit = render_to_string(&mut app, 90, 24);
    assert!(s_quit.contains("Active Downloads"));
    assert!(s_quit.contains("1 active download will be cancelled"));
    assert!(s_quit.contains("Quit & cancel"));

    // Unseen finished pill counts ONLY succeeded (ToastKind::Ok) jobs, not cancelled (Warn) jobs
    app.modal = None;
    app.downloads.remove(0);
    app.downloads.push(DownloadJob {
        id: 3,
        video: v2.clone(),
        kind: DownloadKind::Audio {
            format: AudioDownloadFormat::Mp3,
        },
        used_cookies: None,
        stage: DownloadStage::Starting,
        display_percent: None,
        cancelling: false,
        finished_msg: Some((
            ToastKind::Warn,
            "Audio download cancelled. Partial files removed.".into(),
        )),
        last_error: None,
        cancel_tx: None,
        task: None,
    });
    app.downloads_unseen_done = true;
    let s_done = render_to_string(&mut app, 120, 32);
    assert!(s_done.contains("↓ 1 done"));
    assert!(!s_done.contains("↓ 2 done"));

    // Unknown-total-size / livestream download renders live transferred bytes without fake 0.0%
    app.downloads.clear();
    app.downloads.push(DownloadJob {
        id: 4,
        video: v1,
        kind: DownloadKind::Video {
            format: "best".into(),
            label: "720p".into(),
            container: VideoDownloadFormat::Mkv,
        },
        used_cookies: None,
        stage: DownloadStage::Downloading {
            percent: None,
            downloaded: Some("42.3MiB".into()),
            speed: "5.2MiB/s".into(),
            eta: "--:--".into(),
            phase: Some(DownloadStreamPhase::Video),
        },
        display_percent: None,
        cancelling: false,
        finished_msg: None,
        last_error: None,
        cancel_tx: None,
        task: None,
    });
    app.modal = Some(Modal::Download {
        selected: 0,
        scroll: 0,
    });
    let s_unknown = render_to_string(&mut app, 110, 28);
    assert!(s_unknown.contains("↓ 42.3MiB"));
    assert!(s_unknown.contains("5.2MiB/s"));
    assert!(!s_unknown.contains("0.0%"));

    let _ = std::fs::remove_file(&app.config.watch_history_file);
}

#[test]
fn test_grapheme_widths_non_overflow_and_search_empty_enter_hint() {
    // 1. Grapheme-safe truncation & highlighted padding never split VS16, ZWJ, flags, or accents
    let vs16_title = "🔥 TOP 10 LAGU ❤️ TERBARU 2026‼️ 👨‍💻 🇮🇩";
    for max_w in 1..=45 {
        let clipped = truncate_width(vs16_title, max_w);
        assert!(
            display_width(&clipped) <= max_w,
            "truncate_width({max_w}) overflowed: {:?} (w={})",
            clipped,
            display_width(&clipped)
        );
        // Must never leave a dangling ZWJ or orphan Regional Indicator half-flag before '…'
        assert!(
            !clipped.contains("\u{200D}…"),
            "dangling ZWJ before ellipsis at max_w={max_w}: {clipped:?}"
        );
        assert!(
            !clipped.ends_with("🇮…"),
            "split flag emoji at max_w={max_w}: {clipped:?}"
        );

        let spans = render_highlighted_padded_title(
            vs16_title,
            max_w,
            &[0, 3, 4, 15, 16, 20],
            Style::default(),
            Style::default().add_modifier(Modifier::UNDERLINED),
        );
        let total_span_w: usize = spans
            .iter()
            .map(|s| display_width(s.content.as_ref()))
            .sum();
        assert_eq!(
            total_span_w, max_w,
            "highlighted padded title width must equal max_w={max_w}, got {total_span_w} ({spans:?})"
        );
    }

    // 2. visible_input_window computes grapheme-accurate cursor column for VS16 & ZWJ inputs
    let (vis_vs16, col_vs16) = visible_input_window("❤️ab", 2, 10);
    assert_eq!(vis_vs16, "❤️ab");
    assert_eq!(col_vs16, 2, "cursor right after '❤️' must be at col 2");
    let (vis_zwj, col_zwj) = visible_input_window("👨‍💻ok", 3, 10);
    assert_eq!(vis_zwj, "👨‍💻ok");
    assert_eq!(col_zwj, 2, "cursor right after '👨‍💻' must be at col 2");

    // 3. Browse split-pane divider '│' stays 100% intact across widths with VS16/ZWJ/CJK titles,
    // and switching Search -> Browse -> Video 0 -> Video 1 -> Search leaves ZERO stray letters.
    let mut app = make_test_app();
    app.videos = vec![
        Video {
            id: "aaaaaaaaaaa".into(),
            title: "🔥 LIVE ❤️ SPECIAL ‼️ EXTRA LONG THREE LINE PREVIEW TITLE WITH EMOJI 👨‍💻 🇮🇩 AND JAPANESE 日本語テスト 2026".into(),
            channel: "SuperLongChannelNameWithEmoji ❤️ ‼️ 2026".into(),
            channel_url: None,
            duration: "10:59:12".into(),
            is_live: false,
            view_count: Some(9_876_543),
            views_display: "9.9M".into(),
            age_display: "Streamed 11 months ago".into(),
            upload_ts: Some(1_710_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=aaaaaaaaaaa".into(),
            relevance_rank: 0,
        },
        Video {
            id: "bbbbbbbbbbb".into(),
            title: "Short".into(),
            channel: "Ch".into(),
            channel_url: None,
            duration: "1:05".into(),
            is_live: false,
            view_count: Some(10),
            views_display: "10".into(),
            age_display: "Today".into(),
            upload_ts: Some(1_700_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=bbbbbbbbbbb".into(),
            relevance_rank: 1,
        },
    ];
    app.watch_history
        .record_playback(&app.videos[0], Some(600.0), Some(3600.0), false);
    app.browse_source = BrowseSource::Search("lofi ❤️".into());
    app.rebuild_filtered(None);

    // Empty Search with populated videos MUST advertise [Enter] Quit and [Esc] Back
    app.screen = Screen::Search;
    app.search_input.clear();
    let search_s = render_to_string(&mut app, 100, 28);
    assert!(search_s.contains("[Enter] Quit"));
    assert!(search_s.contains("[Esc] Back"));

    // Verify split-pane border integrity & clean frame switching on 72, 80, 100, 120 cols
    for (w, h) in [(72u16, 20u16), (80, 24), (100, 28), (120, 32)] {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();

        // Frame 1: Search
        app.screen = Screen::Search;
        terminal
            .draw(|f| {
                let _ = render(f, &mut app);
            })
            .unwrap();

        // Frame 2: Browse Video 0 (long 3-line VS16/ZWJ/CJK title)
        app.screen = Screen::Browse;
        app.selected = 0;
        terminal
            .draw(|f| {
                let _ = render(f, &mut app);
            })
            .unwrap();
        let buf0 = terminal.backend().buffer();
        let border_x = (2..h - 2)
            .filter_map(|y| (0..w).find(|&x| buf0[(x, y)].symbol() == "│"))
            .next()
            .expect("split-pane border must exist");
        for y in 2..h - 2 {
            assert_eq!(
                buf0[(border_x, y)].symbol(),
                "│",
                "left list overflowed into border at {w}x{h} row {y}"
            );
        }

        // Frame 3: Browse Video 1 (short 1-line title) — preview pane must contain ZERO leftover text from Video 0!
        app.selected = 1;
        terminal
            .draw(|f| {
                let _ = render(f, &mut app);
            })
            .unwrap();
        let buf1 = terminal.backend().buffer();
        let mut preview_text = String::new();
        for y in 2..h - 2 {
            for x in (border_x + 1)..w {
                preview_text.push_str(buf1[(x, y)].symbol());
            }
            preview_text.push('\n');
        }
        assert!(preview_text.contains("Short"));
        assert!(
            !preview_text.contains("EXTRA LONG"),
            "stale preview title leaked on {w}x{h}: {preview_text}"
        );
        assert!(
            !preview_text.contains("Streamed 11"),
            "stale preview metadata leaked on {w}x{h}: {preview_text}"
        );
        assert!(
            !preview_text.contains("Resume 10:00"),
            "stale watch status leaked on {w}x{h}: {preview_text}"
        );
    }

    // Narrow & tiny terminals never panic across all screens
    for (w, h) in [(60u16, 18u16), (40, 14), (24, 8)] {
        app.screen = Screen::Browse;
        let _ = render_to_string(&mut app, w, h);
        app.screen = Screen::Search;
        let _ = render_to_string(&mut app, w, h);
    }

    let _ = std::fs::remove_file(&app.config.watch_history_file);
}

#[test]
fn test_queued_download_and_retry_hint_render() {
    let mut app = make_test_app();
    let v = Video {
        id: "5C_HPTJg5ek".into(),
        title: "Rust in 100 Seconds".into(),
        channel: "Fireship".into(),
        channel_url: Some("https://www.youtube.com/@Fireship/videos".into()),
        duration: "2:35".into(),
        is_live: false,
        view_count: Some(1_000_000),
        views_display: "1.0M".into(),
        age_display: "2y ago".into(),
        upload_ts: Some(1_700_000_000),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=5C_HPTJg5ek".into(),
        relevance_rank: 0,
    };
    app.screen = Screen::Browse;
    app.videos = vec![v.clone()];
    app.rebuild_filtered(None);
    app.downloads.push(DownloadJob {
        id: 1,
        video: v,
        kind: DownloadKind::Audio {
            format: AudioDownloadFormat::Mp3,
        },
        used_cookies: None,
        stage: DownloadStage::Queued,
        display_percent: None,
        cancelling: false,
        finished_msg: None,
        last_error: None,
        cancel_tx: None,
        task: None,
    });

    // Top-bar pill shows Queued when alone
    let browse_out = render_to_string(&mut app, 110, 26);
    assert!(
        browse_out.contains("Queued"),
        "pill should show Queued: {browse_out}"
    );

    // Single Downloads modal shows queued waiting status
    app.modal = Some(Modal::Download {
        selected: 0,
        scroll: 0,
    });
    let modal_out = render_to_string(&mut app, 110, 26);
    assert!(
        modal_out.contains("Queued"),
        "modal should show Queued: {modal_out}"
    );

    // Failed job renders [R] Retry hint
    app.downloads[0].finished_msg = Some((ToastKind::Err, "Download failed (exit: 1).".into()));
    app.downloads[0].last_error = Some("ERROR: connection reset".into());
    let fail_out = render_to_string(&mut app, 110, 26);
    assert!(
        fail_out.contains("[R]"),
        "failed modal should show [R] Retry: {fail_out}"
    );
    assert!(
        fail_out.contains("Retry"),
        "failed modal should show Retry: {fail_out}"
    );

    let _ = std::fs::remove_file(&app.config.watch_history_file);
}

#[test]
fn test_actions_modal_and_streamlined_footers_render() {
    let mut app = make_test_app();
    let v = Video {
        id: "5C_HPTJg5ek".into(),
        title: "Learn Rust Programming 🦀 Complete Guide".into(),
        channel: "Fireship".into(),
        channel_url: Some("https://www.youtube.com/@Fireship/videos".into()),
        duration: "2:35".into(),
        is_live: false,
        view_count: Some(1_000_000),
        views_display: "1.0M".into(),
        age_display: "2y ago".into(),
        upload_ts: Some(1_700_000_000),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=5C_HPTJg5ek".into(),
        relevance_rank: 0,
    };
    app.history.add("rust tutorial");
    app.watch_history
        .record_playback(&v, Some(90.0), Some(155.0), false);

    // 1. Search screen avoids duplicate [↓/↑] and [Ctrl+X] hints across Recent header & bottom bar
    app.screen = Screen::Search;
    let search_100 = render_to_string(&mut app, 100, 28);
    let lines: Vec<&str> = search_100.lines().collect();
    let recent_hdr = lines
        .iter()
        .find(|l| l.contains("Recent"))
        .expect("Recent header");
    assert!(
        !recent_hdr.contains("[↓/↑]"),
        "Recent header must not duplicate [↓/↑]: {recent_hdr}"
    );
    let footer = lines.last().copied().unwrap_or("");
    assert!(
        !footer.contains("[Ctrl+X]"),
        "Search bottom bar must not duplicate [Ctrl+X]: {footer}"
    );

    // 2. Browse 80-col footer cleanly fits ALL 5 hints: Actions, History, Sort, Help, Search
    app.screen = Screen::Browse;
    app.browse_source = BrowseSource::Search("rust".into());
    app.videos = vec![v.clone()];
    app.rebuild_filtered(None);
    let browse_80 = render_to_string(&mut app, 80, 24);
    assert!(browse_80.contains("[Enter] Actions"));
    assert!(browse_80.contains("[Ctrl+H] History"));
    assert!(browse_80.contains("[Ctrl+O] Sort"));
    assert!(browse_80.contains("[?] Help"));
    assert!(browse_80.contains("[Esc] Search"));

    // 3. Actions modal renders cleanly, populates clickable RenderAreas & [0] resume toggle row
    app.modal = Some(Modal::Actions {
        video: v,
        items: vec![
            VideoAction::Play,
            VideoAction::PlayAudio,
            VideoAction::DownloadVideo,
            VideoAction::DownloadAudio,
            VideoAction::CopyUrl,
            VideoAction::OpenChannel,
        ],
        selected: 0,
        scroll: 0,
        resume_secs: Some(90.0),
        resume_enabled: true,
        from_url_timestamp: false,
    });
    let mut areas = RenderAreas::default();
    let backend = TestBackend::new(100, 28);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            areas = render(f, &mut app);
        })
        .unwrap();
    assert!(areas.actions_modal_area.width >= 36);
    assert_eq!(areas.actions_list_area.height, 6);
    assert_eq!(areas.actions_scroll_offset, 0);
    assert_eq!(areas.modal_resume_area.height, 1);

    let actions_str = render_to_string(&mut app, 100, 28);
    assert!(actions_str.contains("Actions ❯"));
    assert!(actions_str.contains("Resumes at 1:30"));
    assert!(actions_str.contains("[0] From 0:00"));
    assert!(actions_str.contains("Resume Video (1:30)"));
    assert!(actions_str.contains("Resume Audio (1:30)"));
    assert!(actions_str.contains("Download Video (MKV)"));
    assert!(actions_str.contains("Download Audio (MP3)"));
    assert!(actions_str.contains("Copy URL"));
    assert!(actions_str.contains("Open Channel · Fireship"));
    assert!(actions_str.contains("[Ctrl+G]"));

    // Toggling resume off flips Actions labels cleanly to 0:00
    if let Some(Modal::Actions { resume_enabled, .. }) = &mut app.modal {
        *resume_enabled = false;
    }
    let actions_zero = render_to_string(&mut app, 100, 28);
    assert!(actions_zero.contains("Starting from 0:00"));
    assert!(actions_zero.contains("[0] Resume"));
    assert!(actions_zero.contains("Play Video"));
    assert!(actions_zero.contains("Play Audio Only"));

    // Short terminal height activates stable modal scrolling + subtle overflow counter
    if let Some(Modal::Actions { selected, .. }) = &mut app.modal {
        *selected = 5;
    }
    let short_bottom = render_to_string(&mut app, 60, 11);
    assert!(
        short_bottom.contains("6/6"),
        "overflowing Actions modal should render counter: {short_bottom}"
    );
    let scroll_at_5 = match app.modal {
        Some(Modal::Actions { scroll, .. }) => scroll,
        _ => 0,
    };
    assert!(scroll_at_5 > 0);
    // Moving selection up by 1 while still inside viewport must NOT jump scroll backward
    if let Some(Modal::Actions { selected, .. }) = &mut app.modal {
        *selected = 4;
    }
    let _ = render_to_string(&mut app, 60, 11);
    assert_eq!(
        match app.modal {
            Some(Modal::Actions { scroll, .. }) => scroll,
            _ => 999,
        },
        scroll_at_5,
        "moving up within visible modal viewport must preserve stable scroll offset"
    );

    // Narrow & tiny terminals render Actions modal without clipping or panic
    let narrow_36 = render_to_string(&mut app, 40, 14);
    assert!(
        narrow_36.contains("[Esc] Back"),
        "minimum-width Actions modal must fit narrow footer cleanly: {narrow_36}"
    );
    let _tiny = render_to_string(&mut app, 24, 8);
    // Tiny terminal height with Resume row (inner.height == 4, extra_h == 1) skips list hitbox cleanly
    let tiny_areas = render_with_areas(&mut app, 50, 8);
    assert_eq!(tiny_areas.actions_list_area.height, 0);

    // 4. Custom download formats reflect in Actions menu & Browse back-stack shows [Esc] Back
    app.modal = None;
    app.config.video_format = VideoDownloadFormat::Mp4;
    app.config.audio_format = AudioDownloadFormat::Opus;
    app.browse_back_stack.push(crate::app::BrowseSnapshot {
        browse_source: BrowseSource::Search("prev".into()),
        active_query: "prev".into(),
        videos: app.videos.clone(),
        continuation: None,
        sort_mode: crate::models::SortMode::Newest,
        filter_input: String::new(),
        selected_video_id: None,
        selected: 0,
        scroll_offset: 0,
    });
    let browse_back = render_to_string(&mut app, 80, 24);
    assert!(browse_back.contains("[Esc] Back"));

    // 5. Quick Help reflects configured download formats & Esc back navigation
    app.modal = Some(Modal::Help { scroll: 0 });
    let help_str = render_to_string(&mut app, 110, 30);
    assert!(help_str.contains("Download video (MP4)"));
    assert!(help_str.contains("Download audio (OPUS)"));
    assert!(help_str.contains("Clear filter / back / search"));

    // 6. Resolution loading footer matches --audio mode's actual Enter action
    app.config.mode = LaunchMode::Audio;
    app.modal = Some(Modal::Resolution {
        req_id: 1,
        video: app.videos[0].clone(),
        purpose: ResolutionPurpose::Play,
        loading: true,
        loading_msg: "Fetching available formats...".into(),
        used_cookies: None,
        resume_secs: None,
        resume_enabled: false,
        from_url_timestamp: false,
        options: vec![
            crate::models::FormatOption::audio_only(),
            crate::models::FormatOption::best_auto(),
        ],
        selected: 0,
        scroll: 0,
        task: None,
    });
    let loading_audio = render_to_string(&mut app, 100, 28);
    assert!(loading_audio.contains("[Enter] Audio only"));

    // Tiny terminal height with Resume row on Resolution modal skips list hitbox cleanly
    if let Some(Modal::Resolution {
        loading,
        resume_secs,
        resume_enabled,
        ..
    }) = &mut app.modal
    {
        *loading = false;
        *resume_secs = Some(90.0);
        *resume_enabled = true;
    }
    let tiny_res_areas = render_with_areas(&mut app, 50, 8);
    assert_eq!(tiny_res_areas.modal_list_area.height, 0);

    let _ = std::fs::remove_file(&app.config.history_file);
    let _ = std::fs::remove_file(&app.config.watch_history_file);
}

#[test]
fn test_render_shimmer_spans_preserves_text_coalesces_and_sweeps() {
    assert!(render_shimmer_spans("", 0, false).is_empty());

    // Preserves ASCII, CJK, and emoji grapheme clusters intact while keeping span counts compact
    // with pure luminance transitions (no BOLD weight jitter).
    let sample = "Searching \"音楽 🎵 lofi\"...";
    let mut saw_primary_white = false;
    let mut saw_primary_gray = false;
    let mut saw_subtle_white = false;
    let mut saw_any_bold = false;

    for tick in 0..90 {
        let primary = render_shimmer_spans(sample, tick, false);
        assert!(
            primary.len() <= 5,
            "shimmer should coalesce identical adjacent styles, got {} spans at tick {tick}",
            primary.len()
        );
        let rejoined: String = primary.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(rejoined, sample);
        if primary.iter().any(|s| s.style.fg == Some(Color::White)) {
            saw_primary_white = true;
        }
        if primary.iter().any(|s| s.style.fg == Some(Color::Gray)) {
            saw_primary_gray = true;
        }
        if primary
            .iter()
            .any(|s| s.style.add_modifier.contains(Modifier::BOLD))
        {
            saw_any_bold = true;
        }

        let subtle = render_shimmer_spans(sample, tick, true);
        assert!(subtle.len() <= 5);
        let rejoined_sub: String = subtle.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(rejoined_sub, sample);
        if subtle.iter().any(|s| s.style.fg == Some(Color::White)) {
            saw_subtle_white = true;
        }
        if subtle
            .iter()
            .any(|s| s.style.add_modifier.contains(Modifier::BOLD))
        {
            saw_any_bold = true;
        }
    }

    assert!(
        saw_primary_white && saw_primary_gray,
        "primary shimmer must sweep a smooth Gray -> White highlight"
    );
    assert!(
        saw_subtle_white,
        "subtle shimmer must sweep a clean white highlight"
    );
    assert!(
        !saw_any_bold,
        "Solid Orbit shimmer must avoid BOLD to prevent font-weight jitter"
    );

    // End-to-end UI rendering: Solid Orbit ring glyph & smoothed download progress bar/pill
    let mut app = make_test_app();
    app.is_searching = true;
    app.active_query = "lofi".into();
    app.reset_animation_phase();
    let search_out = render_to_string(&mut app, 100, 24);
    assert!(
        search_out.contains("⣾"),
        "Search loading must render Solid Orbit ring: {search_out}"
    );
    app.is_searching = false;

    let vid = Video {
        id: "5C_HPTJg5ek".into(),
        title: "Solid Orbit Test Video".into(),
        channel: "Channel".into(),
        channel_url: None,
        duration: "3:00".into(),
        is_live: false,
        view_count: Some(1_000),
        views_display: "1.0K".into(),
        age_display: "1 day ago".into(),
        upload_ts: Some(1_700_000_000),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=5C_HPTJg5ek".into(),
        relevance_rank: 0,
    };
    app.downloads.push(DownloadJob {
        id: 7,
        video: vid,
        kind: DownloadKind::Audio {
            format: AudioDownloadFormat::Mp3,
        },
        used_cookies: None,
        stage: DownloadStage::Downloading {
            percent: Some(50.0),
            downloaded: Some("5.0MiB".into()),
            speed: "4.0MiB/s".into(),
            eta: "00:05".into(),
            phase: None,
        },
        display_percent: Some(32.5),
        cancelling: false,
        finished_msg: None,
        last_error: None,
        cancel_tx: None,
        task: None,
    });
    app.modal = Some(Modal::Download {
        selected: 0,
        scroll: 0,
    });
    let dl_out = render_to_string(&mut app, 110, 28);
    assert!(
        dl_out.contains("32.5%"),
        "Download modal should render smoothed display_percent (32.5%): {dl_out}"
    );
    assert!(
        dl_out.contains("↓ 33%"),
        "Top-bar pill should render smoothed display_percent (33%): {dl_out}"
    );
    assert!(
        dl_out.contains("⣾"),
        "Active download pill should render Solid Orbit ring: {dl_out}"
    );

    let _ = std::fs::remove_file(&app.config.history_file);
    let _ = std::fs::remove_file(&app.config.watch_history_file);
}
