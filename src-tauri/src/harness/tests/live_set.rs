//! Model and effort: what is sent, what the Harness confirms and what is put
//! back.
use super::*;
use crate::harness::probe::probe_key;
use crate::harness::session::SESSION_FILE;

/// Blank effort sends no `session/set_config_option`. low, medium, and
/// high are the value on `thought_level`, not on `model_config`.
#[test]
fn blank_effort_is_omitted_and_each_level_uses_thought_level() {
    let (fx, session) = Fixture::new("completer-effort");
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        assert_eq!(
            session.complete(&asking("hi"), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
    });
    assert_eq!(fx.count("new"), 1);
    assert_eq!(fx.count("prompt"), 1);
    assert!(config_lines(&fx).is_empty(), "{:?}", config_lines(&fx));
    session.shutdown();

    for level in ["low", "medium", "high"] {
        let (fx, session) = Fixture::new("completer-effort");
        crate::model::tests::with_env(None, None, None, || {
            write_effort(&fx.dir, level);
            assert_eq!(
                session.complete(&asking("hi"), &|_| {}),
                Ok(Reply::whole("Hello"))
            );
            crate::dev_flags::seed(&crate::settings::Settings::default());
        });
        assert_eq!(config_lines(&fx), vec![format!("config=reasoning={level}")]);
        session.shutdown();
    }
}

