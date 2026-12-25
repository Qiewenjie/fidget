//! Signing in: links, authenticate, and the forms a sign-in must not drop.
use super::*;
use crate::harness::launch::not_authenticated;

/// The Chat button's path: `authenticate`, then a fresh
/// `session/new`. Ok from `authenticate` is not signed-in, so the landing
/// clears only when that session opens, and stays up when it is refused.
#[test]
fn a_sign_in_clears_the_landing_only_when_the_next_session_opens() {
    let (fx, session) = Fixture::new("auth-sign-in");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Err(not_authenticated("fake --login"))
    );
    assert_eq!(session.sign_in("fake", "buddy-1", "bmo", false), Ok(()));
    assert_eq!(fx.count("authenticate"), 1);
    assert_eq!(fx.count("new"), 2);
    assert_eq!(session.inspect().login, None);
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    session.shutdown();

    let (fx, session) = Fixture::new("auth-sign-in-noop");
    assert!(session.complete(&asking("hi"), &|_| {}).is_err());
    assert_eq!(
        session.sign_in("fake", "buddy-1", "bmo", false),
        Err(not_authenticated("fake --login"))
    );
    assert_eq!(fx.count("authenticate"), 1);
    assert_eq!(fx.count("new"), 2);
    assert_eq!(session.inspect().login.as_deref(), Some("fake --login"));
    session.shutdown();
}

/// A Harness that refused `session/new` is alive, so a pick of the same
/// preset asks it for a session again rather than standing. The answer is
/// proof of a terminal login, or the refusal again.
#[test]
fn repicking_an_unauthenticated_harness_rechecks_the_sign_in() {
    let key = SessionKey {
        instance: "buddy-1".to_string(),
        character: "bmo".to_string(),
        blank: false,
    };
    let (fx, session) = Fixture::new("auth");
    let session = Arc::new(session);
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Err(not_authenticated("fake --login"))
    );
    assert!(session.inspect().alive);
    fx.attach_settled();
    assert_eq!(
        session.repick(None),
        Err("未知实例".to_string()),
        "a pick with no session slot to open said nothing"
    );
    assert_eq!(session.repick(Some(key.clone())), Ok(()));
    fx.attach_settled();
    assert_eq!(fx.count("new"), 2, "the pick asked for no session");
    assert_eq!(fx.count("spawn"), 1, "the pick restarted the child");
    assert_eq!(
        fx.count("authenticate"),
        0,
        "a pick is not a sign-in button"
    );
    assert_eq!(session.inspect().login, None);
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    session.shutdown();

    let (fx, session) = Fixture::new("auth-sign-in-noop");
    let session = Arc::new(session);
    assert!(session.complete(&asking("hi"), &|_| {}).is_err());
    assert_eq!(
        session.repick(Some(key)),
        Err(not_authenticated("fake --login"))
    );
    assert_eq!(fx.count("new"), 2);
    assert_eq!(session.inspect().login.as_deref(), Some("fake --login"));
    session.shutdown();
}

/// A Harness that signs in through a link hands it over mid-`authenticate`,
/// before any session exists. Chat gets the link and the code in it, and
/// the user's Open or Decline is what `authenticate` waits on.
#[test]
fn a_sign_in_link_reaches_chat_and_the_answer_finishes_authenticate() {
    for (answer, option, action, signed_in) in [
        (
            ElicitationAnswer::Accept("open".into()),
            "open",
            "accept",
            true,
        ),
        (ElicitationAnswer::Decline, "decline", "decline", false),
    ] {
        let (fx, session) = Fixture::new("auth-sign-in-link");
        let session = Arc::new(session);
        assert!(session.complete(&asking("hi"), &|_| {}).is_err());
        fx.attach_settled();
        let worker = {
            let session = Arc::clone(&session);
            thread::spawn(move || session.sign_in("fake", "buddy-1", "bmo", false))
        };
        let form = fx.form();
        assert_eq!(
            form.url.as_deref(),
            Some("https://example.test/device?code=ABCD-1234")
        );
        assert!(!form.waits, "a sign-in Fidget started opens Chat");
        assert_eq!(form.message, "Enter ABCD-1234 on the sign-in page.");
        assert!(form.options.is_empty());
        session.answer_elicitation(&form.request, answer);
        assert_eq!(fx.settled(), (form.request, Some(option.to_string())));
        assert_eq!(worker.join().unwrap().is_ok(), signed_in, "{action}");
        assert!(fx.wait_for(&format!("elicit-url:{action}"), 1));
        assert_eq!(fx.count("new"), 1 + usize::from(signed_in), "{action}");
        session.shutdown();
    }
}

