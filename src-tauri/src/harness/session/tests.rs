//! Turns: wakes, asks and answers, cancels, timeouts, deaths, retargets and
//! shutdown.
use super::*;
use crate::acp_wire::Event;
use crate::harness::launch::launch;
use crate::harness::stream::parsed_fields;
use crate::harness::tests::*;
use crate::harness::{attached, attachment, attachment_test_hold, retarget, FAIL_SWITCH_SPAWN};
use fidget_core::director::{Context, Happened, ModelDirector, Wake};
use fidget_core::engine::BehaviorProposal;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::mpsc;

#[test]
fn happy_path_concatenates_chunks_and_records_the_session() {
    let (fx, session) = Fixture::new("happy");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    let saved: SavedSession =
        serde_json::from_str(&std::fs::read_to_string(fx.dir.join(SESSION_FILE)).unwrap()).unwrap();
    assert_eq!(saved.sessions[0].session_id, "fresh-id");
    assert_eq!(saved.harness, "fake");
    assert_eq!(saved.agent.as_deref(), Some("fake-agent"));
    let inspect = session.inspect();
    assert!(inspect.mcp_http);
    assert_eq!(inspect.agent.as_deref(), Some("fake-agent"));
    assert!(std::fs::read_to_string(fx.dir.join(action_log::FILE))
        .unwrap()
        .contains("\"event\":\"turn\""));
    session.shutdown();
}

/// Two Character Instances never share an ACP session, even when they
/// are the same Character, and turns that alternate between them each go
/// back to their own. One Harness child throughout.
#[test]
fn two_character_instances_do_not_share_an_acp_session() {
    let (fx, session) = Fixture::new("happy");
    for instance in ["buddy-1", "buddy-2", "buddy-1", "buddy-2"] {
        assert_eq!(
            session.complete(&asking_as(instance, "bmo", "hi"), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
    }
    session.shutdown();

    let sessions = prompt_sessions(&fx);
    assert_eq!(
        sessions,
        [
            json!("fresh-id"),
            json!("fresh-id-2"),
            json!("fresh-id"),
            json!("fresh-id-2")
        ],
        "a turn went to another Instance's session"
    );
    assert_eq!(fx.count("spawn"), 1, "a second Completer was spawned");
    let saved: SavedSession =
        serde_json::from_str(&std::fs::read_to_string(fx.dir.join(SESSION_FILE)).unwrap()).unwrap();
    assert_eq!(saved.sessions.len(), 2, "{:?}", saved.sessions);
}

/// The Harness Director's Dialogue reaches the bubble a chunk at a time,
/// before the turn ends, and the Behavior name never does.
#[test]
fn a_harness_answer_is_spoken_as_its_chunks_land() {
    let (_fx, session) = Fixture::new("speaking");
    let director = ModelDirector::new(session, ["wave"], "buddy-1", "bmo", false);
    let heard = std::cell::RefCell::new(Vec::new());

    let woken = director.wake_request(asking("hi"), &|line| heard.borrow_mut().push(line));

    assert_eq!(heard.into_inner(), ["Good ", "Good morning"]);
    assert_eq!(
        woken.wake,
        Wake::Proposed(BehaviorProposal {
            behavior: "wave".to_string(),
            dialogue: Some("Good morning".to_string()),
            direction: None,
            source: fidget_core::engine::AnimationSource::AiRequested,
        })
    );
}

/// The Shell hands Directors an `AnyCompleter`, so the tools invitation
/// has to survive that wrapper, not just the bare Session.
#[test]
fn a_harness_wake_is_invited_to_use_its_tools() {
    let (_fx, session) = Fixture::new("speaking");
    let completer = crate::completer::AnyCompleter::Harness(Arc::new(session));
    let director = ModelDirector::new(completer, ["wave"], "buddy-1", "bmo", false);

    let request = director.request(&crate::completer::tests::wake_context(), None);

    assert!(
        request.layers.contains("use the tools you have"),
        "the Harness opening invites tool use: {}",
        request.layers
    );
}

/// Blank-AI mode is a different conversation. One session serving both
/// would answer a blank prompt out of a Character it was told to forget,
/// and the mode would measure a prompt it claims not to have sent.
#[test]
fn a_blank_wake_does_not_continue_the_shaped_session() {
    let (fx, session) = Fixture::new("happy");
    assert_eq!(
        session.complete(&asking_as("buddy-1", "bmo", "hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    let blank = WakeRequest {
        blank: true,
        ..asking_as("buddy-1", "bmo", "hi")
    };
    assert_eq!(session.complete(&blank, &|_| {}), Ok(Reply::whole("Hello")));
    session.shutdown();

    let prompts = fx.events("prompt");
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert_ne!(
        prompts[0]["session_id"], prompts[1]["session_id"],
        "the blank wake continued the Character's session: {prompts:?}"
    );
    // Remembered apart too, so a restart resumes each mode where it was
    // rather than loading one into the other.
    let saved: SavedSession =
        serde_json::from_str(&std::fs::read_to_string(fx.dir.join(SESSION_FILE)).unwrap()).unwrap();
    assert_eq!(saved.sessions.len(), 2, "{:?}", saved.sessions);
    assert!(
        saved.sessions.iter().any(|slot| slot.blank),
        "the blank session is marked as one: {:?}",
        saved.sessions
    );
}

/// Ctrl+C shuts the Harness down, then `RunEvent::Exit` does it again.
/// The second call must not wait out another reap.
#[test]
fn a_second_shutdown_does_not_reap_again() {
    let (_fx, session) = Fixture::new("happy");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    session.shutdown();
    let again = Instant::now();
    session.shutdown();
    assert!(
        again.elapsed() < Duration::from_millis(500),
        "the second shutdown waited {:?} — that is another reap",
        again.elapsed()
    );
}

#[test]
fn shutdown_before_a_child_exists_is_repeatable() {
    let (_fx, session) = Fixture::new("happy");
    session.shutdown();
    session.shutdown();
}

/// Off may race `spawn_preflight`. A spawn that lands after `shutdown`
/// must not store a live child the HTTP Completer then cannot see.
#[test]
fn shutdown_refuses_a_later_turn() {
    let (_fx, session) = Fixture::new("happy");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    session.shutdown();
    assert_eq!(
        session.complete(&asking("again"), &|_| {}),
        Err("Harness 已断开".to_string())
    );
}

#[test]
fn a_refusal_is_an_err() {
    let (fx, session) = Fixture::new("refusal");
    let reply = session.complete(&asking("hi"), &|_| {});
    assert!(
        reply.as_ref().is_err_and(|why| why.contains("refusal")),
        "{reply:?}"
    );
    // Only a loaded id is reopened. This session came from `session/new`,
    // so the refusal is the Harness's answer to the prompt.
    assert_eq!(fx.count("new"), 1);
    assert_eq!(fx.count("prompt"), 1);
    // The words the turn came back with outlive it, because every reader
    // downstream otherwise has only "no proposal" to say about a Harness
    // that is answering.
    assert!(
        session
            .inspect()
            .last_error
            .is_some_and(|why| why.contains("refusal")),
        "{:?}",
        session.inspect().last_error
    );
    session.shutdown();
}

#[test]
fn garbage_between_messages_is_skipped() {
    let (_fx, session) = Fixture::new("garbage");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    session.shutdown();
}

#[test]
fn initialize_payload_advertises_form_and_url_elicitation() {
    let (fx, session) = Fixture::new("hello");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    let params = fx.initialize_params();
    assert_eq!(
        params["clientCapabilities"]["elicitation"],
        json!({"form": {}, "url": {}})
    );
    session.shutdown();
}

#[test]
fn elicitation_round_trip_records_the_chosen_option() {
    let (fx, session) = Fixture::new("elicitation");
    let session = Arc::new(session);
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    let form = fx.form();
    assert_eq!(form.message, "How should I approach this refactoring?");
    assert_eq!(form.field, "strategy");
    assert_eq!(form.options.len(), 3);
    session.answer_elicitation(&form.request, ElicitationAnswer::Accept("balanced".into()));
    assert_eq!(worker.join().unwrap(), Ok(Reply::whole("ok:balanced")));
    assert!(fx.wait_for("elicit:accept", 1));
    assert!(fx.wait_for("elicit-value:balanced", 1));
    assert_eq!(fx.settled(), (form.request, Some("balanced".to_string())));
    session.shutdown();
}

#[test]
fn elicitation_round_trip_records_a_decline() {
    let (fx, session) = Fixture::new("elicitation");
    let session = Arc::new(session);
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    let form = fx.form();
    session.answer_elicitation(&form.request, ElicitationAnswer::Decline);
    assert_eq!(worker.join().unwrap(), Ok(Reply::whole("ok:declined")));
    assert!(fx.wait_for("elicit:decline", 1));
    assert_eq!(fx.settled(), (form.request, Some("decline".to_string())));
    session.shutdown();
}

#[test]
fn claude_sessions_start_with_fidget_mcp_approved() {
    let (calls, _rx) = mpsc::channel();
    assert!(crate::mcp_http::serve(calls).is_some());

    let (fx, mut session) = Fixture::new("hello");
    session.launch.name = "claude".into();
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("fidget-approval"), 1);
    session.shutdown();

    let (fx, mut session) = Fixture::new("load-replay");
    session.launch.name = "claude".into();
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"claude","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"saved-ok"}]}"#,
    )
    .unwrap();
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("load"), 1);
    assert_eq!(fx.count("fidget-approval"), 1);
    session.shutdown();

    let (fx, session) = Fixture::new("hello");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("fidget-approval"), 0);
    session.shutdown();

    let (fx, mut session) = Fixture::new("permission");
    session.launch.name = "claude".into();
    let session = Arc::new(session);
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("run shell"), &|_| {}))
    };
    let ask = fx.ask();
    assert_eq!(ask.title.as_deref(), Some("rm -rf /"));
    session.answer_permission(&ask.request, "reject");
    assert_eq!(worker.join().unwrap(), Ok(Reply::whole("ok:reject")));
    assert_eq!(fx.count("fidget-approval"), 1);
    session.shutdown();
}

