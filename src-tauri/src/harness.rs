//! The attached Harness as the Completer.
//! Spawns the Harness in ACP mode; every wake is one `session/prompt`
//! (ADR-0008, ADR-0018). Auth is the Harness's own. Protocol in `acp_wire.rs`.

#[cfg(test)]
use std::path::PathBuf;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use serde::Serialize;

pub use crate::acp_wire::{
    ElicitationAnswer, ElicitationForm, PermissionAsk, PlanStep, Replayed, SignIn,
};

mod launch;
mod probe;
mod process;
mod session;
mod stream;

pub(crate) use launch::{
    attach_cwd_placeholder, install_page, login_hint, project_dir_label, sync_pi_project_mcp,
    LaunchFailure, Target,
};
#[cfg(test)]
pub(crate) use launch::{from_settings, launch};
use launch::{mcp_stdio, SessionDataDir};
#[cfg(test)]
use launch::{AttachCwd, Launch};
pub use probe::run_probe;
pub(crate) use process::{interrupt_already_quitting, own_interrupt, without_console_window};
use session::Forward;
#[cfg(test)]
pub(crate) use session::NotApplied;
pub(crate) use session::{
    ConfigFailure, Forwarded, InboundWake, LiveCall, NotAppliedNotice, Owner, Restored, Session,
    SessionKey,
};
pub use stream::note_parsed;

/// `pub(crate)` so the settings window can name the variable that owns a row.
pub(crate) const VAR: &str = "FIDGET_HARNESS";
/// Where the stdio MCP server binary is, when it is not beside the app.
pub(crate) const MCP_BIN: &str = "FIDGET_MCP_BIN";
/// Spawn `current_dir` and ACP session cwd. Empty is the data folder, not
/// `$HOME`: bare home mixes app files with harness project configs.
pub(crate) const CWD: &str = "FIDGET_HARNESS_CWD";
/// How long an unauthenticated Harness is left alone, in seconds. Named here
/// so the Development row it owns can print it.
pub(crate) const AUTH_RETRY_SECS: &str = "FIDGET_HARNESS_AUTH_RETRY_SECS";
/// How long a Harness `session/prompt` may run, in seconds. Named here so
/// the Development row it owns can print it.
pub(crate) const TURN_TIMEOUT_SECS: &str = "FIDGET_HARNESS_TURN_TIMEOUT";

/// How long a not-yet-authenticated Harness is left alone before `session/new`
/// is tried again. Long enough not to hammer it, short enough that a user who
/// runs the login command sees the character pick it up without a restart.
const AUTH_RETRY: Duration = Duration::from_secs(60);

/// What an empty auth-retry field means, in seconds.
pub(crate) fn auth_retry_placeholder() -> String {
    AUTH_RETRY.as_secs().to_string()
}

/// How long a Harness `session/prompt` may run before `session/cancel`.
/// Twenty seconds cancelled a web lookup. Forever leaves a hung child.
/// Two minutes covers a lookup and still maps expiry to cancel.
pub(crate) const TURN_TIMEOUT: Duration = Duration::from_secs(120);

/// Settings / `FIDGET_HARNESS_TURN_TIMEOUT` still wins when set.
pub(crate) fn turn_timeout() -> Duration {
    crate::dev_flags::harness_turn_timeout_secs().map_or(TURN_TIMEOUT, Duration::from_secs)
}

pub(crate) fn turn_timeout_placeholder() -> String {
    TURN_TIMEOUT.as_secs().to_string()
}

/// What every caller is told when the child is gone.
pub(crate) const LOST: &str = "Harness 已退出";