/// An MCP server's link after `session/new` is not one Fidget asked for,
/// so it waits in Chat. It lands between turns or in the first one, and
/// either way outlives that turn, so the next Chat to open can answer it.
#[test]
fn a_link_nobody_asked_for_waits_past_the_turn_and_can_still_be_answered() {
    for script in ["mcp-link", "mcp-link-turn"] {
        let (fx, session) = Fixture::new(script);
        assert_eq!(
            session.complete(&asking("hi"), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
        let mut form = None;
        while let Ok(forwarded) = fx.forwarded.recv_timeout(Duration::from_millis(500)) {
            match forwarded {
                Forwarded::Form { form: link, .. } => form = Some(link),
                Forwarded::Settled { request, .. } => panic!("{script}: {request} was retired"),
                _ => {}
            }
        }
        let form = form.expect("the link was never forwarded");
        assert_eq!(form.url.as_deref(), Some("https://example.test/oauth"));
        assert!(form.waits, "{script}");
        session.answer_elicitation(&form.request, ElicitationAnswer::Decline);
        assert!(fx.wait_for("elicit-mcp:decline", 1), "{script}");
        assert_eq!(fx.settled(), (form.request, Some("decline".to_string())));
        session.shutdown();
    }
}

/// A link from a tool call blocks its turn, so it does not wait: Chat opens
/// for it as for a permission ask, and the answer finishes the turn.
#[test]
fn a_tool_call_link_does_not_wait_and_its_answer_finishes_the_turn() {
    let (fx, session) = Fixture::new("mcp-link-tool");
    let session = Arc::new(session);
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.complete(&asking("hi"), &|_| {}))
    };
    let form = fx.form();
    assert_eq!(form.url.as_deref(), Some("https://example.test/oauth"));
    assert!(!form.waits);
    session.answer_elicitation(&form.request, ElicitationAnswer::Decline);
    assert_eq!(worker.join().unwrap(), Ok(Reply::whole("Hello")));
    assert!(fx.wait_for("elicit-mcp:decline", 1));
    assert_eq!(fx.settled(), (form.request, Some("decline".to_string())));
    session.shutdown();
}

/// `elicitation/complete` for a held link retires its row as an answer
/// would, with no option, and answers the request with `cancel`. One for
/// an id no form holds is ignored.
#[test]
fn a_completed_link_retires_its_row_and_answers_cancel() {
    let (fx, session) = Fixture::new("mcp-link-complete");
    let key = SessionKey {
        instance: "buddy-1".to_string(),
        character: "bmo".to_string(),
        blank: false,
    };
    assert!(session.attach(Some(&key)).is_ok());
    let form = fx.form();
    assert_eq!(form.url.as_deref(), Some("https://example.test/oauth"));
    assert_eq!(fx.settled(), (form.request, None));
    let stray = std::iter::from_fn(|| fx.forwarded.recv_timeout(Duration::from_millis(300)).ok())
        .find(|forwarded| !matches!(forwarded, Forwarded::AttachSettled));
    assert!(
        stray.is_none(),
        "the unknown id retired something: {stray:?}"
    );
    assert!(fx.wait_for("elicit-mcp:cancel", 1));
    assert_eq!(fx.count("elicit-mcp:cancel"), 1);
    for action in ["accept", "decline"] {
        assert_eq!(fx.count(&format!("elicit-mcp:{action}")), 0, "{action}");
    }
    session.shutdown();
}