/// No `thought_level` falls through to `model_config`, and not to `model`.
#[test]
fn effort_uses_model_config_when_thought_level_is_absent() {
    let (fx, session) = Fixture::new("completer-effort-mc");
    crate::model::tests::with_env(None, None, None, || {
        write_effort(&fx.dir, "medium");
        assert_eq!(
            session.complete(&asking("hi"), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
        crate::dev_flags::seed(&crate::settings::Settings::default());
    });
    assert_eq!(config_lines(&fx), vec!["config=knob=medium".to_string()]);
    session.shutdown();
}

#[test]
fn a_loaded_session_is_asked_for_the_same_effort() {
    let (fx, session) = Fixture::new("load-completer-effort");
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"fake","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"saved-ok"}]}"#,
    )
    .unwrap();
    crate::model::tests::with_env(None, None, None, || {
        write_effort(&fx.dir, "low");
        assert_eq!(
            session.complete(&asking("hi"), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
        crate::dev_flags::seed(&crate::settings::Settings::default());
    });
    assert_eq!(fx.count("load"), 1);
    assert_eq!(fx.count("new"), 0);
    assert_eq!(config_lines(&fx), vec!["config=reasoning=low".to_string()]);
    session.shutdown();
}

#[test]
fn a_rejected_effort_shows_on_the_turn_and_attach_is_not_stuck() {
    let (fx, session) = Fixture::new("completer-effort-reject");
    crate::model::tests::with_env(None, None, None, || {
        write_effort(&fx.dir, "high");
        let first = session.complete(&asking("hi"), &|_| {});
        assert!(
            first
                .as_ref()
                .is_err_and(|why| why.contains("not a level this agent takes")),
            "{first:?}"
        );
        let inspect = session.inspect();
        assert!(
            inspect
                .turn_failure
                .as_deref()
                .is_some_and(|why| why.contains("not a level this agent takes")),
            "{:?}",
            inspect.turn_failure
        );
        assert_eq!(fx.count("prompt"), 0, "the rejection is not a prompt");
        assert_eq!(config_lines(&fx), vec!["config=reasoning=high".to_string()]);
        assert!(inspect.alive, "the child is still attached");
        let second = session.complete(&asking("again"), &|_| {});
        assert!(second.is_err(), "a second wake returns: {second:?}");
        assert!(session.inspect().alive);
        crate::dev_flags::seed(&crate::settings::Settings::default());
    });
    session.shutdown();
}

/// `some-model` is set on the model option. Blank leaves the model unset.
#[test]
fn a_named_model_is_sent_and_a_blank_one_is_not() {
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        let (fx, session) = Fixture::new("completer-model");
        write_completer_model(&fx.dir, "some-model");
        assert_eq!(
            session.complete(&asking("hi"), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
        assert_eq!(fx.count("new"), 1);
        assert_eq!(config_lines(&fx), vec!["config=llm=some-model".to_string()]);
        session.shutdown();

        let (fx, session) = Fixture::new("completer-model");
        write_completer_model(&fx.dir, "   ");
        assert_eq!(
            session.complete(&asking("hi"), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
        assert!(config_lines(&fx).is_empty(), "{:?}", config_lines(&fx));
        session.shutdown();

        let (fx, session) = Fixture::new("load-completer-model");
        std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"fake","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"saved-ok"}]}"#,
    )
    .unwrap();
        write_completer_model(&fx.dir, "some-model");
        assert_eq!(
            session.complete(&asking("hi"), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
        assert_eq!(fx.count("load"), 1);
        assert_eq!(fx.count("new"), 0);
        assert_eq!(config_lines(&fx), vec!["config=llm=some-model".to_string()]);
        session.shutdown();
    });
}

#[test]
fn a_named_model_is_not_sent_when_no_model_option_is_advertised() {
    let (fx, session) = Fixture::new("completer-thought");
    write_completer_model(&fx.dir, "some-model");
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        assert_eq!(
            session.complete(&asking("hi"), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
    });
    assert_eq!(fx.count("prompt"), 1);
    assert!(config_lines(&fx).is_empty(), "{:?}", config_lines(&fx));
    session.shutdown();
}

/// Blank Codex Model with a foreign current id forwards a sticky Chat notice.
#[test]
fn a_foreign_codex_model_forwards_a_chat_notice_that_survives_the_first_turn() {
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        let (fx, mut session) = Fixture::new("completer-foreign-model");
        session.launch.name = "codex".into();
        write_completer_model(&fx.dir, "");
        assert_eq!(
            session.complete(&asking("hi"), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
        let notice =
            std::iter::from_fn(|| fx.forwarded.try_recv().ok()).find_map(|fwd| match fwd {
                Forwarded::Notice { instance, text } => Some((instance, text)),
                _ => None,
            });
        let (instance, text) = notice.expect("Codex foreign model must forward Notice");
        assert_eq!(instance, "buddy-1");
        assert!(text.contains("`gpt-6-sol`"), "{text}");
        assert!(text.contains("~/.codex/config.toml"), "{text}");
        // Turns overwrite last_error; the notice must not live there.
        assert_eq!(session.inspect().last_error, None);
        assert_eq!(
            session.complete(&asking("again"), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
        assert!(
            std::iter::from_fn(|| fx.forwarded.try_recv().ok())
                .all(|fwd| !matches!(fwd, Forwarded::Notice { .. })),
            "notice is once per open, not every turn"
        );
        session.shutdown();
    });
}

#[test]
fn a_foreign_model_on_another_harness_is_not_worded_as_codex() {
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        let (fx, mut session) = Fixture::new("completer-foreign-model");
        session.launch.name = "claude".into();
        write_completer_model(&fx.dir, "");
        assert_eq!(
            session.complete(&asking("hi"), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
        assert!(
            std::iter::from_fn(|| fx.forwarded.try_recv().ok())
                .all(|fwd| !matches!(fwd, Forwarded::Notice { .. })),
            "non-Codex must not get the Codex ~/.codex notice"
        );
        session.shutdown();
    });
}

#[test]
fn a_rejected_model_is_the_last_error_and_a_later_value_attaches() {
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        let (fx, session) = Fixture::new("completer-model");
        write_completer_model(&fx.dir, "nope");
        let reply = session.complete(&asking("hi"), &|_| {});
        assert!(
            reply
                .as_ref()
                .is_err_and(|why| why.contains("unknown model")),
            "{reply:?}"
        );
        assert_eq!(
            session.inspect().turn_failure.as_deref(),
            session.inspect().last_error.as_deref()
        );
        assert!(session.inspect().alive);
        assert_eq!(fx.count("prompt"), 0);
        assert_eq!(fx.count("close"), 1);

        write_completer_model(&fx.dir, "some-model");
        assert_eq!(
            session.complete(&asking("again"), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
        assert_eq!(fx.count("config=llm=some-model"), 1);
        assert_eq!(session.inspect().last_error, None);
        assert_eq!(session.inspect().turn_failure, None);
        session.shutdown();
    });
}

/// The open conversation takes an applied model through
/// `session/set_config_option` and keeps its id. The same model sets nothing.
#[test]
fn an_applied_model_is_set_on_the_open_conversation() {
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        let (fx, session) = Fixture::new("load-completer-model");
        write_completer_model(&fx.dir, "default-model");
        let ids = sessions_across_applies(
            &fx,
            &session,
            model_patch("default-model"),
            model_patch("some-model"),
        );
        session.shutdown();

        assert_eq!(
            config_lines(&fx),
            vec![
                "config=llm=default-model".to_string(),
                "config=llm=some-model".to_string(),
            ]
        );
        assert_eq!(ids, vec![ids[0].clone(); 3], "the conversation changed");
        assert_eq!((fx.count("new"), fx.count("load")), (1, 0));
    });
}

#[test]
fn an_applied_effort_is_set_on_the_open_conversation() {
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        let (fx, session) = Fixture::new("load-completer-effort");
        applied(&fx, &session, effort_patch("low"));
        let ids = sessions_across_applies(&fx, &session, effort_patch("low"), effort_patch("high"));
        session.shutdown();
        crate::dev_flags::seed(&crate::settings::Settings::default());

        assert_eq!(
            config_lines(&fx),
            vec![
                "config=reasoning=low".to_string(),
                "config=reasoning=high".to_string(),
            ]
        );
        assert_eq!(ids, vec![ids[0].clone(); 3], "the conversation changed");
        assert_eq!((fx.count("new"), fx.count("load")), (1, 0));
    });
}

/// `session/set_config_option` sets a value and cannot unset one, so a
/// blanked effort opens a new conversation that never had it.
#[test]
fn a_blanked_effort_opens_a_new_conversation_without_it() {
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        let (fx, session) = Fixture::new("load-completer-effort");
        applied(&fx, &session, effort_patch("high"));
        let ids = sessions_across_applies(&fx, &session, effort_patch("high"), effort_patch(""));
        session.shutdown();
        crate::dev_flags::seed(&crate::settings::Settings::default());

        assert_eq!(config_lines(&fx), vec!["config=reasoning=high".to_string()]);
        assert_eq!(
            ids[0], ids[1],
            "an unchanged effort reopened the conversation"
        );
        assert_ne!(
            ids[1], ids[2],
            "the blanked effort stayed on the old conversation"
        );
        assert_eq!((fx.count("new"), fx.count("load")), (2, 0));
    });
}

/// Apply of a new effort cancels the turn still running on the old one, so
/// its unanswered ask does not hold the next wake, which goes on in the
/// same conversation at the new effort. An unchanged Apply does nothing.
#[test]
fn an_applied_effort_cancels_the_running_turn_and_the_next_wake_keeps_the_conversation() {
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        let (fx, session) = Fixture::new("permission");
        let session = Arc::new(session);
        applied(&fx, &session, effort_patch("low"));
        let first = {
            let session = Arc::clone(&session);
            thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
        };
        let ask = fx.ask();

        applied(&fx, &session, effort_patch("low"));
        thread::sleep(Duration::from_millis(300));
        assert_eq!(
            fx.count("cancel"),
            0,
            "an unchanged Apply cancelled the turn"
        );
        assert!(!first.is_finished(), "an unchanged Apply ended the turn");

        applied(&fx, &session, effort_patch("high"));
        assert_eq!(fx.settled(), (ask.request, None));
        let displaced = first.join().unwrap().unwrap_err();
        assert!(displaced.contains("cancelled"), "{displaced}");

        let next = {
            let session = Arc::clone(&session);
            thread::spawn(move || session.complete(&proactive("tick"), &|_| {}))
        };
        let again = fx.ask();
        session.answer_permission(&again.request, "allow");
        assert_eq!(next.join().unwrap(), Ok(Reply::whole("ok:allow")));
        session.shutdown();
        crate::dev_flags::seed(&crate::settings::Settings::default());

        assert_eq!(
            config_lines(&fx),
            vec![
                "config=reasoning=low".to_string(),
                "config=reasoning=high".to_string(),
            ]
        );
        let ids = prompt_sessions(&fx);
        assert_eq!(ids.len(), 2, "{ids:?}");
        assert_eq!(ids[0], ids[1], "the next wake left the conversation");
        assert_eq!(fx.count("new"), 1);
    });
}