#[test]
fn permission_request_reaches_the_hook_and_the_answer_completes_the_turn() {
    let (fx, session) = Fixture::new("permission");
    let session = Arc::new(session);
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    let ask = fx.ask();
    assert_eq!(ask.title.as_deref(), Some("rm -rf /"));
    assert_eq!(ask.kind.as_deref(), Some("execute"));
    // What the tool call says about itself has to survive the trip, or
    // the surface is left asking the user to approve a kind.
    assert_eq!(ask.content, ["Delete everything?"]);
    assert_eq!(ask.input, Some(json!({"command": "rm -rf /"})));
    assert_eq!(ask.locations, ["/"]);
    assert_eq!(ask.options.len(), 2);
    session.answer_permission(&ask.request, "allow");
    assert_eq!(worker.join().unwrap(), Ok(Reply::whole("ok:allow")));
    assert!(fx.wait_for("perm:selected", 1));
    // Every other open window has to retire the row this one answered,
    // and draw the option that actually won rather than its own click.
    assert_eq!(fx.settled(), (ask.request, Some("allow".to_string())));
    session.shutdown();
}

/// A Harness that works past its turn, like a cron fire. Its tool call
/// reaches the Action Log, its thought the Thinking row, its text Chat, and
/// its ask Chat, where it is answered.
#[test]
fn work_between_turns_reaches_the_user_and_its_ask_is_answered() {
    let (fx, session) = Fixture::new("between-turn");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    let mut thoughts = Vec::new();
    let mut said = Vec::new();
    let ask = loop {
        match fx.forwarded.recv_timeout(Duration::from_secs(5)) {
            Ok(Forwarded::Ask { ask, .. }) => break ask,
            Ok(Forwarded::Thought { instance, line }) => thoughts.push((instance, line)),
            Ok(Forwarded::InboundWake(wake)) => said.push((wake.instance, wake.dialogue)),
            Ok(_) => {}
            Err(_) => panic!("the between-turn ask never reached Chat"),
        }
    };
    assert_eq!(ask.title.as_deref(), Some("Remind the user"));
    assert!(
        thoughts.contains(&("buddy-1".to_string(), "between turns".to_string())),
        "{thoughts:?}"
    );
    assert!(
        said.contains(&(
            "buddy-1".to_string(),
            "Your reminder: time to stretch!".to_string()
        )),
        "between-turn agent text never reached the user: {said:?}"
    );
    let titles: Vec<Value> = fx
        .events("tool_call")
        .iter()
        .map(|line| line["title"].clone())
        .collect();
    assert_eq!(titles, [json!("cron fired")]);
    session.answer_permission(&ask.request, "allow");
    assert!(
        fx.wait_for("perm:selected", 1),
        "the answer never reached the Harness"
    );
    assert_eq!(fx.settled(), (ask.request, Some("allow".to_string())));
    session.shutdown();
}

/// An ask held from between turns is answered while Fidget's next turn
/// runs, so the answer has to reach the Harness from inside that turn.
#[test]
fn a_held_ask_is_answered_during_a_later_turn() {
    let (fx, session) = Fixture::new("between-turn-held");
    let session = Arc::new(session.with_timeout(Duration::from_secs(2)));
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    let ask = fx.ask();
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("again"), &|_| {}))
    };
    assert!(fx.wait_for("prompt", 2), "the second turn never went out");
    session.answer_permission(&ask.request, "allow");
    assert_eq!(worker.join().unwrap(), Ok(Reply::whole("ok:allow")));
    let settled = fx
        .forwarded
        .try_iter()
        .find_map(|forwarded| match forwarded {
            Forwarded::Settled { request, option } => Some((request, option)),
            _ => None,
        });
    assert_eq!(settled, Some((ask.request, Some("allow".to_string()))));
    session.shutdown();
}

/// A closed session's thought from between turns has ended, so its
/// Thinking row closes with it. Dialogue accumulated between turns is
/// emitted as an inbound wake before the close.
#[test]
fn closing_a_session_ends_its_thought_from_between_turns() {
    let (fx, session) = Fixture::new("between-turn");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    // The ask is the last thing the Harness sends between turns, so once
    // it is forwarded the dialogue before it has been collected. The thought
    // is not enough: the dialogue follows it on the wire.
    let mut buffered = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut asked = false;
    while !asked && std::time::Instant::now() < deadline {
        if let Ok(forwarded) = fx.forwarded.recv_timeout(Duration::from_millis(100)) {
            asked = matches!(forwarded, Forwarded::Ask { .. });
            buffered.push(forwarded);
        }
    }
    assert!(asked, "the between-turn ask never arrived before timeout");
    let wire = session.current_wire().expect("attached");
    assert_eq!(wire.close("fresh-id"), Ok(()));
    let mut dialogue_seen = false;
    let mut thought_ended = false;
    // Check buffered events first, then drain any remaining.
    for forwarded in buffered.into_iter().chain(fx.forwarded.try_iter()) {
        match forwarded {
            Forwarded::InboundWake(wake) if wake.instance == "buddy-1" => {
                assert_eq!(wake.dialogue, "Your reminder: time to stretch!");
                dialogue_seen = true;
            }
            Forwarded::Thought { instance, line } if instance == "buddy-1" && line.is_empty() => {
                thought_ended = true;
            }
            _ => {}
        }
    }
    assert!(dialogue_seen, "between-turn dialogue was dropped on close");
    assert!(thought_ended, "the Thinking row stayed open after close");
    session.shutdown();
}

/// Prompting again while a between-turn ask is unanswered still emits the
/// accumulated dialogue as an inbound wake, not drops it.
#[test]
fn prompting_before_between_turn_ask_flushes_dialogue() {
    let (fx, session) = Fixture::new("between-turn");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    // The ask follows the dialogue on the wire, so once it is forwarded the
    // dialogue is collected. The wake may come before it or after the next
    // prompt, so count it from both sides.
    let mut wakes = Vec::new();
    let mut asked = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !asked && std::time::Instant::now() < deadline {
        match fx.forwarded.recv_timeout(Duration::from_millis(100)) {
            Ok(Forwarded::Ask { .. }) => asked = true,
            Ok(Forwarded::InboundWake(wake)) => wakes.push(wake),
            _ => {}
        }
    }
    assert!(asked, "the between-turn ask never arrived before timeout");
    let worker = thread::spawn(move || session.complete(&asking("again"), &|_| {}));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while wakes.is_empty() && std::time::Instant::now() < deadline {
        if let Ok(Forwarded::InboundWake(wake)) =
            fx.forwarded.recv_timeout(Duration::from_millis(100))
        {
            wakes.push(wake);
        }
    }
    let dialogue: Vec<_> = wakes
        .iter()
        .filter(|wake| wake.instance == "buddy-1")
        .map(|wake| wake.dialogue.as_str())
        .collect();
    assert_eq!(
        dialogue,
        ["Your reminder: time to stretch!"],
        "between-turn dialogue was dropped when prompting again"
    );
    drop(worker);
}

/// An ask on B's session while A is mid-turn is owed by B. A's wake is
/// not held for it, and B's is until the user answers.
#[test]
fn an_ask_on_another_session_mid_turn_is_owed_by_that_sessions_instance() {
    let Crosstalk {
        fx,
        session,
        ask,
        worker,
        wakes: _,
    } = crosstalk();
    assert_eq!(ask.title.as_deref(), Some("Remind the other user"));
    assert!(session.awaiting_user("buddy-b"), "B's ask is not B's");
    assert!(
        !session.awaiting_user("buddy-a"),
        "B's ask was counted against A's turn"
    );
    // A's turn already ended with B's ask still open.
    assert_eq!(worker.join().unwrap(), Ok(Reply::whole("Hello")));
    assert!(
        session.awaiting_user("buddy-b"),
        "ending A's turn cancelled B"
    );
    session.answer_permission(&ask.request, "allow");
    assert!(
        fx.wait_for("perm:selected", 1),
        "B's later answer was cancelled"
    );
    assert!(!session.awaiting_user("buddy-b"), "the answer left B owing");
    session.shutdown();
}

/// B's dialogue during A's turn is not A's reply. It reaches B's Chat as
/// work between turns.
#[test]
fn another_sessions_update_mid_turn_is_not_folded_into_the_turn() {
    // Bound so the Fixture's directory outlives the turn.
    let Crosstalk {
        fx: _fx,
        session,
        ask,
        wakes,
        worker,
    } = crosstalk();
    assert_eq!(
        wakes,
        [("buddy-b".to_string(), "Not yours".to_string())],
        "B's dialogue did not reach B"
    );
    assert_eq!(worker.join().unwrap(), Ok(Reply::whole("Hello")));
    session.answer_permission(&ask.request, "allow");
    session.shutdown();
}

