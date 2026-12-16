use super::*;
use crate::config::{AudioDownloadFormat, CliOutcome, VideoDownloadFormat};
use crate::youtube::build_http_client;

fn make_app_with_history(entries: &[&str]) -> (App, std::path::PathBuf) {
    let tmp = std::env::temp_dir().join(format!(
        "yfyt_app_hist_{}_{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos()
    ));
    let CliOutcome::Run(mut cfg) = AppConfig::from_args_no_default_config(["yfyt".into()]).unwrap()
    else {
        panic!();
    };
    cfg.history_file = tmp.clone();
    cfg.watch_history_file = tmp.with_extension("watch_history.json");
    cfg.cookie_pref_file = tmp.with_extension("cookie_browser");
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new(*cfg, build_http_client(), Picker::halfblocks(), tx);
    for &e in entries.iter().rev() {
        app.history.add(e);
    }
    (app, tmp)
}

#[test]
fn test_history_down_up_direction_and_delete() {
    let (mut app, tmp) = make_app_with_history(&["alpha", "beta", "gamma"]);
    // Initial: nothing selected
    assert_eq!(app.hist_idx, None);

    // Down moves visually downward: None -> 0 ("alpha") -> 1 ("beta")
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.hist_idx, Some(0));
    assert_eq!(app.search_input, "alpha");

    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.hist_idx, Some(1));
    assert_eq!(app.search_input, "beta");

    // Ctrl+X deletes "beta", keeping cursor cleanly on next item ("gamma")
    app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
    assert_eq!(app.history.entries(), &["alpha", "gamma"]);
    assert_eq!(app.hist_idx, Some(1));
    assert_eq!(app.search_input, "gamma");

    // Up moves visually upward: 1 ("gamma") -> 0 ("alpha") -> None ("")
    app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(app.hist_idx, Some(0));
    assert_eq!(app.search_input, "alpha");

    app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(app.hist_idx, None);
    assert_eq!(app.search_input, "");

    // Ctrl+K -> ConfirmClearHistory -> 'y' clears all
    app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert!(matches!(
        app.modal,
        Some(Modal::ConfirmClearHistory { count: 2 })
    ));
    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert!(app.modal.is_none());
    assert!(app.history.entries().is_empty());

    let _ = std::fs::remove_file(tmp);
}

#[test]
fn test_filtered_history_delete_key_and_browse_sort_filter() {
    let (mut app, tmp) = make_app_with_history(&["rust async", "python tips", "rust tui"]);

    // Type "rust" -> visible history filters to ["rust async", "rust tui"]
    for c in "rust".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    assert_eq!(app.visible_history(), vec!["rust async", "rust tui"]);

    // Tab accepts Fish-style ghost suggestion ("rust async")
    app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.search_input, "rust async");
    assert_eq!(app.hist_idx, None);

    // Ctrl+U clears input, then type "rust", press Down twice to step filtered list
    app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert_eq!(app.search_input, "");
    for c in "rust".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.search_input, "rust async");
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.search_input, "rust tui");

    // Delete at end of line deletes selected history entry ("rust tui")
    app.handle_key(KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE));
    assert_eq!(app.history.entries(), &["rust async", "python tips"]);
    assert_eq!(app.search_input, "rust async");

    // Left arrow moves cursor inside text -> Delete deletes 1 char, NOT history
    app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE));
    assert_eq!(app.search_input, "rust asyn");
    assert_eq!(app.history.entries(), &["rust async", "python tips"]);

    // Browse screen: sort preserves selected video ID + Esc clears filter before leaving
    app.screen = Screen::Browse;
    app.videos = vec![
        Video {
            id: "aaaaaaaaaaa".into(),
            title: "Old Popular Video".into(),
            channel: "ChA".into(),
            channel_url: None,
            duration: "5:00".into(),
            is_live: false,
            view_count: Some(9_000_000),
            views_display: "9.0M".into(),
            age_display: "3 years ago".into(),
            upload_ts: Some(1_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=aaaaaaaaaaa".into(),
            relevance_rank: 0,
        },
        Video {
            id: "bbbbbbbbbbb".into(),
            title: "Brand New Video".into(),
            channel: "ChB".into(),
            channel_url: None,
            duration: "2:00".into(),
            is_live: false,
            view_count: Some(500),
            views_display: "500".into(),
            age_display: "Today".into(),
            upload_ts: Some(2_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=bbbbbbbbbbb".into(),
            relevance_rank: 1,
        },
    ];
    app.rebuild_filtered(None);
    // Default sort = Newest -> "bbbbbbbbbbb" first
    assert_eq!(app.selected_video().unwrap().id, "bbbbbbbbbbb");

    // Ctrl+O -> Relevance (preserves selection on "bbbbbbbbbbb"!)
    app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    assert_eq!(app.sort_mode, SortMode::Relevance);
    assert_eq!(app.selected_video().unwrap().id, "bbbbbbbbbbb");
    assert_eq!(app.selected, 1);

    // Ctrl+O -> Views -> "aaaaaaaaaaa" is index 0, selection preserved on "bbbbbbbbbbb" (index 1)
    app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    assert_eq!(app.sort_mode, SortMode::Views);
    assert_eq!(app.selected_video().unwrap().id, "bbbbbbbbbbb");

    // Type fuzzy filter "old" -> matches only "Old Popular Video"
    for c in "old".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    assert_eq!(app.filtered.len(), 1);
    assert_eq!(app.selected_video().unwrap().id, "aaaaaaaaaaa");

    // First Esc clears filter, stays on Browse
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.screen, Screen::Browse);
    assert!(app.filter_input.is_empty());
    assert_eq!(app.filtered.len(), 2);

    // Second Esc goes to Search; Esc on Search goes back to Browse
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.screen, Screen::Search);
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.screen, Screen::Browse);

    // Fuzzy filter resets selection to top match (index 0) even when scrolled down
    app.selected = 1;
    for c in "video".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    assert_eq!(app.filtered.len(), 2);
    assert_eq!(app.selected, 0);

    // Single-option FormatsLoaded fallback must not poison format_cache
    app.handle_message(AppMessage::FormatsLoaded {
        req_id: 1,
        video_id: "aaaaaaaaaaa".into(),
        result: FormatFetchResult::Ok(vec![FormatOption::best_auto()]),
        tried_cookies: None,
    });
    assert!(!app.format_cache.contains_key("aaaaaaaaaaa"));

    app.handle_message(AppMessage::FormatsLoaded {
        req_id: 1,
        video_id: "aaaaaaaaaaa".into(),
        result: FormatFetchResult::Ok(vec![
            FormatOption::best_auto(),
            FormatOption::for_height(1080),
        ]),
        tried_cookies: None,
    });
    assert_eq!(app.format_cache["aaaaaaaaaaa"].len(), 2);

    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(tmp.with_extension("cookie_browser"));
}

#[test]
fn test_cookie_consent_modal_flow_session_save_forget_and_no_loop() {
    let (mut app, tmp) = make_app_with_history(&[]);
    let pref_path = tmp.with_extension("cookie_browser");
    let video = Video {
        id: "age12345678".into(),
        title: "Age Restricted Video".into(),
        channel: "Creator".into(),
        channel_url: None,
        duration: "4:20".into(),
        is_live: false,
        view_count: Some(1000),
        views_display: "1.0K".into(),
        age_display: "1 year ago".into(),
        upload_ts: Some(1_700_000_000),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=age12345678".into(),
        relevance_rank: 0,
    };

    // 1. AuthRequired without saved cookies -> opens Modal::CookieConsent
    app.modal = Some(Modal::Resolution {
        req_id: 1,
        video: video.clone(),
        purpose: ResolutionPurpose::Play,
        loading: true,
        loading_msg: "Fetching available formats...".into(),
        used_cookies: None,
        resume_secs: None,
        resume_enabled: false,
        from_url_timestamp: false,
        options: vec![FormatOption::best_auto()],
        selected: 0,
        scroll: 0,
        task: None,
    });
    app.handle_message(AppMessage::FormatsLoaded {
        req_id: 1,
        video_id: video.id.clone(),
        result: FormatFetchResult::AuthRequired {
            reason: "Age-restricted".into(),
        },
        tried_cookies: None,
    });
    assert!(matches!(app.modal, Some(Modal::CookieConsent { .. })));
    assert!(app.auth_required_videos.contains(&video.id));

    // 2. Inject mock detected browsers & approve for session only (Enter) on Play action
    app.modal = Some(Modal::CookieConsent {
        action: PendingCookieAction::Play {
            req: PlaybackRequest {
                video: video.clone(),
                audio_only: true,
                format: None,
                format_label: None,
                cookie_source: None,
                start_secs: None,
                from_url_timestamp: false,
            },
        },
        reason: "Age-restricted".into(),
        error_note: None,
        browsers: vec![
            DetectedBrowser {
                label: "Firefox".into(),
                spec: "firefox".into(),
                note: "recommended",
            },
            DetectedBrowser {
                label: "Brave".into(),
                spec: "brave".into(),
                note: "may use keyring",
            },
        ],
        selected: 0,
        scroll: 0,
        has_saved_pref: false,
    });

    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.modal.is_none());
    assert_eq!(
        app.session_cookie_source,
        Some(CookieSource::from_browser_spec("firefox"))
    );
    assert!(app.saved_cookie_source.is_none());
    assert!(
        !pref_path.exists(),
        "session-only consent must not write to disk"
    );
    let pb = app
        .pending_playback
        .take()
        .expect("expected playback launch");
    assert_eq!(
        pb.cookie_source,
        Some(CookieSource::from_browser_spec("firefox"))
    );

    // 3. Approve with 'S' (Remember) persists browser spec to disk
    app.modal = Some(Modal::CookieConsent {
        action: PendingCookieAction::Play {
            req: PlaybackRequest {
                video: video.clone(),
                audio_only: true,
                format: None,
                format_label: None,
                cookie_source: None,
                start_secs: None,
                from_url_timestamp: false,
            },
        },
        reason: "Age-restricted".into(),
        error_note: None,
        browsers: vec![
            DetectedBrowser {
                label: "Firefox".into(),
                spec: "firefox".into(),
                note: "recommended",
            },
            DetectedBrowser {
                label: "Brave".into(),
                spec: "brave".into(),
                note: "may use keyring",
            },
        ],
        selected: 1,
        scroll: 0,
        has_saved_pref: false,
    });
    app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
    assert_eq!(
        app.saved_cookie_source,
        Some(CookieSource::from_browser_spec("brave"))
    );
    assert_eq!(
        load_saved_cookie_source(&pref_path),
        Some(CookieSource::from_browser_spec("brave"))
    );
    app.pending_playback = None;

    // 4. If cookies WERE tried and STILL rejected -> reopens CookieConsent with error_note (no infinite loop!)
    app.modal = Some(Modal::Resolution {
        req_id: 2,
        video: video.clone(),
        purpose: ResolutionPurpose::Play,
        loading: true,
        loading_msg: "Retrying...".into(),
        used_cookies: Some(CookieSource::from_browser_spec("brave")),
        resume_secs: None,
        resume_enabled: false,
        from_url_timestamp: false,
        options: vec![FormatOption::best_auto()],
        selected: 0,
        scroll: 0,
        task: None,
    });
    app.handle_message(AppMessage::FormatsLoaded {
        req_id: 2,
        video_id: video.id.clone(),
        result: FormatFetchResult::AuthRequired {
            reason: "Age-restricted".into(),
        },
        tried_cookies: Some(CookieSource::from_browser_spec("brave")),
    });
    match &app.modal {
        Some(Modal::CookieConsent {
            error_note: Some(note),
            has_saved_pref,
            ..
        }) => {
            assert!(note.contains("Brave"));
            assert!(*has_saved_pref);
        }
        other => panic!("expected CookieConsent with error_note, got {other:?}"),
    }

    // 5. Pressing 'X' forgets saved preference cleanly
    app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert!(app.saved_cookie_source.is_none());
    assert!(!pref_path.exists());

    // 6. --no-cookies disables prompt and shows error toast instead
    app.config.cookies_disabled = true;
    app.modal = Some(Modal::Resolution {
        req_id: 3,
        video: video.clone(),
        purpose: ResolutionPurpose::Play,
        loading: true,
        loading_msg: String::new(),
        used_cookies: None,
        resume_secs: None,
        resume_enabled: false,
        from_url_timestamp: false,
        options: vec![FormatOption::best_auto()],
        selected: 0,
        scroll: 0,
        task: None,
    });
    app.handle_message(AppMessage::FormatsLoaded {
        req_id: 3,
        video_id: video.id.clone(),
        result: FormatFetchResult::AuthRequired {
            reason: "Age-restricted".into(),
        },
        tried_cookies: None,
    });
    assert!(app.modal.is_none());
    assert!(app.toast.as_ref().unwrap().message.contains("--no-cookies"));

    // 7. Stale PlaybackAuthProbe must NOT overwrite an already-open modal
    app.config.cookies_disabled = false;
    app.screen = Screen::Browse;
    app.modal = Some(Modal::ConfirmClearHistory { count: 3 });
    app.handle_message(AppMessage::PlaybackAuthProbe {
        req: Box::new(PlaybackRequest {
            video: video.clone(),
            audio_only: true,
            format: None,
            format_label: None,
            cookie_source: None,
            start_secs: None,
            from_url_timestamp: false,
        }),
        reason: Some("Age-restricted".into()),
    });
    assert!(matches!(
        app.modal,
        Some(Modal::ConfirmClearHistory { count: 3 })
    ));
    assert!(app.pending_playback.is_none());

    // 8. Default quality skips resolution picker after selecting Play in Actions and launches playback directly
    app.modal = None;
    app.config.default_quality = crate::config::DefaultQuality::Height(1080);
    app.videos = vec![video.clone()];
    app.rebuild_filtered(None);
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(app.modal, Some(Modal::Actions { .. })));
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.modal.is_none());
    let direct_pb = app
        .pending_playback
        .take()
        .expect("direct playback expected");
    assert_eq!(direct_pb.format_label.as_deref(), Some("1080p  · Full HD"));
    assert!(!direct_pb.audio_only);

    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&pref_path);
    let _ = std::fs::remove_file(tmp.with_extension("watch_history.json"));
}