/// Model is applied before effort, against the options the model call returns.
#[test]
fn model_is_applied_before_effort_on_the_refreshed_option() {
    let (fx, session) = Fixture::new("completer-both");
    write_completer_model(&fx.dir, "some-model");
    crate::model::tests::with_env(None, None, None, || {
        write_effort(&fx.dir, "high");
        assert_eq!(
            session.complete(&asking("hi"), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
        crate::dev_flags::seed(&crate::settings::Settings::default());
    });
    assert_eq!(
        config_lines(&fx),
        vec![
            "config=llm=some-model".to_string(),
            "config=after-model=high".to_string(),
        ]
    );
    session.shutdown();
}

/// A set counts once the answer lists the option at the value asked for.
/// The model goes first, then the effort.
#[test]
fn a_live_set_reports_each_value_the_harness_confirmed() {
    use crate::acp_wire::{Field::*, Outcome::*};
    let (fx, got) = apply_on("completer-effort", "effort=high");
    assert_eq!(got, outcomes_of(&[(Effort, Confirmed)]));
    assert_eq!(config_lines(&fx), vec!["config=reasoning=high".to_string()]);

    let (fx, got) = apply_on("completer-model", "model=some-model");
    assert_eq!(got, outcomes_of(&[(Model, Confirmed)]));
    assert_eq!(config_lines(&fx), vec!["config=llm=some-model".to_string()]);

    let (_fx, got) = apply_on("completer-both-plain", "model=some-model effort=high");
    assert_eq!(got, outcomes_of(&[(Model, Confirmed), (Effort, Confirmed)]));
}

/// A Harness that lists no option is sent no set, and none is reported.
/// Model and effort are skipped. The conversation keeps its id and the
/// Harness keeps its defaults.
#[test]
fn a_harness_that_lists_no_option_is_sent_no_set_and_reports_none() {
    use crate::acp_wire::{Field::*, Outcome::*};
    let (fx, got) = apply_on("happy", "effort=high");
    assert_eq!(got, outcomes_of(&[(Effort, Unadvertised)]));
    assert!(config_lines(&fx).is_empty(), "{:?}", config_lines(&fx));

    let (fx, got) = apply_on("happy", "model=some-model effort=high");
    assert_eq!(
        got,
        outcomes_of(&[(Model, Unadvertised), (Effort, Unadvertised)])
    );
    assert!(config_lines(&fx).is_empty(), "{:?}", config_lines(&fx));

    // One option listed and one not: only the listed one is set.
    let (_fx, got) = apply_on("completer-effort", "model=some-model effort=high");
    assert_eq!(
        got,
        outcomes_of(&[(Model, Unadvertised), (Effort, Confirmed)])
    );
}

/// The conversation is open, Settings changes the effort, and the Harness refuses
/// the next set. The wake fails with the Harness's words, the child stays
/// attached, and `opened_on` is unchanged, so the next wake tries again.
#[test]
fn a_refused_live_set_fails_the_wake_and_leaves_the_open_conversation_as_it_was() {
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        let (fx, session) = Fixture::new("completer-effort-refuse-live");
        let (_, first) = session.attach(Some(&probe_key())).unwrap();
        let opened_on = |session: &Session| {
            session
                .state
                .lock()
                .unwrap()
                .sessions
                .get(&probe_key())
                .map(|opened| {
                    (
                        opened.id.clone(),
                        opened.opened_on.model.clone(),
                        opened.opened_on.effort.clone(),
                    )
                })
        };
        let before = opened_on(&session);
        assert_eq!(
            before.as_ref().map(|(id, _, _)| id.as_str()),
            Some(first.as_str())
        );
        write_effort(&fx.dir, "high");
        session.inputs_applied();

        let why = session.attach(Some(&probe_key())).err().expect("refused");
        assert!(why.contains("not a level this agent takes"), "{why}");
        assert!(session.inspect().alive, "the child is still attached");
        assert_eq!(opened_on(&session), before, "opened_on moved");
        assert_eq!(config_lines(&fx), vec!["config=reasoning=high".to_string()]);
        assert_eq!(fx.count("new"), 1, "a refusal is not a new conversation");
        assert!(session.take_applied().outcomes.is_empty());

        // The next wake asks again, and is refused again.
        let again = session.attach(Some(&probe_key())).err().expect("refused");
        assert!(again.contains("not a level this agent takes"), "{again}");
        assert_eq!(config_lines(&fx).len(), 2);
        session.shutdown();
        crate::dev_flags::seed(&crate::settings::Settings::default());
    });
}

