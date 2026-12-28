//! Settings, its file and Hotkey, and the fixtures the module tests share.
use super::*;
use crate::secrets::MemoryStore;
use crate::{dev_flags, model};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Instant;

static NEXT: AtomicU64 = AtomicU64::new(0);

/// The process id too: `NEXT` and the thread id start over in every test
/// process, so two runs at once, or a process-per-test runner, would share a file.
pub(super) fn temp_path() -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "fidget-settings-{}-{n}-{:?}.json",
        std::process::id(),
        std::thread::current().id()
    ))
}

/// A missing file is first-run, not an error: that is how every new user starts.
#[test]
fn a_missing_file_is_first_run_defaults() {
    let path = std::env::temp_dir().join("fidget-settings-does-not-exist.json");
    let _ = fs::remove_file(&path);

    assert_eq!(Settings::load(&path), Settings::default());
    assert!(Settings::default().director_enabled);
    assert!(Settings::default().proactive_wakes);
    assert!(Settings::default().hide_in_fullscreen);
    assert!(Settings::default().sound);
    assert!(!Settings::default().do_not_disturb);
    assert!(!Settings::default().hidden);
    assert!(!Settings::default().launch_at_login);
    assert_eq!(Settings::default().hide_hotkey, DEFAULT_HIDE_HOTKEY);
}

/// What the user set is what the next launch reads. That is the whole file.
#[test]
fn a_saved_document_round_trips() {
    let path = temp_path();
    let _ = fs::remove_file(&path);

    let settings = Settings {
        director_enabled: false,
        proactive_wakes: false,
        do_not_disturb: true,
        sound: false,
        hidden: true,
        hide_in_fullscreen: false,
        hide_hotkey: Hotkey {
            control: true,
            option: false,
            shift: true,
            command: false,
            key: 'H',
        },
        launch_at_login: true,
        excluded_applications: vec!["1Password".to_string(), "Keychain Access".to_string()],
        character: "nim".to_string(),
        instances: vec![InstanceSpec::fresh("bmo", "Beemo")],
        director_base_url: "https://api.x.ai".into(),
        director_model: "grok-4.6".into(),
        director_timeout_secs: "45".into(),
        director_max_tokens: "300".into(),
        director_reasoning_effort: "high".into(),
        director_wake_secs: "300".into(),
        harness: "custom".into(),
        harness_command: "opencode acp".into(),
        harness_auth_retry_secs: "5".into(),
        harness_turn_timeout_secs: "90".into(),
        byo_harness: "hermes".into(),
        mcp_bin: "/opt/fidget-mcp".into(),
        harness_cwd: String::new(),
        hover_delay_ms: String::new(),
        pi_project_mcp: true,
        harness_memory: true,
        trace_frames: true,
        trace_hittest: true,
        trace_director: true,
        trace_engine: true,
        trace_bubble: true,
        director_blank: true,
        capturable: true,
        screen_peek: false,
        chat_ui: "minimal".into(),
        chat_appearance: ChatAppearance::System,
        language: String::new(),
        use_accessibility: true,
        use_window_names: false,
        use_input_monitoring: true,
        caffeinate_display: true,
        caffeinate_idle: true,
        caffeinate_disk: true,
        caffeinate_system: true,
        first_run_tour_shown: false,
        names_hint_dismissed: false,
    };
    settings.save(&path).expect("save");

    assert_eq!(Settings::load(&path), settings);
    let _ = fs::remove_file(&path);
}

/// A stale in-memory copy saving over the file must not drop the wake
/// interval an external edit set; a typed new value still wins.
#[test]
fn a_blank_wake_interval_does_not_overwrite_the_files() {
    let path = temp_path();
    let _ = fs::remove_file(&path);
    Settings {
        director_wake_secs: "1200".into(),
        ..Settings::default()
    }
    .save(&path)
    .expect("save set");
    Settings::default().save(&path).expect("save blank");
    assert_eq!(Settings::load(&path).director_wake_secs, "1200");
    Settings {
        director_wake_secs: "240".into(),
        ..Settings::default()
    }
    .save(&path)
    .expect("save typed");
    assert_eq!(Settings::load(&path).director_wake_secs, "240");
    assert!(!path.with_extension("json.tmp").exists());
    let _ = fs::remove_file(&path);
}

