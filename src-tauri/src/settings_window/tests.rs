//! Opening the Settings window, its commands, and what the page's settings
//! events do.
use super::*;

#[test]
fn the_settings_command_leaves_the_main_thread() {
    let _ = settings_event_returns_a_future as fn(_, _);
}

/// Chat builds Settings, then the context menu opens it again. The menu
/// must not activate a document that has not finished loading: raise
/// delivers WM_SETFOCUS, and wry's subclass then MoveFocus and hangs.
#[test]
fn a_menu_open_after_chat_does_not_focus_settings_still_loading() {
    assert_eq!(
        settings_effects(settings_open(false, true, false, false, false)),
        &[SettingsEffect::Build, SettingsEffect::Raise],
        "Chat's first open builds the window and does not emit into it"
    );
    assert!(
        settings_effects(settings_open(true, false, false, false, false)).is_empty(),
        "the context menu must not raise or MoveFocus that window yet"
    );
    assert_eq!(
        settings_effects(settings_open(true, false, true, false, false)),
        &[
            SettingsEffect::Unminimize,
            SettingsEffect::Focus,
            SettingsEffect::Raise,
        ],
        "once the document has loaded, the menu raises and focuses it"
    );
}

/// An emit before navigation leaves the page on about:blank. The reveal
/// rides the snapshot until the document is up, then a reload aims the row.
#[test]
fn chat_reloads_settings_only_after_the_document_has_loaded() {
    assert!(
        !settings_effects(settings_open(true, true, false, false, false))
            .contains(&SettingsEffect::Reload),
        "emitting settings-refresh before navigation leaves the page blank"
    );
    assert_eq!(
        settings_effects(settings_open(true, true, true, false, false)),
        &[
            SettingsEffect::Unminimize,
            SettingsEffect::Focus,
            SettingsEffect::Raise,
            SettingsEffect::Reload,
        ],
        "an open page reloads so the reveal lands"
    );
}

/// A load that never finishes makes every later open a no-op, and the
/// window stays up until the process is killed.
#[test]
fn a_stalled_settings_load_is_not_a_permanent_no_op() {
    assert!(
        settings_effects(settings_open(true, false, false, false, false)).is_empty(),
        "inside the deadline an open still must not MoveFocus"
    );
    assert_ne!(
        settings_open(true, false, false, true, false),
        settings_open(true, false, false, false, false),
        "past the deadline the open is not the same no-op as a load still inside the deadline"
    );
    assert_eq!(
        settings_effects(settings_open(true, false, false, true, false)),
        &[SettingsEffect::Destroy],
        "past the deadline the open destroys the stuck window and does not MoveFocus it"
    );
    assert!(
        settings_effects(settings_open(false, false, false, true, true)).is_empty(),
        "an open while that destroy is in flight does not build into a label Tauri still holds"
    );
    assert_eq!(
        settings_open(true, false, true, true, false),
        SettingsOpen::Focus,
        "a document that has finished is focused, even if the clock is still set"
    );
    assert_eq!(
        settings_open(false, false, false, true, false),
        SettingsOpen::Create,
        "with no window, a stalled flag is a create and not a destroy"
    );
    assert_eq!(
        settings_rebuild_effects(true),
        &[SettingsEffect::Build, SettingsEffect::Raise],
        "when the label frees, the replacement is a new window and still not a Focus"
    );
    assert!(
        settings_rebuild_effects(false).is_empty(),
        "a window the user closed is not built again"
    );
}

#[test]
fn a_settings_load_inside_the_deadline_is_not_stalled() {
    let inside = SETTINGS_LOAD_TIMEOUT.saturating_sub(Duration::from_millis(1));
    assert!(
        !settings_load_expired(Some(inside)),
        "a load still inside the deadline is left alone"
    );
    assert!(
        settings_load_expired(Some(SETTINGS_LOAD_TIMEOUT)),
        "a load that has reached the deadline is stalled"
    );
    assert!(
        !settings_load_expired(None),
        "a missing clock is not a stall, so a healthy open is not destroyed"
    );
}