#[test]
fn a_notice_says_what_did_not_apply_and_what_fidget_put_back() {
    use crate::acp_wire::Field::*;
    let said =
        |field, why, tried: &str, restored: &str| failure(field, why, tried, restored).notice();
    assert_eq!(
        said(Effort, NotApplied::Refused("not a level this agent takes".into()), "turbo", "low"),
        "推理强度未生效。你要求的是 \"turbo\"。Harness 拒绝了它：not a level this agent takes。 Fidget 已恢复为 \"low\"。"
    );
    assert_eq!(
        said(Model, NotApplied::Refused("unknown model".into()), "gpt-5", ""),
        "模型未生效。你要求的是 \"gpt-5\"。Harness 拒绝了它：unknown model。 Fidget 已恢复为 Harness 默认值。"
    );
    assert_eq!(
        said(Model, NotApplied::Unconfirmed, "gpt-5", "some-model"),
        "模型未生效。你要求的是 \"gpt-5\"。Harness 已应答，但其模型仍是旧值。 Fidget 已恢复为 \"some-model\"。"
    );
    assert_eq!(
        said(Effort, NotApplied::Unadvertised, "high", ""),
        "推理强度未生效。你要求的是 \"high\"。此 Harness 不提供推理强度设置，所以 Fidget 无法更改它。 Fidget 已恢复为 Harness 默认值。"
    );
    assert_eq!(
        said(Model, NotApplied::Unadvertised, "gpt-5", "x"),
        "模型未生效。你要求的是 \"gpt-5\"。此 Harness 不提供模型设置，所以 Fidget 无法更改它。 Fidget 已恢复为 \"x\"。"
    );
    // The page test draws these two sentences.
    let pinned: std::collections::BTreeMap<String, String> = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/settings-not-applied-notices.json"
    ))
    .unwrap();
    assert_eq!(
        said(
            Model,
            NotApplied::Refused("unknown model".into()),
            "gpt-5",
            "gpt-4o-mini"
        ),
        pinned["model_refused"]
    );
    assert_eq!(
        said(Effort, NotApplied::Unadvertised, "high", ""),
        pinned["effort_unadvertised"]
    );
    assert_eq!(
        said(Model, NotApplied::Unconfirmed, "", "x"),
        "模型未生效。你要求的是 Harness 默认值。Harness 已应答，但其模型仍是旧值。 Fidget 已恢复为 \"x\"。"
    );
}