/// Two Chats are open, A's and B's. While A's turn runs, B's session
/// plans, asks and sends a form. A's Chat draws none of those rows, and
/// B's Chat draws none of A's plan.
#[test]
fn a_second_chat_shows_none_of_the_first_chats_ask_form_or_plan_rows() {
    let (fx, session) = Fixture::new("crosstalk-rows");
    let b = SessionKey {
        instance: "buddy-b".to_string(),
        character: "bmo".to_string(),
        blank: false,
    };
    let (_, opened) = session.attach(Some(&b)).expect("B's session opens");
    assert_eq!(opened, "fresh-id");
    assert_eq!(
        session.complete(&asking_as("buddy-a", "bmo", "hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    let rows: Vec<_> = fx
        .forwarded
        .try_iter()
        .filter_map(|row| chat_rows(&row))
        .collect();
    assert_eq!(
        rows,
        [
            ("plan: B's step".to_string(), vec!["chat-buddy-b"]),
            (
                "ask: Remind the other user".to_string(),
                vec!["chat-buddy-b"]
            ),
            (
                "form: Authenticate with MCP server linear".to_string(),
                vec!["chat-buddy-b"]
            ),
            ("plan: A's step".to_string(), vec!["chat-buddy-a"]),
            ("plan: ".to_string(), vec!["chat-buddy-a"]),
        ]
    );
    session.shutdown();
}

/// An ask queued on the new session before `session/new` answers is owed
/// by that session's Instance once `attach` returns.
#[test]
fn an_ask_during_open_is_owed_once_attach_returns() {
    let (fx, session) = Fixture::new("ask-on-open");
    let b = SessionKey {
        instance: "buddy-b".to_string(),
        character: "bmo".to_string(),
        blank: false,
    };
    let (_, opened) = session.attach(Some(&b)).expect("B's session opens");
    assert_eq!(opened, "fresh-id");
    let ask = fx.ask();
    assert_eq!(ask.title.as_deref(), Some("Remind on open"));
    assert!(
        session.awaiting_user("buddy-b"),
        "ask during open was not B's once attach returned"
    );
    assert!(
        !session.awaiting_user("buddy-a"),
        "ask during open was counted against a turn nobody held"
    );
    session.answer_permission(&ask.request, "allow");
    assert!(fx.wait_for("perm:selected", 1));
    assert!(!session.awaiting_user("buddy-b"));
    session.shutdown();
}

/// A turn that hands over only a link and a picture is not an empty
/// turn: the link is the reply and the picture is the thought.
#[test]
fn a_resource_only_turn_reaches_the_reply_and_the_thinking_row() {
    let (fx, session) = Fixture::new("resource-only");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("[spec](https://example.com/spec.md)\n\n"))
    );
    session.shutdown();
    let thoughts: Vec<String> = fx
        .forwarded
        .try_iter()
        .filter_map(|forwarded| match forwarded {
            Forwarded::Thought { line, .. } if !line.is_empty() => Some(line),
            _ => None,
        })
        .collect();
    assert_eq!(thoughts, ["[image image/png]\n\n"]);
}

/// The budget guards a Harness that went quiet, not a user who is busy.
/// Three budgets pass before the click and the turn still ends on the
/// answer, the ask retired by that answer and not by a cancel.
#[test]
fn a_slow_answer_to_an_ask_is_not_a_timeout() {
    let (fx, session) = Fixture::new("permission");
    let session = Arc::new(session.with_timeout(Duration::from_millis(300)));
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    let ask = fx.ask();
    thread::sleep(Duration::from_millis(900));
    session.answer_permission(&ask.request, "allow");
    assert_eq!(worker.join().unwrap(), Ok(Reply::whole("ok:allow")));
    assert_eq!(fx.count("cancel"), 0);
    assert_eq!(fx.settled(), (ask.request, Some("allow".to_string())));
    session.shutdown();
}

#[test]
fn a_slow_answer_to_a_form_is_not_a_timeout() {
    let (fx, session) = Fixture::new("elicitation");
    let session = Arc::new(session.with_timeout(Duration::from_millis(300)));
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    let form = fx.form();
    thread::sleep(Duration::from_millis(900));
    session.answer_elicitation(&form.request, ElicitationAnswer::Accept("balanced".into()));
    assert_eq!(worker.join().unwrap(), Ok(Reply::whole("ok:balanced")));
    assert_eq!(fx.count("cancel"), 0);
    assert_eq!(fx.settled(), (form.request, Some("balanced".to_string())));
    session.shutdown();
}

/// The answer starts the budget over. The Harness works for most of one
/// budget before it asks and for as long again after the answer. A fresh
/// budget covers that; a paused clock resumed would run out.
#[test]
fn an_answer_starts_a_fresh_turn_budget() {
    let (fx, session) = Fixture::new("permission-after-work");
    let session = Arc::new(session.with_timeout(ASK_WORK * 5 / 3));
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    let ask = fx.ask();
    session.answer_permission(&ask.request, "allow");
    assert_eq!(worker.join().unwrap(), Ok(Reply::whole("ok:allow")));
    assert_eq!(fx.count("cancel"), 0);
    assert_eq!(fx.settled(), (ask.request, Some("allow".to_string())));
    session.shutdown();
}

/// The guard is still there once the user has answered. A Harness that
/// takes the answer and then goes quiet is cancelled on the fresh budget.
#[test]
fn a_stall_after_the_answer_still_times_out() {
    let (fx, session) = Fixture::new("permission-stall");
    let session = Arc::new(session.with_timeout(Duration::from_millis(500)));
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    let ask = fx.ask();
    session.answer_permission(&ask.request, "allow");
    assert_eq!(fx.settled(), (ask.request, Some("allow".to_string())));
    let reply = worker.join().unwrap();
    assert!(
        reply.as_ref().is_err_and(|why| why.contains("已取消")),
        "{reply:?}"
    );
    assert!(fx.wait_for("cancel", 1));
    assert_eq!(
        fx.count("perm:cancelled"),
        0,
        "the answer was taken, not cancelled"
    );
    session.shutdown();
}

/// A row nobody answered is retired all the same when the turn is taken
/// from under it, with no option. Reached through a newer wake now that a
/// wait on the user is not a timeout.
#[test]
fn a_newer_wake_retires_the_ask_nobody_answered() {
    let (fx, session) = Fixture::new("permission");
    let session = Arc::new(session);
    let first = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    let ask = fx.ask();
    let second = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("again"), &|_| {}))
    };
    assert_eq!(fx.settled(), (ask.request, None));
    assert!(fx.wait_for("perm:cancelled", 1));
    let displaced = first.join().unwrap().unwrap_err();
    assert!(displaced.contains("cancelled"), "{displaced}");
    let again = fx.ask();
    session.answer_permission(&again.request, "allow");
    assert_eq!(second.join().unwrap(), Ok(Reply::whole("ok:allow")));
    assert_eq!(fx.settled(), (again.request, Some("allow".to_string())));
    session.shutdown();
}

/// `Session::supersede` refuses to give a reactive turn up for an ambient
/// tick, so the Harness answers the chat turn. The slot must keep its claim
/// on that answer, or the reply the user waits on reaches nobody.
#[test]
fn an_ambient_tick_does_not_take_a_chat_turn_the_harness_keeps() {
    let (fx, session) = Fixture::new("working");
    let session = Arc::new(session);
    let id = WOKEN.to_string();
    let mut slots = crate::completer::Slots::new();
    slots.wake(
        &id,
        harness_director(&session),
        woken(Happened::Chat("hi".into())),
    );
    assert!(fx.wait_for("prompt", 1));
    slots.wake(&id, harness_director(&session), woken(Happened::Proactive));

    let answered = polled(&mut slots).expect("the chat turn's answer");
    assert!(
        matches!(answered.context.happened, Happened::Chat(_)),
        "the answer belongs to the typed line, not {:?}",
        answered.context.happened
    );
    assert_eq!(said(&answered), Some("Hello"));
    assert_eq!(fx.count("cancel"), 0);
    assert_eq!(fx.count("prompt"), 1, "the ambient tick was dropped");
    session.shutdown();
}

/// The character has a question out to the user, and every wake is dropped
/// until the user answers it. Newest-wins is about the world moving past a
/// moment; the user mid-answer is not that.
#[test]
fn no_wake_takes_a_turn_blocked_on_the_users_answer() {
    use Happened::*;
    let every = [
        Poke,
        Throw,
        Summon,
        Grab,
        Perch,
        Chat("and another thing".into()),
        Proactive,
        PossessionStart,
        PossessionEnd,
    ];
    // No wildcard, so a new variant does not compile until it is listed above.
    for happened in &every {
        match happened {
            Poke | Throw | Summon | Grab | Perch | Chat(_) | Proactive | PossessionStart
            | PossessionEnd => {}
        }
    }
    for happened in every {
        let (fx, session) = Fixture::new("permission");
        let session = Arc::new(session);
        let id = WOKEN.to_string();
        let mut slots = crate::completer::Slots::new();
        slots.wake(&id, harness_director(&session), woken(Chat("hi".into())));
        let ask = fx.ask();
        assert_eq!(
            slots.wake(&id, harness_director(&session), woken(happened.clone())),
            crate::completer::Woke::AwaitingUser,
            "{happened:?} took the turn the user is answering"
        );
        thread::sleep(Duration::from_millis(300));
        assert_eq!(
            fx.count("perm:cancelled"),
            0,
            "{happened:?} took the ask from under the user"
        );

        session.answer_permission(&ask.request, "allow");
        let answered = polled(&mut slots).expect("the chat turn's answer");
        assert_eq!(
            answered.context.happened,
            Chat("hi".into()),
            "{happened:?} replaced the typed line"
        );
        assert_eq!(said(&answered), Some("ok:allow"));
        assert_eq!(fx.count("cancel"), 0, "{happened:?} cancelled the turn");
        assert_eq!(fx.count("prompt"), 1, "{happened:?} was sent, not dropped");
        session.shutdown();
    }
}

/// A Poke is a touch of the sprite, so a turn that is only thinking still
/// gives way to it. Opening Chat does not. Newest-wins stands for a touch.
#[test]
fn a_poke_still_takes_a_chat_turn_that_is_only_thinking() {
    let (fx, session) = Fixture::new("slow");
    let session = Arc::new(session);
    let id = WOKEN.to_string();
    let mut slots = crate::completer::Slots::new();
    slots.wake(
        &id,
        harness_director(&session),
        woken(Happened::Chat("hi".into())),
    );
    assert!(fx.wait_for("prompt", 1));
    slots.wake(&id, harness_director(&session), woken(Happened::Poke));

    let answered = polled(&mut slots).expect("the Poke's own answer");
    assert_eq!(answered.context.happened, Happened::Poke);
    assert_eq!(said(&answered), Some("Hello"));
    assert!(fx.wait_for("cancel", 1));
    session.shutdown();
}