/// A link held between turns, completed while a turn runs, is retired by
/// that turn and answered with `cancel`. An unknown id mid-turn is ignored.
#[test]
fn a_link_completed_mid_turn_retires_the_row_held_between_turns() {
    let (fx, session) = Fixture::new("mcp-link-complete-turn");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    let mut form = None;
    let mut settled = None;
    while let Ok(forwarded) = fx.forwarded.recv_timeout(Duration::from_millis(500)) {
        match forwarded {
            Forwarded::Form { form: link, .. } => form = Some(link),
            Forwarded::Settled { request, option } => settled = Some((request, option)),
            _ => {}
        }
    }
    let form = form.expect("the link was never forwarded");
    assert_eq!(settled, Some((form.request, None)));
    assert!(fx.wait_for("elicit-mcp:cancel", 1));
    assert_eq!(fx.count("elicit-mcp:cancel"), 1);
    for action in ["accept", "decline"] {
        assert_eq!(fx.count(&format!("elicit-mcp:{action}")), 0, "{action}");
    }
    session.shutdown();
}

/// A sign-in that finishes retires only the rows it asked for. A plain
/// form the Harness sent between turns stays answerable after it.
#[test]
fn a_plain_form_held_between_turns_survives_a_finished_sign_in() {
    let (fx, session) = Fixture::new("form-held");
    let key = SessionKey {
        instance: "buddy-1".to_string(),
        character: "bmo".to_string(),
        blank: false,
    };
    assert!(session.attach(Some(&key)).is_ok());
    let form = fx.form();
    assert!(form.url.is_none(), "a plain form, not a link");
    let wire = session.current_wire().expect("attached");
    assert_eq!(wire.authenticate("fake"), Ok(()));
    session.answer_elicitation(&form.request, ElicitationAnswer::Accept("balanced".into()));
    assert!(
        fx.wait_for("elicit:accept", 1),
        "the held form did not take its answer, cancels sent: {}",
        fx.count("elicit:cancel")
    );
    assert_eq!(
        fx.count("elicit:cancel"),
        0,
        "the sign-in cancelled the form"
    );
    session.shutdown();
}

#[test]
fn signing_in_leaves_chat_and_the_character_responsive() {
    let (fx, session) = Fixture::new("stall-sign-in");
    let session = Arc::new(session);
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Err(not_authenticated("fake --login"))
    );
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.sign_in("fake", "buddy-1", "bmo", false))
    };
    assert!(
        fx.wait_for("open-stall", 1),
        "sign-in never reached session/new"
    );
    let (elapsed, actions) = surface_tick(&session);
    assert!(
        elapsed < Duration::from_millis(500),
        "chat and the character waited {elapsed:?} on sign-in"
    );
    assert!(
        !actions.is_empty(),
        "chat lost the sign-in button while login was in flight"
    );
    assert_eq!(worker.join().unwrap(), Ok(()));
    assert_eq!(session.inspect().login, None);
    session.shutdown();
}

#[test]
fn authenticate_leaves_chat_and_the_character_responsive() {
    let (fx, session) = Fixture::new("stall-authenticate");
    let session = Arc::new(session);
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Err(not_authenticated("fake --login"))
    );
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.sign_in("fake", "buddy-1", "bmo", false))
    };
    assert!(
        fx.wait_for("auth-stall", 1),
        "sign-in never reached authenticate"
    );
    let (elapsed, actions) = surface_tick(&session);
    assert!(
        elapsed < Duration::from_millis(500),
        "chat and the character waited {elapsed:?} on authenticate"
    );
    assert!(
        !actions.is_empty(),
        "chat lost the sign-in button while authenticate was in flight"
    );
    assert_eq!(worker.join().unwrap(), Ok(()));
    assert_eq!(session.inspect().login, None);
    session.shutdown();
}