/// A refused set reaches Settings as a failure for that field with the Harness's
/// words, and `opened_on` stays where it was.
#[test]
fn a_refused_live_set_is_reported_for_its_field_and_the_notice_stays_one_line() {
    use crate::acp_wire::Field::*;
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        let (fx, session) = open_then_change("completer-effort-refuse-live", |dir| {
            write_effort(dir, "high")
        });
        let before = opened_on(&session);
        let why = session.attach(Some(&probe_key())).err().expect("refused");
        assert!(why.contains("not a level this agent takes"), "{why}");
        let want = failure(
            Effort,
            NotApplied::Refused("not a level this agent takes".into()),
            "high",
            "",
        );
        assert_eq!(failures(&fx), vec![want.clone()]);
        assert_eq!(
            session.inspect().not_applied,
            vec![NotAppliedNotice {
                field: "effort",
                text: want.notice()
            }]
        );
        assert_eq!(opened_on(&session), before, "opened_on moved");

        // Refused again: still one notice for the field.
        session.attach(Some(&probe_key())).err().expect("refused");
        assert_eq!(session.inspect().not_applied.len(), 1);
        session.shutdown();
        crate::dev_flags::seed(&crate::settings::Settings::default());
    });
}

/// An answer that keeps the old value is a failure too, and `opened_on` does not
/// advance.
#[test]
fn an_unconfirmed_set_is_reported_and_does_not_advance_opened_on() {
    use crate::acp_wire::Field::*;
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        let (fx, session) =
            open_then_change("completer-effort-stale", |dir| write_effort(dir, "high"));
        let before = opened_on(&session);
        session
            .attach(Some(&probe_key()))
            .expect("the wake goes on");
        assert_eq!(
            failures(&fx),
            vec![failure(Effort, NotApplied::Unconfirmed, "high", "")]
        );
        assert_eq!(opened_on(&session), before, "opened_on moved");
        assert_eq!(session.inspect().not_applied.len(), 1);
        session.shutdown();
        crate::dev_flags::seed(&crate::settings::Settings::default());
    });
}