/// Opening Chat is not a touch of the sprite. A reply already generating
/// is the one the user is about to read, so the Summon is dropped and
/// the turn on the wire is not cancelled.
#[test]
fn a_summon_does_not_take_a_chat_turn_that_is_only_thinking() {
    let (fx, session) = Fixture::new("working");
    let session = Arc::new(session);
    let id = WOKEN.to_string();
    let mut slots = crate::completer::Slots::new();
    slots.wake(
        &id,
        harness_director(&session),
        woken(Happened::Chat("hi".into())),
    );
    assert!(fx.wait_for("prompt", 1));
    assert_eq!(
        slots.wake(&id, harness_director(&session), woken(Happened::Summon),),
        crate::completer::Woke::Dropped,
        "opening Chat cancelled the reply already on its way"
    );

    let answered = polled(&mut slots).expect("the chat turn's answer");
    assert!(
        matches!(answered.context.happened, Happened::Chat(_)),
        "the answer belongs to the typed line, not {:?}",
        answered.context.happened
    );
    assert_eq!(said(&answered), Some("Hello"));
    assert_eq!(fx.count("cancel"), 0);
    assert_eq!(fx.count("prompt"), 1, "the Summon was dropped, not queued");
    session.shutdown();
}

/// The guard with nothing asked: silence on the wire is a stall.
#[test]
fn a_slow_turn_is_cancelled_and_the_next_one_works() {
    let (fx, session) = Fixture::new("slow");
    let session = session.with_timeout(Duration::from_millis(500));
    let reply = session.complete(&asking("hi"), &|_| {});
    assert!(
        reply.as_ref().is_err_and(|why| why.contains("已取消")),
        "{reply:?}"
    );
    assert!(fx.wait_for("cancel", 1));
    assert_eq!(
        session.complete(&asking("again"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("spawn"), 1, "cancel is not a respawn");
    session.shutdown();
}

#[test]
fn a_child_that_exits_mid_turn_is_respawned_on_the_next_wake() {
    let (fx, session) = Fixture::new("exit");
    // The wait a death buys is the next test's subject; this one is about
    // the respawn that has to happen once the wait is over.
    let session = session.with_backoff(Duration::ZERO);
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Err("Harness 已退出".to_string())
    );
    assert!(!session.inspect().alive);
    assert_eq!(
        session.complete(&asking("again"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("spawn"), 2);
    assert!(session.inspect().alive);
    session.shutdown();
}

/// One count is shared by every way a wake goes unserved that leaves a
/// child which might come back, so a Harness that dies is not respawned
/// on the very next wake.
#[test]
fn a_death_under_a_turn_buys_the_same_wait_a_failed_spawn_does() {
    let (fx, session) = Fixture::new("die");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Err("Harness 已退出".to_string())
    );
    let next = session.complete(&asking("again"), &|_| {}).unwrap_err();
    assert!(next.contains("retrying in"), "{next}");
    assert_eq!(fx.count("spawn"), 1, "the dying child was spawned again");
    session.shutdown();
}

/// The death that reaches nobody. `initialize` is answered and the child
/// exits before `session/new`, so the loss surfaces in `open_session`.
/// Charged all the same, or this Harness is respawned on every wake forever.
#[test]
fn a_death_before_the_session_opens_buys_the_same_wait() {
    let (fx, session) = Fixture::new("die-opening");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Err("Harness 已退出".to_string())
    );
    assert_eq!(fx.count("new"), 1);
    let next = session.complete(&asking("again"), &|_| {}).unwrap_err();
    assert!(next.contains("retrying in"), "{next}");
    assert_eq!(fx.count("spawn"), 1, "the dying child was spawned again");
    session.shutdown();
}

/// The other half of one counter. A turn the child answered clears a death
/// from earlier, whether the answer was a reply, a stop reason, or a
/// timeout we gave up on.
#[test]
fn a_turn_the_child_answered_clears_an_earlier_death() {
    let (_fx, session) = Fixture::new("exit");
    let session = session.with_backoff(Duration::ZERO);
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Err("Harness 已退出".to_string())
    );
    assert_eq!(
        session.complete(&asking("again"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    let state = session.state.lock().unwrap();
    assert_eq!(state.spawn_failures, 0, "the death is still counted");
    assert!(
        state.spawn_wait_until.is_none(),
        "the served turn left a wait behind"
    );
    drop(state);
    session.shutdown();
}

/// A session-scoped form held between turns is the session's. The next
/// prompted turn's end leaves it, so the user can still answer.
#[test]
fn a_session_form_held_between_turns_survives_the_next_turn() {
    let (fx, session) = Fixture::new("form-held");
    let key = SessionKey {
        instance: "buddy-1".to_string(),
        character: "bmo".to_string(),
        blank: false,
    };
    assert!(session.attach(Some(&key)).is_ok());
    let form = fx.form();
    assert!(form.url.is_none(), "a plain form, not a link");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    session.answer_elicitation(&form.request, ElicitationAnswer::Accept("balanced".into()));
    assert!(
        fx.wait_for("elicit:accept", 1),
        "the held form did not take its answer, cancels sent: {}",
        fx.count("elicit:cancel")
    );
    assert_eq!(
        fx.count("elicit:cancel"),
        0,
        "the turn's end cancelled the form"
    );
    session.shutdown();
}

/// A Harness that fails the turn says why in `data`. Dropping it left
/// Chat with "Internal error" and nothing to act on.
#[test]
fn a_failed_turn_carries_the_reason_the_harness_put_in_data() {
    let (_fx, session) = Fixture::new("balance-exhausted");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Err(BALANCE_EXHAUSTED.to_string())
    );
    assert_eq!(
        session.inspect().turn_failure.as_deref(),
        Some(BALANCE_EXHAUSTED)
    );
    session.shutdown();
}

/// Chat's first ReloadChat races preflight. The forwarded settle is how
/// a missing launcher reaches an already-open surface.
#[test]
fn spawn_preflight_forwards_when_the_launcher_is_missing() {
    const NOPE: &str = "/nonexistent/fidget-no-such-harness";
    let dir = std::env::temp_dir().join(format!("fidget-harness-{}", uuid::Uuid::new_v4()));
    let (tx, rx) = mpsc::channel();
    let launch = Launch {
        name: "nope".into(),
        argv: vec![NOPE.into()],
    };
    let session = Arc::new(Session::new(
        launch,
        Ok(AttachCwd(dir.clone())),
        SessionDataDir::at(dir.clone()),
        Arc::new(Box::new(move |forwarded| {
            let _ = tx.send(forwarded);
        }) as Forward),
    ));
    session.spawn_preflight();
    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Forwarded::AttachSettled) => {}
        other => panic!("expected AttachSettled, got {other:?}"),
    }
    let inspect = session.inspect();
    assert_eq!(inspect.missing.as_deref(), Some(NOPE));
    assert!(!inspect.alive);
    let _ = std::fs::remove_dir_all(dir);
}

/// A launcher that is on `PATH` and dies before `initialize` is not
/// missing, so only `failed` can tell Chat and Settings why nothing runs.
#[test]
fn spawn_preflight_names_a_launcher_that_dies_at_startup() {
    let (fx, session) = Fixture::new("abort-at-start");
    let session = Arc::new(session);
    session.spawn_preflight();
    match fx.forwarded.recv_timeout(Duration::from_secs(5)) {
        Ok(Forwarded::AttachSettled) => {}
        other => panic!("expected AttachSettled, got {other:?}"),
    }
    let inspect = session.inspect();
    assert!(!inspect.alive && !inspect.initializing && inspect.missing.is_none());
    let failed = inspect.failed.expect("the landing has no reason to show");
    assert_eq!(failed.command, Some(session.launch.line()));
    // Linux appends " (core dumped)" when the runner keeps cores.
    #[cfg(unix)]
    {
        let reason = failed
            .reason
            .strip_suffix(" (core dumped)")
            .unwrap_or(&failed.reason);
        assert_eq!(reason, "在 initialize 前退出, signal: 6 (SIGABRT)");
    }
    // Its stderr, and libtest's own stdout from before the fixture ran.
    assert!(
        failed.output.contains(
            "dyld[0]: Library not loaded: /opt/homebrew/opt/llhttp/lib/libllhttp.9.3.dylib"
        ),
        "stderr not captured: {:?}",
        failed.output
    );
    assert!(
        failed.output.contains("running 1 test"),
        "stdout before initialize not captured: {:?}",
        failed.output
    );
    session.shutdown();
    let _ = std::fs::remove_dir_all(&fx.dir);
}

/// Picking the same Harness again after fixing what killed it attaches
/// now, not after the backoff the dead launch earned.
#[test]
fn a_repick_after_a_startup_death_attaches_at_once() {
    let (fx, session) = Fixture::new("abort-first");
    let session = Arc::new(session);
    session.spawn_preflight();
    fx.attach_settled();
    assert!(session.inspect().failed.is_some());
    assert_eq!(session.repick(None), Ok(()));
    fx.attach_settled();
    let inspect = session.inspect();
    assert!(inspect.alive, "the re-pick stood behind the backoff");
    assert_eq!(inspect.failed, None);
    session.shutdown();
    let _ = std::fs::remove_dir_all(&fx.dir);
}