/// `show_ai_source` is the Chat button's command. Plain Settings would leave
/// the slot empty, so the snapshot has no aim. Reads the body as text, since
/// the command needs a live `AppHandle`.
#[test]
fn the_chat_ai_source_command_aims_settings_at_the_picker() {
    let source = include_str!("../settings_window.rs");
    let from = source
        .find("async fn show_ai_source(")
        .expect("the command exists");
    let body = &source[from..source[from..]
        .find("\n}")
        .map(|n| from + n)
        .expect("body ends")];
    assert!(body.contains("open_settings_at(&app, settings::form::Reveal::AiSource)"));
    assert!(!body.contains("present_settings"));
}

/// Pins the Chat entry points as `async`. On Windows a sync command builds
/// Settings on WebView2's pump thread and the window stays blank. Tray and
/// the menu call `present_settings` on the shell thread.
#[test]
fn settings_opened_from_chat_stays_off_the_webview_pump() {
    fn show<F, Fut>(_f: F)
    where
        F: Fn(tauri::AppHandle) -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
    }
    show(show_settings);
    show(show_ai_source);

    fn hint(action: String, app: tauri::AppHandle, state: tauri::State<'_, SettingsState>) {
        let fut = names_hint_act(action, app, state);
        fn assert_send<T: Send>(_: &T) {}
        assert_send(&fut);
        let _: &dyn std::future::Future<Output = Result<names_hint::HintPush, String>> = &fut;
    }
    let _ = hint as fn(String, tauri::AppHandle, tauri::State<'_, SettingsState>);
}

/// Sync commands run on the main thread. This one must stay async so a
/// settings save or a keychain prompt cannot freeze Chat and the character.
fn settings_event_returns_a_future(app: tauri::AppHandle, payload: SettingsEventPayload) {
    let fut = settings_event(app, payload);
    fn assert_send<T: Send>(_: &T) {}
    assert_send(&fut);
    let _: &dyn std::future::Future<Output = Result<SettingsEventResponse, String>> = &fut;
}

mod settings_event_tests {
    use super::*;
    use crate::model;

    #[test]
    fn set_bool_deserializes_from_js() {
        let json = r#"{"set_bool": "director", "value": true}"#;
        let payload: SettingsEventPayload =
            serde_json::from_str(json).expect("set_bool payload should deserialize");
        match payload {
            SettingsEventPayload::SetBool { set_bool, value } => {
                assert_eq!(set_bool, "director");
                assert!(value);
            }
            _ => panic!("expected SetBool variant"),
        }
    }

    #[test]
    fn set_text_deserializes_from_js() {
        let json = r#"{"set_text": "director_base_url", "value": "https://api.x.ai"}"#;
        let payload: SettingsEventPayload =
            serde_json::from_str(json).expect("set_text payload should deserialize");
        match payload {
            SettingsEventPayload::SetText { set_text, value } => {
                assert_eq!(set_text, "director_base_url");
                assert_eq!(value, "https://api.x.ai");
            }
            _ => panic!("expected SetText variant"),
        }
    }

    #[test]
    fn press_deserializes_from_js() {
        let json = r#"{"press": "apply"}"#;
        let payload: SettingsEventPayload =
            serde_json::from_str(json).expect("press payload should deserialize");
        match payload {
            SettingsEventPayload::Press { press, draft, .. } => {
                assert_eq!(press, "apply");
                assert!(draft.is_none());
            }
            _ => panic!("expected Press variant"),
        }
    }

    #[test]
    fn press_with_draft_deserializes_from_js() {
        let json = r#"{"press":"director_apply","draft":{"harness":"Harness · opencode"}}"#;
        let payload: SettingsEventPayload =
            serde_json::from_str(json).expect("press with draft should deserialize");
        match payload {
            SettingsEventPayload::Press { press, draft, .. } => {
                assert_eq!(press, "director_apply");
                assert_eq!(
                    draft.expect("draft").values.get("harness"),
                    Some(&settings::RowValue::Text("Harness · opencode".into()))
                );
            }
            _ => panic!("expected Press variant"),
        }
    }