#[test]
fn test_watch_history_resume_direct_url_playlist_and_help_modal() {
    let (mut app, tmp) = make_app_with_history(&[]);
    let wh_path = tmp.with_extension("watch_history.json");

    // 1. Quick Help modal via '?' when input empty; typing '?' when non-empty inserts '?'
    app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
    assert!(matches!(app.modal, Some(Modal::Help { scroll: 0 })));
    app.help_max_scroll = 10;
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert!(matches!(app.modal, Some(Modal::Help { scroll: 1 })));
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.modal.is_none());

    app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
    assert!(app.modal.is_none());
    assert_eq!(app.search_input, "a?");
    // F1 opens Quick Help even when search input is non-empty!
    app.handle_key(KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE));
    assert!(matches!(app.modal, Some(Modal::Help { .. })));
    app.handle_key(KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE));
    assert!(app.modal.is_none());

    // 2. PlaylistLoaded preserves playlist order & pre-selects focused video
    let v1 = Video {
        id: "11111111111".into(),
        title: "Episode 1".into(),
        channel: "Creator".into(),
        channel_url: None,
        duration: "10:00".into(),
        is_live: false,
        view_count: Some(500),
        views_display: "500".into(),
        age_display: "2 weeks ago".into(),
        upload_ts: Some(1_700_000_000),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=11111111111".into(),
        relevance_rank: 0,
    };
    let v2 = Video {
        id: "22222222222".into(),
        title: "Episode 2".into(),
        channel: "Creator".into(),
        channel_url: None,
        duration: "15:00".into(),
        is_live: false,
        view_count: Some(900),
        views_display: "900".into(),
        age_display: "1 week ago".into(),
        upload_ts: Some(1_701_000_000),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=22222222222".into(),
        relevance_rank: 1,
    };
    app.search_id = 1;
    app.handle_message(AppMessage::PlaylistLoaded {
        search_id: 1,
        source: BrowseSource::Playlist("Rust Course".into()),
        videos: vec![v1.clone(), v2.clone()],
        continuation: None,
        focus_video_id: Some("22222222222".into()),
        start_secs: Some(75),
    });
    assert_eq!(app.screen, Screen::Browse);
    assert_eq!(app.sort_mode, SortMode::Relevance);
    assert_eq!(app.sort_label(), "Order");
    assert_eq!(app.selected, 1);
    assert_eq!(app.selected_video().unwrap().id, "22222222222");

    // 3. Enter -> Actions -> Enter opens Resolution modal showing URL timestamp & toggles resume on '0'
    app.format_cache
        .insert("22222222222".into(), vec![FormatOption::best_auto()]);
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(app.modal, Some(Modal::Actions { .. })));
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    match &app.modal {
        Some(Modal::Resolution {
            resume_secs: Some(s),
            resume_enabled: true,
            from_url_timestamp: true,
            ..
        }) => assert!((*s - 75.0).abs() < 1e-6),
        other => panic!("expected Resolution modal with resume=75s, got {other:?}"),
    }
    // Toggle off with '0' -> launches from 0:00
    app.handle_key(KeyEvent::new(KeyCode::Char('0'), KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let pb0 = app.pending_playback.take().unwrap();
    assert_eq!(pb0.start_secs, None);

    // 4. Simulate mpv exit at 240s / 900s -> recorded in Watch History & auto-resumes next time
    app.on_mpv_exit(
        pb0,
        PlaybackOutcome {
            exit_code: Some(0),
            position_secs: Some(240.0),
            duration_secs: Some(900.0),
            eof: false,
            played: true,
            ..PlaybackOutcome::default()
        },
    );
    assert_eq!(
        app.watch_history.resume_position("22222222222"),
        Some(240.0)
    );

    // 5. Ctrl+H opens Watch History view; Ctrl+X removes entry cleanly
    app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL));
    assert_eq!(app.browse_source, BrowseSource::WatchHistory);
    assert_eq!(app.sort_label(), "Recent");
    assert_eq!(app.videos.len(), 1);
    assert_eq!(app.selected_video().unwrap().id, "22222222222");

    // Direct play with default_quality uses saved resume_position (240s)
    app.config.default_quality = crate::config::DefaultQuality::Best;
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(app.modal, Some(Modal::Actions { .. })));
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let pb_resume = app.pending_playback.take().unwrap();
    assert_eq!(pb_resume.start_secs, Some(240.0));
    assert!(!pb_resume.from_url_timestamp);

    // Ctrl+K opens ConfirmClearWatchHistory -> 'y' clears and pops back to the previous Browse playlist
    app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert!(matches!(
        app.modal,
        Some(Modal::ConfirmClearWatchHistory { count: 1 })
    ));
    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert!(app.watch_history.is_empty());
    assert_eq!(app.screen, Screen::Browse);
    assert_eq!(
        app.browse_source,
        BrowseSource::Playlist("Rust Course".into())
    );

    // Clearing Watch History when opened from Search (no back-stack) returns cleanly to Search
    app.watch_history
        .record_playback(&v2, Some(90.0), Some(900.0), false);
    app.open_search_screen();
    app.open_watch_history();
    assert_eq!(app.browse_source, BrowseSource::WatchHistory);
    app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert!(app.watch_history.is_empty());
    assert_eq!(app.screen, Screen::Search);

    // 6. Ctrl+H when Watch History is empty must NOT wipe active search continuation
    app.watch_history.clear();
    app.browse_source = BrowseSource::Search("rust".into());
    app.videos = vec![v1.clone()];
    app.continuation = Some(Continuation::Search {
        query: "rust".into(),
        token: "TOK_KEEP".into(),
        anchor_ts: 1_750_000_000,
    });
    app.screen = Screen::Browse;
    app.rebuild_filtered(None);
    app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL));
    assert!(app.continuation.is_some());
    assert_eq!(app.browse_source, BrowseSource::Search("rust".into()));

    // 7. Failed/cancelled new search preserves previous BrowseSource & continuation
    app.handle_message(AppMessage::SearchFailed {
        search_id: app.search_id,
        error: "No results".into(),
    });
    assert_eq!(app.browse_source, BrowseSource::Search("rust".into()));
    assert!(app.continuation.is_some());

    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&wh_path);
    let _ = std::fs::remove_file(tmp.with_extension("cookie_browser"));
}

#[test]
fn test_bugfix_regressions_races_cookies_paste_audio_and_modals() {
    let (mut app, tmp) = make_app_with_history(&[]);
    let wh_path = tmp.with_extension("watch_history.json");
    let pref_path = tmp.with_extension("cookie_browser");

    let v1 = Video {
        id: "11111111111".into(),
        title: "Alpha Video".into(),
        channel: "Creator".into(),
        channel_url: None,
        duration: "10:00".into(),
        is_live: false,
        view_count: Some(500),
        views_display: "500".into(),
        age_display: "2 weeks ago".into(),
        upload_ts: Some(1_700_000_000),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=11111111111".into(),
        relevance_rank: 0,
    };
    let v2 = Video {
        id: "22222222222".into(),
        title: "Beta Video".into(),
        channel: "Creator".into(),
        channel_url: None,
        duration: "12:00".into(),
        is_live: false,
        view_count: Some(800),
        views_display: "800".into(),
        age_display: "1 week ago".into(),
        upload_ts: Some(1_701_000_000),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=22222222222".into(),
        relevance_rank: 1,
    };

    // 1. open_watch_history() bumps search_id so stale SearchPageLoaded cannot pollute Watch History
    app.watch_history
        .record_playback(&v1, Some(120.0), Some(600.0), false);
    app.search_id = 5;
    app.open_watch_history();
    assert_ne!(app.search_id, 5);
    app.handle_message(AppMessage::SearchPageLoaded {
        search_id: 5,
        query: None,
        videos: vec![v2.clone()],
        continuation: Some(Continuation::Search {
            query: "stale".into(),
            token: "TOK".into(),
            anchor_ts: 1_750_000_000,
        }),
        is_first_page: false,
        more_auto_pages: false,
    });
    assert_eq!(app.videos.len(), 1);
    assert!(app.continuation.is_none());

    // 2. Cancelling active search bumps search_id so stale DirectVideoLoaded cannot hijack or play
    app.screen = Screen::Search;
    app.is_searching = true;
    let pre_cancel_id = app.search_id;
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.is_searching);
    assert_ne!(app.search_id, pre_cancel_id);
    app.handle_message(AppMessage::DirectVideoLoaded {
        search_id: pre_cancel_id,
        video: Box::new(v2.clone()),
        start_secs: None,
    });
    assert_eq!(app.screen, Screen::Search);
    assert!(app.pending_playback.is_none());

    // 3. Stale FormatsLoaded(Failed) must NOT trigger toast or mutate unrelated modal
    app.toast = None;
    app.modal = None;
    app.handle_message(AppMessage::FormatsLoaded {
        req_id: 999,
        video_id: v1.id.clone(),
        result: FormatFetchResult::Failed {
            reason: "stale failure".into(),
        },
        tried_cookies: None,
    });
    assert!(app.toast.is_none());

    // 4. Session cookie override takes precedence over broken explicit_cookies
    app.config.explicit_cookies = Some(CookieSource::from_browser_spec("chrome"));
    app.session_cookie_source = Some(CookieSource::from_browser_spec("firefox"));
    assert_eq!(
        app.effective_smart_cookie(),
        Some(CookieSource::from_browser_spec("firefox"))
    );
    assert_eq!(
        app.cookie_for_video(&v1.id),
        Some(CookieSource::from_browser_spec("firefox"))
    );
    app.config.explicit_cookies = None;
    app.session_cookie_source = None;

    // 5. on_mpv_exit: unplayed exit 0 does NOT pollute Watch History; exit 1 shows error toast;
    //    exit 2 with tried cookie opens CookieConsent instead of dead-ending
    let base_req = PlaybackRequest {
        video: v2.clone(),
        audio_only: true,
        format: None,
        format_label: None,
        cookie_source: None,
        start_secs: None,
        from_url_timestamp: false,
    };
    app.on_mpv_exit(
        base_req.clone(),
        PlaybackOutcome {
            exit_code: Some(0),
            ..PlaybackOutcome::default()
        },
    );
    assert!(
        app.watch_history.status(&v2.id).is_none(),
        "closing mpv during buffering must not insert unplayed video into Watch History"
    );

    app.on_mpv_exit(
        base_req.clone(),
        PlaybackOutcome {
            exit_code: Some(1),
            ..PlaybackOutcome::default()
        },
    );
    assert!(
        app.toast
            .as_ref()
            .is_some_and(|t| t.kind == ToastKind::Err && t.message.contains("exit 1"))
    );

    let mut req_with_cookie = base_req;
    req_with_cookie.cookie_source = Some(CookieSource::from_browser_spec("brave"));
    app.on_mpv_exit(
        req_with_cookie,
        PlaybackOutcome {
            exit_code: Some(2),
            ..PlaybackOutcome::default()
        },
    );
    assert!(matches!(
        app.modal,
        Some(Modal::CookieConsent {
            error_note: Some(_),
            ..
        })
    ));
    app.modal = None;

    // 6. Bracketed paste strips newlines/wrappers and never triggers '?' Help or auto-submit
    app.screen = Screen::Search;
    app.search_input.clear();
    app.search_cursor = 0;
    assert!(app.handle_paste("?https://youtu.be/11111111111\n"));
    assert!(app.modal.is_none());
    assert!(!app.is_searching);
    assert_eq!(app.search_input, "?https://youtu.be/11111111111");

    app.search_input.clear();
    app.search_cursor = 0;
    assert!(app.handle_paste("<https://youtu.be/11111111111>\r\n"));
    assert_eq!(app.search_input, "https://youtu.be/11111111111");

    // 7. Empty Enter on Search always quits (even when previous results exist); Esc goes back to Browse
    app.search_input.clear();
    app.search_cursor = 0;
    app.videos = vec![v1.clone(), v2.clone()];
    app.rebuild_filtered(None);
    app.should_quit = false;
    app.screen = Screen::Search;
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.should_quit);
    assert_eq!(app.screen, Screen::Search);

    // Esc on Search (without active history selection) returns cleanly to previous Browse results
    app.should_quit = false;
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.should_quit);
    assert_eq!(app.screen, Screen::Browse);

    // 7b. Key-repeat right after closing a modal or clearing filter never leaks into filter_input
    app.modal = Some(Modal::Help { scroll: 0 });
    app.filter_input.clear();
    app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
    assert!(app.modal.is_none());
    let mut rep_q = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE);
    rep_q.kind = KeyEventKind::Repeat;
    app.handle_key(rep_q);
    assert!(
        app.filter_input.is_empty(),
        "held 'q' repeat after modal close must not leak into Browse filter_input"
    );
    // Pressing 'q' fresh (Press) still types normally
    app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
    assert_eq!(app.filter_input, "q");
    // Holding Esc while clearing filter must not immediately jump back to Search
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.filter_input.is_empty());
    assert_eq!(app.screen, Screen::Browse);
    let mut rep_esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
    rep_esc.kind = KeyEventKind::Repeat;
    app.handle_key(rep_esc);
    assert_eq!(app.screen, Screen::Browse);
    // Control chars never enter filter_input
    app.handle_key(KeyEvent::new(KeyCode::Char('\x1b'), KeyModifiers::NONE));
    assert!(app.filter_input.is_empty());

    // 8. Clearing filter via Backspace preserves selected video (consistent with Esc / Ctrl+U)
    app.filter_input = "b".into();
    app.rebuild_filtered(None);
    assert_eq!(app.selected_video().unwrap().id, "22222222222");
    app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    assert!(app.filter_input.is_empty());
    assert_eq!(app.selected_video().unwrap().id, "22222222222");

    // 9. ConfirmClearWatchHistory requires bare 'y'/'Y', rejecting Enter and Ctrl+Y
    app.modal = Some(Modal::ConfirmClearWatchHistory { count: 1 });
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.modal.is_some());
    assert!(!app.watch_history.is_empty());
    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
    assert!(app.modal.is_some());
    assert!(!app.watch_history.is_empty());
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.modal.is_none());

    // 10. --audio mode Ctrl+R opens picker with Audio-only option + [0] restart from 0:00
    app.config.mode = LaunchMode::Audio;
    app.videos = vec![v1.clone()];
    app.rebuild_filtered(None);
    app.format_cache
        .insert(v1.id.clone(), vec![FormatOption::best_auto()]);
    app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    assert!(matches!(app.modal, Some(Modal::Resolution { .. })));
    app.handle_key(KeyEvent::new(KeyCode::Char('0'), KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let audio_restart = app.pending_playback.take().expect("audio restart playback");
    assert!(audio_restart.audio_only);
    assert_eq!(audio_restart.start_secs, None);

    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&wh_path);
    let _ = std::fs::remove_file(&pref_path);
}