/// A Chat surface asks for its opening once, before the first wake has
/// opened a session, and draws `no session yet`. The session wake opens
/// has to reach the open window, or the header keeps saying so.
#[test]
fn a_session_the_first_wake_opens_reaches_an_open_chat_surface() {
    let (fx, session) = Fixture::new("happy");
    let session = Arc::new(session);
    session.spawn_preflight();
    fx.attach_settled();
    assert_eq!(session.inspect().session_id, None);
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    fx.attach_settled();
    assert_eq!(session.inspect().session_id.as_deref(), Some("fresh-id"));
    session.shutdown();
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn a_repick_of_a_live_harness_stands() {
    let (fx, session) = Fixture::new("plain");
    let session = Arc::new(session);
    session.spawn_preflight();
    fx.attach_settled();
    assert_eq!(session.repick(None), Ok(()));
    assert!(session.inspect().alive);
    assert_eq!(fx.count("spawn"), 1, "the re-pick restarted a live Harness");
    session.shutdown();
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn a_slow_initialize_leaves_chat_and_the_character_responsive() {
    let (fx, session) = Fixture::new("stall-initialize");
    let session = Arc::new(session);
    session.spawn_preflight();
    assert!(
        fx.wait_for("spawn", 1),
        "the child never started, so the stall was not in flight"
    );
    let (elapsed, _) = surface_tick(&session);
    assert!(
        elapsed < Duration::from_millis(500),
        "chat and the character waited {elapsed:?} on initialize"
    );
    assert!(
        session.inspect().initializing,
        "the handshake finished before the surface tick"
    );
    session.shutdown();
    let _ = fx.forwarded.recv_timeout(Duration::from_secs(5));
}

/// A turn budget shorter than the handshake stands in for a cold `npx`
/// start. 18 s is the slowest cold start measured, codex's.
#[test]
fn an_initialize_slower_than_the_turn_budget_still_attaches() {
    let (fx, session) = Fixture::new("stall-initialize");
    let session = Arc::new(session.with_timeout(Duration::from_secs(1)));
    assert!(
        session.attach_timeout() > Duration::from_secs(18),
        "a cold codex start would time out"
    );
    session.spawn_preflight();
    assert!(matches!(
        fx.forwarded.recv_timeout(Duration::from_secs(10)),
        Ok(Forwarded::AttachSettled)
    ));
    let inspect = session.inspect();
    assert_eq!(
        (inspect.alive, inspect.initializing, inspect.failed),
        (true, false, None)
    );
    session.shutdown();
}

#[test]
fn a_drop_during_session_open_is_not_put_back() {
    let (mut fx, session) = Fixture::new("stall-open");
    let session = Arc::new(session);
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    assert!(fx.wait_for("open-stall", 1), "the open never stalled");
    let started = Instant::now();
    session.drop_conversation("buddy-1");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(500),
        "the character tick waited {elapsed:?} on session/new"
    );
    fx.release_open_stall();
    let first = worker.join().unwrap();
    assert!(
        first.is_err(),
        "the open that was dropped still counted: {first:?}"
    );
    assert_eq!(session.inspect().session_id, None);
    assert_eq!(
        session.complete(&asking("again"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("new"), 2, "the dropped id was reused");
    assert_eq!(
        fx.count("close"),
        1,
        "the dropped session stayed open on the agent"
    );
    session.shutdown();
}

#[test]
fn initializing_gates_chat_until_spawn_completes() {
    const NOPE: &str = "/nonexistent/fidget-no-such-harness";
    let dir = std::env::temp_dir().join(format!("fidget-harness-{}", uuid::Uuid::new_v4()));
    let (tx, rx) = mpsc::channel();
    let launch = Launch {
        name: "nope".into(),
        argv: vec![NOPE.into()],
    };
    let session = Arc::new(Session::new(
        launch,
        Ok(AttachCwd(dir.clone())),
        SessionDataDir::at(dir.clone()),
        Arc::new(Box::new(move |forwarded| {
            let _ = tx.send(forwarded);
        }) as Forward),
    ));

    assert!(!session.inspect().initializing, "initializing starts false");

    session.spawn_preflight();

    assert!(
        session.inspect().initializing,
        "initializing is true during spawn"
    );

    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Forwarded::AttachSettled) => {}
        other => panic!("expected AttachSettled, got {other:?}"),
    }

    let inspect = session.inspect();
    assert!(
        !inspect.initializing,
        "initializing is false after spawn fails"
    );
    assert!(!inspect.alive, "alive is false after spawn fails");

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn initializing_clears_on_spawn_failed_not_just_missing() {
    let dir = std::env::temp_dir().join(format!("fidget-harness-{}", uuid::Uuid::new_v4()));
    let (tx, rx) = mpsc::channel();
    let launch = Launch {
        name: "fails".into(),
        argv: vec!["any".into()],
    };
    let session = Arc::new(Session::new(
        launch,
        Err(CwdError::Relative(PathBuf::from("relative/path"))),
        SessionDataDir::at(dir.clone()),
        Arc::new(Box::new(move |forwarded| {
            let _ = tx.send(forwarded);
        }) as Forward),
    ));

    assert!(!session.inspect().initializing);

    session.spawn_preflight();

    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Forwarded::AttachSettled) => {}
        other => panic!("expected AttachSettled, got {other:?}"),
    }

    assert!(!session.inspect().initializing);
    assert!(!session.inspect().alive);

    let _ = std::fs::remove_dir_all(dir);
}

/// Newest-wins, at the Harness seam. The Poke that arrives under a turn
/// takes it rather than being refused.
#[test]
fn a_newer_wake_cancels_the_turn_in_flight_and_takes_it() {
    let (fx, session) = Fixture::new("slow");
    let session = Arc::new(session.with_timeout(Duration::from_secs(10)));
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    // The first prompt is on the wire, so the turn lock is held and the
    // wake below is the one that has to displace it.
    assert!(fx.wait_for("prompt", 1), "the first turn never went out");
    assert_eq!(
        session.complete(&asking("again"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(
        fx.count("cancel"),
        1,
        "the displaced turn was not cancelled"
    );
    assert_eq!(fx.count("prompt"), 2, "the second prompt never went out");
    // A withdrawal, not a failure. Cancelled by name in the log, no
    // `refused` line, and no respawn backoff charged.
    let displaced = worker.join().unwrap().unwrap_err();
    assert!(displaced.contains("cancelled"), "{displaced}");
    assert!(
        fx.events("refused").is_empty(),
        "{:?}",
        fx.events("refused")
    );
    assert_eq!(session.state.lock().unwrap().spawn_failures, 0);
    let turns = fx.events("turn");
    assert_eq!(turns[0]["stop"], json!("cancelled"), "{turns:?}");
    session.shutdown();
}

/// A cancel the Harness drops is not a death: the newer wake is refused and
/// the child kept. Silence after the cancel is one, retired without a
/// backoff charge, and the next wake reloads the conversation.
#[test]
fn a_silent_cancelled_turn_retires_the_child_uncharged() {
    let (fx, session) = Fixture::new("load-deaf");
    let session = Arc::new(session.with_timeout(Duration::from_secs(10)));
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    assert!(fx.wait_for("prompt", 1), "the first turn never went out");
    assert_eq!(
        session.complete(&asking("again"), &|_| {}),
        Err("Harness 正忙".to_string())
    );
    assert_eq!(fx.count("spawn"), 1, "a dropped cancel retired the child");
    assert_eq!(worker.join().unwrap(), Err(LOST.to_string()));
    assert_eq!(session.state.lock().unwrap().spawn_failures, 0);
    assert_eq!(
        session.complete(&asking("later"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("spawn"), 2);
    assert_eq!(fx.count("new"), 1, "the conversation was not kept");
    assert_eq!(fx.count("load"), 1);
    session.shutdown();
}

/// Frames after a dropped cancel are work, so the child is kept.
#[test]
fn a_cancelled_turn_that_keeps_talking_keeps_the_child() {
    let (fx, session) = Fixture::new("deaf-busy");
    let session = Arc::new(session.with_timeout(Duration::from_secs(10)));
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    assert!(fx.wait_for("prompt", 1), "the first turn never went out");
    let _ = session.complete(&asking("again"), &|_| {});
    assert!(
        worker.join().unwrap().is_ok(),
        "the working child was retired"
    );
    assert_eq!(fx.count("spawn"), 1);
    session.shutdown();
}

/// Switching the AI source commits on the UI thread, so `retarget` must
/// not wait on the child it is dropping. That is cheap only because
/// `Msg::Shutdown` ends the turn in flight instead of being swallowed by it.
#[test]
fn retarget_does_not_wait_out_a_turn_in_flight() {
    let _hold = attachment_test_hold();
    let (fx, session) = Fixture::new("slow");
    let session = Arc::new(session);
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    // The prompt is on the wire and unanswered. `shutdown` posts into a
    // `turn`, not into `serve`.
    assert!(fx.wait_for("prompt", 1), "the turn never went out");
    {
        let mut slot = attachment();
        slot.forward = Some(silent());
        slot.session = Some(Arc::clone(&session));
    }
    let start = Instant::now();
    // Off is `None`, which `reattach` reads as `Drop`. The session goes and
    // nothing replaces it.
    retarget(None, false);
    let waited = start.elapsed();
    // The session is process-global; leave the slot as the other tests
    // expect to find it.
    {
        let mut slot = attachment();
        slot.session = None;
        slot.forward = None;
    }
    // Retarget returns on the UI thread. The reap is the switch thread.
    // Under half a second means this call did not wait for that reap.
    assert!(
        waited < Duration::from_millis(500),
        "retarget waited {waited:?} on the dropped session"
    );
    assert!(attached().is_none(), "the Off pick did not take");
    // Only a shutdown loss clears `inspect.alive` before the caller
    // returns. A budget timeout is a different error, and the return
    // does not mean the child has been reaped.
    let err = worker
        .join()
        .unwrap()
        .expect_err("the turn outlived the kill");
    assert!(
        err == LOST,
        "the turn did not end as a shutdown loss: {err}"
    );
    assert!(
        !session.inspect().alive,
        "the dropped session still reads live"
    );
}

#[test]
fn shutdown_drops_alive_before_the_in_flight_caller_returns() {
    for iteration in 0..10 {
        let _hold = attachment_test_hold();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (returned_tx, returned_rx) = mpsc::channel();
        let (fx, session) = Fixture::new("slow");
        let session = Arc::new(session);
        let worker = {
            let session = Arc::clone(&session);
            thread::spawn(move || {
                crate::acp_wire::arm_shutdown_park(entered_tx);
                let result = session.complete(&asking("hi"), &|_| {});
                let _ = returned_tx.send(());
                result
            })
        };
        assert!(
            fx.wait_for("prompt", 1),
            "iteration {iteration}: the turn never went out"
        );
        {
            let mut slot = attachment();
            slot.forward = Some(silent());
            slot.session = Some(Arc::clone(&session));
        }
        let start = Instant::now();
        retarget(None, false);
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "iteration {iteration}: retarget waited {:?} on the dropped session",
            start.elapsed()
        );
        let release = entered_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("iteration {iteration}: shutdown never reached the wire"));
        assert_caller_still_pending(&returned_rx);
        assert!(
            !session.inspect().alive,
            "iteration {iteration}: the dropped session still reads live"
        );
        let _ = release.send(());
        assert_eq!(
            worker
                .join()
                .unwrap()
                .expect_err("the turn outlived the kill"),
            LOST,
            "iteration {iteration}: the turn did not end as a shutdown loss"
        );
        assert!(
            !session.inspect().alive,
            "iteration {iteration}: the dropped session still reads live"
        );
    }
}

#[test]
fn a_budget_return_after_shutdown_does_not_read_live() {
    let _hold = attachment_test_hold();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (returned_tx, returned_rx) = mpsc::channel();
    let (fx, session) = Fixture::new("slow");
    let session = Arc::new(session.with_timeout(Duration::from_secs(1)));
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || {
            crate::acp_wire::arm_shutdown_park(entered_tx);
            let result = session.complete(&asking("hi"), &|_| {});
            let _ = returned_tx.send(());
            result
        })
    };
    assert!(fx.wait_for("prompt", 1), "the turn never went out");
    {
        let mut slot = attachment();
        slot.forward = Some(silent());
        slot.session = Some(Arc::clone(&session));
    }
    let start = Instant::now();
    retarget(None, false);
    assert!(
        start.elapsed() < Duration::from_millis(500),
        "retarget waited {:?} on the dropped session",
        start.elapsed()
    );
    let release = entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("shutdown never reached the wire");
    assert_caller_still_pending(&returned_rx);
    let err = worker.join().unwrap().unwrap_err();
    assert!(
        err.contains("超过"),
        "the turn was not released on its budget: {err}"
    );
    assert!(
        !session.inspect().alive,
        "the dropped session still reads live"
    );
    let _ = release.send(());
}

/// Starting the budget before the slot is ours lets the caller finish
/// while another holder still has it. The same pending check the other
/// tests use then rejects that caller. Release and join still run.
#[test]
#[should_panic(expected = "the caller returned before shutdown was accepted")]
fn a_budget_caller_that_starts_before_the_hold_is_already_done() {
    let blocker = attachment_test_hold();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (returned_tx, returned_rx) = mpsc::channel();
    let (finished_tx, finished_rx) = mpsc::channel();
    let (fx, session) = Fixture::new("slow");
    let session = Arc::new(session.with_timeout(Duration::from_secs(1)));
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || {
            crate::acp_wire::arm_shutdown_park(entered_tx);
            let result = session.complete(&asking("hi"), &|_| {});
            let _ = returned_tx.send(());
            let _ = finished_tx.send(());
            result
        })
    };
    assert!(fx.wait_for("prompt", 1), "the turn never went out");
    finished_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the budget caller never returned");
    drop(blocker);
    let _hold = attachment_test_hold();
    {
        let mut slot = attachment();
        slot.forward = Some(silent());
        slot.session = Some(Arc::clone(&session));
    }
    retarget(None, false);
    let release = entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("shutdown never reached the wire");
    let _ = worker.join();
    let _ = release.send(());
    assert_caller_still_pending(&returned_rx);
}

