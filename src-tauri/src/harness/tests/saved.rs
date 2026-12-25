//! Saved sessions: loading, replay, restarts and dropping conversations.
use super::*;
use crate::harness::session::{SavedSession, SESSION_FILE};

/// The file is a map of remembered ids, not one pointer the next character
/// would inherit. Instance and Character together, because a retarget
/// keeps the Instance and changes the Character Prompt.
#[test]
fn the_session_file_keys_the_id_by_instance_and_character() {
    let (fx, session) = Fixture::new("happy");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(fx.dir.join(SESSION_FILE)).unwrap()).unwrap();
    let slots = saved["sessions"]
        .as_array()
        .expect("remembered ids are keyed, not a single session_id");
    assert_eq!(slots.len(), 1, "{saved}");
    assert_eq!(slots[0]["instance"], json!("buddy-1"));
    assert_eq!(slots[0]["character"], json!("bmo"));
    assert_eq!(slots[0]["session_id"], json!("fresh-id"));
    session.shutdown();
}

#[test]
fn a_replacement_harness_session_hears_the_full_character_prompt() {
    crate::model::tests::with_env(None, None, None, || {
        for (replacement, blank) in [
            ("blanked-input", false),
            ("failed-load", false),
            ("dropped", false),
            ("blanked-input", true),
            ("failed-load", true),
            ("loaded", false),
            ("respawn", false),
            ("refused-fresh", false),
            ("cancelled-fresh", false),
        ] {
            let script = match replacement {
                "respawn" => "die-third-turn",
                "refused-fresh" => "refuse-third-turn",
                "cancelled-fresh" => "cancel-third-turn",
                _ => "load-dead-after-turn",
            };
            let (fx, session) = Fixture::new(script);
            let session = Arc::new(session.with_backoff(Duration::ZERO));
            let director = ModelDirector::new(
                crate::completer::AnyCompleter::Harness(Arc::clone(&session)),
                ["wave", "nap"],
                "buddy-1",
                "bmo",
                blank,
            );
            let context = Context {
                personality: "A penguin with a terminal card.".into(),
                instance_prompt: "Call me Pip.".into(),
                happened: Happened::Chat("Keep my latest question.".into()),
                ..Context::quiet()
            };
            let settings_path = crate::settings::settings_path(session.data.as_path());
            crate::settings::Settings {
                director_model: "some-model".into(),
                ..crate::settings::Settings::default()
            }
            .save(&settings_path)
            .unwrap();
            director.wake(&context);
            director.wake(&context);
            match replacement {
                "blanked-input" => {
                    crate::settings::Settings::default()
                        .save(&settings_path)
                        .unwrap();
                    session.inputs_applied();
                }
                "failed-load" | "loaded" => {
                    session.drop_conversation("buddy-1");
                    let id = if replacement == "failed-load" {
                        "saved-ok"
                    } else {
                        "saved-live"
                    };
                    std::fs::write(fx.dir.join(SESSION_FILE), serde_json::to_string(&json!({
                        "harness": "fake", "sessions": [{"instance": "buddy-1", "character": "bmo", "session_id": id, "blank": blank}]
                    })).unwrap()).unwrap();
                }
                "respawn" => {
                    assert_eq!(director.wake(&context), Wake::Failed);
                }
                _ => session.drop_conversation("buddy-1"),
            }
            let mut request = director.request(&context, None);
            request.prompt.push_str("\nextra chat context");
            let woken = director.wake_request(request.clone(), &|_| {});
            if matches!(replacement, "refused-fresh" | "cancelled-fresh") {
                assert_eq!(woken.wake, Wake::Failed);
                director.wake_request(request, &|_| {});
            }
            director.wake(&context);
            session.shutdown();
            let recorded = std::fs::read_to_string(&fx.count).unwrap();
            let prompts: Vec<String> = recorded
                .lines()
                .filter_map(|line| {
                    let params: Value =
                        serde_json::from_str(line.strip_prefix("prompt-json=")?).unwrap();
                    Some(
                        params
                            .pointer("/prompt/0/text")
                            .unwrap()
                            .as_str()
                            .unwrap()
                            .to_string(),
                    )
                })
                .collect();
            assert!(
                !prompts[1].contains("A penguin"),
                "established turns stay short"
            );
            let restored = &prompts[prompts.len() - 2];
            for layer in ["Keep my latest question.", "extra chat context"] {
                assert!(
                    restored.contains(layer),
                    "{replacement} lost {layer}: {restored}"
                );
            }
            for layer in [
                "A penguin with a terminal card.",
                "wave, nap",
                "Reply with behavior:",
            ] {
                assert_eq!(
                    restored.contains(layer),
                    !blank && replacement != "loaded",
                    "{replacement}, blank={blank}, {layer}: {restored}"
                );
            }
            assert_eq!(
                restored.contains("Call me Pip."),
                replacement != "loaded",
                "{restored}"
            );
            assert_eq!(restored.matches("Your instance_id is buddy-1.").count(), 1);
            assert!(
                !prompts.last().unwrap().contains("A penguin"),
                "the next turn stays short"
            );
        }
    });
}

