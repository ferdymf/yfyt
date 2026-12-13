use super::*;
use crate::config::CliOutcome;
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

    // 8. Default quality skips resolution picker on Enter and launches playback directly
    app.modal = None;
    app.config.default_quality = crate::config::DefaultQuality::Height(1080);
    app.videos = vec![video.clone()];
    app.rebuild_filtered(None);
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

    // 3. Resolution modal shows URL timestamp & toggles resume on '0'
    app.format_cache
        .insert("22222222222".into(), vec![FormatOption::best_auto()]);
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
    let pb_resume = app.pending_playback.take().unwrap();
    assert_eq!(pb_resume.start_secs, Some(240.0));
    assert!(!pb_resume.from_url_timestamp);

    // Ctrl+K opens ConfirmClearWatchHistory -> 'y' clears and returns to Search
    app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert!(matches!(
        app.modal,
        Some(Modal::ConfirmClearWatchHistory { count: 1 })
    ));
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
            position_secs: None,
            duration_secs: None,
            eof: false,
            played: false,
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
            position_secs: None,
            duration_secs: None,
            eof: false,
            played: false,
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
            position_secs: None,
            duration_secs: None,
            eof: false,
            played: false,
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
        kind: DownloadKind::AudioMp3,
        used_cookies: None,
        stage: DownloadStage::Starting,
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
        },
        used_cookies: None,
        stage: DownloadStage::Starting,
        cancelling: false,
        finished_msg: None,
        last_error: None,
        cancel_tx: Some(tx1),
        task: None,
    });
    app.screen = Screen::Browse;
    app.videos = vec![v1, v2];
    app.rebuild_filtered(None);
    app.modal = Some(Modal::Download { selected: 0 });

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
            percent: 45.0,
            speed: "8.0MiB/s".into(),
            eta: "00:15".into(),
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
        list_area: Rect::default(),
        history_area: Rect::default(),
        download_pill_area: Rect::new(50, 0, 18, 1),
    };
    let click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 55,
        row: 0,
        modifiers: KeyModifiers::NONE,
    };
    assert!(app.handle_mouse(click, &areas));
    assert!(matches!(app.modal, Some(Modal::Download { selected: 0 })));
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
    assert!(matches!(app.modal, Some(Modal::Download { selected: 0 })));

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
        history_area: Rect::default(),
        download_pill_area: Rect::default(),
    };
    let click_row0 = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 5,
        row: 2,
        modifiers: KeyModifiers::NONE,
    };

    // First click selects row 0 without triggering playback
    assert!(app.handle_mouse(click_row0, &areas));
    assert!(app.pending_playback.is_none());

    // Typing a fuzzy-filter character changes row 0 and must reset double-click state
    app.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
    assert!(app.handle_mouse(click_row0, &areas));
    assert!(
        app.pending_playback.is_none(),
        "clicking row 0 right after filtering must not falsely double-click a different video"
    );

    // Consecutive click on the SAME unfiltered row without intervening keys triggers double-click
    assert!(app.handle_mouse(click_row0, &areas));
    assert!(app.pending_playback.is_some());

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

    // 4. Zero-waste adoption: pressing Enter while video 2 pre-warm is in flight adopts `req_id` & task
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
    app.thumbs_in_flight.insert("11111111111".into());
    app.thumbs_in_flight.insert("22222222222".into());
    assert!(app.is_selected_thumb_loading());
    assert!(!app.handle_message(AppMessage::ThumbnailFailed {
        video_id: "22222222222".into(),
    }));
    assert!(app.handle_message(AppMessage::ThumbnailFailed {
        video_id: "11111111111".into(),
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
        kind: DownloadKind::AudioMp3,
        used_cookies: None,
        stage: DownloadStage::Starting,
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
        kind: DownloadKind::AudioMp3,
        used_cookies: None,
        stage: DownloadStage::Starting,
        cancelling: false,
        finished_msg: Some((ToastKind::Err, "Download failed".into())),
        last_error: Some("ERROR: network timeout".into()),
        cancel_tx: None,
        task: None,
    });
    app.modal = Some(Modal::Download { selected: 0 });
    app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    assert!(!app.has_active_downloads(), "completed job must not retry");

    app.modal = Some(Modal::Download { selected: 1 });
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