#[test]
fn two_retargets_each_shut_down_their_own_session() {
    for iteration in 0..4 {
        let run = |name: &'static str| {
            thread::spawn(move || {
                let _hold = attachment_test_hold();
                let (entered_tx, entered_rx) = mpsc::channel();
                let (returned_tx, returned_rx) = mpsc::channel();
                let (fx, session) = Fixture::new("slow");
                let session = Arc::new(session);
                let worker = {
                    let session = Arc::clone(&session);
                    thread::spawn(move || {
                        crate::acp_wire::arm_shutdown_park(entered_tx);
                        let result = session.complete(&asking("hi"), &|_| {});
                        let _ = returned_tx.send(());
                        result
                    })
                };
                assert!(
                    fx.wait_for("prompt", 1),
                    "{name} {iteration}: the turn never went out"
                );
                {
                    let mut slot = attachment();
                    slot.forward = Some(silent());
                    slot.session = Some(Arc::clone(&session));
                }
                retarget(None, false);
                let release = entered_rx
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap_or_else(|_| panic!("{name} {iteration}: shutdown missed this session"));
                assert_caller_still_pending(&returned_rx);
                let _ = release.send(());
                let err = worker
                    .join()
                    .unwrap()
                    .expect_err("the turn outlived the kill");
                assert_eq!(err, LOST, "{name} {iteration}: {err}");
                assert!(
                    !session.inspect().alive,
                    "{name} {iteration}: the dropped session still reads live"
                );
            })
        };
        let left = run("left");
        let right = run("right");
        left.join().unwrap();
        right.join().unwrap();
    }
}

/// The stalled open has to stay unanswered until the session is dropped.
/// A stall that ends on its own lets `session/new` succeed before a slow
/// runner's cancel lands.
#[test]
fn a_stalled_open_does_not_finish_on_its_own() {
    let (fx, session) = Fixture::new("stall-open");
    let session = Arc::new(session);
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    assert!(fx.wait_for("open-stall", 1), "the open never stalled");
    let (done_tx, done_rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = done_tx.send(worker.join());
    });
    let still_open = done_rx.recv_timeout(SURFACE_STALL + Duration::from_secs(1));
    assert!(
        still_open.is_err(),
        "the open finished without a cancel: {still_open:?}"
    );
    session.shutdown();
    let ended = done_rx.recv_timeout(Duration::from_secs(2));
    assert!(
        matches!(ended, Ok(Ok(Err(_)))),
        "dropping the session did not end the open: {ended:?}"
    );
}

/// A prompt waiting behind another Instance's `session/new` that is
/// cancelled stops as a cancelled turn, unsent, and the next one works.
#[test]
fn a_prompt_cancelled_behind_an_open_is_never_sent_and_the_next_one_works() {
    let (mut fx, session) = Fixture::new("stall-second-open");
    assert!(
        session.complete(&asking("hi"), &|_| {}).is_ok(),
        "first turn"
    );
    let wire = session.current_wire().expect("attached");
    let opener = {
        let wire = Arc::clone(&wire);
        let cwd = fx.cwd.clone();
        thread::spawn(move || {
            wire.open(None, &cwd, None, false, Duration::from_secs(10), "", None)
                .map(|opened| opened.id)
        })
    };
    assert!(
        fx.wait_for("open-stall", 1),
        "the second open never stalled"
    );
    let turn = wire.prompt("fresh-id", "second", Duration::from_millis(300), &|_| {});
    assert_eq!(turn, Err(TurnError::Timeout));
    fx.release_open_stall();
    let opened = opener.join().unwrap().expect("the second open failed");
    let next = wire.prompt(&opened, "third", Duration::from_secs(10), &|_| {});
    let (prompts, cancels) = (fx.count("prompt"), fx.count("cancel"));
    session.shutdown();
    assert_eq!(
        next,
        Ok(Reply::whole("Hello".to_string())),
        "the next prompt"
    );
    assert_eq!(prompts, 2, "the cancelled prompt reached the agent");
    assert_eq!(cancels, 0, "a cancel went out for a turn never sent");
}

/// A Shutdown waiting when the wire comes free ends an open whose
/// `session/new` answer is already written, so the opener hears `Lost`.
/// `on_event` holds the wire, settling an ask, while both line up.
#[test]
fn a_shutdown_beats_a_ready_session_new_answer() {
    let (mut fx, _session) = Fixture::new("stall-second-open-ask");
    let (asked_tx, asked) = mpsc::channel();
    let (busy_tx, busy) = mpsc::channel();
    let (gate_tx, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let on_event: crate::acp_wire::OnEvent = Box::new(move |event| match event {
        Event::Permission { ask, .. } => {
            let _ = asked_tx.send(ask.request);
        }
        // Holds the wire thread until the gate's sender is dropped.
        Event::PermissionSettled { .. } => {
            let _ = busy_tx.send(());
            let _ = gate.lock().unwrap().recv();
        }
        _ => {}
    });
    let wire = fake_wire(&fx, "stall-second-open-ask", on_event);
    assert!(open_fake(&wire, &fx.cwd).is_ok(), "the first open");
    let request = asked
        .recv_timeout(Duration::from_secs(5))
        .expect("the first open's ask");
    let opener = {
        let wire = Arc::clone(&wire);
        let cwd = fx.cwd.clone();
        thread::spawn(move || open_fake(&wire, &cwd))
    };
    assert!(
        fx.wait_for("open-stall", 1),
        "the second open never stalled"
    );
    wire.answer(&request, "allow");
    busy.recv_timeout(Duration::from_secs(5))
        .expect("the wire never settled the ask");
    fx.release_open_stall();
    assert!(
        fx.wait_for("answered-new", 2),
        "the second open was never answered"
    );
    wire.shutdown();
    drop(gate_tx);
    let opened = opener.join().unwrap().map(|opened| opened.id);
    assert_eq!(opened, Err(OpenError::Lost));
}

/// Switching source returns on the UI thread. The open stays unanswered
/// until shutdown cancels it, so the switch does not wait the stall out
/// and the wake does not come back succeeded.
#[test]
fn retarget_does_not_wait_out_a_session_open() {
    let _hold = attachment_test_hold();
    let (fx, session) = Fixture::new("stall-open");
    let session = Arc::new(session);
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    assert!(fx.wait_for("open-stall", 1), "the open never stalled");
    {
        let mut slot = attachment();
        slot.forward = Some(silent());
        slot.session = Some(Arc::clone(&session));
    }
    let start = Instant::now();
    retarget(None, false);
    let waited = start.elapsed();
    {
        let mut slot = attachment();
        slot.session = None;
        slot.forward = None;
    }
    assert!(
        waited < Duration::from_millis(500),
        "retarget waited {waited:?} on the session being opened"
    );
    assert!(attached().is_none(), "the Off pick did not take");
    assert!(
        worker.join().unwrap().is_err(),
        "the open finished on the harness retarget dropped"
    );
}

#[test]
fn a_failed_switch_thread_still_reaps_the_old_child() {
    let _hold = attachment_test_hold();
    let (fx, session) = Fixture::new("stall-open");
    let session = Arc::new(session);
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    assert!(fx.wait_for("open-stall", 1), "the open never stalled");
    {
        let mut slot = attachment();
        slot.forward = Some(silent());
        slot.session = Some(Arc::clone(&session));
    }
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            FAIL_SWITCH_SPAWN.store(false, Ordering::SeqCst);
        }
    }
    let _clear = Clear;
    FAIL_SWITCH_SPAWN.store(true, Ordering::SeqCst);
    retarget(None, false);
    {
        let mut slot = attachment();
        slot.session = None;
        slot.forward = None;
    }
    assert!(
        !session.wanted.load(Ordering::SeqCst),
        "the old child was dropped without shutdown"
    );
    assert!(session.current_wire().is_none());
    assert!(
        worker.join().unwrap().is_err(),
        "the open survived the inline reap"
    );
}