/// What Settings and the Chat surface can say about the attachment.
#[derive(Clone, Debug, Default, Serialize)]
pub struct HarnessInspect {
    pub name: String,
    pub command: String,
    pub agent: Option<String>,
    pub session_id: Option<String>,
    /// Attached but not authenticated. The one command that fixes it.
    pub login: Option<String>,
    /// Whether `initialize` offered HTTP MCP.
    pub mcp_http: bool,
    pub alive: bool,
    /// The binary `PATH` has not got, when that is why nothing is running.
    /// Told apart from a child that died because no respawn mends it and the
    /// sentence a user needs is a different one.
    pub missing: Option<String>,
    /// Whether ACP handshake/spawn is in progress. Gates chat until ready or failed.
    pub initializing: bool,
    /// Why the last spawn gave no wire, when the launcher was there to run.
    pub failed: Option<LaunchFailure>,
    /// What the last turn came back with, when it came back with an error, and
    /// `None` once a turn answers. A Harness that refuses every prompt is
    /// attached, alive, and authenticated, so nothing else here tells it apart.
    pub last_error: Option<String>,
    /// The Harness's own words when it failed the last turn, as against an
    /// error the Shell names. Chat boxes them under the Harness's name.
    pub turn_failure: Option<String>,
    /// Why preflight refused a launcher that is there: its version check
    /// exited nonzero, timed out, or printed nothing. Chat boxes it as `failed`.
    pub unhealthy: Option<LaunchFailure>,
    /// A model or effort the Harness did not take, for the field's row in Settings.
    /// Cleared when the field changes again or a set confirms.
    pub not_applied: Vec<NotAppliedNotice>,
}

#[cfg(test)]
static FAIL_SWITCH_SPAWN: AtomicBool = AtomicBool::new(false);

/// The one attachment, and what it needs to be opened again.
/// `forward` belongs to the Shell's window handle, not to any one child, and
/// `retarget` has no other way to get one.
struct Attachment {
    session: Option<Arc<Session>>,
    forward: Option<Arc<Forward>>,
    /// Bumped on every swap. A switch still reaping the previous child checks
    /// this before it spawns, so a newer pick is the one that starts.
    switch_gen: u64,
}

/// Witness that `attach` was called.
/// A Harness launch must not read a key it never sends.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Attached(());

static ATTACHED: Mutex<Attachment> = Mutex::new(Attachment {
    session: None,
    forward: None,
    switch_gen: 0,
});

fn attachment() -> MutexGuard<'static, Attachment> {
    ATTACHED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// One permit for every test that installs or retargets the process slot.
/// Installing tests take it before a timed worker. The bad-order case
/// starts its budget while another holder still has the slot.
#[cfg(test)]
struct AttachmentTestHold {
    _guard: MutexGuard<'static, ()>,
}