#[test]
fn test_background_downloads_progress_pill_multi_queue_and_quit_guard() {
    let (mut app, tmp) = make_app_with_history(&[]);
    let wh_path = tmp.with_extension("watch_history.json");
    let pref_path = tmp.with_extension("cookie_browser");

    let v1 = Video {
        id: "11111111111".into(),
        title: "First Background Video".into(),
        channel: "Creator".into(),
        channel_url: None,
        duration: "10:00".into(),
        is_live: false,
        view_count: Some(500),
        views_display: "500".into(),
        age_display: "2 weeks ago".into(),
        upload_ts: Some(1_700_000_000),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=11111111111".into(),
        relevance_rank: 0,
    };
    let v2 = Video {
        id: "22222222222".into(),
        title: "Second Audio Track".into(),
        channel: "Creator".into(),
        channel_url: None,
        duration: "4:00".into(),
        is_live: false,
        view_count: Some(900),
        views_display: "900".into(),
        age_display: "1 week ago".into(),
        upload_ts: Some(1_701_000_000),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=22222222222".into(),
        relevance_rank: 1,
    };

    let (tx1, mut rx1) = oneshot::channel();
    let (tx2, _rx2) = oneshot::channel();
    app.downloads.push(DownloadJob {
        id: 10,
        video: v2.clone(),
        kind: DownloadKind::Audio {
            format: AudioDownloadFormat::Mp3,
        },
        used_cookies: None,
        stage: DownloadStage::Starting,
        display_percent: None,
        cancelling: false,
        finished_msg: None,
        last_error: None,
        cancel_tx: Some(tx2),
        task: None,
    });
    app.downloads.push(DownloadJob {
        id: 9,
        video: v1.clone(),
        kind: DownloadKind::Video {
            format: "best".into(),
            label: "1080p  · Full HD".into(),
            container: VideoDownloadFormat::Mkv,
        },
        used_cookies: None,
        stage: DownloadStage::Starting,
        display_percent: None,
        cancelling: false,
        finished_msg: None,
        last_error: None,
        cancel_tx: Some(tx1),
        task: None,
    });
    app.screen = Screen::Browse;
    app.videos = vec![v1, v2];
    app.rebuild_filtered(None);
    app.modal = Some(Modal::Download {
        selected: 0,
        scroll: 0,
    });

    // 1. Esc hides active downloads to background instead of cancelling them
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.modal.is_none());
    assert_eq!(app.active_download_count(), 2);
    assert!(
        app.toast
            .as_ref()
            .is_some_and(|t| t.message.contains("background"))
    );

    // 2. Independent background progress updates & completion toast while modal is closed
    app.handle_message(AppMessage::Download {
        download_id: 9,
        event: DownloadEvent::Progress(DownloadStage::Downloading {
            percent: Some(45.0),
            downloaded: Some("10.0MiB".into()),
            speed: "8.0MiB/s".into(),
            eta: "00:15".into(),
            phase: None,
        }),
    });
    app.handle_message(AppMessage::Download {
        download_id: 10,
        event: DownloadEvent::Finished {
            exit_code: 0,
            saved_name: Some("Second Audio Track.mp3".into()),
        },
    });
    assert_eq!(app.active_download_count(), 1);
    assert!(app.downloads_unseen_done);
    assert!(
        app.toast.as_ref().is_some_and(
            |t| t.kind == ToastKind::Ok && t.message.contains("Second Audio Track.mp3")
        )
    );

    // 3. Clicking the top-bar Progress Pill opens Downloads modal & clears unseen flag
    let areas = RenderAreas {
        download_pill_area: Rect::new(50, 0, 18, 1),
        ..Default::default()
    };
    let click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 55,
        row: 0,
        modifiers: KeyModifiers::NONE,
    };
    assert!(app.handle_mouse(click, &areas));
    assert!(matches!(
        app.modal,
        Some(Modal::Download { selected: 0, .. })
    ));
    assert!(!app.downloads_unseen_done);

    // 4. 'C' clears finished downloads while keeping the active job running
    app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
    assert_eq!(app.downloads.len(), 1);
    assert_eq!(app.downloads[0].id, 9);

    // 5. 'B' sends back to background; empty Enter on Search & Ctrl+C both trigger ConfirmQuitDownloads guard
    app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));
    assert!(app.modal.is_none());
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.screen, Screen::Search);
    assert!(app.search_input.is_empty());
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(!app.should_quit);
    assert!(matches!(
        app.modal,
        Some(Modal::ConfirmQuitDownloads { active_count: 1 })
    ));
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.modal.is_none());
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.screen, Screen::Browse);
    app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(!app.should_quit);
    assert!(matches!(
        app.modal,
        Some(Modal::ConfirmQuitDownloads { active_count: 1 })
    ));

    // 'T' jumps from ConfirmQuitDownloads straight to Downloads manager
    app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
    assert!(matches!(
        app.modal,
        Some(Modal::Download { selected: 0, .. })
    ));

    // 'X' cancels the active download cleanly
    app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert!(app.downloads[0].cancelling);
    assert!(rx1.try_recv().is_ok());

    // ConfirmQuitDownloads auto-dismisses cleanly if the last active download finishes
    app.modal = Some(Modal::ConfirmQuitDownloads { active_count: 1 });
    app.handle_message(AppMessage::Download {
        download_id: 9,
        event: DownloadEvent::Cancelled,
    });
    assert!(app.modal.is_none());

    // ConfirmQuitDownloads 'Y' confirms exit when active downloads exist
    app.modal = Some(Modal::ConfirmQuitDownloads { active_count: 1 });
    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert!(app.should_quit);
    assert!(app.modal.is_none());

    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&wh_path);
    let _ = std::fs::remove_file(&pref_path);
}

#[test]
fn test_double_click_state_resets_across_filter_and_keypress() {
    let (mut app, tmp) = make_app_with_history(&[]);
    let wh_path = tmp.with_extension("watch_history.json");
    let pref_path = tmp.with_extension("cookie_browser");
    app.config.mode = LaunchMode::Audio; // Direct play on double-click without format fetch
    app.screen = Screen::Browse;
    app.videos = vec![
        Video {
            id: "11111111111".into(),
            title: "Alpha Video".into(),
            channel: "Creator".into(),
            channel_url: None,
            duration: "5:00".into(),
            is_live: false,
            view_count: Some(100),
            views_display: "100".into(),
            age_display: "1d ago".into(),
            upload_ts: Some(1_701_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=11111111111".into(),
            relevance_rank: 0,
        },
        Video {
            id: "22222222222".into(),
            title: "Lofi Beats".into(),
            channel: "Music".into(),
            channel_url: None,
            duration: "10:00".into(),
            is_live: false,
            view_count: Some(200),
            views_display: "200".into(),
            age_display: "2d ago".into(),
            upload_ts: Some(1_700_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=22222222222".into(),
            relevance_rank: 1,
        },
    ];
    app.rebuild_filtered(None);

    let areas = RenderAreas {
        list_area: Rect::new(0, 2, 60, 10),
        ..Default::default()
    };
    let click_row0 = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 5,
        row: 2,
        modifiers: KeyModifiers::NONE,
    };

    // First click selects row 0 without opening Actions modal
    assert!(app.handle_mouse(click_row0, &areas));
    assert!(app.modal.is_none());

    // Typing a fuzzy-filter character changes row 0 and must reset double-click state
    app.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
    assert!(app.handle_mouse(click_row0, &areas));
    assert!(
        app.modal.is_none(),
        "clicking row 0 right after filtering must not falsely double-click a different video"
    );

    // Consecutive click on the SAME filtered row without intervening keys triggers double-click -> Actions
    assert!(app.handle_mouse(click_row0, &areas));
    assert!(matches!(
        &app.modal,
        Some(Modal::Actions { video, .. }) if video.id == "22222222222"
    ));

    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&wh_path);
    let _ = std::fs::remove_file(&pref_path);
}