/// Do Not Disturb is quiet but not gone: it takes the sound and leaves the
/// visual cue, and it never turns the sound back on.
#[test]
fn sound_is_allowed_only_when_on_and_not_disturbing() {
    let mut settings = Settings::default();
    assert!(settings.sound_allowed());
    settings.do_not_disturb = true;
    assert!(!settings.sound_allowed());
    settings.sound = false;
    assert!(!settings.sound_allowed());
    settings.do_not_disturb = false;
    assert!(!settings.sound_allowed());
}

/// Only macOS draws Disk, so elsewhere Disk alone is an empty set and a
/// patch cannot leave it as the only flag on.
#[cfg(not(target_os = "macos"))]
#[test]
fn disk_counts_for_nothing_off_macos() {
    let mut settings = Settings {
        caffeinate_display: false,
        caffeinate_idle: false,
        ..Settings::default()
    };
    assert!(settings.caffeinate_flags().is_ok());
    settings.apply(SettingsPatch {
        caffeinate_system: Some(false),
        ..SettingsPatch::default()
    });
    assert!(
        settings.caffeinate_system,
        "Disk alone cannot keep the set non-empty"
    );
    settings.caffeinate_system = false;
    assert!(settings.caffeinate_flags().is_err());
}

#[test]
fn a_saved_light_appearance_loads_as_light() {
    let path = temp_path();
    let settings = Settings {
        chat_appearance: ChatAppearance::Light,
        ..Settings::default()
    };
    settings.save(&path).expect("save");
    assert_eq!(Settings::load(&path).chat_appearance, ChatAppearance::Light);
    let _ = fs::remove_file(&path);
}

#[test]
fn a_light_token_in_either_case_loads_as_light() {
    for json in [
        r#"{"chat_appearance":"light"}"#,
        r#"{"chat_appearance":"Light"}"#,
    ] {
        let path = temp_path();
        fs::write(&path, json).expect("write");
        assert_eq!(
            Settings::load(&path).chat_appearance,
            ChatAppearance::Light,
            "{json}"
        );
        let _ = fs::remove_file(&path);
    }
}

#[test]
fn the_saved_document_does_not_carry_an_api_key() {
    let path = temp_path();
    let settings = Settings {
        director_base_url: "https://api.x.ai".to_string(),
        director_model: "grok-4.6".to_string(),
        ..Settings::default()
    };
    settings.save(&path).expect("save");
    let text = fs::read_to_string(&path).expect("read");
    assert!(!text.contains("api_key"), "{text}");
    assert!(!text.contains("sk-"), "{text}");
    let _ = fs::remove_file(&path);
}