    #[test]
    fn press_with_fields_deserializes_from_js() {
        let json = r#"{"press":"spawn","fields":{"new_name":"Nim","new_character":"ghost"}}"#;
        let payload: SettingsEventPayload =
            serde_json::from_str(json).expect("press with fields should deserialize");
        match payload {
            SettingsEventPayload::Press { press, fields, .. } => {
                assert_eq!(press, "spawn");
                assert_eq!(fields.get("new_name").map(String::as_str), Some("Nim"));
                assert_eq!(
                    fields.get("new_character").map(String::as_str),
                    Some("ghost")
                );
            }
            _ => panic!("expected Press variant"),
        }
    }

    #[test]
    fn dismiss_deserializes_from_js() {
        let json = r#"{"dismiss": "instances", "value": "bmo-1"}"#;
        let payload: SettingsEventPayload =
            serde_json::from_str(json).expect("dismiss payload should deserialize");
        match payload {
            SettingsEventPayload::Dismiss { dismiss, value } => {
                assert_eq!(dismiss, "instances");
                assert_eq!(value, "bmo-1");
            }
            _ => panic!("expected Dismiss variant"),
        }
    }

    #[test]
    fn pick_without_fills_deserializes() {
        let json = r#"{"pick": "character", "value": "bmo"}"#;
        let payload: SettingsEventPayload =
            serde_json::from_str(json).expect("pick payload should deserialize");
        match payload {
            SettingsEventPayload::Pick { pick, value, fills } => {
                assert_eq!(pick, "character");
                assert_eq!(value, "bmo");
                assert!(fills.is_none());
            }
            _ => panic!("expected Pick variant"),
        }
    }

    #[test]
    fn pick_with_fills_deserializes() {
        let json = r#"{"pick": "director_base_url_pick", "value": "OpenAI (https://api.openai.com)", "fills": {"row": "director_base_url"}}"#;
        let payload: SettingsEventPayload =
            serde_json::from_str(json).expect("pick with fills should deserialize");
        match payload {
            SettingsEventPayload::Pick {
                pick,
                value,
                fills: Some(fills),
            } => {
                assert_eq!(pick, "director_base_url_pick");
                assert_eq!(value, "OpenAI (https://api.openai.com)");
                assert_eq!(fills.row, "director_base_url");
            }
            _ => panic!("expected Pick variant with fills"),
        }
    }

    #[derive(Default)]
    struct Recorded {
        ran: std::cell::RefCell<Vec<String>>,
        fails: bool,
    }

    impl Recorded {
        fn note(&self, what: &str) -> Result<(), String> {
            self.ran.borrow_mut().push(what.to_string());
            if self.fails {
                return Err("the opener said no".to_string());
            }
            Ok(())
        }

        fn ran(&self) -> Vec<String> {
            self.ran.borrow().clone()
        }
    }

    impl Operations for Recorded {
        fn open_action_log(&self) -> Result<(), String> {
            self.note("open_action_log")
        }

        fn peek_now(&self) -> Result<(), String> {
            self.note("peek_now")
        }

        fn spawn(&self, character: String, name: String) {
            let _ = self.note(&format!("spawn {character} as {name}"));
        }

        fn dismiss(&self, id: String) {
            let _ = self.note(&format!("dismiss {id}"));
        }
    }

    fn one_instance() -> settings::SettingsView {
        settings::SettingsView::from_parts(
            &settings::Settings::default(),
            None,
            Vec::new(),
            vec![settings::InstanceRow {
                id: "bmo-1".to_string(),
                name: "BMO".to_string(),
                character: "bmo".to_string(),
                prompt: String::new(),
            }],
            (false, String::new(), String::new()),
            None,
        )
    }

    fn no_fields() -> std::collections::HashMap<String, String> {
        std::collections::HashMap::new()
    }