#[cfg(test)]
static ATTACHMENT_TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
thread_local! {
    static ATTACHMENT_TEST_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn attachment_test_hold() -> AttachmentTestHold {
    let guard = ATTACHMENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    ATTACHMENT_TEST_HELD.with(|held| held.set(true));
    AttachmentTestHold { _guard: guard }
}

#[cfg(test)]
impl Drop for AttachmentTestHold {
    fn drop(&mut self) {
        ATTACHMENT_TEST_HELD.with(|held| held.set(false));
        let mut slot = attachment();
        slot.session = None;
        slot.forward = None;
    }
}

/// Read the source, the variable, else `saved` from Settings, and hold the
/// Session until the row moves it or the process exits. Process-global because
/// the session is one per app and a Retarget rebuilds `DirectorSettings`.
pub(crate) fn attach(target: Option<Target>, forward: Forward) -> Attached {
    let mut slot = attachment();
    if slot.forward.is_some() {
        return Attached(());
    }
    let forward = Arc::new(forward);
    slot.forward = Some(Arc::clone(&forward));
    slot.session = open(target, forward);
    Attached(())
}

fn open(target: Option<Target>, forward: Arc<Forward>) -> Option<Arc<Session>> {
    target.map(|target| {
        Arc::new(Session::new(
            target.launch,
            target.cwd,
            SessionDataDir::app(),
            forward,
        ))
    })
}

/// What a Completer source row now in force asks of the attachment.
/// Alive is not an input. A set Harness is still the Completer.
/// `Drop` is only a row that names no Harness, never a session failing.
#[derive(Debug, PartialEq, Eq)]
enum Reattach {
    /// The row still names what is attached, a dead one included. A fresh
    /// Session for the same command line would throw away the backoff the old
    /// one earned and respawn on every Apply.
    Stand,
    Drop,
    Open(Target),
}

fn reattach(attached: Option<&Target>, wanted: Option<Target>) -> Reattach {
    match wanted {
        None if attached.is_none() => Reattach::Stand,
        None => Reattach::Drop,
        Some(target) if attached == Some(&target) => Reattach::Stand,
        Some(target) => Reattach::Open(target),
    }
}

/// Re-open the attachment for the Completer source now in force.
/// A wire that dies is the Session's own business. `spawning` is the
/// Director's switch, so a session no wake will reach is not opened.
pub(crate) fn retarget(wanted: Option<Target>, spawning: bool) {
    #[cfg(test)]
    ATTACHMENT_TEST_HELD.with(|held| {
        assert!(
            held.get(),
            "a test must hold the attachment slot for the whole install and restore"
        );
    });
    let mut slot = attachment();
    // The probe and the tests never call `attach`, so there is no forward to
    // rebuild a Session with and nothing of theirs to move.
    let Some(forward) = slot.forward.clone() else {
        return;
    };
    let attached = slot.session.as_ref().map(|session| session.target());
    let opened = match reattach(attached.as_ref(), wanted) {
        Reattach::Stand => return,
        Reattach::Drop => None,
        Reattach::Open(target) => open(Some(target), forward),
    };
    // Swapped under the one lock `attached` reads. A gap here is a wake landing
    // on the HTTP Completer that nobody chose.
    slot.switch_gen = slot.switch_gen.wrapping_add(1);
    let switch_gen = slot.switch_gen;
    let old = std::mem::replace(&mut slot.session, opened.clone());
    drop(slot);
    match &opened {
        None => eprintln!("harness: detached; HTTP Completer is the Director's \"AI brain\""),
        Some(session) => {
            eprintln!("harness: {} is the Completer now", session.launch.line());
            if spawning {
                // Visible before this returns. Chat shows the wait, and a
                // same-pick repick does not start a second child.
                session.update_inspect(|inspect| {
                    inspect.initializing = true;
                    inspect.failed = None;
                });
            }
        }
    }
    let spawn_after = opened.filter(|_| spawning);
    // The caller is the UI thread. Reaping waits up to `REAP`, so it does
    // not happen here. The new child starts after that reap, off this thread.
    let Some(old) = old else {
        if let Some(session) = spawn_after {
            session.spawn_preflight();
        }
        return;
    };
    // A thread that does not start still has to reap. `Wire`'s drop only posts
    // shutdown, and the child would outlive the switch.
    #[cfg(test)]
    let refuse_thread = FAIL_SWITCH_SPAWN.swap(false, Ordering::SeqCst);
    #[cfg(not(test))]
    let refuse_thread = false;
    if refuse_thread {
        finish_switch(old, spawn_after, switch_gen);
        return;
    }
    let old_bg = Arc::clone(&old);
    let spawn_bg = spawn_after.clone();
    let switched = thread::Builder::new()
        .name("harness-switch".into())
        .spawn(move || finish_switch(old_bg, spawn_bg, switch_gen));
    if let Err(why) = switched {
        eprintln!("harness: could not switch off the caller: {why}");
        finish_switch(old, spawn_after, switch_gen);
    }
}

/// Reap the child being replaced, then start the new one if this switch is
/// still the latest. A newer pick bumps `switch_gen` and starts itself.
fn finish_switch(old: Arc<Session>, spawn_after: Option<Arc<Session>>, switch_gen: u64) {
    {
        // Hold the new session's gate across the reap, when there is one. A
        // wake blocks there instead of spawning beside the child being reaped.
        let _hold = spawn_after.as_ref().map(|session| {
            session
                .attach_gate
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        });
        old.shutdown();
    }
    let slot = attachment();
    if slot.switch_gen != switch_gen {
        return;
    }
    if let Some(session) = spawn_after {
        session.spawn_preflight();
    }
}

pub fn attached() -> Option<Arc<Session>> {
    attachment().session.clone()
}

#[cfg(test)]
pub(crate) fn test_attached() -> Attached {
    Attached(())
}

/// Agent sign-in buttons for the attached session, or nothing when login is
/// not still required. Callers do not re-check the method kind.
pub(crate) fn sign_in_actions() -> Vec<SignIn> {
    #[cfg(test)]
    if let Some(actions) = SIGN_IN_SESSION.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|session| session.offered_sign_in())
    }) {
        return actions;
    }
    attached()
        .map(|session| session.offered_sign_in())
        .unwrap_or_default()
}