#[test]
fn a_sign_in_does_not_block_another_instances_attach() {
    let (fx, session) = Fixture::new("stall-authenticate");
    let session = Arc::new(session.with_auth_retry(Duration::ZERO));
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Err(not_authenticated("fake --login"))
    );
    let worker = {
        let session = Arc::clone(&session);
        thread::spawn(move || session.sign_in("fake", "buddy-1", "bmo", false))
    };
    assert!(
        fx.wait_for("auth-stall", 1),
        "sign-in never reached authenticate"
    );
    let started = Instant::now();
    let peer = session.complete(&asking_as("buddy-2", "bmo", "hi"), &|_| {});
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(500),
        "another instance waited {elapsed:?} on sign-in"
    );
    assert_eq!(peer, Ok(Reply::whole("Hello")));
    assert_eq!(worker.join().unwrap(), Ok(()));
    session.shutdown();
}

/// A sign-in link that lands in a turn is the sign-in's, so the turn's
/// end leaves it and its answer finishes `authenticate`.
#[test]
fn a_sign_in_link_in_a_turn_outlives_the_turn() {
    let (fx, _session) = Fixture::new("sign-in-link-turn");
    let (on_event, forms, _settled) = form_events();
    let wire = fake_wire(&fx, "sign-in-link-turn", on_event);
    let opened = open_fake(&wire, &fx.cwd).expect("the open");
    let signer = {
        let wire = Arc::clone(&wire);
        thread::spawn(move || wire.authenticate("fake"))
    };
    assert!(fx.wait_for("authenticate", 1), "sign-in never started");
    assert!(wire
        .prompt(&opened.id, "hi", Duration::from_secs(10), &|_| {})
        .is_ok());
    let form = forms
        .recv_timeout(Duration::from_secs(5))
        .expect("the sign-in link");
    wire.answer_elicitation(&form.request, ElicitationAnswer::Accept("open".into()));
    assert_eq!(signer.join().unwrap(), Ok(()));
    assert_eq!(
        fx.count("elicit-url:cancel"),
        0,
        "the turn's end took the link"
    );
    wire.shutdown();
}

/// An Authenticate behind an open is not yet a sign-in, so a link the
/// open's drain holds is the session's and outlives the sign-in.
#[test]
fn a_link_held_before_a_queued_sign_in_starts_outlives_it() {
    let (mut fx, _session) = Fixture::new("ask-then-link-open");
    let (asked_tx, asked) = mpsc::channel();
    let (forms_tx, forms) = mpsc::channel();
    let (settled_tx, settled) = mpsc::channel();
    let senders = Mutex::new((asked_tx, forms_tx, settled_tx));
    let on_event: crate::acp_wire::OnEvent = Box::new(move |event| {
        let senders = senders.lock().unwrap();
        match event {
            Event::Permission { ask, .. } => drop(senders.0.send(ask.request)),
            Event::Elicitation { form, .. } => drop(senders.1.send(form)),
            Event::PermissionSettled { request, .. } => drop(senders.2.send(request)),
            _ => {}
        }
    });
    let wire = fake_wire(&fx, "ask-then-link-open", on_event);
    assert!(open_fake(&wire, &fx.cwd).is_ok(), "the first open");
    let ask = asked
        .recv_timeout(Duration::from_secs(5))
        .expect("the first open's ask");
    let opener = {
        let (wire, cwd) = (Arc::clone(&wire), fx.cwd.clone());
        thread::spawn(move || open_fake(&wire, &cwd).map(|opened| opened.id))
    };
    assert!(
        fx.wait_for("open-stall", 1),
        "the second open never stalled"
    );
    let signed = wire.start_authenticate("fake").expect("sent");
    // One sender, so the wire has taken the Authenticate once this settles.
    wire.answer(&ask, "allow");
    assert_eq!(settled.recv_timeout(Duration::from_secs(5)), Ok(ask));
    fx.release_open_stall();
    assert_eq!(opener.join().unwrap(), Ok("fresh-id-2".to_string()));
    assert_eq!(signed.recv_timeout(Duration::from_secs(5)), Ok(Ok(())));
    let form = forms
        .recv_timeout(Duration::from_secs(5))
        .expect("the open's link");
    assert!(form.waits, "the open's link went to the sign-in");
    wire.answer_elicitation(&form.request, ElicitationAnswer::Accept("open".into()));
    assert!(
        fx.wait_for("elicit-url:accept", 1),
        "the link did not take its answer, cancels sent: {}",
        fx.count("elicit-url:cancel")
    );
    wire.shutdown();
}