/// A hand-edit that drops a key, or an older file, must not refuse to load.
#[test]
fn a_partial_document_fills_missing_keys_from_defaults() {
    let path = temp_path();
    fs::write(&path, r#"{"director_enabled":false}"#).expect("write");

    let settings = Settings::load(&path);
    assert!(!settings.director_enabled);
    assert!(settings.proactive_wakes, "unset proactive stays on");
    assert!(
        settings.sound,
        "a file from before the setting stays audible"
    );
    assert!(settings.hide_in_fullscreen);
    assert!(
        settings.harness_cwd.is_empty(),
        "a file from before the row is empty, which is the data folder"
    );
    assert!(settings.director_base_url.is_empty());
    assert!(settings.director_model.is_empty());
    assert!(settings.pi_project_mcp);
    assert!(
        settings.screen_peek,
        "a file from before the toggle still lets the adapter peek"
    );
    assert!(
        settings.harness_memory,
        "a file from before the toggle lets the Harness remember"
    );
    assert!(
        settings.caffeinate_display
            && settings.caffeinate_idle
            && settings.caffeinate_disk
            && settings.caffeinate_system,
        "a file from before the flags stays on all four"
    );
    assert_eq!(settings.chat_appearance, ChatAppearance::System);
    let _ = fs::remove_file(&path);
}

/// #1730: only a missing file is a first launch. The data dir alone, a file
/// setup wrote, garbage (a hand-edit), or any other read error is a later one.
#[test]
fn only_a_missing_file_is_a_first_launch() {
    let dir = std::env::temp_dir().join(format!(
        "fidget-first-launch-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    let path = settings_path(&dir);
    assert!(Settings::load_launch(&path).1, "no data dir and no file");

    fs::create_dir_all(&dir).expect("data dir");
    assert!(Settings::load_launch(&path).1, "a data dir with no file");

    let (first, _) = Settings::load_launch(&path);
    write_settings_file(&first, &path).expect("setup's save");
    assert_eq!(
        Settings::load_launch(&path),
        (first, false),
        "after setup's save"
    );

    fs::write(&path, "not json {").expect("write");
    assert_eq!(
        Settings::load_launch(&path),
        (Settings::default(), false),
        "unparsable"
    );

    // A directory in the file's place fails the read, but not as NotFound.
    fs::remove_file(&path).expect("remove");
    fs::create_dir(&path).expect("a directory at the settings path");
    assert_eq!(
        Settings::load_launch(&path),
        (Settings::default(), false),
        "a read error other than NotFound"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// Garbage is first-run rather than a crash. The character staying up is the
/// product; the file can be rewritten the next time something is toggled.
#[test]
fn a_corrupt_document_degrades_to_defaults() {
    let path = temp_path();
    fs::write(&path, "not json {").expect("write");

    assert_eq!(Settings::load(&path), Settings::default());
    let _ = fs::remove_file(&path);
}

#[test]
fn settings_sit_in_the_data_dir() {
    assert_eq!(
        settings_path(Path::new("/tmp/fidget")),
        PathBuf::from("/tmp/fidget/settings.json")
    );
}

#[test]
fn a_rebound_hotkey_names_its_own_key_not_the_shipped_b() {
    assert_eq!(key_code_name('H').as_deref(), Some("KeyH"));
    assert_eq!(key_code_name('B').as_deref(), Some("KeyB"));
    assert_eq!(key_code_name('1'), None);
}

#[test]
fn unchecking_consent_stops_using_it_without_a_file_grant() {
    let mut settings = Settings::default();
    #[cfg(target_os = "macos")]
    {
        settings.apply(SettingsPatch {
            use_accessibility: Some(true),
            ..SettingsPatch::default()
        });
        assert!(settings.use_accessibility);
        settings.apply(SettingsPatch {
            use_accessibility: Some(false),
            ..SettingsPatch::default()
        });
        assert!(!settings.use_accessibility);
    }
    #[cfg(target_os = "linux")]
    {
        settings.apply(SettingsPatch {
            use_window_names: Some(true),
            ..SettingsPatch::default()
        });
        assert!(settings.use_window_names);
        settings.apply(SettingsPatch {
            use_window_names: Some(false),
            ..SettingsPatch::default()
        });
        assert!(!settings.use_window_names);
    }
    #[cfg(target_os = "windows")]
    {
        settings.apply(SettingsPatch {
            use_window_names: Some(true),
            ..SettingsPatch::default()
        });
        assert!(settings.use_window_names);
        settings.apply(SettingsPatch {
            use_window_names: Some(false),
            ..SettingsPatch::default()
        });
        assert!(!settings.use_window_names);
    }
    let view = SettingsView::from_parts(
        &settings,
        None,
        Vec::new(),
        Vec::new(),
        (false, String::new(), String::new()),
        None,
    );
    assert!(
        !view.consent[0].wanted,
        "unchecking has to show off even if the OS still holds the grant"
    );

    // Consent rows must appear in row_values by their row_id.
    let values = view.row_values();
    #[cfg(target_os = "macos")]
    {
        assert_eq!(
            values.get(form::CONSENT_ACCESSIBILITY_ID),
            Some(&RowValue::Bool(settings.use_accessibility)),
            "Accessibility checkbox value must match settings.use_accessibility"
        );
    }
    #[cfg(target_os = "windows")]
    {
        assert_eq!(
            values.get(form::CONSENT_WINDOW_NAMES_ID),
            Some(&RowValue::Bool(settings.use_window_names)),
            "The window-names checkbox value must match settings.use_window_names"
        );
    }
    #[cfg(target_os = "macos")]
    {
        assert_eq!(
            values.get(form::CONSENT_SCREEN_RECORDING_ID),
            Some(&RowValue::Bool(settings.use_window_names)),
            "Screen Recording checkbox value must match settings.use_window_names"
        );
        assert_eq!(
            values.get(form::CONSENT_INPUT_MONITORING_ID),
            Some(&RowValue::Bool(settings.use_input_monitoring)),
            "Input Monitoring checkbox value must match settings.use_input_monitoring"
        );
    }
    #[cfg(target_os = "linux")]
    {
        assert_eq!(
            values.get(form::CONSENT_PORTAL_SCREENCAST_ID),
            Some(&RowValue::Bool(settings.use_window_names)),
            "The Linux window-names checkbox value must match settings.use_window_names"
        );
    }
}

pub(super) fn endpoint_settings() -> Settings {
    Settings {
        director_base_url: "https://api.openai.com".into(),
        director_model: "gpt-4o-mini".into(),
        ..Settings::default()
    }
}

fn stall_the_save_of(path: &Path) {
    *SAVE_STALL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(path.to_path_buf());
}

/// The two save stalls share one slot and one stalling flag. Running them
/// together would let one replace the stall the other is waiting on.
fn settings_save_tests() -> std::sync::MutexGuard<'static, ()> {
    static ORDER: Mutex<()> = Mutex::new(());
    ORDER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn a_later_settings_edit_is_what_the_file_keeps() {
    let _order = settings_save_tests();
    let settings = Arc::new(Mutex::new(Settings::default()));
    let path = temp_path();
    stall_the_save_of(&path);
    let first = {
        let settings = Arc::clone(&settings);
        let path = path.clone();
        thread::spawn(move || flush_settings(&settings, &path))
    };
    let until = Instant::now() + Duration::from_secs(5);
    while !SAVE_STALLING.load(Ordering::SeqCst) {
        assert!(Instant::now() < until, "the settings save never stalled");
        thread::sleep(Duration::from_millis(10));
    }
    settings.lock().expect("settings").hidden = true;
    let second = {
        let settings = Arc::clone(&settings);
        let path = path.clone();
        thread::spawn(move || flush_settings(&settings, &path))
    };
    assert!(first.join().expect("first flush").is_ok());
    assert!(second.join().expect("second flush").is_ok());
    assert!(
        Settings::load(&path).hidden,
        "the stalled snapshot overwrote the later edit"
    );
    let _ = std::fs::remove_file(&path);
}

/// The AI tab's live state, with or without a stored key.
pub(super) fn director_view(api_key_set: bool) -> SettingsView {
    let fingerprint = if api_key_set {
        "len=12 last=key1".to_string()
    } else {
        String::new()
    };
    SettingsView::from_parts(
        &endpoint_settings(),
        None,
        Vec::new(),
        Vec::new(),
        (api_key_set, fingerprint, String::new()),
        None,
    )
}

/// The menu must not print the stored Mac spelling on a Linux or
/// Windows keyboard, which has no such keys.
#[test]
fn the_shipped_default_reads_as_each_platforms_own_chord() {
    let default = DEFAULT_HIDE_HOTKEY;
    for (words, expected) in [
        (ModifierWords::Mac, "Control-Option-Command-B"),
        (ModifierWords::Linux, "Ctrl-Alt-Super-B"),
        (ModifierWords::Windows, "Ctrl-Alt-Win-B"),
    ] {
        assert_eq!(default.display(words), expected);
    }
    for words in [ModifierWords::Linux, ModifierWords::Windows] {
        let printed = default.display(words);
        assert!(!printed.contains("Option"), "{printed} names a Mac key");
        assert!(!printed.contains("Command"), "{printed} names a Mac key");
    }
}

#[test]
fn a_chord_with_no_modifiers_prints_just_the_letter() {
    let printed = Hotkey {
        control: false,
        option: false,
        shift: false,
        command: false,
        key: 'H',
    }
    .display(ModifierWords::Mac);
    assert_eq!(printed, "H");
}

/// Custom with nothing typed is Off, not a spawn of nothing: `launch`
/// would index `argv[0]` on an empty command line.
#[test]
fn a_custom_source_with_no_command_line_is_off() {
    let settings = Settings {
        harness: form::HARNESS_CUSTOM_VALUE.to_string(),
        harness_command: "   ".to_string(),
        ..Settings::default()
    };
    assert_eq!(settings.harness_source(), None);
    assert!(crate::harness::launch(settings.harness_source().as_deref()).is_none());
}

/// What the user picked is what the app spawns — the whole of the row, and
/// the half `FIDGET_HARNESS` alone could not survive.
#[test]
fn the_completer_source_round_trips_through_the_file() {
    crate::model::tests::with_harness(None, || {
        let path = temp_path();
        let _ = fs::remove_file(&path);

        let mut settings = Settings::default();
        let mut patch = SettingsPatch::default();
        patch.set_text(TextField::Harness, form::HARNESS_CUSTOM);
        patch.set_text(TextField::HarnessCommand, "  grok agent stdio  ");
        settings.apply(patch);
        settings.save(&path).expect("save");

        let read = Settings::load(&path);
        assert_eq!(read.harness, form::HARNESS_CUSTOM_VALUE);
        assert_eq!(read.harness_command, "grok agent stdio");
        let launch = crate::harness::from_settings(read.harness_source().as_deref())
            .expect("the saved row names a Harness");
        assert_eq!(launch.argv, ["grok", "agent", "stdio"]);

        // The typed command line outlives a swing through a preset, so
        // coming back to Custom does not ask for it again.
        let mut patch = SettingsPatch::default();
        patch.set_text(TextField::Harness, "Harness · hermes");
        let mut read = read;
        read.apply(patch);
        assert_eq!(read.harness_source().as_deref(), Some("hermes"));
        assert_eq!(read.harness_command, "grok agent stdio");

        let _ = fs::remove_file(&path);
    });
}

#[test]
fn a_bad_chat_appearance_token_loads_as_system_and_keeps_a_sibling() {
    for json in [
        r#"{"director_enabled":false,"chat_appearance":"sepia"}"#,
        r#"{"director_enabled":false,"chat_appearance":null}"#,
        r#"{"director_enabled":false,"chat_appearance":1}"#,
    ] {
        let path = temp_path();
        fs::write(&path, json).expect("write");
        let settings = Settings::load(&path);
        assert_eq!(settings.chat_appearance, ChatAppearance::System, "{json}");
        assert!(!settings.director_enabled, "{json}");
        let _ = fs::remove_file(&path);
    }
}

/// A hotkey hide that does not write `hidden` comes back on restart, and a
/// later settings patch of something else would overwrite HideRules with
/// the stale flag. The menu already persists; the hotkey must too.
#[test]
fn hiding_from_the_hotkey_is_what_the_next_launch_reads() {
    let mut rules = HideRules::default();
    let mut settings = Settings::default();
    assert!(!settings.hidden);

    toggle_away(&mut rules, &mut settings);
    assert!(rules.is_away());
    assert!(
        settings.hidden,
        "hotkey hide must set the same flag the menu writes"
    );

    let path = temp_path();
    settings.save(&path).expect("save");
    let loaded = Settings::load(&path);
    let mut restarted = HideRules::default();
    restarted.set_away(loaded.hidden);
    assert!(restarted.is_away());
    let _ = fs::remove_file(&path);
}

/// The field the Input Monitoring checkbox writes, which seeds
/// `consent::wanted`. Off ships: `DESIGN.md` decision 9 does not let a
/// first run ask.
#[test]
#[cfg(target_os = "macos")]
fn unchecking_input_monitoring_clears_store_intent() {
    let mut settings = Settings::default();
    assert!(!settings.wants_consent(CapabilityId::InputMonitoring));

    settings.apply(SettingsPatch {
        use_input_monitoring: Some(true),
        ..SettingsPatch::default()
    });
    assert!(settings.use_input_monitoring);
    assert!(settings.wants_consent(CapabilityId::InputMonitoring));

    settings.apply(SettingsPatch {
        use_input_monitoring: Some(false),
        ..SettingsPatch::default()
    });
    assert!(
        !settings.wants_consent(CapabilityId::InputMonitoring),
        "unchecking has to stop the tap even though macOS keeps the grant"
    );
}

#[test]
fn a_slow_settings_save_does_not_block_the_frame_lock() {
    let _order = settings_save_tests();
    let settings = Arc::new(Mutex::new(Settings::default()));
    let path = temp_path();
    stall_the_save_of(&path);
    let (tx, rx) = mpsc::channel();
    let shared = Arc::clone(&settings);
    let file = path.clone();
    thread::spawn(move || {
        let _ = tx.send(save_after_release(&shared, &file));
    });
    let until = Instant::now() + Duration::from_secs(5);
    while !SAVE_STALLING.load(Ordering::SeqCst) {
        assert!(Instant::now() < until, "the settings save never stalled");
        thread::sleep(Duration::from_millis(10));
    }
    let started = Instant::now();
    let guard = settings.lock().expect("settings");
    let elapsed = started.elapsed();
    drop(guard);
    assert!(
        elapsed < Duration::from_millis(500),
        "the frame loop waited {:?} on the settings file",
        elapsed
    );
    assert!(rx.recv_timeout(Duration::from_secs(4)).unwrap().is_ok());
    let _ = std::fs::remove_file(&path);
}

/// The hover delay row saves through a patch, shows what the variable
/// imposes, and reaches the overlay without a relaunch.
#[test]
fn the_hover_delay_round_trips_and_the_view_shows_the_env() {
    model::tests::with_env(None, None, None, || {
        let mut patch = SettingsPatch::default();
        assert!(patch.set_text(TextField::HoverDelayMs, "800"));
        let mut settings = Settings::default();
        apply_with_store(&mut settings, &MemoryStore::new(), patch).unwrap();
        assert_eq!(settings.hover_delay_ms, "800");
        assert_eq!(
            crate::overlay_window::hover_delay_ms(),
            800,
            "the overlay's next frame carries it"
        );

        let view = endpoint_view(&settings);
        assert_eq!(view.variable_texts[form::HOVER_DELAY_MS_ID], "800");

        std::env::set_var(crate::overlay_window::HOVER_DELAY_MS_VAR, "300");
        let view = endpoint_view(&settings);
        std::env::remove_var(crate::overlay_window::HOVER_DELAY_MS_VAR);
        assert_eq!(view.variable_texts[form::HOVER_DELAY_MS_ID], "300");
        dev_flags::seed(&Settings::default());
    });
}

pub(super) fn endpoint_view(settings: &Settings) -> SettingsView {
    SettingsView::from_parts(
        settings,
        None,
        Vec::new(),
        Vec::new(),
        (false, String::new(), String::new()),
        None,
    )
}