    #[test]
    fn opening_the_action_log_runs_here_and_does_not_cross_to_the_page() {
        use settings::form::RowOperation;

        let session = Recorded::default();
        assert_eq!(
            run_operation(&session, &RowOperation::OpenActionLog, &no_fields()),
            Ok(SettingsEventResponse::Nothing)
        );
        assert_eq!(session.ran(), ["open_action_log"]);
    }

    /// Like the Action Log, a peek is Rust's to run: it writes the inbox
    /// file, and the page only hears that nothing redraws.
    #[test]
    fn peeking_now_runs_here_and_does_not_cross_to_the_page() {
        use settings::form::RowOperation;

        let session = Recorded::default();
        assert_eq!(
            run_operation(&session, &RowOperation::PeekNow, &no_fields()),
            Ok(SettingsEventResponse::Nothing)
        );
        assert_eq!(session.ran(), ["peek_now"]);
    }

    /// `AiDraft` carries neither the name nor the Character, so they
    /// ride the Composite's own fields.
    #[test]
    fn new_spawns_under_the_name_and_character_the_page_shows() {
        use settings::form::RowOperation;

        let session = Recorded::default();
        let fields = std::collections::HashMap::from([
            (settings::form::NEW_NAME_ID.to_string(), "Nim".to_string()),
            (
                settings::form::NEW_CHARACTER_ID.to_string(),
                "ghost".to_string(),
            ),
        ]);
        assert_eq!(
            run_operation(&session, &RowOperation::Spawn, &fields),
            Ok(SettingsEventResponse::Nothing)
        );
        assert_eq!(session.ran(), ["spawn ghost as Nim"]);
    }

    #[test]
    fn dismiss_reaches_the_roster_and_a_stale_press_does_not() {
        let session = Recorded::default();
        let view = one_instance();

        assert_eq!(
            dismiss_press(&session, &view, "instances", "bmo-1"),
            SettingsEventResponse::Nothing
        );
        assert_eq!(session.ran(), ["dismiss bmo-1"]);

        // A character the roster let go while the list was on screen.
        assert_eq!(
            dismiss_press(&session, &view, "instances", "ghost-1"),
            SettingsEventResponse::Nothing
        );
        assert_eq!(session.ran(), ["dismiss bmo-1"]);
    }

    /// The clipboard is the page's, because WebKit gives `writeText` the
    /// click's own turn and this command has already spent it.
    #[test]
    fn the_clipboard_operations_still_cross_to_the_page() {
        use settings::form::RowOperation;

        let session = Recorded::default();
        assert_eq!(
            run_operation(&session, &RowOperation::CopyByoSnippet, &no_fields()),
            Ok(SettingsEventResponse::Run {
                operation: RowOperation::CopyByoSnippet,
            })
        );
        assert!(session.ran().is_empty());
    }

    /// A failed open is the user's to see, not a press that did nothing.
    #[test]
    fn a_refused_open_answers_with_the_reason() {
        use settings::form::RowOperation;

        let session = Recorded {
            fails: true,
            ..Recorded::default()
        };
        assert_eq!(
            run_operation(&session, &RowOperation::OpenActionLog, &no_fields()),
            Err("the opener said no".to_string())
        );
    }