#[test]
fn saving_a_session_does_not_hold_chat_state() {
    let (_fx, session) = Fixture::new("plain");
    let session = Arc::new(session);
    SESSION_SAVE_STALL.store(true, Ordering::SeqCst);
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    let until = Instant::now() + Duration::from_secs(5);
    while !SESSION_SAVE_STALLING.load(Ordering::SeqCst) {
        assert!(Instant::now() < until, "the session save never stalled");
        thread::sleep(Duration::from_millis(10));
    }
    let started = Instant::now();
    let _state = session.state.lock().expect("state");
    let elapsed = started.elapsed();
    drop(_state);
    assert!(
        elapsed < Duration::from_millis(500),
        "chat state waited {elapsed:?} on the session file"
    );
    assert_eq!(worker.join().unwrap(), Ok(Reply::whole("Hello")));
    session.shutdown();
}

/// Saving an Instance Prompt cancels the reply in flight as well as
/// tearing the conversation down. Dropping the conversation
/// alone leaves the old ACP session generating on a replaced transcript.
#[test]
fn saving_an_instance_prompt_cancels_that_instances_turn() {
    let (fx, session) = Fixture::new("slow");
    let session = Arc::new(session.with_timeout(Duration::from_secs(10)));
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    assert!(fx.wait_for("prompt", 1), "the turn never went out");
    session.drop_conversation("buddy-1");
    assert!(
        fx.wait_for("cancel", 1),
        "the saved-over turn was not cancelled"
    );
    let stopped = worker.join().unwrap().unwrap_err();
    assert!(stopped.contains("cancelled"), "{stopped}");
    // A withdrawal, not a fault. The turn line says who the turn was given
    // up for, and the Chat surface is told nothing broke.
    let turns = fx.events("turn");
    assert_eq!(turns[0]["stop"], json!("cancelled"), "{turns:?}");
    assert_eq!(turns[0]["withdrawn_for"], json!("buddy-1"), "{turns:?}");
    assert_eq!(session.inspect().last_error, None);
    assert_eq!(
        session.claim_withdrawn_wake("buddy-1").as_deref(),
        Some("buddy-1")
    );
    session.shutdown();
}

/// One child serves every Instance, so a save that cancelled
/// whatever held the turn would stop character B mid-reply because character A
/// edited a prompt B has nothing to do with.
#[test]
fn saving_one_instances_prompt_leaves_another_instances_turn_alone() {
    let (fx, session) = Fixture::new("slow");
    let session = Arc::new(session.with_timeout(Duration::from_secs(10)));
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    assert!(fx.wait_for("prompt", 1), "the turn never went out");
    session.drop_conversation("buddy-2");
    // Long enough for a cancel to have reached the child and been
    // recorded. The one below is recorded well inside this wait.
    thread::sleep(Duration::from_millis(250));
    assert_eq!(
        fx.count("cancel"),
        0,
        "another Instance's turn was cancelled"
    );
    assert!(!worker.is_finished(), "another Instance's turn was ended");
    // And the same save for the Instance that does hold the turn ends it,
    // so the assertions above are about who saved rather than about a
    // cancel that never works.
    session.drop_conversation("buddy-1");
    assert!(
        fx.wait_for("cancel", 1),
        "the owning Instance's turn survived"
    );
    assert!(
        worker.join().unwrap().is_err(),
        "the turn was not cancelled"
    );
    session.shutdown();
}

/// The one wake that waits instead. A proactive wake cancelling the Poke
/// it arrived behind would be worse than the refusal.
#[test]
fn a_proactive_wake_never_cancels_a_reactive_turn() {
    let (fx, session) = Fixture::new("slow");
    let session = Arc::new(session.with_timeout(Duration::from_secs(3)));
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    assert!(fx.wait_for("prompt", 1), "the first turn never went out");
    assert_eq!(
        session.complete(&proactive("again"), &|_| {}),
        Err("Harness 正忙".to_string())
    );
    // Read before the reactive turn's own timeout cancel, which is the
    // only other thing that would put a `cancel` on this wire.
    assert_eq!(fx.count("cancel"), 0, "the Poke was cancelled for a tick");
    // Stop the fake child before joining. The assertion above proves the
    // refusal while the reactive turn is live; waiting for its timeout
    // would add the full three-second budget to this unit test.
    session.shutdown();
    let _ = worker.join();

    // The refused wake sent no prompt, so without a line of its own the
    // `parsed` line the Shell writes for it would read against the prompt
    // the wake before it logged.
    let refused = fx.events("refused");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0]["instance"], json!("buddy-1"));
    assert_eq!(refused[0]["wake"], json!("proactive"));
    assert_eq!(refused[0]["why"], json!("Harness 正忙"));
    assert_eq!(fx.events("prompt").len(), 1, "the refused wake sent none");
}

/// An answer that lists the option at its old value is not a change. The
/// set was sent, and nothing says it took.
#[test]
fn an_answer_that_keeps_the_old_value_is_not_reported_as_set() {
    use crate::acp_wire::{Field::*, Outcome::*};
    let (fx, got) = apply_on("completer-effort-stale", "effort=high");
    assert_eq!(got, outcomes_of(&[(Effort, Unconfirmed)]));
    assert_eq!(config_lines(&fx), vec!["config=reasoning=high".to_string()]);
}

/// `scripts/scenarios/ci/question-bubble.macos.sh` fixture. The first turn asks for
/// permission and the Harness waits on the answer, putting the Instance in
/// the awaiting-user state. The mark proves the ask is sent.
#[test]
fn scenario_asking_fixture_asks_for_permission() {
    let (fx, session) = Fixture::new("scenario-asking");
    let session = Arc::new(session);
    let id = WOKEN.to_string();
    let mut slots = crate::completer::Slots::new();
    slots.wake(
        &id,
        harness_director(&session),
        woken(Happened::Chat("hi".into())),
    );
    let ask = fx.ask();
    assert_eq!(
        fx.count("asked"),
        1,
        "scenario-asking recorded the ask mark"
    );
    assert_eq!(ask.title.as_deref(), Some("May I proceed?"));
    session.answer_permission(&ask.request, "allow");
    let answered = polled(&mut slots).expect("the first turn's answer");
    assert_eq!(said(&answered), Some("fidget\nYou answered the question."));
    assert_eq!(fx.count("replied"), 1);
    session.shutdown();
}

/// Each ask, form and plan row, and the Chats out of A's and B's that
/// `chat.rs` draws it in.
fn chat_rows(row: &Forwarded) -> Option<(String, Vec<&'static str>)> {
    let (row, owner) = match row {
        Forwarded::Ask { owner, ask } => (
            format!("ask: {}", ask.title.as_deref().unwrap_or("")),
            owner.clone(),
        ),
        Forwarded::Form { owner, form } => (format!("form: {}", form.message), owner.clone()),
        Forwarded::Plan { instance, steps } => (
            format!(
                "plan: {}",
                steps.first().map_or("", |step| step.content.as_str())
            ),
            Owner::Instance(instance.clone()),
        ),
        _ => return None,
    };
    let chats = ["chat-buddy-a", "chat-buddy-b"]
        .into_iter()
        .filter(|label| crate::draws_in(&owner, label))
        .collect();
    Some((row, chats))
}

/// A session Director over this Harness, as the frame loop builds one.
fn harness_director(
    session: &Arc<Session>,
) -> Arc<fidget_core::director::ModelDirector<crate::completer::AnyCompleter>> {
    Arc::new(fidget_core::director::ModelDirector::new(
        crate::completer::AnyCompleter::Harness(Arc::clone(session)),
        ["stroll", "nap"],
        WOKEN,
        "bmo",
        false,
    ))
}

/// Poll the slot the way the frame loop does, until an answer lands.
fn polled(slots: &mut crate::completer::Slots) -> Option<crate::completer::Answered> {
    let id = WOKEN.to_string();
    for _ in 0..300 {
        if let Some(crate::completer::Arrived::Answered(answered)) = slots.take(&id) {
            return Some(*answered);
        }
        thread::sleep(Duration::from_millis(20));
    }
    None
}

const BALANCE_EXHAUSTED: &str =
    "Internal error: API error (status 402 Payment Required): Grok Build usage balance exhausted";

/// `Empty` means `complete` has not returned. A queued signal means the
/// caller has already finished.
fn assert_caller_still_pending(returned: &mpsc::Receiver<()>) {
    assert!(
        matches!(returned.try_recv(), Err(mpsc::TryRecvError::Empty)),
        "the caller returned before shutdown was accepted"
    );
}

/// A binary that `PATH` has not got is not charged the respawn ladder. The
/// next wake asks again. The ladder itself is untouched, which the three
/// `backoff` reads below still hold.
#[test]
fn a_missing_binary_says_so_instead_of_backing_off() {
    const NOPE: &str = "/nonexistent/fidget-no-such-harness";
    let dir = std::env::temp_dir().join(format!("fidget-harness-{}", uuid::Uuid::new_v4()));
    let launch = Launch {
        name: "nope".into(),
        argv: vec![NOPE.into()],
    };
    std::fs::create_dir_all(&dir).unwrap();
    let session = isolated_session(launch, dir.clone(), silent());
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Err(not_installed(NOPE)),
        "the wake was answered with an errno"
    );
    assert!(
        session.state.lock().unwrap().spawn_wait_until.is_none(),
        "a binary that is not there was charged a respawn wait"
    );
    // No wait means the next wake asks again rather than being refused, so
    // installing the CLI is picked up without a relaunch.
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Err(not_installed(NOPE)),
        "the second wake was refused by a backoff"
    );
    let inspect = session.inspect();
    assert_eq!(inspect.missing.as_deref(), Some(NOPE));
    assert!(!inspect.alive);
    assert_eq!(session.backoff(1), BACKOFF_FIRST);
    assert_eq!(session.backoff(2), Duration::from_secs(10));
    assert_eq!(session.backoff(40), BACKOFF_CAP);
    let _ = std::fs::remove_dir_all(dir);
}