#[tokio::test]
async fn test_format_prewarm_debounce_cancel_cache_and_inflight_adoption() {
    let (mut app, tmp) = make_app_with_history(&[]);
    let wh_path = tmp.with_extension("watch_history.json");
    let pref_path = tmp.with_extension("cookie_browser");

    app.screen = Screen::Browse;
    app.videos = vec![
        Video {
            id: "11111111111".into(),
            title: "First Video".into(),
            channel: "Creator".into(),
            channel_url: None,
            duration: "5:00".into(),
            is_live: false,
            view_count: Some(100),
            views_display: "100".into(),
            age_display: "1d ago".into(),
            upload_ts: Some(1_701_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=11111111111".into(),
            relevance_rank: 0,
        },
        Video {
            id: "22222222222".into(),
            title: "Second Video".into(),
            channel: "Creator".into(),
            channel_url: None,
            duration: "8:00".into(),
            is_live: false,
            view_count: Some(200),
            views_display: "200".into(),
            age_display: "2d ago".into(),
            upload_ts: Some(1_700_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=22222222222".into(),
            relevance_rank: 1,
        },
    ];
    app.rebuild_filtered(None);

    // 1. Audio mode does NOT schedule speculative format pre-warming
    app.config.mode = LaunchMode::Audio;
    app.sync_format_prewarm_schedule();
    assert!(app.next_prewarm_deadline().is_none());

    // 2. Default mode (`quality = "ask"`) schedules 350ms debounce for selected video
    app.config.mode = LaunchMode::Default;
    app.sync_format_prewarm_schedule();
    assert_eq!(
        app.format_prewarm_deadline
            .as_ref()
            .map(|(id, _)| id.as_str()),
        Some("11111111111")
    );

    // 3. Simulate an in-flight pre-warm on video 1; moving to video 2 aborts it & clears attempted
    let dummy_handle = tokio::spawn(async {
        tokio::time::sleep(Duration::from_secs(30)).await;
    });
    app.format_prewarm_attempted.insert("11111111111".into());
    app.format_prewarm_in_flight = Some(InFlightFormatPrewarm {
        req_id: 77,
        video_id: "11111111111".into(),
        cookie_source: None,
        task: dummy_handle,
    });
    app.move_selection(1);
    app.sync_format_prewarm_schedule();
    assert!(app.format_prewarm_in_flight.is_none());
    assert!(
        !app.format_prewarm_attempted.contains("11111111111"),
        "aborted pre-warm must allow re-attempting when returning to video 1"
    );
    assert_eq!(
        app.format_prewarm_deadline
            .as_ref()
            .map(|(id, _)| id.as_str()),
        Some("22222222222")
    );

    // 4. Zero-waste adoption: Enter opens Actions keeping pre-warm alive, second Enter adopts `req_id` & task
    let adopt_handle = tokio::spawn(async {
        tokio::time::sleep(Duration::from_secs(30)).await;
    });
    app.format_prewarm_attempted.insert("22222222222".into());
    app.format_prewarm_in_flight = Some(InFlightFormatPrewarm {
        req_id: 88,
        video_id: "22222222222".into(),
        cookie_source: None,
        task: adopt_handle,
    });
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(app.modal, Some(Modal::Actions { .. })));
    app.sync_format_prewarm_schedule();
    assert!(
        app.format_prewarm_in_flight.is_some(),
        "pre-warm must stay alive while browsing Actions menu"
    );
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.format_prewarm_in_flight.is_none());
    match &app.modal {
        Some(Modal::Resolution {
            req_id,
            loading,
            video,
            ..
        }) => {
            assert_eq!(*req_id, 88);
            assert!(*loading);
            assert_eq!(video.id, "22222222222");
        }
        other => panic!("expected adopted Resolution modal, got {other:?}"),
    }

    // 5. Delivering FormatsLoaded populates both the adopted modal AND format_cache
    app.handle_message(AppMessage::FormatsLoaded {
        req_id: 88,
        video_id: "22222222222".into(),
        result: FormatFetchResult::Ok(vec![
            FormatOption::best_auto(),
            FormatOption::for_height(1080),
            FormatOption::for_height(720),
        ]),
        tried_cookies: None,
    });
    match &app.modal {
        Some(Modal::Resolution {
            loading, options, ..
        }) => {
            assert!(!*loading);
            assert_eq!(options.len(), 3);
        }
        other => panic!("expected loaded Resolution modal, got {other:?}"),
    }
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.modal.is_none());

    // 6. Subsequent Ctrl+D / Enter on cached video opens instantly with loading == false
    app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    match &app.modal {
        Some(Modal::Resolution {
            loading, options, ..
        }) => {
            assert!(!*loading, "pre-warmed cache hit must open with 0ms wait");
            assert_eq!(options.len(), 3);
        }
        other => panic!("expected instant Resolution modal, got {other:?}"),
    }

    app.cancel_active_tasks().await;
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&wh_path);
    let _ = std::fs::remove_file(&pref_path);
}

#[test]
fn test_handle_message_skips_noop_redraws() {
    let (mut app, tmp) = make_app_with_history(&[]);
    let wh_path = tmp.with_extension("watch_history.json");
    let pref_path = tmp.with_extension("cookie_browser");

    app.screen = Screen::Browse;
    app.search_id = 5;
    app.videos = vec![
        Video {
            id: "11111111111".into(),
            title: "Selected Video".into(),
            channel: "Creator".into(),
            channel_url: None,
            duration: "5:00".into(),
            is_live: false,
            view_count: Some(100),
            views_display: "100".into(),
            age_display: "1d ago".into(),
            upload_ts: Some(1_701_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=11111111111".into(),
            relevance_rank: 0,
        },
        Video {
            id: "22222222222".into(),
            title: "Offscreen Prefetched Video".into(),
            channel: "Longer Channel Name".into(),
            channel_url: None,
            duration: "8:00".into(),
            is_live: false,
            view_count: Some(200),
            views_display: "200".into(),
            age_display: "2d ago".into(),
            upload_ts: Some(1_700_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=22222222222".into(),
            relevance_rank: 1,
        },
    ];
    app.rebuild_filtered(None);
    assert_eq!(app.filtered_max_channel_width, "Longer Channel Name".len());

    // 1. Stale SearchPageLoaded returns false
    assert!(!app.handle_message(AppMessage::SearchPageLoaded {
        search_id: 4,
        query: Some("old".into()),
        videos: Vec::new(),
        continuation: None,
        is_first_page: true,
        more_auto_pages: false,
    }));

    // 2. Off-screen ThumbnailFailed returns false, while selected ThumbnailFailed returns true
    let thumb_gen = app.current_thumb_generation();
    app.thumbs_in_flight.insert("11111111111".into());
    app.thumbs_in_flight.insert("22222222222".into());
    assert!(app.is_selected_thumb_loading());
    assert!(!app.handle_message(AppMessage::ThumbnailFailed {
        video_id: "22222222222".into(),
        generation: thumb_gen,
    }));
    assert!(app.handle_message(AppMessage::ThumbnailFailed {
        video_id: "11111111111".into(),
        generation: thumb_gen,
    }));
    assert!(!app.is_selected_thumb_loading());

    // 3. Background pre-warm FormatsLoaded (no open modal) caches silently and returns false
    assert!(!app.handle_message(AppMessage::FormatsLoaded {
        req_id: 99,
        video_id: "11111111111".into(),
        result: FormatFetchResult::Ok(vec![
            FormatOption::best_auto(),
            FormatOption::for_height(1080),
        ]),
        tried_cookies: None,
    }));
    assert!(app.format_cache.contains_key("11111111111"));

    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&wh_path);
    let _ = std::fs::remove_file(&pref_path);
}

#[tokio::test]
async fn test_on_tick_ignores_offscreen_thumbs_and_toast_expiry_timer() {
    let (mut app, tmp) = make_app_with_history(&[]);
    let wh_path = app.config.watch_history_file.clone();
    let pref_path = app.config.cookie_pref_file.clone();
    app.screen = Screen::Browse;
    app.videos = vec![
        Video {
            id: "11111111111".into(),
            title: "Selected".into(),
            channel: "Chan".into(),
            channel_url: Some("https://www.youtube.com/@Chan/videos".into()),
            duration: "3:00".into(),
            is_live: false,
            view_count: Some(10),
            views_display: "10".into(),
            age_display: "1d ago".into(),
            upload_ts: Some(1_700_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=11111111111".into(),
            relevance_rank: 0,
        },
        Video {
            id: "22222222222".into(),
            title: "Offscreen".into(),
            channel: "Chan".into(),
            channel_url: Some("https://www.youtube.com/@Chan/videos".into()),
            duration: "4:00".into(),
            is_live: false,
            view_count: Some(20),
            views_display: "20".into(),
            age_display: "2d ago".into(),
            upload_ts: Some(1_700_000_000),
            thumb_url: None,
            url: "https://www.youtube.com/watch?v=22222222222".into(),
            relevance_rank: 1,
        },
    ];
    app.rebuild_filtered(None);

    // Off-screen thumbnail in-flight must NOT cause on_tick() to redraw
    app.thumbs_in_flight.insert("22222222222".into());
    assert!(!app.is_selected_thumb_loading());
    assert!(!app.on_tick());

    // Selected thumbnail in-flight DOES animate spinner
    app.thumbs_in_flight.insert("11111111111".into());
    assert!(app.is_selected_thumb_loading());
    assert!(app.on_tick());
    app.thumbs_in_flight.clear();

    // One-shot toast expiry helpers
    assert!(app.next_toast_expiry().is_none());
    app.toast = Some(Toast {
        kind: ToastKind::Info,
        message: "Done".into(),
        expires_at: Instant::now() - Duration::from_millis(1),
    });
    assert!(app.next_toast_expiry().is_some());
    assert!(app.expire_toast_if_due());
    assert!(app.toast.is_none());

    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&wh_path);
    let _ = std::fs::remove_file(&pref_path);
}

#[tokio::test]
async fn test_download_modal_retry_and_ctrl_g_channel_cancel() {
    let (mut app, tmp) = make_app_with_history(&["rust"]);
    let wh_path = app.config.watch_history_file.clone();
    let pref_path = app.config.cookie_pref_file.clone();
    let video = Video {
        id: "5C_HPTJg5ek".into(),
        title: "Rust in 100 Seconds".into(),
        channel: "Fireship".into(),
        channel_url: Some("https://www.youtube.com/@Fireship/videos".into()),
        duration: "2:35".into(),
        is_live: false,
        view_count: Some(1_000_000),
        views_display: "1.0M".into(),
        age_display: "1 year ago".into(),
        upload_ts: Some(1_700_000_000),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=5C_HPTJg5ek".into(),
        relevance_rank: 0,
    };
    app.screen = Screen::Browse;
    app.videos = vec![video.clone()];
    app.rebuild_filtered(None);

    // Hold all download permits so a retried job queues cleanly without running yt-dlp
    let _p1 = app.download_sem.clone().acquire_owned().await.unwrap();
    let _p2 = app.download_sem.clone().acquire_owned().await.unwrap();
    let _p3 = app.download_sem.clone().acquire_owned().await.unwrap();

    // Completed Ok job must NOT be retried by 'r'
    app.downloads.push(DownloadJob {
        id: 1,
        video: video.clone(),
        kind: DownloadKind::Audio {
            format: AudioDownloadFormat::Mp3,
        },
        used_cookies: None,
        stage: DownloadStage::Starting,
        display_percent: None,
        cancelling: false,
        finished_msg: Some((ToastKind::Ok, "Saved".into())),
        last_error: None,
        cancel_tx: None,
        task: None,
    });
    // Failed Err job MUST be retried by 'r' and enter Queued stage
    app.downloads.push(DownloadJob {
        id: 2,
        video: video.clone(),
        kind: DownloadKind::Audio {
            format: AudioDownloadFormat::Mp3,
        },
        used_cookies: None,
        stage: DownloadStage::Starting,
        display_percent: None,
        cancelling: false,
        finished_msg: Some((ToastKind::Err, "Download failed".into())),
        last_error: Some("ERROR: network timeout".into()),
        cancel_tx: None,
        task: None,
    });
    app.modal = Some(Modal::Download {
        selected: 0,
        scroll: 0,
    });
    app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    assert!(!app.has_active_downloads(), "completed job must not retry");

    app.modal = Some(Modal::Download {
        selected: 1,
        scroll: 0,
    });
    app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    assert_eq!(app.active_download_count(), 1);
    assert!(matches!(app.downloads[0].stage, DownloadStage::Queued));
    app.cancel_active_tasks().await;
    app.modal = None;

    // Ctrl+G starts channel load without polluting search history; Esc cancels cleanly
    let hist_before = app.history.entries().to_vec();
    app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    assert!(app.is_searching);
    assert_eq!(app.history.entries(), hist_before.as_slice());

    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.is_searching);
    assert_eq!(app.screen, Screen::Browse);
    assert_eq!(app.videos.len(), 1);

    // Pressing Ctrl+S while Ctrl+G is still loading cancels the channel fetch cleanly
    app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    assert!(app.is_searching);
    app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    assert!(!app.is_searching);
    assert_eq!(app.screen, Screen::Search);

    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&wh_path);
    let _ = std::fs::remove_file(&pref_path);
}