    #[test]
    fn response_nothing_serializes() {
        let response = SettingsEventResponse::Nothing;
        let json = serde_json::to_string(&response).expect("should serialize");
        assert_eq!(json, r#"{"action":"nothing"}"#);
    }

    #[test]
    fn response_refresh_serializes() {
        let response = SettingsEventResponse::Refresh;
        let json = serde_json::to_string(&response).expect("should serialize");
        assert_eq!(json, r#"{"action":"refresh"}"#);
    }

    #[test]
    fn response_fill_serializes() {
        let response = SettingsEventResponse::Fill {
            id: "director_base_url".to_string(),
            value: "https://api.openai.com".to_string(),
        };
        let json = serde_json::to_string(&response).expect("should serialize");
        assert!(json.contains(r#""action":"fill""#));
        assert!(json.contains(r#""id":"director_base_url""#));
        assert!(json.contains(r#""value":"https://api.openai.com""#));
    }

    #[test]
    fn byo_preview_serializes_for_the_page() {
        let response = SettingsEventResponse::PreviewByo {
            snippet: "hermes mcp add fidget".into(),
            steps: "Run the command.".into(),
            token: "secret-token".into(),
        };
        let json = serde_json::to_value(response).expect("should serialize");
        assert_eq!(json["action"], "preview_byo");
        assert_eq!(json["snippet"], "hermes mcp add fidget");
        assert_eq!(json["steps"], "Run the command.");
        assert_eq!(json["token"], "secret-token");
    }

    #[test]
    fn response_run_uses_stable_wire_format() {
        use settings::form::RowOperation;
        let response = SettingsEventResponse::Run {
            operation: RowOperation::Spawn,
        };
        let json = serde_json::to_string(&response).expect("should serialize");
        assert_eq!(json, r#"{"action":"run","operation":"spawn"}"#);

        let response = SettingsEventResponse::Run {
            operation: RowOperation::NewSession,
        };
        let json = serde_json::to_string(&response).expect("should serialize");
        assert_eq!(json, r#"{"action":"run","operation":"new_session"}"#);
    }

    /// What Apply writes for a payload the page sent, against the view its
    /// fixtures were drawn from. That view has a key stored.
    fn applied(payload: serde_json::Value) -> Vec<settings::SettingsPatch> {
        let Ok(SettingsEventPayload::Press { press, draft, .. }) = serde_json::from_value(payload)
        else {
            panic!("the payload is a press");
        };
        let mut applied = Vec::new();
        model::tests::with_env(None, None, None, || {
            let view = settings::form::tests::fixture_view(false);
            let description = settings::form::describe();
            let staged = settings::AiDraft {
                rows: draft.unwrap_or_default(),
                description: &description,
            };
            let outcome = settings::controller::handle(
                &settings::controller::Event::Press { id: press },
                &staged,
                &view,
            );
            let response = respond(
                outcome,
                |patch| {
                    applied.push(patch);
                    Ok(())
                },
                |_| panic!("Apply and Cancel run no operation"),
            );
            assert_eq!(response, Ok(SettingsEventResponse::Reset));
        });
        applied
    }

    /// tests/settings-batched-draft.test.js asserts the page's Apply button
    /// sends exactly this after Clear key, so it is the real wire.
    fn apply_after_clear_key() -> serde_json::Value {
        serde_json::from_str(include_str!(
            "../../../tests/fixtures/settings-apply-clear-key.json"
        ))
        .expect("the fixture has to be JSON")
    }

    #[test]
    fn apply_after_clear_key_deletes_the_stored_key() {
        let mut delete = settings::SettingsPatch::default();
        delete.completer.director_api_key = Some(String::new());
        assert_eq!(applied(apply_after_clear_key()), vec![delete]);
    }

    #[test]
    fn a_key_typed_after_clear_key_replaces_the_stored_one() {
        let mut payload = apply_after_clear_key();
        payload["draft"]["director_api_key"] = "sk-new".into(); // pragma: allowlist secret
        let mut replace = settings::SettingsPatch::default();
        replace.completer.director_api_key = Some("sk-new".into());
        assert_eq!(applied(payload), vec![replace]);
    }

    /// tests/settings-batched-draft.test.js asserts the page sends exactly this
    /// when Reasoning effort's picker lands on high. A bare row string matches no
    /// payload variant, and the page fails every pick.
    #[test]
    fn a_reasoning_effort_pick_saves_the_level_and_fills_the_field() {
        let payload = serde_json::from_str(include_str!(
            "../../../tests/fixtures/settings-pick-reasoning-effort.json"
        ))
        .expect("the page's pick has to deserialize");
        let SettingsEventPayload::Pick {
            pick,
            value,
            fills: Some(fills),
        } = payload
        else {
            panic!("the payload is a shortcut pick");
        };
        let mut applied = Vec::new();
        let mut response = None;
        model::tests::with_env(None, None, None, || {
            let view = settings::form::tests::fixture_view(false);
            let description = settings::form::describe();
            let outcome = settings::controller::handle(
                &shortcut_event(pick, value, &fills, &view),
                &settings::AiDraft::live(&description),
                &view,
            );
            response = Some(respond(
                outcome,
                |patch| {
                    applied.push(patch);
                    Ok(())
                },
                |_| panic!("a pick runs no operation"),
            ));
        });
        let mut high = settings::SettingsPatch::default();
        high.completer.director_reasoning_effort = Some("high".into());
        assert_eq!(applied, vec![high]);
        assert_eq!(
            response,
            Some(Ok(SettingsEventResponse::Fill {
                id: "director_reasoning_effort".into(),
                value: "high".into(),
            }))
        );
    }

    #[test]
    fn cancel_after_clear_key_writes_nothing() {
        let cancel = serde_json::json!({ "press": "director_cancel", "fields": {} });
        assert_eq!(applied(cancel), Vec::new());
    }

    /// The page redraws each tab switch from its cached snapshot, so a write it is
    /// not told about comes back undone. `Apply` is the only outcome that writes
    /// without naming a redraw, so this test exists for it.
    #[test]
    fn a_plain_apply_writes_and_answers_refresh() {
        use settings::controller::Outcome;
        let mut applied = Vec::new();
        let mut patch = settings::SettingsPatch::default();
        patch.set_bool(settings::BoolField::DoNotDisturb, true);
        let response = respond(
            Outcome::Apply(patch.clone()),
            |p| {
                applied.push(p);
                Ok(())
            },
            |_| panic!("Apply runs no operation"),
        );
        assert_eq!(response, Ok(SettingsEventResponse::Refresh));
        assert_eq!(applied, vec![patch]);
    }

    #[test]
    fn every_other_outcome_keeps_its_answer() {
        use settings::controller::Outcome;
        use settings::form::RowOperation;
        let mut applied = 0;
        let mut respond_counting = |outcome| {
            respond(
                outcome,
                |_| {
                    applied += 1;
                    Ok(())
                },
                |op| Ok(SettingsEventResponse::Run { operation: op }),
            )
        };
        let patch = settings::SettingsPatch::default();
        assert_eq!(
            respond_counting(Outcome::Nothing),
            Ok(SettingsEventResponse::Nothing)
        );
        assert_eq!(
            respond_counting(Outcome::Reset),
            Ok(SettingsEventResponse::Reset)
        );
        assert_eq!(
            respond_counting(Outcome::ClearKey),
            Ok(SettingsEventResponse::ClearKey)
        );
        assert_eq!(
            respond_counting(Outcome::Commit(Some(patch.clone()))),
            Ok(SettingsEventResponse::Reset)
        );
        assert_eq!(
            respond_counting(Outcome::Commit(None)),
            Ok(SettingsEventResponse::Reset)
        );
        assert_eq!(
            respond_counting(Outcome::Fill {
                id: "director_base_url",
                value: "https://api.anthropic.com",
                patch: None
            }),
            Ok(SettingsEventResponse::Fill {
                id: "director_base_url".to_string(),
                value: "https://api.anthropic.com".to_string(),
            })
        );
        assert_eq!(
            respond_counting(Outcome::Run(RowOperation::Spawn)),
            Ok(SettingsEventResponse::Run {
                operation: RowOperation::Spawn,
            })
        );
        assert_eq!(applied, 1, "only Commit(Some) wrote");
    }

    #[test]
    fn a_failed_write_is_the_answer_not_a_refresh() {
        use settings::controller::Outcome;
        let response = respond(
            Outcome::Apply(settings::SettingsPatch::default()),
            |_| Err("the store said no".to_string()),
            |_| unreachable!(),
        );
        assert_eq!(response, Err("the store said no".to_string()));
    }
}