/// `missing` has to be cleared by a spawn that fails, not only by one
/// that works. Otherwise Settings tells the user to install what they
/// just installed and never names the real failure.
#[test]
fn a_spawn_that_fails_for_another_reason_stops_saying_not_installed() {
    let (fx, session) = Fixture::new("die-initializing");
    session.note_missing();
    let reply = session.complete(&asking("hi"), &|_| {});
    assert!(
        reply.as_ref().is_err_and(|why| why.contains("initialize")),
        "{reply:?}"
    );
    let inspect = session.inspect();
    assert_eq!(inspect.missing, None, "the row still says not installed");
    assert!(!inspect.alive);
    // The child did start, so the ladder is still the right answer for it.
    assert!(session.state.lock().unwrap().spawn_wait_until.is_some());
    session.shutdown();
    let _ = std::fs::remove_dir_all(&fx.dir);
}

/// `codex` attaches through `npx` and logs in through `codex`, so `argv[0]`
/// being present says nothing about the vendor CLI. What is named is the
/// file that was looked for, never the preset.
#[test]
fn a_missing_launcher_is_not_a_missing_vendor_cli() {
    let launch = launch(Some("codex")).unwrap();
    assert_eq!(launch.argv[0], "npx", "the codex preset stopped using npx");
    let dir = std::env::temp_dir().join(format!("fidget-harness-{}", uuid::Uuid::new_v4()));
    let session = isolated_session(launch, dir, silent());
    assert_eq!(session.note_missing(), not_installed("npx"));
    assert_eq!(session.inspect().missing.as_deref(), Some("npx"));
}

/// One child serves every Instance, so character B's wake takes
/// character A's turn without A's own slot ever having been superseded.
/// Nothing raised A's abandon flag, so A took a wake that read as broken.
#[test]
fn a_turn_taken_for_another_instance_is_recorded_as_withdrawn() {
    let (fx, session) = Fixture::new("slow");
    let session = Arc::new(session.with_timeout(Duration::from_secs(10)));
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    assert!(fx.wait_for("prompt", 1), "the first turn never went out");
    let poke = WakeRequest {
        instance: "buddy-2".to_string(),
        ..asking("again")
    };
    assert_eq!(session.complete(&poke, &|_| {}), Ok(Reply::whole("Hello")));
    assert!(worker.join().unwrap().is_err(), "the turn was not taken");

    // The loser's own line, written while it still held the lock, so it
    // comes before the winner's.
    let turns = fx.events("turn");
    assert_eq!(turns[0]["stop"], json!("cancelled"), "{turns:?}");
    assert_eq!(turns[0]["withdrawn_for"], json!("buddy-2"), "{turns:?}");

    // And what `note_parsed` writes for the wake that lost the session.
    // Called here rather than through the Shell's entry point, which reads
    // the process-global attached session.
    let withdrawn = session.claim_withdrawn_wake("buddy-1");
    let parsed = parsed_fields(
        "buddy-1",
        &Wake::Failed,
        true,
        None,
        None,
        withdrawn.as_deref(),
    );
    assert_eq!(parsed["result"], json!("withdrawn"), "{parsed}");
    assert_eq!(parsed["withdrawn_for"], json!("buddy-2"), "{parsed}");
    // One wake, one withdrawal. The next wake this Instance takes is its
    // own however that one ends.
    assert_eq!(session.claim_withdrawn_wake("buddy-1"), None);
    session.shutdown();
}

/// The withdrawal a later supersede must not erase. The `parsed` line is
/// written on the Shell side, frames after the turn ended, so a third
/// wake may already have taken the session from a fourth.
#[test]
fn a_later_supersede_does_not_erase_an_unclaimed_withdrawal() {
    let dir = std::env::temp_dir().join(format!("fidget-harness-{}", uuid::Uuid::new_v4()));
    let launch = Launch {
        name: "nope".into(),
        argv: vec!["/nonexistent/fidget-no-such-harness".into()],
    };
    std::fs::create_dir_all(&dir).unwrap();
    let session = isolated_session(launch, dir.clone(), silent());

    session.note_withdrawal(Some("buddy-2".to_string()));
    assert_eq!(
        session
            .claim_withdrawn_turn("buddy-1", CANCELLED)
            .as_deref(),
        Some("buddy-2")
    );

    // buddy-3 takes it from someone else, and the handover it does not win
    // clears the pending slot. Neither is buddy-1's.
    session.note_withdrawal(Some("buddy-3".to_string()));
    session.note_withdrawal(None);

    let withdrawn = session.claim_withdrawn_wake("buddy-1");
    assert_eq!(withdrawn.as_deref(), Some("buddy-2"));
    let parsed = parsed_fields(
        "buddy-1",
        &Wake::Failed,
        true,
        None,
        None,
        withdrawn.as_deref(),
    );
    assert_eq!(parsed["result"], json!("withdrawn"), "{parsed}");
    assert_eq!(
        session.claim_withdrawn_wake("buddy-1"),
        None,
        "claimed twice"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// Instance B's session is open and has never had a turn. While Instance
/// A's turn runs, B's session speaks and asks. Returns the ask once it
/// reached Chat, every inbound wake forwarded before it, and A's turn.
fn crosstalk() -> Crosstalk {
    let (fx, session) = Fixture::new("crosstalk");
    let session = Arc::new(session);
    let b = SessionKey {
        instance: "buddy-b".to_string(),
        character: "bmo".to_string(),
        blank: false,
    };
    let (_, opened) = session.attach(Some(&b)).expect("B's session opens");
    assert_eq!(opened, "fresh-id");
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking_as("buddy-a", "bmo", "hi"), &|_| {}))
    };
    let mut wakes = Vec::new();
    let ask = loop {
        match fx.forwarded.recv_timeout(Duration::from_secs(5)) {
            Ok(Forwarded::Ask { ask, .. }) => break ask,
            Ok(Forwarded::InboundWake(wake)) => wakes.push((wake.instance, wake.dialogue)),
            Ok(_) => {}
            Err(_) => panic!("B's ask never reached Chat"),
        }
    };
    Crosstalk {
        fx,
        session,
        ask,
        wakes,
        worker,
    }
}

struct Crosstalk {
    fx: Fixture,
    session: Arc<Session>,
    pub(super) ask: PermissionAsk,
    /// Instance and dialogue of each inbound wake before the ask.
    wakes: Vec<(String, String)>,
    worker: thread::JoinHandle<Result<Reply, String>>,
}

/// The Instance every slot test wakes. One character is enough: the rule
/// under test is per-Instance.
const WOKEN: &str = "buddy-1";

/// A wake after a refused probe must not start the adapter. That spawn is
/// the hang the probe is there to stop.
#[test]
fn an_unhealthy_probe_does_not_let_a_wake_spawn_the_adapter() {
    let dir = std::env::temp_dir().join(format!("fidget-probe-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let marker = dir.join("spawned");
    #[cfg(unix)]
    let script = {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("hang.sh");
        std::fs::write(
            &path,
            format!("#!/bin/sh\ntouch \"{}\"\nexit 0\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    #[cfg(windows)]
    let script = {
        let path = dir.join("hang.bat");
        std::fs::write(
            &path,
            format!(
                "@echo off\ntype nul > \"{}\"\nexit /b 0\n",
                marker.display()
            ),
        )
        .unwrap();
        path
    };
    let session = Session::new(
        Launch {
            name: "claude".into(),
            argv: vec![script.to_string_lossy().to_string()],
        },
        Ok(AttachCwd(dir.clone())),
        SessionDataDir::at(dir.clone()),
        silent(),
    );
    let failure = LaunchFailure {
        command: Some("npx --version".to_string()),
        reason: "timed out after 3.0s".to_string(),
        output: String::new(),
        node_check: None,
    };
    session.update_inspect(|inspect| inspect.unhealthy = Some(failure));
    let err = session.complete(&asking("hi"), &|_| {}).unwrap_err();
    assert_eq!(err, "`npx --version` timed out after 3.0s.");
    assert!(
        !marker.exists(),
        "the wake spawned the adapter after preflight refused it"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `shutdown` kills and waits; a zero-length wait can only succeed if
/// that wait already finished.
#[test]
fn the_probe_waits_for_the_child_to_be_reaped() {
    let (_fx, session) = Fixture::new("happy");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    let wire = session.current_wire().expect("attached");
    session.shutdown();
    assert!(
        wire.wait_for_exit(Duration::ZERO),
        "the wire thread outlived the reap"
    );
}

/// `session_id` names the conversation, not the wake. Which Instance woke,
/// and whether the user asked for it, come through the `WakeRequest`.
#[test]
fn the_prompt_event_names_the_instance_and_the_wake_kind() {
    let (fx, session) = Fixture::new("happy");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    let proactive = WakeRequest {
        reactive: false,
        ..asking("nobody asked")
    };
    assert_eq!(
        session.complete(&proactive, &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    session.shutdown();

    let prompts = fx.events("prompt");
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert_eq!(prompts[0]["instance"], json!("buddy-1"));
    assert_eq!(prompts[0]["wake"], json!("reactive"));
    assert_eq!(prompts[0]["chars"], json!(2));
    assert_eq!(prompts[1]["wake"], json!("proactive"));
    assert_eq!(prompts[1]["session_id"], json!("fresh-id"));
}

fn woken(happened: Happened) -> Context {
    Context {
        happened,
        ..crate::completer::tests::wake_context()
    }
}