#[cfg(test)]
thread_local! {
    static SIGN_IN_SESSION: std::cell::RefCell<Option<Arc<Session>>> =
        const { std::cell::RefCell::new(None) };
}

/// A session `sign_in_actions` can see without publishing it into the process
/// attachment. Other tests read that slot, and a session left there would
/// make them think a Harness is attached.
#[cfg(test)]
pub(crate) fn with_sign_in_gate(
    login: Option<&str>,
    methods: Vec<agent_client_protocol::v1::schema::AuthMethod>,
    body: impl FnOnce(),
) {
    let dir = std::env::temp_dir().join(format!("fidget-sign-in-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let session = Arc::new(Session::new(
        Launch {
            name: "codex".to_string(),
            argv: vec!["codex".to_string()],
        },
        Ok(AttachCwd(dir.clone())),
        SessionDataDir::at(dir.clone()),
        Arc::new(Box::new(|_| {}) as Forward),
    ));
    {
        let mut state = session.state.lock().unwrap();
        state.login = login.map(str::to_string);
        state.handshake.auth_methods = methods.iter().map(crate::acp_wire::auth_offer).collect();
    }
    SIGN_IN_SESSION.with(|slot| *slot.borrow_mut() = Some(session));
    struct Clear(PathBuf);
    impl Drop for Clear {
        fn drop(&mut self) {
            SIGN_IN_SESSION.with(|slot| *slot.borrow_mut() = None);
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _clear = Clear(dir);
    body();
}

/// The error the attached Harness answered the last turn with, if it did.
/// The Completer seam hands core a bare `Err`, so a version refusal and an
/// unparsable reply both reach the Shell as `Wake::Failed`. Read only on failure.
pub fn last_error() -> Option<String> {
    attached().and_then(|session| session.inspect().last_error)
}

/// `HarnessInspect::turn_failure` of the attached Harness. Read only on failure.
pub fn turn_failure() -> Option<String> {
    attached().and_then(|session| session.inspect().turn_failure)
}

/// What `startup_lines` says about the attachment, if there is one.
/// `spawning` is whether one is actually coming. A line promising a spawn
/// the Director's switch has already refused is worse than no line.
pub fn startup_lines(spawning: bool) -> Vec<String> {
    let Some(session) = attached() else {
        return Vec::new();
    };
    let mut lines = vec![
        format!(
            "harness: {} via `{}`",
            session.launch.name,
            session.launch.line()
        ),
        // Before the handshake, so this says what is on offer rather than
        // which one the session got. The probe's `mcp` line says the latter.
        match (crate::mcp_http::endpoint(), mcp_stdio()) {
            (Some(endpoint), Some(launch)) => format!(
                "harness: MCP server {}, or `{}` (relays here) for a Harness that advertises no mcpCapabilities.http",
                endpoint.url,
                launch.line()
            ),
            (Some(endpoint), None) => format!("harness: MCP server {}", endpoint.url),
            (None, Some(launch)) => {
                format!(
                    "harness: MCP server {} (no app endpoint to relay to)",
                    launch.line()
                )
            }
            (None, None) => "harness: no MCP server; the session gets no tools".to_string(),
        },
    ];
    // Startup cannot report a spawn that has not happened. `attach` runs on
    // the preflight thread and lands after these lines. Said here so the next
    // `harness:` line reads as this attachment's outcome.
    if spawning {
        lines.push(
            "harness: attaching now; the next `harness:` line on this stream is how it went"
                .to_string(),
        );
    }
    lines
}

pub fn shutdown() {
    if let Some(session) = attached() {
        session.shutdown();
    }
}

#[cfg(test)]
mod tests;