/// A Harness with no such option cannot change the value, so Settings reports it
/// instead of showing the value as applied.
#[test]
fn a_value_the_harness_has_no_option_for_is_reported_and_not_recorded() {
    use crate::acp_wire::Field::*;
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        let (fx, session) = open_then_change("happy", |dir| write_effort(dir, "high"));
        let before = opened_on(&session);
        session
            .attach(Some(&probe_key()))
            .expect("the wake goes on");
        assert_eq!(
            failures(&fx),
            vec![failure(Effort, NotApplied::Unadvertised, "high", "")]
        );
        assert_eq!(opened_on(&session), before, "opened_on moved");
        assert!(config_lines(&fx).is_empty());
        session.shutdown();
        crate::dev_flags::seed(&crate::settings::Settings::default());
    });
}

/// Once Settings restores the saved value, the next wake sends no set.
#[test]
fn once_settings_is_put_back_the_next_wake_sends_no_set() {
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        let (fx, session) = open_then_change("completer-effort-refuse-live", |dir| {
            write_effort(dir, "high")
        });
        session.attach(Some(&probe_key())).err().expect("refused");
        let path = crate::settings::settings_path(session.data.as_path());
        let live = Arc::new(Mutex::new(crate::settings::Settings::load(&path)));
        crate::settings::restore_failed(&live, &path, &failures(&fx)).unwrap();

        session.inputs_applied();
        session.attach(Some(&probe_key())).expect("nothing to set");
        assert_eq!(config_lines(&fx).len(), 1, "a second set was sent");
        session.shutdown();
        crate::dev_flags::seed(&crate::settings::Settings::default());
    });
}

/// Changing the field again clears its notice.
#[test]
fn changing_the_field_again_clears_its_notice() {
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        let (_fx, session) = open_then_change("happy", |dir| write_effort(dir, "high"));
        session
            .attach(Some(&probe_key()))
            .expect("the wake goes on");
        assert_eq!(session.inspect().not_applied.len(), 1);
        write_effort(session.data.as_path(), "low");
        session.inputs_applied();
        assert!(session.inspect().not_applied.is_empty());
        session.shutdown();
        crate::dev_flags::seed(&crate::settings::Settings::default());
    });
}

/// The first wake after Apply opens the conversation, and the Harness can refuse
/// there too. No earlier value worked, so Settings restores the Harness default.
#[test]
fn a_value_refused_at_open_is_reported_and_goes_back_to_the_default() {
    use crate::acp_wire::Field::*;
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        let (fx, session) = Fixture::new("completer-model");
        write_completer_model(&fx.dir, "nope");
        session.attach(Some(&probe_key())).err().expect("refused");
        assert_eq!(
            failures(&fx),
            vec![failure(
                Model,
                NotApplied::Refused("unknown model".into()),
                "nope",
                ""
            )]
        );
        session.shutdown();

        let (fx, session) = Fixture::new("completer-effort-reject");
        write_effort(&fx.dir, "high");
        session.attach(Some(&probe_key())).err().expect("refused");
        assert_eq!(
            failures(&fx),
            vec![failure(
                Effort,
                NotApplied::Refused("not a level this agent takes".into()),
                "high",
                ""
            )]
        );
        session.shutdown();
        crate::dev_flags::seed(&crate::settings::Settings::default());
    });
}