#[tokio::test]
async fn test_enter_actions_menu_keyboard_mouse_and_modes() {
    let (mut app, tmp) = make_app_with_history(&["rust"]);
    let wh_path = app.config.watch_history_file.clone();
    let pref_path = app.config.cookie_pref_file.clone();
    let v1 = Video {
        id: "5C_HPTJg5ek".into(),
        title: "Rust in 100 Seconds".into(),
        channel: "Fireship".into(),
        channel_url: Some("https://www.youtube.com/@Fireship/videos".into()),
        duration: "2:35".into(),
        is_live: false,
        view_count: Some(1_000_000),
        views_display: "1.0M".into(),
        age_display: "6 months ago".into(),
        upload_ts: Some(1_710_000_000),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=5C_HPTJg5ek".into(),
        relevance_rank: 0,
    };
    let v2 = Video {
        id: "BpPEoZW5IiY".into(),
        title: "Async Rust Explained".into(),
        channel: "Jon Gjengset".into(),
        channel_url: Some("https://www.youtube.com/@jonhoo/videos".into()),
        duration: "45:00".into(),
        is_live: false,
        view_count: Some(250_000),
        views_display: "250K".into(),
        age_display: "1 year ago".into(),
        upload_ts: Some(1_700_000_000),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=BpPEoZW5IiY".into(),
        relevance_rank: 1,
    };

    // 1. Enter on empty Browse does not open modal
    app.screen = Screen::Browse;
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.modal.is_none());

    // Populate videos + saved watch progress on v1
    app.videos = vec![v1.clone(), v2.clone()];
    app.watch_history
        .record_playback(&v1, Some(75.0), Some(155.0), false);
    app.rebuild_filtered(None);

    // 2. Default mode + quality=ask opens 6 distinct actions (no duplicate ChooseResolution)
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    match &app.modal {
        Some(Modal::Actions {
            video,
            items,
            selected,
            resume_secs,
            ..
        }) => {
            assert_eq!(video.id, v1.id);
            assert_eq!(*selected, 0);
            assert_eq!(*resume_secs, Some(75.0));
            assert_eq!(
                items,
                &vec![
                    VideoAction::Play,
                    VideoAction::PlayAudio,
                    VideoAction::DownloadVideo,
                    VideoAction::DownloadAudio,
                    VideoAction::CopyUrl,
                    VideoAction::OpenChannel,
                ]
            );
        }
        other => panic!("expected Modal::Actions, got {other:?}"),
    }

    // 3. Key-repeat on Enter right after opening MUST NOT auto-trigger row 0
    let mut enter_repeat = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    enter_repeat.kind = KeyEventKind::Repeat;
    app.handle_key(enter_repeat);
    assert!(
        matches!(app.modal, Some(Modal::Actions { .. })),
        "Enter key-repeat must not auto-trigger Play on freshly opened Actions modal"
    );

    // 4. Down + Enter triggers PlayAudio directly in Default mode and honors resume position
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.modal.is_none());
    let pb = app
        .pending_playback
        .take()
        .expect("PlayAudio should queue playback");
    assert!(pb.audio_only);
    assert_eq!(pb.video.id, v1.id);
    assert_eq!(pb.start_secs, Some(75.0));

    // 5. Fixed quality includes ChooseResolution right after PlayAudio
    app.config.default_quality = DefaultQuality::Height(1080);
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    match &app.modal {
        Some(Modal::Actions { items, .. }) => {
            assert!(items.contains(&VideoAction::ChooseResolution));
        }
        other => panic!("expected Modal::Actions, got {other:?}"),
    }
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.modal.is_none());
    app.config.default_quality = DefaultQuality::Ask;

    // 6. Quick key 'd' inside Actions modal opens Download Resolution picker (and hits cache)
    app.format_cache.insert(
        v1.id.clone(),
        vec![FormatOption::best_auto(), FormatOption::for_height(1080)],
    );
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    assert!(matches!(
        app.modal,
        Some(Modal::Resolution {
            purpose: ResolutionPurpose::Download,
            loading: false,
            ..
        })
    ));
    // Uppercase 'Q' closes Resolution modal cleanly
    app.handle_key(KeyEvent::new(KeyCode::Char('Q'), KeyModifiers::SHIFT));
    assert!(app.modal.is_none());

    // 6b. Modal-to-modal transition (Actions -> Resolution via Enter) must suppress Enter key-repeat
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(app.modal, Some(Modal::Actions { .. })));
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        app.modal,
        Some(Modal::Resolution {
            purpose: ResolutionPurpose::Play,
            ..
        })
    ));
    app.handle_key(enter_repeat);
    assert!(
        matches!(app.modal, Some(Modal::Resolution { .. })),
        "Enter key-repeat after Actions -> Resolution must not skip resolution picker"
    );
    assert!(app.pending_playback.is_none());
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.modal.is_none());

    // 6c. In LaunchMode::Audio + DefaultQuality::Ask, 'p' falls back to PlayAudio
    app.config.mode = LaunchMode::Audio;
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
    assert!(app.modal.is_none());
    let pb_audio = app
        .pending_playback
        .take()
        .expect("'p' in Audio mode Actions menu should trigger PlayAudio");
    assert!(pb_audio.audio_only);
    assert_eq!(pb_audio.video.id, v1.id);
    app.config.mode = LaunchMode::Default;

    // 6d. DirectVideoLoaded must not overwrite an active modal (e.g. Downloads modal)
    app.search_id = 42;
    app.modal = Some(Modal::Download {
        selected: 0,
        scroll: 0,
    });
    app.handle_message(AppMessage::DirectVideoLoaded {
        search_id: 42,
        video: Box::new(v1.clone()),
        start_secs: None,
    });
    assert!(
        matches!(app.modal, Some(Modal::Download { .. })),
        "DirectVideoLoaded must preserve an already-open modal"
    );
    app.modal = None;
    app.videos = vec![v1.clone(), v2.clone()];
    app.rebuild_filtered(None);

    // 7. Right-click selects row 1 (v2) and opens Actions modal; left-click outside closes it
    let areas = RenderAreas {
        list_area: Rect::new(0, 4, 60, 10),
        actions_modal_area: Rect::new(20, 6, 44, 12),
        actions_list_area: Rect::new(22, 9, 40, 6),
        actions_scroll_offset: 0,
        ..Default::default()
    };
    let rclick = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Right),
        column: 10,
        row: 5, // rel_row = 1 -> v2
        modifiers: KeyModifiers::NONE,
    };
    assert!(app.handle_mouse(rclick, &areas));
    assert_eq!(app.selected, 1);
    assert!(matches!(
        &app.modal,
        Some(Modal::Actions { video, .. }) if video.id == v2.id
    ));

    // Left-click on row 1 (PlayAudio) inside actions_list_area executes immediately
    let lclick_audio = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 25,
        row: 10, // rel = 1 -> PlayAudio
        modifiers: KeyModifiers::NONE,
    };
    assert!(app.handle_mouse(lclick_audio, &areas));
    assert!(app.modal.is_none());
    let pb2 = app
        .pending_playback
        .take()
        .expect("clicking PlayAudio must queue playback");
    assert!(pb2.audio_only);
    assert_eq!(pb2.video.id, v2.id);

    // Clicking outside closes Modal::Actions cleanly
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(app.modal, Some(Modal::Actions { .. })));
    let lclick_out = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 1,
        row: 1,
        modifiers: KeyModifiers::NONE,
    };
    assert!(app.handle_mouse(lclick_out, &areas));
    assert!(app.modal.is_none());

    // 8. Watch History includes RemoveFromWatchHistory, and 'x' removes the entry
    app.open_watch_history();
    assert_eq!(app.browse_source, BrowseSource::WatchHistory);
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        &app.modal,
        Some(Modal::Actions { items, .. }) if items.contains(&VideoAction::RemoveFromWatchHistory)
    ));
    app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert!(app.modal.is_none());
    assert!(app.watch_history.is_empty());

    app.cancel_active_tasks().await;
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&wh_path);
    let _ = std::fs::remove_file(&pref_path);
}

#[tokio::test]
async fn test_format_cache_lru_eviction_and_thumb_generation_cancellation() {
    let (mut app, tmp) = make_app_with_history(&[]);
    let wh_path = app.config.watch_history_file.clone();
    let pref_path = app.config.cookie_pref_file.clone();

    // 1. Fill format_cache to MAX_FORMAT_CACHE_ENTRIES (128), promote entry 0 via read,
    // then insert entry 128: must evict ONLY least-recently-used entry 1 (not clear all 128!).
    let opts = vec![FormatOption::best_auto(), FormatOption::for_height(1080)];
    for i in 0..MAX_FORMAT_CACHE_ENTRIES {
        app.insert_format_cache(format!("vid_{i:07}"), opts.clone());
    }
    assert_eq!(app.format_cache.len(), MAX_FORMAT_CACHE_ENTRIES);

    assert!(app.get_format_cache("vid_0000000").is_some());
    app.insert_format_cache("vid_new_128".to_string(), opts);

    assert_eq!(app.format_cache.len(), MAX_FORMAT_CACHE_ENTRIES);
    assert!(
        app.format_cache.contains_key("vid_0000000"),
        "recently accessed entry must be preserved by LRU"
    );
    assert!(
        !app.format_cache.contains_key("vid_0000001"),
        "least recently used entry must be evicted"
    );
    assert!(app.format_cache.contains_key("vid_new_128"));

    // 2. Stale ThumbnailFailed from an older generation is ignored and does not poison thumbs_failed
    app.screen = Screen::Browse;
    app.videos = vec![Video {
        id: "11111111111".into(),
        title: "First Video".into(),
        channel: "Chan".into(),
        channel_url: None,
        duration: "3:00".into(),
        is_live: false,
        view_count: Some(100),
        views_display: "100".into(),
        age_display: "1d ago".into(),
        upload_ts: Some(1_700_000_000),
        thumb_url: Some("https://i.ytimg.com/vi/11111111111/hqdefault.jpg".into()),
        url: "https://www.youtube.com/watch?v=11111111111".into(),
        relevance_rank: 0,
    }];
    app.rebuild_filtered(None);
    let old_gen = app.current_thumb_generation();
    app.reset_browse_session_cache();
    let cur_gen = app.current_thumb_generation();
    assert_ne!(old_gen, cur_gen);

    assert!(!app.handle_message(AppMessage::ThumbnailFailed {
        video_id: "11111111111".into(),
        generation: old_gen,
    }));
    assert!(!app.thumbs_failed.contains("11111111111"));

    // 3. ThumbnailCancelled for an active-window video clears in-flight without marking failed
    //    and re-marks thumbs_dirty so the video is fetched cleanly.
    app.thumbs_in_flight.insert("11111111111".into());
    app.thumbs_dirty = false;
    assert!(app.handle_message(AppMessage::ThumbnailCancelled {
        video_id: "11111111111".into(),
        generation: cur_gen,
    }));
    assert!(!app.thumbs_in_flight.contains("11111111111"));
    assert!(!app.thumbs_failed.contains("11111111111"));
    assert!(app.thumbs_dirty);

    app.cancel_active_tasks().await;
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&wh_path);
    let _ = std::fs::remove_file(&pref_path);
}

