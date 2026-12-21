//! `--probe-harness`: attach once, run one turn, and report what the Harness
//! did.

use super::launch::{attach_cwd_display, mcp_server, SessionDataDir, Target};
use super::process::own_interrupt;
use super::session::{Forward, Forwarded, Session, SessionKey};
use super::VAR;
use fidget_core::director::WakeRequest;
use std::path::Path;
use std::sync::Arc;
use std::thread;

/// Set to `0` to turn harness memory off for a `--probe-harness` run. The
/// probe starts from default settings, so this stands in for "Use harness
/// memory".
const PROBE_MEMORY: &str = "FIDGET_PROBE_MEMORY";

/// The one prompt the probe sends. Shaped like the last line of a Character
/// Prompt so a reply that does not parse is the Harness's doing, not the
/// prompt's. Asked for explicitly rather than left to the Harness.
const PROBE_PROMPT: &str =
    "Reply with exactly this one line and nothing else: Wave | Hello from the probe.";

/// Attach the configured Harness and run one turn, with no overlay.
/// Exit 2 means never asked, 1 means asked and unanswered, 0 is `end_turn`.
/// A Harness that is not signed in names the command for the user's terminal.
pub fn run_probe() -> i32 {
    // The probe reads no settings file, so exported variables pick the
    // Harness and the timeout.
    crate::dev_flags::seed(&crate::settings::Settings::default());
    let Some(target) = Target::from_settings(None, "") else {
        eprintln!("probe-harness: {VAR} is unset, so there is no Harness to attach");
        return 2;
    };
    let session = Arc::new(Session::new(
        target.launch,
        target.cwd,
        // The probe's own folder keeps the session file and Action Log out of a
        // real install.
        SessionDataDir::probe(),
        // Named, never answered. Only a click on the Chat surface may answer a
        // permission request, and the probe has no surface. The ask
        // times out with the turn, which is itself the report.
        Arc::new(Box::new(|forwarded| match forwarded {
            Forwarded::Ask { ask, .. } => println!(
                "  permission   {} [{}]",
                ask.title.as_deref().unwrap_or("—"),
                ask.request
            ),
            Forwarded::Form { form, .. } => {
                println!("  elicitation  {} [{}]", form.message, form.request)
            }
            _ => {}
        }) as Forward),
    ));
    // Ctrl+C is ours before spawn so the child leaves this process group and
    // `kill_harness_tree` can reap `npx` grandchildren. The handler shuts the
    // session down. 130 is the shell's SIGINT code, not a probe verdict.
    let interrupted = session.clone();
    own_interrupt(move || {
        interrupted.shutdown();
        std::process::exit(130);
    });
    for warning in crate::model::env_switch_warnings(&[PROBE_MEMORY]) {
        println!("{warning}");
    }
    reset_probe_settings(
        session.data.as_path(),
        crate::model::env_switch(PROBE_MEMORY).unwrap_or(true),
    );
    let code = match ProbeThen::from_env() {
        Ok(then) => probe(&session, then.as_ref()),
        Err(why) => {
            // Nothing was asked, so exit 2 like any other configuration fault.
            println!("FIDGET_PROBE_THEN_CONFIGURE: {why}");
            2
        }
    };
    session.shutdown();
    code
}

/// Deletes the settings an Apply step left here, so the probe starts from the
/// shipped defaults. Then writes one back if `memory` is off, because with no
/// file at all "Use harness memory" reads as on.
fn reset_probe_settings(data: &Path, memory: bool) {
    let path = crate::settings::settings_path(data);
    let _ = std::fs::remove_file(&path);
    if !memory {
        let off = crate::settings::Settings {
            harness_memory: false,
            ..Default::default()
        };
        if let Err(error) = off.save(&path) {
            println!("{PROBE_MEMORY}: {error}, so memory stays on");
        }
    }
}

/// A second turn after an Apply, to prove a live set on a real Harness.
#[derive(Debug, PartialEq)]
pub(super) struct ProbeThen {
    pub(super) model: String,
    pub(super) effort: String,
}

impl ProbeThen {
    /// `FIDGET_PROBE_THEN_CONFIGURE`. Unset or blank is no second turn.
    fn from_env() -> Result<Option<Self>, String> {
        match std::env::var("FIDGET_PROBE_THEN_CONFIGURE") {
            Ok(value) if !value.trim().is_empty() => Self::parse(&value).map(Some),
            _ => Ok(None),
        }
    }