/// A refused model is restored to the one that last worked, not to blank.
#[test]
fn a_refused_model_goes_back_to_the_one_that_worked() {
    use crate::acp_wire::Field::*;
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        let (fx, session) = Fixture::new("completer-model");
        write_completer_model(&fx.dir, "some-model");
        session.attach(Some(&probe_key())).unwrap();
        write_completer_model(&fx.dir, "nope");
        session.inputs_applied();
        session.attach(Some(&probe_key())).err().expect("refused");
        assert_eq!(
            failures(&fx),
            vec![failure(
                Model,
                NotApplied::Refused("unknown model".into()),
                "nope",
                "some-model"
            )]
        );
        session.shutdown();
        crate::dev_flags::seed(&crate::settings::Settings::default());
    });
}

fn model_patch(model: &str) -> crate::settings::CompleterPatch {
    crate::settings::CompleterPatch {
        director_model: Some(model.to_string()),
        ..crate::settings::CompleterPatch::default()
    }
}

fn effort_patch(effort: &str) -> crate::settings::CompleterPatch {
    crate::settings::CompleterPatch {
        director_reasoning_effort: Some(effort.to_string()),
        ..crate::settings::CompleterPatch::default()
    }
}

/// Three wakes on one Instance with an Apply before the second and the
/// third. The prompts' session ids, in order.
fn sessions_across_applies(
    fx: &Fixture,
    session: &Session,
    same: crate::settings::CompleterPatch,
    changed: crate::settings::CompleterPatch,
) -> Vec<Value> {
    for (apply, prompt) in [
        (None, "hi"),
        (Some(same), "same"),
        (Some(changed), "changed"),
    ] {
        if let Some(patch) = apply {
            applied(fx, session, patch);
        }
        assert_eq!(
            session.complete(&asking(prompt), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
    }
    prompt_sessions(fx)
}

fn failures(fx: &Fixture) -> Vec<ConfigFailure> {
    fx.forwarded
        .try_iter()
        .filter_map(|forwarded| match forwarded {
            Forwarded::NotApplied(failures) => Some(failures),
            _ => None,
        })
        .flatten()
        .collect()
}

/// Open on the blank defaults, then change a value the way Apply does.
fn open_then_change(script: &str, set: impl Fn(&std::path::Path)) -> (Fixture, Session) {
    let (fx, session) = Fixture::new(script);
    session.attach(Some(&probe_key())).unwrap();
    set(&fx.dir);
    session.inputs_applied();
    (fx, session)
}

/// Apply in `SettingsSession::apply`'s order: fold and seed, save the file a
/// Harness reads at open, then tell the attached Harness.
fn applied(fx: &Fixture, session: &Session, completer: crate::settings::CompleterPatch) {
    let path = crate::settings::settings_path(&fx.dir);
    let mut settings = crate::settings::Settings::load(&path);
    crate::settings::apply_with_store(
        &mut settings,
        &crate::secrets::MemoryStore::new(),
        crate::settings::SettingsPatch {
            completer,
            ..crate::settings::SettingsPatch::default()
        },
    )
    .expect("apply");
    settings.save(&path).expect("settings");
    session.inputs_applied();
}

fn failure(
    field: crate::acp_wire::Field,
    why: NotApplied,
    tried: &str,
    restored: &str,
) -> ConfigFailure {
    ConfigFailure {
        field,
        why,
        tried: tried.to_string(),
        restored: restored.to_string(),
    }
}

fn opened_on(session: &Session) -> Option<(String, String, Option<String>)> {
    session
        .state
        .lock()
        .unwrap()
        .sessions
        .get(&probe_key())
        .map(|opened| {
            (
                opened.id.clone(),
                opened.opened_on.model.clone(),
                opened.opened_on.effort.clone(),
            )
        })
}