#[tokio::test]
async fn test_cached_watch_badges_bg_progress_redraw_mpv_signal_and_protocol_eviction() {
    let (mut app, tmp) = make_app_with_history(&[]);
    let wh_path = app.config.watch_history_file.clone();
    let pref_path = app.config.cookie_pref_file.clone();

    app.screen = Screen::Browse;
    app.videos = (0..60)
        .map(|i| {
            let id = format!("vid{i:08}");
            Video {
                id: id.clone(),
                title: format!("Video {i}"),
                channel: "Chan".into(),
                channel_url: None,
                duration: "5:00".into(),
                is_live: false,
                view_count: Some(100),
                views_display: "100".into(),
                age_display: "1d ago".into(),
                upload_ts: Some(1_700_000_000),
                thumb_url: Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")),
                url: format!("https://www.youtube.com/watch?v={id}"),
                relevance_rank: i,
            }
        })
        .collect();
    app.rebuild_filtered(None);
    assert!(!app.filtered_has_watch_badges);

    // 1. Recording playback on Search Browse updates cached `filtered_has_watch_badges` immediately
    let v0 = app.videos[0].clone();
    let req = PlaybackRequest {
        video: v0,
        audio_only: false,
        format: None,
        format_label: None,
        cookie_source: None,
        start_secs: None,
        from_url_timestamp: false,
    };
    app.on_mpv_exit(
        req.clone(),
        PlaybackOutcome {
            exit_code: Some(0),
            position_secs: Some(60.0),
            duration_secs: Some(300.0),
            played: true,
            ..PlaybackOutcome::default()
        },
    );
    assert!(app.filtered_has_watch_badges);

    // 2. Distinguish mpv spawn failure vs OS signal termination cleanly
    app.on_mpv_exit(
        req.clone(),
        PlaybackOutcome {
            exit_code: None,
            spawn_failed: true,
            ..PlaybackOutcome::default()
        },
    );
    assert!(
        app.toast
            .as_ref()
            .is_some_and(|t| t.kind == ToastKind::Err && t.message.contains("Failed to start mpv"))
    );

    app.on_mpv_exit(
        req,
        PlaybackOutcome {
            exit_code: None,
            spawn_failed: false,
            ..PlaybackOutcome::default()
        },
    );
    assert!(
        app.toast.as_ref().is_some_and(
            |t| t.kind == ToastKind::Warn && t.message.contains("terminated by signal")
        )
    );

    // 3. Background Downloading progress does NOT trigger extra redraws when Downloads modal is closed,
    //    but stage transitions and open modal DO trigger redraws.
    let (cancel_tx, _cancel_rx) = oneshot::channel();
    app.downloads.push(DownloadJob {
        id: 42,
        video: app.videos[0].clone(),
        kind: DownloadKind::Audio {
            format: AudioDownloadFormat::Mp3,
        },
        used_cookies: None,
        stage: DownloadStage::Starting,
        display_percent: None,
        cancelling: false,
        finished_msg: None,
        last_error: None,
        cancel_tx: Some(cancel_tx),
        task: None,
    });
    app.modal = None;
    assert!(app.handle_message(AppMessage::Download {
        download_id: 42,
        event: DownloadEvent::Progress(DownloadStage::Downloading {
            percent: Some(10.0),
            downloaded: Some("1.0MiB".into()),
            speed: "2MiB/s".into(),
            eta: "00:30".into(),
            phase: None,
        }),
    }));
    assert!(!app.handle_message(AppMessage::Download {
        download_id: 42,
        event: DownloadEvent::Progress(DownloadStage::Downloading {
            percent: Some(15.0),
            downloaded: Some("1.5MiB".into()),
            speed: "3MiB/s".into(),
            eta: "00:25".into(),
            phase: None,
        }),
    }));
    app.modal = Some(Modal::Download {
        selected: 0,
        scroll: 0,
    });
    assert!(app.handle_message(AppMessage::Download {
        download_id: 42,
        event: DownloadEvent::Progress(DownloadStage::Downloading {
            percent: Some(20.0),
            downloaded: Some("2.0MiB".into()),
            speed: "4MiB/s".into(),
            eta: "00:20".into(),
            phase: None,
        }),
    }));
    app.modal = None;

    // 4. Protocol cache eviction enforces the 48-entry cap even when `decoded_images` is empty (non-Kitty)
    assert!(app.decoded_images.is_empty());
    let tiny_img = image::DynamicImage::new_rgba8(2, 2);
    for v in &app.videos {
        app.thumb_protocols.insert(
            v.id.clone(),
            app.picker.new_resize_protocol(tiny_img.clone()),
        );
    }
    assert_eq!(app.thumb_protocols.len(), 60);
    app.evict_distant_thumbs();
    assert!(app.thumb_protocols.len() <= 36);

    // 5. `reset_protocols_after_mpv`: Halfblocks preserves encoded protocols; Kitty clears & bumps generation
    let preserved_count = app.thumb_protocols.len();
    assert!(preserved_count > 0);
    app.thumbs_in_flight.insert("vid00000000".into());
    let before_gen = app.current_thumb_generation();
    app.reset_protocols_after_mpv();
    assert_eq!(app.current_thumb_generation(), before_gen);
    assert_eq!(app.thumb_protocols.len(), preserved_count);
    assert!(app.thumbs_dirty);

    let mut kitty_picker = Picker::halfblocks();
    kitty_picker.set_protocol_type(ProtocolType::Kitty);
    app.picker = Arc::new(kitty_picker);
    app.reset_protocols_after_mpv();
    assert_ne!(app.current_thumb_generation(), before_gen);
    assert!(app.thumb_protocols.is_empty());
    assert!(app.thumbs_in_flight.is_empty());
    assert!(app.thumbs_dirty);

    app.cancel_active_tasks().await;
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&wh_path);
    let _ = std::fs::remove_file(&pref_path);
}

#[tokio::test]
async fn test_browse_back_stack_modal_mouse_clicks_and_deferred_osc52() {
    let (mut app, tmp) = make_app_with_history(&["rust"]);
    let wh_path = app.config.watch_history_file.clone();
    let pref_path = app.config.cookie_pref_file.clone();

    let v1 = Video {
        id: "11111111111".into(),
        title: "Rust Basics".into(),
        channel: "Fireship".into(),
        channel_url: Some("https://www.youtube.com/@Fireship/videos".into()),
        duration: "3:00".into(),
        is_live: false,
        view_count: Some(1000),
        views_display: "1.0K".into(),
        age_display: "1d ago".into(),
        upload_ts: Some(1_701_000_000),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=11111111111".into(),
        relevance_rank: 0,
    };
    let v2 = Video {
        id: "22222222222".into(),
        title: "Tokio Internals".into(),
        channel: "Jon Gjengset".into(),
        channel_url: Some("https://www.youtube.com/@jonhoo/videos".into()),
        duration: "45:00".into(),
        is_live: false,
        view_count: Some(5000),
        views_display: "5.0K".into(),
        age_display: "2d ago".into(),
        upload_ts: Some(1_700_000_000),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=22222222222".into(),
        relevance_rank: 1,
    };
    let ch_v = Video {
        id: "33333333333".into(),
        title: "Channel Video".into(),
        channel: "Jon Gjengset".into(),
        channel_url: Some("https://www.youtube.com/@jonhoo/videos".into()),
        duration: "20:00".into(),
        is_live: false,
        view_count: Some(9000),
        views_display: "9.0K".into(),
        age_display: "3d ago".into(),
        upload_ts: Some(1_702_000_000),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=33333333333".into(),
        relevance_rank: 0,
    };

    // 1. Start in Search Browse on v2, drill into Channel (PlaylistLoaded), then Watch History (Ctrl+H)
    app.screen = Screen::Browse;
    app.browse_source = BrowseSource::Search("rust".into());
    app.active_query = "rust".into();
    app.videos = vec![v1.clone(), v2.clone()];
    app.sort_mode = SortMode::Relevance;
    app.rebuild_filtered(None);
    app.selected = 1;
    assert_eq!(app.selected_video().unwrap().id, v2.id);

    app.search_id = 10;
    app.handle_message(AppMessage::PlaylistLoaded {
        search_id: 10,
        source: BrowseSource::Channel("Jon Gjengset".into()),
        videos: vec![ch_v],
        continuation: None,
        focus_video_id: None,
        start_secs: None,
    });
    assert_eq!(app.browse_back_stack.len(), 1);
    assert_eq!(
        app.browse_source,
        BrowseSource::Channel("Jon Gjengset".into())
    );

    app.watch_history
        .record_playback(&v1, Some(30.0), Some(180.0), false);
    app.open_watch_history();
    assert_eq!(app.browse_back_stack.len(), 2);
    assert_eq!(app.browse_source, BrowseSource::WatchHistory);

    // Esc pops Watch History -> Channel -> Search (restoring v2 selection!), then -> Search screen
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.screen, Screen::Browse);
    assert_eq!(
        app.browse_source,
        BrowseSource::Channel("Jon Gjengset".into())
    );
    assert_eq!(app.browse_back_stack.len(), 1);

    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.screen, Screen::Browse);
    assert_eq!(app.browse_source, BrowseSource::Search("rust".into()));
    assert_eq!(app.selected_video().unwrap().id, v2.id);
    assert!(app.browse_back_stack.is_empty());

    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.screen, Screen::Search);

    // 2. Modal mouse clicks: Resolution resume toggle + option click
    app.screen = Screen::Browse;
    let modal_areas = RenderAreas {
        modal_area: Rect::new(20, 5, 50, 12),
        modal_resume_area: Rect::new(22, 8, 46, 1),
        modal_list_area: Rect::new(22, 9, 46, 2),
        modal_scroll_offset: 0,
        ..Default::default()
    };
    app.modal = Some(Modal::Resolution {
        req_id: 1,
        video: v1.clone(),
        purpose: ResolutionPurpose::Play,
        loading: false,
        loading_msg: String::new(),
        used_cookies: None,
        resume_secs: Some(30.0),
        resume_enabled: true,
        from_url_timestamp: false,
        options: vec![FormatOption::best_auto(), FormatOption::for_height(1080)],
        selected: 0,
        scroll: 0,
        task: None,
    });
    assert!(app.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 25,
            row: 8,
            modifiers: KeyModifiers::NONE,
        },
        &modal_areas
    ));
    assert!(matches!(
        app.modal,
        Some(Modal::Resolution {
            resume_enabled: false,
            ..
        })
    ));
    assert!(app.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 25,
            row: 10,
            modifiers: KeyModifiers::NONE,
        },
        &modal_areas
    ));
    assert!(app.modal.is_none());
    let pb = app
        .pending_playback
        .take()
        .expect("resolution click playback");
    assert_eq!(pb.format_label.as_deref(), Some("1080p  · Full HD"));
    assert_eq!(pb.start_secs, None);

    // 3. CookieConsent single-click selects row 1, double-click confirms Session
    app.modal = Some(Modal::CookieConsent {
        action: PendingCookieAction::Play { req: pb },
        reason: "Age-restricted".into(),
        error_note: None,
        browsers: vec![
            DetectedBrowser {
                label: "Firefox".into(),
                spec: "firefox".into(),
                note: "recommended",
            },
            DetectedBrowser {
                label: "Brave".into(),
                spec: "brave".into(),
                note: "may use keyring",
            },
        ],
        selected: 0,
        scroll: 0,
        has_saved_pref: false,
    });
    let click_row1 = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 25,
        row: 10,
        modifiers: KeyModifiers::NONE,
    };
    assert!(app.handle_mouse(click_row1, &modal_areas));
    assert!(matches!(
        app.modal,
        Some(Modal::CookieConsent { selected: 1, .. })
    ));
    assert!(app.pending_playback.is_none());
    assert!(app.handle_mouse(click_row1, &modal_areas));
    assert!(app.modal.is_none());
    assert_eq!(
        app.pending_playback.take().unwrap().cookie_source,
        Some(CookieSource::from_browser_spec("brave"))
    );

    // 4. Multi-Download modal click selects job 1 (2 rows per job) & outside click backgrounds
    app.downloads.push(DownloadJob {
        id: 101,
        video: v1,
        kind: DownloadKind::Audio {
            format: AudioDownloadFormat::Mp3,
        },
        used_cookies: None,
        stage: DownloadStage::Starting,
        display_percent: None,
        cancelling: false,
        finished_msg: None,
        last_error: None,
        cancel_tx: None,
        task: None,
    });
    app.downloads.push(DownloadJob {
        id: 102,
        video: v2,
        kind: DownloadKind::Audio {
            format: AudioDownloadFormat::Opus,
        },
        used_cookies: None,
        stage: DownloadStage::Starting,
        display_percent: None,
        cancelling: false,
        finished_msg: None,
        last_error: None,
        cancel_tx: None,
        task: None,
    });
    let dl_areas = RenderAreas {
        modal_area: Rect::new(10, 5, 70, 12),
        modal_list_area: Rect::new(12, 8, 66, 4),
        modal_scroll_offset: 0,
        ..Default::default()
    };
    app.modal = Some(Modal::Download {
        selected: 0,
        scroll: 0,
    });
    assert!(app.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 15,
            row: 10,
            modifiers: KeyModifiers::NONE,
        },
        &dl_areas
    ));
    assert!(matches!(
        app.modal,
        Some(Modal::Download { selected: 1, .. })
    ));
    assert!(app.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        },
        &dl_areas
    ));
    assert!(app.modal.is_none());
    assert!(
        app.toast
            .as_ref()
            .is_some_and(|t| t.message.contains("background"))
    );

    // 5. OSC 52 clipboard fallback queues deferred escape sequence for main TUI thread
    assert!(app.pending_osc52.is_none());
    assert!(app.handle_message(AppMessage::ClipboardDone(Ok(
        crate::clipboard::ClipboardOutcome::Osc52("\x1b]52;c;aGk=\x07".into())
    ))));
    assert_eq!(app.pending_osc52.as_deref(), Some("\x1b]52;c;aGk=\x07"));

    // 6. SearchFailed never pushes duplicate Browse snapshots or wipes existing back-stack
    app.modal = None;
    app.screen = Screen::Browse;
    app.browse_back_stack.clear();
    let sid = app.search_id;
    app.is_searching = true;
    assert!(app.handle_message(AppMessage::SearchFailed {
        search_id: sid,
        error: "Channel load failed".into(),
    }));
    assert!(app.browse_back_stack.is_empty());

    // Simulate Browse(Search) -> Channel -> Ctrl+S -> failed search -> Esc returns with back-stack intact
    let v_hist = app.videos[0].clone();
    assert!(app.handle_message(AppMessage::PlaylistLoaded {
        search_id: sid,
        source: BrowseSource::Channel("Fireship".into()),
        videos: vec![v_hist.clone()],
        continuation: None,
        focus_video_id: None,
        start_secs: None,
    }));
    assert_eq!(app.browse_back_stack.len(), 1);
    app.open_search_screen();
    assert_eq!(app.screen, Screen::Search);
    let sid_after_search = app.search_id;
    app.is_searching = true;
    assert!(app.handle_message(AppMessage::SearchFailed {
        search_id: sid_after_search,
        error: "No results".into(),
    }));
    assert_eq!(app.browse_back_stack.len(), 1);

    // Opening Watch History from Search clears stale Browse back-stack
    app.watch_history
        .record_playback(&v_hist, Some(60.0), Some(180.0), false);
    app.open_watch_history();
    assert_eq!(app.browse_source, BrowseSource::WatchHistory);
    assert!(app.browse_back_stack.is_empty());

    // Opening Watch History from Browse and deleting last item pops back to Browse instead of Search
    app.browse_source = BrowseSource::Search("rust".into());
    app.videos = vec![v_hist.clone()];
    app.rebuild_filtered(None);
    app.open_watch_history();
    assert_eq!(app.browse_source, BrowseSource::WatchHistory);
    assert_eq!(app.browse_back_stack.len(), 1);
    app.delete_selected_watch_history();
    assert_eq!(app.screen, Screen::Browse);
    assert_eq!(app.browse_source, BrowseSource::Search("rust".into()));
    assert!(app.browse_back_stack.is_empty());

    // Clearing all Watch History from Browse -> WatchHistory also pops back cleanly
    app.watch_history
        .record_playback(&v_hist, Some(60.0), Some(180.0), false);
    app.open_watch_history();
    assert_eq!(app.browse_source, BrowseSource::WatchHistory);
    assert_eq!(app.browse_back_stack.len(), 1);
    app.modal = Some(Modal::ConfirmClearWatchHistory { count: 1 });
    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert_eq!(app.screen, Screen::Browse);
    assert_eq!(app.browse_source, BrowseSource::Search("rust".into()));
    assert!(app.browse_back_stack.is_empty());

    // 7. Modal::Actions ignores outside clicks before areas are rendered (width == 0)
    app.open_actions_modal();
    assert!(matches!(app.modal, Some(Modal::Actions { .. })));
    let unrendered = RenderAreas::default();
    assert!(!app.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        },
        &unrendered
    ));
    assert!(matches!(app.modal, Some(Modal::Actions { .. })));
    assert!(!app.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Right),
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        },
        &unrendered
    ));
    assert!(matches!(app.modal, Some(Modal::Actions { .. })));

    app.cancel_active_tasks().await;
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&wh_path);
    let _ = std::fs::remove_file(&pref_path);
}