/// A session's form during a sign-in is the session's, so the sign-in's
/// finish leaves it.
#[test]
fn a_session_form_during_a_sign_in_outlives_it() {
    let (fx, _session) = Fixture::new("sign-in-session-form");
    let (on_event, forms, _settled) = form_events();
    let wire = fake_wire(&fx, "sign-in-session-form", on_event);
    assert!(open_fake(&wire, &fx.cwd).is_ok(), "the open");
    assert_eq!(wire.authenticate("fake"), Ok(()));
    let form = forms
        .recv_timeout(Duration::from_secs(5))
        .expect("the session's form");
    wire.answer_elicitation(&form.request, ElicitationAnswer::Accept("balanced".into()));
    assert!(
        fx.wait_for("elicit:accept", 1),
        "the form did not take its answer, cancels sent: {}",
        fx.count("elicit:cancel")
    );
    wire.shutdown();
}

/// A sign-in that ends during an open retires its link, even one still
/// queued behind the open.
#[test]
fn a_sign_in_that_ends_during_an_open_retires_its_link() {
    let (mut fx, _session) = Fixture::new("sign-in-link-open");
    let (on_event, forms, settled) = form_events();
    let wire = fake_wire(&fx, "sign-in-link-open", on_event);
    let signer = {
        let wire = Arc::clone(&wire);
        thread::spawn(move || wire.authenticate("fake"))
    };
    assert!(fx.wait_for("authenticate", 1), "sign-in never started");
    let opener = {
        let (wire, cwd) = (Arc::clone(&wire), fx.cwd.clone());
        thread::spawn(move || open_fake(&wire, &cwd).map(|opened| opened.id))
    };
    assert!(fx.wait_for("open-stall", 1), "the open never stalled");
    fx.release_open_stall();
    assert_eq!(opener.join().unwrap(), Ok("fresh-id".to_string()));
    assert_eq!(signer.join().unwrap(), Ok(()));
    let form = forms
        .recv_timeout(Duration::from_secs(5))
        .expect("the sign-in link");
    assert!(
        fx.wait_for("elicit-url:cancel", 1),
        "the link outlived its sign-in"
    );
    assert_eq!(
        settled.recv_timeout(Duration::from_secs(5)),
        Ok(form.request)
    );
    wire.shutdown();
}

/// Forms and settles from a fake Wire, each on its own channel.
#[allow(clippy::type_complexity)]
fn form_events() -> (
    crate::acp_wire::OnEvent,
    mpsc::Receiver<ElicitationForm>,
    mpsc::Receiver<String>,
) {
    let (forms_tx, forms) = mpsc::channel();
    let (settled_tx, settled) = mpsc::channel();
    let forms_tx = Mutex::new(forms_tx);
    let settled_tx = Mutex::new(settled_tx);
    let on_event: crate::acp_wire::OnEvent = Box::new(move |event| match event {
        Event::Elicitation { form, .. } => {
            let _ = forms_tx.lock().unwrap().send(form);
        }
        Event::PermissionSettled { request, .. } => {
            let _ = settled_tx.lock().unwrap().send(request);
        }
        _ => {}
    });
    (on_event, forms, settled)
}