/// An Instance Prompt change cannot retrofit the opening turn,
/// so the next wake must be `session/new`, not a turn on the old id.
#[test]
fn dropping_a_conversation_opens_a_new_acp_session() {
    let (fx, session) = Fixture::new("happy");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    session.drop_conversation("buddy-1");
    assert_eq!(
        session.complete(&asking("again"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    session.shutdown();

    let prompts = fx.events("prompt");
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert_ne!(
        prompts[0]["session_id"], prompts[1]["session_id"],
        "the new Character Prompt continued the old ACP session: {prompts:?}"
    );
    assert_eq!(fx.count("new"), 2, "session/new was not asked again");
    let saved: SavedSession =
        serde_json::from_str(&std::fs::read_to_string(fx.dir.join(SESSION_FILE)).unwrap()).unwrap();
    assert_eq!(saved.sessions.len(), 1, "{:?}", saved.sessions);
    assert_eq!(saved.sessions[0].session_id, "fresh-id-2");
}

/// The Instance Prompt is in every lane, so dropping the Instance must
/// forget Blank AI as well as the shaped conversation.
#[test]
fn dropping_an_instance_forgets_every_lane() {
    let (fx, session) = Fixture::new("happy");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    let blank = WakeRequest {
        blank: true,
        ..asking("hi")
    };
    assert_eq!(session.complete(&blank, &|_| {}), Ok(Reply::whole("Hello")));
    session.drop_conversation("buddy-1");
    assert_eq!(
        session.complete(&asking("again"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(session.complete(&blank, &|_| {}), Ok(Reply::whole("Hello")));
    session.shutdown();

    let prompts = fx.events("prompt");
    assert_eq!(prompts.len(), 4, "{prompts:?}");
    assert_ne!(
        prompts[0]["session_id"], prompts[2]["session_id"],
        "the shaped lane continued: {prompts:?}"
    );
    assert_ne!(
        prompts[1]["session_id"], prompts[3]["session_id"],
        "the blank lane continued: {prompts:?}"
    );
    assert_eq!(fx.count("new"), 4);
}

/// A restart must not `session/load` the id that save just tore down.
#[test]
fn dropping_a_conversation_forgets_the_saved_id() {
    let (fx, session) = Fixture::new("load");
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"fake","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"saved-ok"},{"instance":"buddy-2","character":"bmo","session_id":"id-b"}]}"#,
    )
    .unwrap();
    session.drop_conversation("buddy-1");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("load"), 0, "the dropped id was loaded back");
    assert_eq!(fx.count("new"), 1);
    assert_eq!(
        session.complete(&asking_as("buddy-2", "bmo", "again"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("load"), 1, "the other Instance was dropped too");
    session.shutdown();
}

/// A saved slot is not a session this Harness can resume. It never
/// advertised `loadSession`, so the open is `session/new`.
#[test]
fn a_harness_without_load_session_opens_new_despite_a_saved_slot() {
    let (fx, session) = Fixture::new("happy");
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"fake","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"saved-ok"}]}"#,
    )
    .unwrap();
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    session.shutdown();

    let loads = fx.count("load");
    let news = fx.count("new");
    assert_eq!(
        loads, 0,
        "session/load count {loads}, session/new count {news}"
    );
    assert!(
        news >= 1,
        "session/load count {loads}, session/new count {news}"
    );
}

/// Bytes that do not parse are not a session to resume. The open is
/// `session/new`, and the save that follows names the id that open minted.
#[test]
fn a_corrupt_session_file_opens_new_and_the_save_names_that_id() {
    let (fx, session) = Fixture::new("load");
    std::fs::write(fx.dir.join(SESSION_FILE), b"not json").unwrap();
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    session.shutdown();

    let loads = fx.count("load");
    let news = fx.count("new");
    assert_eq!(
        loads, 0,
        "session/load count {loads}, session/new count {news}"
    );
    assert!(
        news >= 1,
        "session/load count {loads}, session/new count {news}"
    );
    let prompts = fx.events("prompt");
    let opened = prompts[0]["session_id"]
        .as_str()
        .expect("the prompt names the session that opened");
    let saved: SavedSession = serde_json::from_str(
        &std::fs::read_to_string(fx.dir.join(SESSION_FILE)).expect("the save wrote a file"),
    )
    .expect("the save replaced the corrupt file with JSON");
    assert_eq!(
        saved.sessions.len(),
        1,
        "the save should name only the opened session: {:?}",
        saved.sessions
    );
    assert_eq!(saved.sessions[0].session_id, opened);
}

/// Start a new session drops every live Instance, so every lane has to
/// open with `session/new`. A restart between the two would load a
/// torn-down id back, which is the box this is for.
#[test]
fn a_new_session_for_every_instance_loads_no_old_id() {
    let (fx, session) = Fixture::new("load");
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"fake","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"old-a"},{"instance":"buddy-2","character":"bmo","session_id":"old-b"}]}"#,
    )
    .unwrap();
    for instance in ["buddy-1", "buddy-2"] {
        session.drop_conversation(instance);
    }
    assert_eq!(
        session.complete(&asking_as("buddy-1", "bmo", "hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(
        session.complete(&asking_as("buddy-2", "bmo", "hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    session.shutdown();

    assert_eq!(fx.count("load"), 0, "a dropped id was loaded back");
    assert_eq!(fx.count("new"), 2, "each Instance opens its own session");
    let prompts = fx.events("prompt");
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    for prompt in &prompts {
        assert_ne!(prompt["session_id"], json!("old-a"), "{prompts:?}");
        assert_ne!(prompt["session_id"], json!("old-b"), "{prompts:?}");
    }
    let saved: SavedSession =
        serde_json::from_str(&std::fs::read_to_string(fx.dir.join(SESSION_FILE)).unwrap()).unwrap();
    assert!(
        saved
            .sessions
            .iter()
            .all(|slot| slot.session_id != "old-a" && slot.session_id != "old-b"),
        "{:?}",
        saved.sessions
    );
}

/// Dropping one Instance's conversation must not mint a new session for
/// another Instance that still holds its opening turn.
#[test]
fn dropping_one_instance_leaves_the_other_conversation() {
    let (fx, session) = Fixture::new("happy");
    assert_eq!(
        session.complete(&asking_as("buddy-1", "bmo", "a"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(
        session.complete(&asking_as("buddy-2", "bmo", "b"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    session.drop_conversation("buddy-1");
    assert_eq!(
        session.complete(&asking_as("buddy-2", "bmo", "c"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    session.shutdown();

    let prompts = fx.events("prompt");
    assert_eq!(prompts.len(), 3, "{prompts:?}");
    assert_eq!(
        prompts[1]["session_id"], prompts[2]["session_id"],
        "Instance B was reopened when Instance A saved: {prompts:?}"
    );
}

/// Switching away and back resumes the first Instance's session. The
/// second Instance's id is still remembered.
#[test]
fn switching_back_resumes_the_first_instance_session() {
    let (fx, session) = Fixture::new("happy");
    assert_eq!(
        session.complete(&asking_as("buddy-1", "bmo", "a"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(
        session.complete(&asking_as("buddy-2", "bmo", "b"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(
        session.complete(&asking_as("buddy-1", "bmo", "c"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    session.shutdown();

    let prompts = fx.events("prompt");
    assert_eq!(prompts.len(), 3, "{prompts:?}");
    assert_eq!(prompts[0]["session_id"], prompts[2]["session_id"]);
    assert_ne!(prompts[0]["session_id"], prompts[1]["session_id"]);
    assert_eq!(
        fx.count("new"),
        2,
        "A was minted again: {}",
        fx.count("new")
    );
    assert_eq!(fx.count("spawn"), 1);
}

/// A Character switch is a different identity. Switching back loads the
/// previous Character's session rather than leaving the new Character
/// holding the old transcript.
#[test]
fn a_character_switch_does_not_keep_the_previous_transcript() {
    let (fx, session) = Fixture::new("happy");
    assert_eq!(
        session.complete(&asking_as("buddy-1", "bmo", "a"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(
        session.complete(&asking_as("buddy-1", "timber-wolf", "b"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(
        session.complete(&asking_as("buddy-1", "bmo", "c"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    session.shutdown();

    let prompts = fx.events("prompt");
    assert_eq!(prompts.len(), 3, "{prompts:?}");
    assert_ne!(
        prompts[0]["session_id"], prompts[1]["session_id"],
        "Timber Wolf continued BMO's session"
    );
    assert_eq!(prompts[0]["session_id"], prompts[2]["session_id"]);
    assert_eq!(fx.count("new"), 2);
}

#[test]
fn a_restart_loads_each_instance_session_from_the_file() {
    let (fx, session) = Fixture::new("load");
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"fake","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"id-a"},{"instance":"buddy-2","character":"bmo","session_id":"id-b"}]}"#,
    )
    .unwrap();
    assert_eq!(
        session.complete(&asking_as("buddy-1", "bmo", "again"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(
        session.complete(&asking_as("buddy-2", "bmo", "again"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    session.shutdown();
    let prompts = fx.events("prompt");
    assert_eq!(prompts[0]["session_id"], json!("id-a"));
    assert_eq!(prompts[1]["session_id"], json!("id-b"));
    assert_eq!(fx.count("load"), 2);
    assert_eq!(fx.count("new"), 0, "restart minted instead of loading");
}

/// The old single pointer cannot be attributed, so it is not applied
/// to every character.
#[test]
fn an_unattributed_legacy_id_is_not_applied_to_an_instance() {
    let (fx, session) = Fixture::new("load");
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"session_id":"saved-ok","harness":"fake"}"#,
    )
    .unwrap();
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("load"), 0, "the leftover id was applied");
    assert_eq!(fx.count("new"), 1);
    session.shutdown();
}

/// `session/load` replays the conversation as updates before it answers,
/// and a load that fails after replaying falls back to `session/new`.
/// Both are history, not a Harness working between turns.
#[test]
fn a_loaded_sessions_replay_is_not_work_between_turns() {
    for saved in ["saved-ok", "stale"] {
        let (fx, session) = Fixture::new("load-replay");
        std::fs::write(
            fx.dir.join(SESSION_FILE),
            format!(
                r#"{{"harness":"fake","sessions":[{{"instance":"buddy-1","character":"bmo","session_id":"{saved}"}}]}}"#
            ),
        )
        .unwrap();
        assert_eq!(
            session.complete(&asking("hi"), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
        assert_eq!(fx.count("load"), 1);
        assert_eq!(fx.events("tool_call"), Vec::<Value>::new(), "{saved}");
        session.shutdown();
    }
}

/// A loaded session's replay reaches its Instance's Chat whole and in
/// order, once: prompts, thinking, replies, tool calls, and the plan. A
/// respawn's replay is already held, not a wake, a live plan, or thinking.
#[test]
fn a_loaded_sessions_replay_is_restored_once_and_wakes_nobody() {
    let (fx, session) = Fixture::new("load-history");
    let session = session.with_backoff(Duration::ZERO);
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"fake","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"saved-ok"}]}"#,
    )
    .unwrap();
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Err("Harness 已退出".to_string())
    );
    assert_eq!(
        session.complete(&asking("again"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("load"), 2);
    let mut restored = Vec::new();
    for forwarded in fx.forwarded.try_iter() {
        match forwarded {
            Forwarded::Restored(Restored { instance, history }) => {
                restored.push((instance, history))
            }
            Forwarded::InboundWake(wake) => {
                panic!("replay woke {}: {}", wake.instance, wake.dialogue)
            }
            Forwarded::Plan { steps, .. } if !steps.is_empty() => {
                panic!("replay drew a live plan: {steps:?}")
            }
            Forwarded::Thought { line, .. } if !line.is_empty() => {
                panic!("replay drew live thinking: {line}")
            }
            _ => {}
        }
    }
    let text = |text: &str| text.to_string();
    assert_eq!(
        restored,
        vec![(
            text("buddy-1"),
            vec![
                Replayed::Prompt {
                    text: text("the first wake's prompt")
                },
                Replayed::Thought {
                    text: text("Weighing it")
                },
                Replayed::Reply {
                    text: text("wave\nHello from before")
                },
                Replayed::ToolCall {
                    id: text("replayed"),
                    title: text("replayed"),
                    name: None,
                    kind: Some(text("other")),
                    status: Some(text("failed")),
                    raw_input: None,
                    raw_output: None,
                    locations: vec![],
                    content: vec![crate::tool_content::ToolPiece::Text {
                        text: text("no such file")
                    }],
                },
                Replayed::Plan {
                    steps: vec![PlanStep {
                        content: text("Read the roster"),
                        priority: text("medium"),
                        status: text("completed"),
                    }]
                },
                Replayed::Prompt {
                    text: text("the second wake's prompt")
                },
                Replayed::Thought { text: text("hmm") },
                Replayed::Reply {
                    text: text("nod | Still here\n\nDone.\n\nStretch break!")
                },
            ]
        )]
    );
    assert_eq!(fx.events("tool_call"), Vec::<Value>::new());
    session.shutdown();
}

#[test]
fn a_resource_only_replay_is_restored_as_rows() {
    let (fx, session) = Fixture::new("load-resources");
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"fake","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"saved-ok"}]}"#,
    )
    .unwrap();
    let _ = session.complete(&asking("hi"), &|_| {});
    assert_eq!(fx.count("load"), 1);
    let restored: Vec<Vec<Replayed>> = fx
        .forwarded
        .try_iter()
        .filter_map(|forwarded| match forwarded {
            Forwarded::Restored(Restored { history, .. }) => Some(history),
            _ => None,
        })
        .collect();
    let text = |text: &str| text.to_string();
    assert_eq!(
        restored,
        vec![vec![
            Replayed::Prompt {
                text: text("[spec](https://example.com/spec.md)")
            },
            Replayed::Thought {
                text: text("[image image/png]")
            },
            Replayed::Reply {
                text: text("[spec](https://example.com/spec.md)")
            },
        ]]
    );
    session.shutdown();
}

/// A replayed tool call keeps what it carried: a diff as its path and line
/// counts, a terminal as its id, a mark for non-text content, text as
/// sent, and every location. A `tool_call_update` replaces the locations.
#[test]
fn a_replayed_tool_call_keeps_its_content_and_locations() {
    let (fx, session) = Fixture::new("load-tools");
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"fake","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"saved-ok"}]}"#,
    )
    .unwrap();
    let _ = session.complete(&asking("hi"), &|_| {});
    let restored: Vec<Value> = fx
        .forwarded
        .try_iter()
        .filter_map(|forwarded| match forwarded {
            Forwarded::Restored(Restored { history, .. }) => {
                Some(serde_json::to_value(history).unwrap())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        restored,
        vec![json!([
            {"type": "tool_call", "id": "t-edit", "title": "Edit main.rs",
             "kind": "edit", "status": "completed",
             "locations": [{"path": "/Users/oded/src/main.rs", "line": 12}],
             "content": [
                {"type": "diff", "path": "/Users/oded/src/main.rs", "added": 3, "removed": 1, "approximate": false},
                {"type": "text", "text": "wrote 2 hunks"},
             ]},
            {"type": "tool_call", "id": "t-run", "title": "cargo test",
             "kind": "execute", "status": "completed",
             "locations": [],
             "content": [
                {"type": "terminal", "label": "Terminal term-7"},
                {"type": "text", "text": "running 3 tests"},
             ]},
            {"type": "tool_call", "id": "t-media", "title": "Fetch page",
             "kind": "fetch", "status": "completed",
             "locations": [{"path": "/tmp/page.html", "line": null}],
             "content": [
                {"type": "mark", "markdown": "[spec](https://example.com/spec.md)"},
                {"type": "mark", "markdown": "[image image/png]"},
                {"type": "mark", "markdown": "[link passwd file:///etc/passwd]"},
             ]},
            {"type": "tool_call", "id": "t-clear", "title": "Cleared",
             "kind": "read", "status": "in_progress",
             "locations": [{"path": "/a", "line": null}], "content": []},
            {"type": "tool_call", "id": "t-swap", "title": "Swapped",
             "kind": "read", "status": "in_progress",
             "locations": [{"path": "/new", "line": 5}], "content": []},
            {"type": "tool_call", "id": "t-late", "title": "Late call",
             "kind": null, "status": null,
             "locations": [{"path": "/etc/hosts", "line": 3}],
             "content": [{"type": "text", "text": "no start"}]},
        ])]
    );
    session.shutdown();
}

/// A load that fails after replaying falls back to `session/new`. The new
/// session never said what that replay holds, so Chat is not handed it.
#[test]
fn a_failed_loads_replay_is_not_restored() {
    let (fx, session) = Fixture::new("load-history");
    let session = session.with_backoff(Duration::ZERO);
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"fake","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"stale"}]}"#,
    )
    .unwrap();
    let _ = session.complete(&asking("hi"), &|_| {});
    assert_eq!(fx.count("load"), 1);
    assert_eq!(fx.count("new"), 1);
    let restored = fx
        .forwarded
        .try_iter()
        .filter(|forwarded| matches!(forwarded, Forwarded::Restored(_)))
        .count();
    assert_eq!(restored, 0);
    session.shutdown();
}

#[test]
fn a_saved_session_is_loaded_and_a_stale_one_falls_back_to_new() {
    let (fx, session) = Fixture::new("load");
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"fake","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"saved-ok"}]}"#,
    )
    .unwrap();
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("load"), 1);
    assert_eq!(fx.count("new"), 0);
    assert_eq!(session.inspect().session_id.as_deref(), Some("saved-ok"));
    session.shutdown();

    let (fx, session) = Fixture::new("load");
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"fake","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"stale"}]}"#,
    )
    .unwrap();
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("load"), 1);
    assert_eq!(fx.count("new"), 1);
    let saved = std::fs::read_to_string(fx.dir.join(SESSION_FILE)).unwrap();
    assert!(saved.contains("fresh-id"), "{saved}");
    session.shutdown();

    // Another Harness's session is not ours to load.
    let (fx, session) = Fixture::new("load");
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"other","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"saved-ok"}]}"#,
    )
    .unwrap();
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("load"), 0);
    session.shutdown();
}

/// `hermes` answers a `session/load` it cannot honour with an empty
/// success result, so the id is dead and only a turn says so. One reopen,
/// and the retry lands on a session the Harness actually has.
#[test]
fn a_load_that_did_not_restore_reopens_once_and_the_retry_lands() {
    let (fx, session) = Fixture::new("load-dead");
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"fake","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"saved-ok"}]}"#,
    )
    .unwrap();
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("load"), 1);
    assert_eq!(fx.count("new"), 1, "the dead id was kept");
    assert_eq!(fx.count("prompt"), 2);
    assert_eq!(fx.count("spawn"), 1, "a reopen is not a respawn");
    assert_eq!(session.inspect().session_id.as_deref(), Some("fresh-id"));
    // And the next launch cannot read the dead id back out of the file.
    let saved = std::fs::read_to_string(fx.dir.join(SESSION_FILE)).unwrap();
    assert!(saved.contains("fresh-id"), "{saved}");
    session.shutdown();
}

/// The reopen is one attempt, not a ladder. A Harness that refuses the
/// fresh session too has answered.
#[test]
fn a_reopened_session_that_refuses_again_is_a_refusal() {
    let (fx, session) = Fixture::new("load-refusal");
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"fake","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"saved-ok"}]}"#,
    )
    .unwrap();
    let reply = session.complete(&asking("hi"), &|_| {});
    assert!(
        reply.as_ref().is_err_and(|why| why.contains("refusal")),
        "{reply:?}"
    );
    assert_eq!(fx.count("new"), 1);
    assert_eq!(fx.count("prompt"), 2, "the reopen was tried more than once");
    session.shutdown();
}

/// A provider error says nothing about the session, so the loaded id stays
/// and the next turn goes to the same conversation.
#[test]
fn a_provider_failure_on_a_loaded_session_keeps_its_id() {
    let (fx, session) = Fixture::new("load-transport");
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"fake","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"saved-ok"}]}"#,
    )
    .unwrap();
    let reply = session.complete(&asking("hi"), &|_| {});
    assert!(
        reply
            .as_ref()
            .is_err_and(|why| why.contains("ECONNREFUSED")),
        "{reply:?}"
    );
    assert_eq!(fx.count("new"), 0, "a transport error dropped the session");
    let saved = std::fs::read_to_string(fx.dir.join(SESSION_FILE)).unwrap();
    assert!(saved.contains("saved-ok"), "{saved}");
    assert_eq!(
        session.complete(&asking("again"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("load"), 1);
    assert_eq!(fx.count("new"), 0);
    session.shutdown();
}

/// An error that names the session as missing is the dead-id case too.
#[test]
fn a_session_not_found_on_a_loaded_session_reopens() {
    let (fx, session) = Fixture::new("load-gone");
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"fake","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"saved-ok"}]}"#,
    )
    .unwrap();
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("new"), 1);
    let saved = std::fs::read_to_string(fx.dir.join(SESSION_FILE)).unwrap();
    assert!(saved.contains("fresh-id"), "{saved}");
    session.shutdown();
}

/// `cancelled` is a stop reason, not evidence the load failed. Reopening
/// would re-send a prompt carrying the Instance Prompt a save just
/// replaced. A cancel says nothing about the id.
#[test]
fn a_cancelled_turn_is_not_reopened_as_a_failed_load() {
    let (fx, session) = Fixture::new("load-slow");
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"fake","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"saved-ok"}]}"#,
    )
    .unwrap();
    let session = Arc::new(session.with_timeout(Duration::from_secs(10)));
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    assert!(fx.wait_for("prompt", 1), "the first turn never went out");
    // The cancel arrives the way a save's does, through the path a newer
    // wake already takes. The loser writes its own line before the winner
    // gets the lock, so what it did with the cancel is settled here.
    assert_eq!(
        session.complete(&asking("again"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    let withdrawn = worker.join().unwrap().unwrap_err();
    assert!(withdrawn.contains("cancelled"), "{withdrawn}");
    assert_eq!(fx.count("load"), 1);
    assert_eq!(fx.count("new"), 0, "the cancelled turn threw the id away");
    assert_eq!(fx.count("prompt"), 2, "the cancelled turn was re-prompted");
    session.shutdown();
}