#[tokio::test]
async fn test_v081_stability_performance_and_ergonomics() {
    let (mut app, tmp) = make_app_with_history(&["rust programming guide"]);
    let wh_path = app.config.watch_history_file.clone();
    let pref_path = app.config.cookie_pref_file.clone();

    let v1 = Video {
        id: "11111111111".into(),
        title: "Rust Async Guide".into(),
        channel: "Fireship".into(),
        channel_url: Some("https://www.youtube.com/@Fireship/videos".into()),
        duration: "10:00".into(),
        is_live: false,
        view_count: Some(50_000),
        views_display: "50.0K".into(),
        age_display: "2 days ago".into(),
        upload_ts: Some(1_750_000_000 - 2 * 86_400),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=11111111111".into(),
        relevance_rank: 0,
    };
    let v2 = Video {
        id: "22222222222".into(),
        title: "Rust Lifetimes Explained".into(),
        channel: "Jon Gjengset".into(),
        channel_url: Some("https://www.youtube.com/@jonhoo/videos".into()),
        duration: "30:00".into(),
        is_live: false,
        view_count: Some(80_000),
        views_display: "80.0K".into(),
        age_display: "2 days ago".into(),
        upload_ts: Some(1_750_000_000 - 2 * 86_400),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=22222222222".into(),
        relevance_rank: 1,
    };
    let ch_v = Video {
        id: "33333333333".into(),
        title: "Channel Upload".into(),
        channel: "Fireship".into(),
        channel_url: Some("https://www.youtube.com/@Fireship/videos".into()),
        duration: "5:00".into(),
        is_live: false,
        view_count: Some(10_000),
        views_display: "10.0K".into(),
        age_display: "1 day ago".into(),
        upload_ts: Some(1_750_000_000 - 86_400),
        thumb_url: None,
        url: "https://www.youtube.com/watch?v=33333333333".into(),
        relevance_rank: 0,
    };

    // 1. Word navigation (Ctrl+Left/Right, Alt+B/F) & Alt+Backspace in Search input
    app.screen = Screen::Search;
    app.search_input = "rust async  tokio".into();
    app.search_cursor = app.search_input.chars().count();
    app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL));
    assert_eq!(app.search_cursor, 12); // start of "tokio"
    app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT));
    assert_eq!(app.search_cursor, 5); // start of "async"
    app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL));
    assert_eq!(app.search_cursor, 10); // end of "async"
    app.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::ALT));
    assert_eq!(app.search_cursor, 17); // end of "tokio"
    app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::ALT));
    assert_eq!(app.search_input, "rust async  ");
    assert_eq!(app.search_cursor, 12);

    // 2. Alt+Backspace deletes previous word in Browse live filter
    app.screen = Screen::Browse;
    app.browse_source = BrowseSource::Search("rust".into());
    app.videos = vec![v1.clone(), v2.clone()];
    app.rebuild_filtered(None);
    app.filter_input = "rust async".into();
    app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::ALT));
    assert_eq!(app.filter_input, "rust ");

    // 3. Actions Menu [0] toggle disables resume for PlayAudio, fixed-quality Play, and Resolution drill-down
    app.filter_input.clear();
    app.rebuild_filtered(None);
    app.watch_history
        .record_playback(&v1, Some(90.0), Some(600.0), false);
    app.open_actions_modal();
    assert!(matches!(
        app.modal,
        Some(Modal::Actions {
            resume_secs: Some(_),
            resume_enabled: true,
            ..
        })
    ));
    // Press '0' -> disables resume; press Down + Enter (PlayAudio) -> starts from 0:00 (None)
    app.handle_key(KeyEvent::new(KeyCode::Char('0'), KeyModifiers::NONE));
    assert!(matches!(
        app.modal,
        Some(Modal::Actions {
            resume_enabled: false,
            ..
        })
    ));
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let pb_audio = app.pending_playback.take().expect("PlayAudio from 0:00");
    assert!(pb_audio.audio_only);
    assert_eq!(pb_audio.start_secs, None);

    // Toggling '0' in Actions and choosing Play (with DefaultQuality::Ask) preserves resume_enabled=false in Resolution
    app.format_cache.insert(
        v1.id.clone(),
        vec![FormatOption::best_auto(), FormatOption::for_height(1080)],
    );
    app.open_actions_modal();
    app.handle_key(KeyEvent::new(KeyCode::Char('0'), KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        app.modal,
        Some(Modal::Resolution {
            resume_secs: Some(_),
            resume_enabled: false,
            ..
        })
    ));

    // Preserves resume_enabled=false across FormatFetchResult::AuthRequired -> CookieConsent -> Resolution retry
    let auth_req_id = match app.modal {
        Some(Modal::Resolution { req_id, .. }) => req_id,
        _ => panic!("expected Resolution modal"),
    };
    app.handle_message(AppMessage::FormatsLoaded {
        req_id: auth_req_id,
        video_id: v1.id.clone(),
        result: FormatFetchResult::AuthRequired {
            reason: "Age-restricted".into(),
        },
        tried_cookies: None,
    });
    let consent_action = match &app.modal {
        Some(Modal::CookieConsent {
            action:
                act @ PendingCookieAction::Resolution {
                    resume_enabled: false,
                    ..
                },
            ..
        }) => act.clone(),
        other => {
            panic!("expected CookieConsent carrying resume_enabled=false, got {other:?}")
        }
    };
    app.modal = None;
    app.apply_cookie_approval(
        consent_action,
        CookieSource::Browser {
            spec: "firefox".into(),
            label: "Firefox".into(),
        },
        false,
    );
    assert!(
        matches!(
            app.modal,
            Some(Modal::Resolution {
                resume_secs: Some(_),
                resume_enabled: false,
                ..
            })
        ),
        "reopened Resolution modal after CookieConsent must preserve resume_enabled=false"
    );
    if let Some(Modal::Resolution { task, .. }) = &mut app.modal
        && let Some(h) = task.take()
    {
        h.abort();
    }
    // Also preserves resume_enabled=false on smart-cookie auto-retry in FormatsLoaded
    let smart_req_id = match app.modal {
        Some(Modal::Resolution { req_id, .. }) => req_id,
        _ => panic!("expected Resolution modal"),
    };
    app.handle_message(AppMessage::FormatsLoaded {
        req_id: smart_req_id,
        video_id: v1.id.clone(),
        result: FormatFetchResult::AuthRequired {
            reason: "Age-restricted".into(),
        },
        tried_cookies: None,
    });
    assert!(
        matches!(
            app.modal,
            Some(Modal::Resolution {
                resume_secs: Some(_),
                resume_enabled: false,
                used_cookies: Some(_),
                ..
            })
        ),
        "smart-cookie auto-retry must preserve resume_enabled=false"
    );
    if let Some(Modal::Resolution { task, .. }) = &mut app.modal
        && let Some(h) = task.take()
    {
        h.abort();
    }
    app.modal = None;
    app.session_cookie_source = None;
    app.auth_required_videos.clear();

    // 4. Instant CookieConsent on 'R' retry of auth-failed download — cancelling Esc preserves the failed job,
    //    and confirming a browser replaces it cleanly without duplicates.
    let _dl_permits = app
        .download_sem
        .clone()
        .acquire_many_owned(app.download_sem.available_permits() as u32)
        .await
        .unwrap();
    app.downloads.push(DownloadJob {
        id: 77,
        video: v1.clone(),
        kind: DownloadKind::Audio {
            format: crate::config::AudioDownloadFormat::Mp3,
        },
        used_cookies: None,
        stage: DownloadStage::Starting,
        display_percent: None,
        cancelling: false,
        finished_msg: Some((
            ToastKind::Err,
            "Requires browser cookies — press R to select browser & retry.".into(),
        )),
        last_error: Some("ERROR: Sign in to confirm your age".into()),
        cancel_tx: None,
        task: None,
    });
    app.modal = Some(Modal::Download {
        selected: 0,
        scroll: 0,
    });
    app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    assert!(
        matches!(
            app.modal,
            Some(Modal::CookieConsent {
                action: PendingCookieAction::Download {
                    replace_job_id: Some(77),
                    ..
                },
                ..
            })
        ),
        "retrying auth-failed download without cookies must open CookieConsent immediately"
    );
    // Pressing Esc in CookieConsent must NOT lose the failed download job
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.modal.is_none());
    assert_eq!(app.downloads.len(), 1);
    assert_eq!(app.downloads[0].id, 77);

    // Re-open Download modal, press 'R', and confirm cookie -> replaces job 77 cleanly
    app.modal = Some(Modal::Download {
        selected: 0,
        scroll: 0,
    });
    app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    let dl_action = match &app.modal {
        Some(Modal::CookieConsent { action, .. }) => action.clone(),
        other => panic!("expected CookieConsent, got {other:?}"),
    };
    app.modal = None;
    app.apply_cookie_approval(
        dl_action,
        CookieSource::Browser {
            spec: "firefox".into(),
            label: "Firefox".into(),
        },
        false,
    );
    assert_eq!(app.downloads.len(), 1);
    assert_ne!(app.downloads[0].id, 77);
    assert!(app.downloads[0].is_active());
    app.cancel_active_tasks().await;
    app.downloads.clear();
    app.modal = None;
    app.session_cookie_source = None;
    app.auth_required_videos.clear();

    // Foreground auth failure on DownloadEvent::Finished keeps job retryable if user cancels CookieConsent
    app.downloads.push(DownloadJob {
        id: 88,
        video: v1.clone(),
        kind: DownloadKind::Audio {
            format: crate::config::AudioDownloadFormat::Mp3,
        },
        used_cookies: None,
        stage: DownloadStage::Starting,
        display_percent: None,
        cancelling: false,
        finished_msg: None,
        last_error: Some("ERROR: Sign in to confirm your age".into()),
        cancel_tx: None,
        task: None,
    });
    app.modal = Some(Modal::Download {
        selected: 0,
        scroll: 0,
    });
    app.handle_message(AppMessage::Download {
        download_id: 88,
        event: crate::youtube::DownloadEvent::Finished {
            exit_code: 1,
            saved_name: None,
        },
    });
    assert!(matches!(app.modal, Some(Modal::CookieConsent { .. })));
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.downloads.len(), 1);
    assert!(app.downloads[0].is_failed());
    assert!(app.downloads[0].is_retryable());
    assert!(!app.has_active_downloads());
    app.downloads.clear();
    app.downloads_unseen_done = false;
    drop(_dl_permits);

    // 5. Auto-pagination pauses after transient network error and resumes on manual Ctrl+L
    app.videos = vec![v1.clone(), v2.clone()];
    app.rebuild_filtered(None);
    app.selected = 0;
    app.continuation = Some(Continuation::Search {
        query: "rust".into(),
        token: "TOK_NET".into(),
        anchor_ts: 1_750_000_000,
    });
    app.search_id = 99;
    app.is_loading_more = true;
    app.handle_message(AppMessage::LoadMoreEnded {
        search_id: 99,
        exhausted: false,
        error: Some("Network timeout".into()),
        manual: false,
    });
    assert!(app.auto_load_paused);
    assert!(app.continuation.is_some());
    // Moving to bottom while paused must NOT trigger another auto-load
    app.move_selection(1);
    assert!(!app.is_loading_more);

    // 6. Spinner gating: occluded thumbnail spinner & off-screen is_loading_more do NOT tick 33ms redraws
    app.screen = Screen::Browse;
    app.selected = 0;
    app.thumbs_in_flight.insert(v1.id.clone());
    app.modal = None;
    assert!(app.has_visible_spinner());
    // Solid Orbit 8-frame 7-dot ring cadence: advances every SPINNER_STEP_DIVISOR ticks & wraps cleanly
    assert_eq!(SPINNER_FRAMES, ["⣾", "⣽", "⣻", "⢿", "⡿", "⣟", "⣯", "⣷"]);
    app.reset_animation_phase();
    assert_eq!(app.spinner_tick, 0);
    assert_eq!(app.spinner_char(), SPINNER_FRAMES[0]);
    assert!(app.on_tick());
    assert_eq!(app.spinner_tick, 1);
    assert_eq!(app.spinner_char(), SPINNER_FRAMES[0]);
    assert!(app.on_tick());
    assert_eq!(app.spinner_tick, 2);
    assert_eq!(app.spinner_char(), SPINNER_FRAMES[1]);
    for _ in 0..(SPINNER_FRAMES.len() * SPINNER_STEP_DIVISOR - 2) {
        assert!(app.on_tick());
    }
    assert_eq!(app.spinner_char(), SPINNER_FRAMES[0]);
    app.reset_animation_phase();
    assert_eq!(app.spinner_tick, 0);
    assert_eq!(app.spinner_char(), SPINNER_FRAMES[0]);
    app.modal = Some(Modal::Help { scroll: 0 });
    assert!(
        !app.has_visible_spinner(),
        "modal-occluded thumbnail spinner must not wake 33ms tick"
    );
    app.modal = None;
    app.screen = Screen::Search;
    app.is_loading_more = true;
    assert!(
        !app.has_visible_spinner(),
        "Browse load-more & thumbnail spinners must not tick on Search screen"
    );
    app.thumbs_in_flight.clear();
    app.is_loading_more = false;

    // 6b. Smooth 30 FPS download progress lerp: seeds at 0%, glides monotonically, resets on phase switch,
    //     handles untagged stream resets & non-finite inputs, and snaps cleanly after mpv exit.
    app.downloads.push(DownloadJob {
        id: 505,
        video: v1.clone(),
        kind: DownloadKind::Video {
            format: "best".into(),
            label: "1080p  · Full HD".into(),
            container: crate::config::VideoDownloadFormat::Mkv,
        },
        used_cookies: None,
        stage: DownloadStage::Starting,
        display_percent: None,
        cancelling: false,
        finished_msg: None,
        last_error: None,
        cancel_tx: None,
        task: None,
    });
    assert_eq!(app.downloads[0].rendered_percent(), None);
    app.handle_message(AppMessage::Download {
        download_id: 505,
        event: crate::youtube::DownloadEvent::Progress(DownloadStage::Downloading {
            percent: Some(50.0),
            downloaded: Some("10.0MiB".into()),
            speed: "4.0MiB/s".into(),
            eta: "00:10".into(),
            phase: Some(crate::models::DownloadStreamPhase::Video),
        }),
    });
    assert_eq!(app.downloads[0].rendered_percent(), Some(0.0));
    let mut prev = 0.0;
    for _ in 0..8 {
        assert!(app.on_tick());
        let cur = app.downloads[0].rendered_percent().unwrap();
        assert!(
            cur > prev && cur < 50.0,
            "expected smooth glide: prev={prev} cur={cur}"
        );
        prev = cur;
    }
    for _ in 0..80 {
        assert!(app.on_tick());
    }
    assert_eq!(app.downloads[0].rendered_percent(), Some(50.0));

    // Video -> Audio phase switch restarts smoothly from 0%
    app.handle_message(AppMessage::Download {
        download_id: 505,
        event: crate::youtube::DownloadEvent::Progress(DownloadStage::Downloading {
            percent: Some(25.0),
            downloaded: Some("1.0MiB".into()),
            speed: "4.0MiB/s".into(),
            eta: "00:02".into(),
            phase: Some(crate::models::DownloadStreamPhase::Audio),
        }),
    });
    assert_eq!(app.downloads[0].rendered_percent(), Some(0.0));
    assert!(app.on_tick());
    let after_audio_tick = app.downloads[0].rendered_percent().unwrap();
    assert!(after_audio_tick > 0.0 && after_audio_tick < 25.0);

    // Returning from mpv snaps background progress directly to target
    app.on_mpv_exit(
        PlaybackRequest {
            video: v1.clone(),
            audio_only: false,
            format: None,
            format_label: None,
            cookie_source: None,
            start_secs: None,
            from_url_timestamp: false,
        },
        PlaybackOutcome {
            exit_code: Some(0),
            played: true,
            ..PlaybackOutcome::default()
        },
    );
    assert_eq!(app.downloads[0].rendered_percent(), Some(25.0));

    // Large downward jump without phase change snaps instead of gliding backwards
    app.handle_message(AppMessage::Download {
        download_id: 505,
        event: crate::youtube::DownloadEvent::Progress(DownloadStage::Downloading {
            percent: Some(2.0),
            downloaded: Some("0.1MiB".into()),
            speed: "2.0MiB/s".into(),
            eta: "00:05".into(),
            phase: Some(crate::models::DownloadStreamPhase::Audio),
        }),
    });
    assert_eq!(app.downloads[0].rendered_percent(), Some(2.0));

    // Non-finite percentage never propagates NaN
    app.handle_message(AppMessage::Download {
        download_id: 505,
        event: crate::youtube::DownloadEvent::Progress(DownloadStage::Downloading {
            percent: Some(f64::NAN),
            downloaded: None,
            speed: String::new(),
            eta: String::new(),
            phase: None,
        }),
    });
    assert_eq!(app.downloads[0].rendered_percent(), Some(0.0));

    // PostProcessing clears display_percent cleanly
    app.handle_message(AppMessage::Download {
        download_id: 505,
        event: crate::youtube::DownloadEvent::Progress(DownloadStage::PostProcessing),
    });
    assert_eq!(app.downloads[0].rendered_percent(), None);
    assert_eq!(app.downloads[0].display_percent, None);
    app.downloads.clear();

    // 7. PlaylistLoaded snapshot drill-down preserves RAM thumbnail caches & resize only evicts off-screen protocols
    app.screen = Screen::Browse;
    let tiny_img = image::DynamicImage::new_rgba8(2, 2);
    app.thumb_protocols.insert(
        v1.id.clone(),
        app.picker.new_resize_protocol(tiny_img.clone()),
    );
    app.thumb_protocols.insert(
        v2.id.clone(),
        app.picker.new_resize_protocol(tiny_img.clone()),
    );
    app.handle_message(AppMessage::PlaylistLoaded {
        search_id: 99,
        source: BrowseSource::Channel("Fireship".into()),
        videos: vec![ch_v],
        continuation: None,
        focus_video_id: None,
        start_secs: None,
    });
    assert!(
        app.thumb_protocols.contains_key(&v1.id),
        "drilling into Channel must keep parent Browse thumbnails warm in RAM"
    );
    // Returning via Esc still has cached v1 & v2 protocols
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.thumb_protocols.contains_key(&v1.id));
    assert!(app.thumb_protocols.contains_key(&v2.id));

    // Resize: first init sets preview_pane_size without evicting; title-wrap height change with same pane_size does NOT evict;
    // actual pane resize retains only current video and sets thumbs_dirty
    app.thumbs_dirty = false;
    app.on_preview_pane_resized(Size::new(50, 24), Size::new(46, 16), &v1.id);
    assert_eq!(app.thumb_protocols.len(), 2);
    app.on_preview_pane_resized(Size::new(50, 24), Size::new(46, 14), &v1.id);
    assert_eq!(
        app.thumb_protocols.len(),
        2,
        "title-wrap fit height change without pane resize must not evict cached protocols"
    );
    app.on_preview_pane_resized(Size::new(60, 28), Size::new(56, 20), &v1.id);
    assert_eq!(app.thumb_protocols.len(), 1);
    assert!(app.thumb_protocols.contains_key(&v1.id));
    assert!(app.thumbs_dirty);

    // 8. Stable modal scroll clamping
    assert_eq!(clamp_modal_scroll(0, 3, 4, 8), 0);
    assert_eq!(clamp_modal_scroll(0, 4, 4, 8), 1);
    assert_eq!(clamp_modal_scroll(2, 4, 4, 8), 2); // stays stable when moving up inside viewport
    assert_eq!(clamp_modal_scroll(2, 1, 4, 8), 1); // scrolls up only when leaving top edge
    assert_eq!(clamp_modal_scroll(5, 2, 10, 4), 0); // resets to 0 when all items fit

    // 9. Startup toast surfaces corrupt watch_history.json backup warning
    let bad_wh = tmp.with_extension("corrupt_watch.json");
    let mut bad_wh_bak_os = bad_wh.as_os_str().to_os_string();
    bad_wh_bak_os.push(".bak");
    let bad_wh_bak = std::path::PathBuf::from(bad_wh_bak_os);
    std::fs::write(&bad_wh, "{corrupt").unwrap();
    let mut cfg = app.config.clone();
    cfg.watch_history_file = bad_wh.clone();
    let (tx2, _rx2) = mpsc::unbounded_channel();
    let app2 = App::new(
        cfg,
        crate::youtube::build_http_client(),
        Picker::halfblocks(),
        tx2,
    );
    assert!(
        app2.toast
            .as_ref()
            .is_some_and(|t| t.kind == ToastKind::Warn && t.message.contains(".bak")),
        "corrupt watch history must surface backup warning toast on startup"
    );

    app.cancel_active_tasks().await;
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&wh_path);
    let _ = std::fs::remove_file(&pref_path);
    let _ = std::fs::remove_file(&bad_wh);
    let _ = std::fs::remove_file(&bad_wh_bak);
}