    /// Space-separated `model=<id>` and `effort=<level>`, either or both, in any
    /// order. Anything else is an error, because an ignored typo would run a probe that
    /// proves nothing.
    pub(super) fn parse(value: &str) -> Result<Self, String> {
        let (mut model, mut effort) = (None, None);
        for word in value.split_whitespace() {
            let (key, given) = word.split_once('=').ok_or_else(|| {
                format!("`{word}` has no `=`, expected model=<id> or effort=<level>")
            })?;
            let slot = match key {
                "model" => &mut model,
                "effort" => &mut effort,
                _ => return Err(format!("unknown key `{key}`, expected model or effort")),
            };
            if given.is_empty() {
                return Err(format!("`{key}=` has no value"));
            }
            if slot.replace(given.to_string()).is_some() {
                return Err(format!("`{key}` is given twice"));
            }
        }
        if model.is_none() && effort.is_none() {
            return Err("expected model=<id> and/or effort=<level>".to_string());
        }
        Ok(Self {
            model: model.unwrap_or_default(),
            effort: effort.unwrap_or_default(),
        })
    }
}

pub(super) fn probe_key() -> SessionKey {
    SessionKey {
        instance: "probe".to_string(),
        character: "probe".to_string(),
        blank: false,
    }
}

/// `run_probe` minus the environment, so the fake agent can run the whole of
/// it in a test.
fn probe(session: &Session, then: Option<&ProbeThen>) -> i32 {
    // Served before attach, so `choose_mcp` takes the branch the app takes.
    // Without it a Harness got the stdio shim with nothing to dial.
    let (calls, answers) = std::sync::mpsc::channel();
    let served = crate::mcp_http::serve(calls).is_some();
    thread::spawn(move || answer_probe_calls(answers));
    println!("probe-harness");
    println!("  harness      {}", session.launch.name);
    println!("  command      {}", session.launch.line());
    println!("  cwd          {}", attach_cwd_display(&session.cwd));
    println!("  data         {}", session.data.as_path().display());
    println!("  memory       {}", session.memory_line());
    println!(
        "  timeout      turn {}s, attach {}s",
        session.timeout.as_secs(),
        session.attach_timeout().as_secs()
    );
    println!();

    println!("attach");
    let session_id = match session.attach(Some(&probe_key())) {
        Ok((_, id)) => id,
        // Nothing was asked, so this is configuration and not a turn. The
        // message names a missing binary, a login, or a refused `session/new`.
        // The code says only that the prompt never went out.
        Err(why) => {
            println!("  {why}");
            return 2;
        }
    };
    let handshake = session
        .state
        .lock()
        .map(|state| state.handshake.clone())
        .unwrap_or_default();
    let methods: Vec<&str> = handshake
        .auth_methods
        .iter()
        .map(|method| method.name())
        .collect();
    println!(
        "  agent        {}",
        handshake.agent.as_deref().unwrap_or("unnamed")
    );
    println!("  loadSession  {}", handshake.load_session);
    println!("  mcp http     {}", handshake.mcp_http);
    // What the session was actually handed, not what was on offer. The label
    // never carries the loopback token.
    println!(
        "  mcp          {}",
        mcp_server(&handshake).map_or_else(|| "none".to_string(), |choice| choice.label())
    );
    if !served {
        println!("  mcp          NO LOOPBACK LISTENER: the server above has nothing to dial, so no tool claim from this run holds");
    }
    println!(
        "  authMethods  {}",
        if methods.is_empty() {
            "none".to_string()
        } else {
            methods.join(", ")
        }
    );
    println!("  session      {session_id}");
    println!();

    let mut code = probe_turn(session);
    if let (0, Some(then)) = (code, then) {
        code = probe_live_set(session, &session_id, then);
    }
    // Reported after the turn: a Harness may fetch the list lazily. Zero
    // means the Harness never asked, whatever `initialize` advertised.
    match crate::mcp_http::tools_listed() {
        0 => println!("  mcp listed   no, the Harness never asked for the tool list"),
        n => println!("  mcp listed   yes, {n} tools/list request(s)"),
    }
    code
}

/// One fixed prompt on the probe's conversation. 0 is `end_turn`, 1 is not.
fn probe_turn(session: &Session) -> i32 {
    println!("turn");
    println!("  prompt       {PROBE_PROMPT}");
    match session.turn(
        &WakeRequest {
            prompt: PROBE_PROMPT.to_string(),
            layers: String::new(),
            opening: false,
            // Reactive, because a probe is someone asking on purpose. Named for
            // the probe so the Action Log line cannot be read as a character's own wake.
            instance: "probe".to_string(),
            character: "probe".to_string(),
            reactive: true,
            // The probe sends its own fixed prompt, not a Character's, so the mode
            // it would have been assembled under decides nothing here.
            blank: false,
        },
        &|_| {},
    ) {
        Ok(reply) => {
            let text = reply.text;
            println!(
                "  stop         {}",
                if reply.truncated {
                    "max_tokens"
                } else {
                    "end_turn"
                }
            );
            println!("  reply        {text}");
            // Reported, not part of the verdict. Whether a model obeys a
            // one-line format is the Director's problem. `end_turn` proved
            // the wire either way.
            match fidget_core::director::parse_proposal(&text) {
                Ok(proposal) => println!(
                    "  proposal     {} | {}",
                    proposal.behavior,
                    proposal.dialogue.as_deref().unwrap_or("(no dialogue)")
                ),
                Err(_) => println!("  proposal     no, the first line is not a Behavior name"),
            }
            0
        }
        Err(why) => {
            println!("  {why}");
            1
        }
    }
}

/// Apply `then` as Settings would, then run a second turn. The `session` line says
/// whether the conversation kept its id.
fn probe_live_set(session: &Session, first: &str, then: &ProbeThen) -> i32 {
    let path = crate::settings::settings_path(session.data.as_path());
    // From disk, not from defaults: on defaults this save would put "Use
    // harness memory" back to on, so a respawn would run with memory on while
    // the header says off.
    let settings = crate::settings::Settings {
        director_model: then.model.clone(),
        director_reasoning_effort: then.effort.clone(),
        ..crate::settings::Settings::load(&path)
    };
    if let Err(why) = settings.save(&path) {
        println!("  apply        {why}");
        return 1;
    }
    session.inputs_applied();
    println!();
    println!("apply");
    // What is in force, so an exported variable that wins over the file shows.
    let now = session.open_inputs();
    println!("  model        {}", or_unset(&now.model));
    println!(
        "  effort       {}",
        or_unset(now.effort.as_deref().unwrap_or(""))
    );
    let unproved = match session.attach(Some(&probe_key())) {
        Ok((_, id)) => {
            let applied = session.take_applied();
            println!("  session      {}", session_verdict(first, &id, &applied));
            !applied.proved()
        }
        Err(why) => {
            println!("  {why}");
            return 1;
        }
    };
    println!();
    let code = probe_turn(session);
    // A run with no confirmed set proved nothing, so it does not pass.
    if unproved {
        1
    } else {
        code
    }
}

/// The `session` value of the apply block: whether the conversation kept its id
/// and what reached the wire. "Set" means a successful `session/set_config_option`
/// response, never the Apply request.
fn session_verdict(first: &str, now: &str, applied: &crate::acp_wire::Applied) -> String {
    use crate::acp_wire::Outcome;
    if now != first {
        return format!("{now} (NEW, the conversation was not kept)");
    }
    if applied.outcomes.is_empty() {
        return format!("{now} (kept, NO SET SENT: nothing changed on this conversation)");
    }
    if applied.proved() {
        return format!("{now} (kept, values set on it)");
    }
    let names = |outcome| {
        applied
            .fields(outcome)
            .iter()
            .map(|field| field.name())
            .collect::<Vec<_>>()
            .join(" or ")
    };
    let mut parts = Vec::new();
    if !applied.fields(Outcome::Confirmed).is_empty() {
        parts.push(format!("{} set", names(Outcome::Confirmed)));
    }
    if !applied.fields(Outcome::Unconfirmed).is_empty() {
        parts.push(format!(
            "NOT CONFIRMED: {} was answered without the new value",
            names(Outcome::Unconfirmed)
        ));
    }
    if !applied.fields(Outcome::Unadvertised).is_empty() {
        parts.push(format!(
            "NOT SET: the Harness advertises no {} option",
            names(Outcome::Unadvertised)
        ));
    }
    format!("{now} (kept, {})", parts.join("; "))
}

fn or_unset(value: &str) -> &str {
    if value.is_empty() {
        "unset"
    } else {
        value
    }
}

/// Answer the Harness's tool calls through the frame loop's `dispatch`,
/// against an empty desktop and no Instances. `play_behavior` reports that it
/// reached nobody rather than a success nothing shows.
fn answer_probe_calls(calls: std::sync::mpsc::Receiver<crate::mcp_http::Call>) {
    use fidget_core::dispatch::{dispatch, DenyList, DispatchContext, PlacementQuery};
    while let Ok(call) = calls.recv() {
        println!("  mcp call     {}", call.tool);
        let mut context = DispatchContext {
            window_source: &fidget_core::window_source::StubWindowSource,
            denylist: DenyList {
                excluded_applications: Vec::new(),
            },
            roster: &[],
            expression: None,
            placement: PlacementQuery::empty(),
            caffeinate: None,
            availability: None,
            animation_source: fidget_core::engine::AnimationSource::AiMcp,
        };
        let _ = call
            .reply
            .send(dispatch(&call.tool, call.arguments, &mut context));
    }
}

#[cfg(test)]
mod tests;
