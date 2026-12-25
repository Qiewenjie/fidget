//! One Harness session: opening, loading and saving it, its turns, and the
//! Completer it serves.

use super::launch::{
    apply_codex_launch_trust, apply_codex_project_config, exited, login_command, mcp_server,
    mcp_stdio, not_authenticated, not_installed, takes_cursor_config, AttachCwd, CwdError, Launch,
    LaunchFailure, SessionDataDir, Target,
};
use super::process::{owned_interrupt, probe_launcher, ProbeOutcome};
use super::stream::{note_event, wake_kind};
use super::{turn_timeout, HarnessInspect, AUTH_RETRY, LOST};
use crate::acp_wire::{
    ElicitationAnswer, ElicitationForm, Handshake, McpChoice, OpenError, PermissionAsk, PlanStep,
    Replayed, SignIn, SpawnError, TurnError, Wire,
};
use crate::action_log;
use crate::tool_content::{Place, ToolPiece};
use fidget_core::director::{Completer, Reply, WakeRequest};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

/// The one file the session survives a restart in.
pub(super) const SESSION_FILE: &str = "harness-session.json";

/// Respawn backoff after a wake the child could not serve. Doubles from the
/// first up to the cap, so a missing binary costs one attempt every five
/// minutes, not a loop.
const BACKOFF_FIRST: Duration = Duration::from_secs(5);

const BACKOFF_CAP: Duration = Duration::from_secs(5 * 60);

/// How long a superseding wake waits for the cancelled turn to hand the lock
/// back, and how often it looks. Generous for a Harness that answers
/// `session/cancel` at all, since the loser only has a log line left to write.
#[cfg(not(test))]
const HANDOVER: Duration = Duration::from_secs(3);

#[cfg(test)]
const HANDOVER: Duration = Duration::from_millis(300);

const HANDOVER_POLL: Duration = Duration::from_millis(20);

/// Prefix on an attach error that is a rejected reasoning effort. The agent's
/// own words follow it, and Chat shows the whole line.
const EFFORT_REJECTED: &str = "reasoning effort: ";

/// How long a withdrawal waits for the `parsed` line that belongs to it. The
/// Shell writes that line frames after the turn ended, so this only has to
/// outlast one frame. Being wrong mislabels one wake and does not leak.
const WITHDRAWAL_GRACE: Duration = Duration::from_secs(30);

/// How long shutdown waits for the child to be reaped before saying so.
const REAP: Duration = Duration::from_secs(2);

/// The stop reason a cancelled turn comes back with. A turn the Completer gave
/// up waiting on is `TurnError::Timeout` instead, so this reason on a turn is
/// always a cancel someone else asked for.
pub(super) const CANCELLED: &str = "cancelled";

/// One remembered ACP session, keyed so a restart can load it for that
/// identity and no other.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct SavedSlot {
    instance: String,
    character: String,
    /// Blank-AI mode's slot, kept apart from the shaped one. Defaulted so a
    /// file written before the mode existed loads as a session opened with a
    /// Character Prompt in it.
    #[serde(default)]
    blank: bool,
    pub(super) session_id: String,
}

/// What `harness-session.json` holds. `session_id` is the older single
/// pointer, kept so an existing file still parses. That leftover is not
/// applied to any Character Instance.
#[derive(Deserialize, Serialize)]
pub(super) struct SavedSession {
    harness: String,
    agent: Option<String>,
    #[serde(default)]
    pub(super) sessions: Vec<SavedSlot>,
    #[serde(default, skip_serializing)]
    pub(super) session_id: Option<String>,
}

impl SavedSlot {
    /// The identity half of a remembered slot. One place, so the three sites
    /// that match a slot against a key cannot drift when the key gains a field.
    fn key(&self) -> SessionKey {
        SessionKey {
            instance: self.instance.clone(),
            character: self.character.clone(),
            blank: self.blank,
        }
    }
}

/// Instance plus Character. Two Instances of one Character do not share, and
/// a retarget is a different Character Prompt. Blank-AI mode joins
/// them so a shaped session cannot keep answering after the mode switches on.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct SessionKey {
    pub(crate) instance: String,
    pub(crate) character: String,
    pub(crate) blank: bool,
}

impl SessionKey {
    fn from_request(request: &WakeRequest) -> Self {
        Self {
            instance: request.instance.clone(),
            character: request.character.clone(),
            blank: request.blank,
        }
    }
}

/// Between-turn agent text from a Harness-initiated turn.
#[derive(Clone, Debug)]
pub struct InboundWake {
    pub instance: String,
    pub dialogue: String,
}

/// A loaded session's replay, for its Instance's Chat. Not a wake: nothing
/// here addresses the Instance or touches Pace.
#[derive(Clone, Debug)]
pub struct Restored {
    pub instance: String,
    pub history: Vec<Replayed>,
}

/// Whose Chat draws a forwarded ask or form.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Owner {
    /// The Instance that owes the answer. Only its Chat draws the row.
    Instance(String),
    /// Nobody can be named, so every Chat draws the row and any can answer.
    EveryChat,
}

/// What the session on the wire tells the Chat surface, live or on replay.
/// `Settled` exists because an ask can be drawn on more than one surface and
/// only one takes the click. Without it the others keep offering live buttons.
#[derive(Debug)]
pub enum Forwarded {
    /// `owner` is the asking session's Instance, or the turn holder for a
    /// form no session scopes. `EveryChat` when neither is known.
    Ask {
        owner: Owner,
        ask: PermissionAsk,
    },
    /// Addressed as `Ask` is.
    Form {
        owner: Owner,
        form: ElicitationForm,
    },
    /// A request that is no longer answerable, and the option that won it.
    /// `None` when nothing was picked and the turn simply ended.
    Settled {
        request: String,
        option: Option<String>,
    },
    /// The Harness's thinking so far, blank lines included: the whole
    /// thought, which the Chat surface's Thinking row redraws. `instance` is
    /// whose session thought it.
    Thought {
        instance: String,
        line: String,
    },
    /// The agent's plan, replacing whatever the surface holds. Empty ends it.
    /// `instance` is whose session planned.
    Plan {
        instance: String,
        steps: Vec<PlanStep>,
    },
    InboundWake(InboundWake),
    Restored(Restored),
    /// The attachment moved: preflight finished, a session opened, or a login
    /// went missing or came back. Chat's first ReloadChat races preflight and
    /// `session/new`, so a missing launcher needs this to reach the landing.
    AttachSettled,
    /// A model or effort did not take. Settings restores `restored` before the wake
    /// that found the failure returns.
    NotApplied(Vec<ConfigFailure>),
    /// A sticky Chat note for that Instance. Drawn once; turns do not clear it.
    Notice {
        instance: String,
        text: String,
    },
    /// A live tool call for that Instance's Chat. The phase line reads the
    /// title and status. The row also draws content, locations, and raw fields.
    Tool {
        instance: String,
        call: LiveCall,
    },
    /// A harness update with nothing to draw. It only resets the phase stall.
    Heard {
        instance: String,
    },
}

/// One tool-call update for Chat. Absent content or locations were not in it.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveCall {
    pub id: String,
    pub title: Option<String>,
    pub name: Option<String>,
    pub kind: Option<String>,
    pub status: Option<String>,
    pub raw_input: Option<serde_json::Value>,
    pub raw_output: Option<serde_json::Value>,
    pub locations: Option<Vec<Place>>,
    pub content: Option<Vec<ToolPiece>>,
}

pub(super) type Forward = Box<dyn Fn(Forwarded) + Send + Sync>;

/// The attached Harness. One child, one ACP connection, and one conversation
/// per Character Instance identity.
pub struct Session {
    pub(super) launch: Launch,
    pub(super) cwd: Result<AttachCwd, CwdError>,
    pub(super) data: SessionDataDir,
    forward: Arc<Forward>,
    pub(super) timeout: Duration,
    auth_retry: Duration,
    backoff_first: Duration,
    /// One prompt in flight. A newer wake cancels the turn holding this and
    /// takes it; only the wake that may not do that is told "Harness 正忙",
    /// and nothing is ever queued.
    turn: Mutex<()>,
    /// Whether the turn holding `turn` answers something the user did. Beside
    /// the lock rather than inside it because it is read exactly when the lock
    /// cannot be taken, which is the moment the ordering rule is decided.
    serving_reactive: AtomicBool,
    /// Instance whose wake holds `turn`. `wire.cancel` names no session, so a
    /// cancel without this lands on whichever character is mid-reply. The
    /// wire's reader also names it as owner of a form no session scopes.
    serving_instance: Arc<Mutex<Option<String>>>,
    /// Open questions by request id to the asking session (or `Turn`). Owners
    /// resolve through `owners` when `awaiting_user` reads, so an ask that
    /// arrives before open resolves. The wire raises, `end_turn` clears.
    asked: Arc<Mutex<HashMap<String, Asker>>>,
    /// Instance behind each session id this child opened, so the wire's
    /// reader thread can name whose a thought or an ask is without taking
    /// `state`. Filled at open, so work between turns has an owner too.
    owners: Arc<Mutex<HashMap<String, String>>>,
    /// The Instance a cancel has just gone out for, until the turn it cancels
    /// names itself. One slot, because one prompt is in flight at a time.
    withdrawing: Mutex<Option<String>>,
    /// Withdrawn turn to the Instance whose wake took the session, until the
    /// `parsed` line for that wake. Keyed by loser so a later cancel cannot
    /// pair a withdrawn `turn` line with a `parsed` line that says failed.
    withdrawn: Mutex<HashMap<String, (String, Instant)>>,
    /// Bookkeeping only. Chat and the frame loop take this while a handshake
    /// is in flight, so the blocking hop lives on `attach_gate` instead.
    pub(super) state: Mutex<State>,
    /// The session file. Not `state`: a save must not stall Chat or the frame
    /// loop, and those two locks are never held together.
    session_file: Mutex<()>,
    /// One spawn or session open at a time. Not taken by Chat or the frame
    /// loop: those wait on `state`, and this one is held across the wire.
    pub(super) attach_gate: Mutex<()>,
    /// Separate from `state` so `shutdown` never waits on an attach in flight.
    wire: Mutex<Option<Arc<Wire>>>,
    inspect: Mutex<HarnessInspect>,
    /// Off drops the handle while `spawn_preflight` may still be opening a
    /// wire. `shutdown` clears this first so a spawn that lands afterwards
    /// kills the child instead of storing it.
    wanted: AtomicBool,
    /// `authenticate` is in flight. A second click is refused, and the flag
    /// clears on the way out so a panic cannot leave the landing stuck.
    signing_in: AtomicBool,
    /// Turn beats the frame loop has not played yet. The wire thread pushes,
    /// the frame loop drains, so the two never share the roster.
    plays: Arc<Mutex<VecDeque<(String, fidget_core::turn_motion::Moment)>>>,
    /// What the first attach wrote into `cursor-agent`'s config, for
    /// `shutdown` to take back. The first record is kept across respawns:
    /// it is the one that knows what did not exist before us.
    cursor: Mutex<Option<crate::cursor_mcp::Installed>>,
}

/// The model and effort set on a conversation through `session/set_config_option`,
/// at open and whenever Apply changes them.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct OpenInputs {
    /// The AI-tab model, with `FIDGET_DIRECTOR_MODEL` winning. Blank stays
    /// blank. `apply_completer` omits it, the same way HTTP omits `model`.
    pub(super) model: String,
    pub(super) effort: Option<String>,
}

impl OpenInputs {
    /// This field's value as Settings holds it: blank is the Harness default.
    fn value(&self, field: crate::acp_wire::Field) -> String {
        match field {
            crate::acp_wire::Field::Model => self.model.clone(),
            crate::acp_wire::Field::Effort => self.effort.clone().unwrap_or_default(),
        }
    }

    /// Take `field` from `other`, and nothing else.
    fn take(&mut self, field: crate::acp_wire::Field, other: &OpenInputs) {
        match field {
            crate::acp_wire::Field::Model => self.model = other.model.clone(),
            crate::acp_wire::Field::Effort => self.effort = other.effort.clone(),
        }
    }

    /// A set cannot take a value back to the Harness default, so a value
    /// blanked since `before` is not reachable on the open conversation.
    fn settable_from(&self, before: &OpenInputs) -> bool {
        (self.model == before.model || !self.model.trim().is_empty())
            && (self.effort == before.effort || self.effort.is_some())
    }
}

/// Why the Harness does not run on the value Settings asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotApplied {
    /// `session/set_config_option` failed, in the Harness's words.
    Refused(String),
    /// It answered success, and its options still list the old value.
    Unconfirmed,
    /// The session lists no option for it, so nothing was sent.
    Unadvertised,
}

/// A model or effort the Harness did not take, and the value Settings restores.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigFailure {
    pub field: crate::acp_wire::Field,
    pub why: NotApplied,
    /// The value Apply asked for, blank for the Harness default.
    pub tried: String,
    /// The value in force before the change, blank for the Harness default.
    pub restored: String,
}

impl ConfigFailure {
    /// The sentence Settings shows under the field.
    pub fn notice(&self) -> String {
        use crate::acp_wire::Field;
        let (label, noun) = match self.field {
            Field::Model => ("模型", "模型"),
            Field::Effort => ("推理强度", "推理强度"),
        };
        let reason = match &self.why {
            NotApplied::Refused(text) => {
                format!("Harness 拒绝了它：{}。", text.trim().trim_end_matches('.'))
            }
            NotApplied::Unconfirmed => {
                format!("Harness 已应答，但其{noun}仍是旧值。")
            }
            NotApplied::Unadvertised => {
                format!("此 Harness 不提供{noun}设置，所以 Fidget 无法更改它。")
            }
        };
        let back = if self.restored.is_empty() {
            "Harness 默认值".to_string()
        } else {
            format!("\"{}\"", self.restored)
        };
        let asked = if self.tried.is_empty() {
            "Harness 默认值".to_string()
        } else {
            format!("\"{}\"", self.tried)
        };
        format!("{label}未生效。你要求的是 {asked}。{reason} Fidget 已恢复为 {back}。")
    }
}

/// One line for a field's row in Settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NotAppliedNotice {
    pub field: &'static str,
    pub text: String,
}

/// Whether a failed first turn on a loaded session says the session is gone.
/// `hermes` answers a dead id with `refusal`. Others name the session in the
/// error. ponytail: a text match, so a Harness with other wording keeps its id.
fn session_gone(error: &TurnError) -> bool {
    match error {
        TurnError::Stopped(reason) => reason == "refusal",
        TurnError::Failed(why) => {
            let why = why.to_lowercase();
            why.contains("session")
                && ["not found", "no such", "unknown session", "does not exist"]
                    .iter()
                    .any(|gone| why.contains(gone))
        }
        _ => false,
    }
}

/// What an open records: the inputs it runs on, the last values that worked,
/// and the failures. Unconfirmed falls back to the last good; unadvertised is
/// only logged, since one setting serves every Harness.
fn after_open(
    last_good: &OpenInputs,
    inputs: &OpenInputs,
    applied: &crate::acp_wire::Applied,
) -> (OpenInputs, OpenInputs, Vec<ConfigFailure>) {
    use crate::acp_wire::{Field, Outcome};
    let mut opened_on = inputs.clone();
    let mut good = inputs.clone();
    let mut failed = Vec::new();
    for field in [Field::Model, Field::Effort] {
        let outcome = applied
            .outcomes
            .iter()
            .find_map(|(asked, outcome)| (*asked == field).then_some(*outcome));
        match outcome {
            Some(Outcome::Unconfirmed) => {
                opened_on.take(field, last_good);
                good.take(field, last_good);
                failed.push(ConfigFailure {
                    field,
                    why: NotApplied::Unconfirmed,
                    tried: inputs.value(field),
                    restored: last_good.value(field),
                });
            }
            Some(Outcome::Unadvertised) => good.take(field, last_good),
            Some(Outcome::Confirmed) | None => {}
        }
    }
    (opened_on, good, failed)
}

/// How `attach` reaches a conversation whose inputs are `now`.
enum Reach {
    /// The open one, after setting `now` on it.
    Set(String),
    /// `open_session`, skipping `session/load` when `fresh`.
    Open { fresh: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionHistory {
    Fresh,
    Loaded,
    Prompted,
}

pub(super) struct OpenedSession {
    pub(super) id: String,
    pub(super) opened_on: OpenInputs,
    history: SessionHistory,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) sessions: HashMap<SessionKey, OpenedSession>,
    pub(super) handshake: Handshake,
    pub(super) login: Option<String>,
    auth_tried: Option<Instant>,
    spawn_failures: u32,
    spawn_wait_until: Option<Instant>,
    /// Per Instance, bumped when its conversation is dropped. An open that
    /// started earlier must not store its id afterwards.
    conversation_gen: HashMap<String, u64>,
    /// Every session id opened in this run. Kept across respawns: a respawn
    /// loads the same id, and its replay is what Chat already holds.
    opened_ids: HashSet<String>,
    /// What the last live set did on the wire, until the probe reads it.
    last_applied: Option<crate::acp_wire::Applied>,
    /// The model and effort that last worked on this Harness, blank until one did. A
    /// refused value is restored to this.
    last_good: OpenInputs,
    /// The failures Settings still shows, one per field.
    failures: Vec<ConfigFailure>,
}

impl State {
    fn conversation_generation(&self, instance: &str) -> u64 {
        self.conversation_gen.get(instance).copied().unwrap_or(0)
    }

    /// The child answered, so no earlier death is a death in a row any more.
    /// Every outcome but a loss proves it. A stop reason, and even a turn we
    /// gave up waiting on, came back from a process that is still there.
    fn answered(&mut self) {
        self.spawn_failures = 0;
        self.spawn_wait_until = None;
    }
}

/// Names the Instance whose wake holds the turn lock, for exactly as long as
/// it holds it. A save reads that name before cancelling. A leftover slot
/// would aim the cancel at the turn that replaced it.
struct Serving<'a>(&'a Session);

impl<'a> Serving<'a> {
    fn new(session: &'a Session, instance: &str) -> Self {
        if let Ok(mut slot) = session.serving_instance.lock() {
            *slot = Some(instance.to_string());
        }
        Self(session)
    }
}

impl Drop for Serving<'_> {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.0.serving_instance.lock() {
            *slot = None;
        }
    }
}

/// Clears `signing_in` however `sign_in` leaves, panic included.
struct SignInFlight<'a>(&'a AtomicBool);

impl Drop for SignInFlight<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Session {
    pub(super) fn new(
        launch: Launch,
        cwd: Result<AttachCwd, CwdError>,
        data: SessionDataDir,
        forward: Arc<Forward>,
    ) -> Self {
        let inspect = HarnessInspect {
            name: launch.name.clone(),
            command: launch.line(),
            ..Default::default()
        };
        Self {
            launch,
            cwd,
            data,
            forward,
            timeout: turn_timeout(),
            auth_retry: crate::dev_flags::harness_auth_retry_secs()
                .map_or(AUTH_RETRY, Duration::from_secs),
            backoff_first: BACKOFF_FIRST,
            turn: Mutex::new(()),
            serving_reactive: AtomicBool::new(false),
            serving_instance: Arc::default(),
            asked: Arc::default(),
            owners: Arc::default(),
            withdrawing: Mutex::new(None),
            withdrawn: Mutex::new(HashMap::new()),
            state: Mutex::new(State::default()),
            session_file: Mutex::new(()),
            attach_gate: Mutex::new(()),
            wire: Mutex::new(None),
            inspect: Mutex::new(inspect),
            wanted: AtomicBool::new(true),
            signing_in: AtomicBool::new(false),
            cursor: Mutex::new(None),
            plays: Arc::default(),
        }
    }

    /// Turn beats waiting for the frame loop, oldest first.
    pub fn take_plays(&self) -> Vec<(String, fidget_core::turn_motion::Moment)> {
        self.plays
            .lock()
            .map(|mut plays| plays.drain(..).collect())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[cfg(test)]
    pub fn with_auth_retry(mut self, retry: Duration) -> Self {
        self.auth_retry = retry;
        self
    }

    #[cfg(test)]
    pub fn with_backoff(mut self, first: Duration) -> Self {
        self.backoff_first = first;
        self
    }

    pub(super) fn target(&self) -> Target {
        Target {
            launch: self.launch.clone(),
            cwd: self.cwd.clone(),
        }
    }

    fn backoff(&self, failures: u32) -> Duration {
        self.backoff_first
            .saturating_mul(1u32 << failures.saturating_sub(1).min(16))
            .min(BACKOFF_CAP)
    }

    /// One counter and one offset for every way a wake goes unserved. A spawn
    /// that never started, an `initialize` that never came back, and a child
    /// that died under a turn must not price the same failure twice.
    fn charge_loss(&self, state: &mut State) {
        state.spawn_failures += 1;
        state.spawn_wait_until = Some(Instant::now() + self.backoff(state.spawn_failures));
    }

    pub fn inspect(&self) -> HarnessInspect {
        self.inspect
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub(super) fn update_inspect(&self, apply: impl FnOnce(&mut HarnessInspect)) {
        if let Ok(mut inspect) = self.inspect.lock() {
            apply(&mut inspect);
        }
    }

    /// `initialize` and `session` methods get at least a minute whatever the
    /// turn budget is. A cold `npx` first run downloads the adapter and CLI,
    /// 12.5 to 18 s on a fast Mac and link; a minute covers slower ones.
    pub(super) fn attach_timeout(&self) -> Duration {
        self.timeout.max(Duration::from_secs(60))
    }

    /// Where the Harness should be by the time the first wake arrives. Spawned
    /// so startup does not wait on `npx`; the outcome is one stderr line.
    pub fn spawn_preflight(self: &Arc<Self>) {
        self.update_inspect(|inspect| {
            inspect.initializing = true;
            inspect.failed = None;
            inspect.unhealthy = None;
        });
        let session = Arc::clone(self);
        thread::spawn(move || {
            // A preflight is someone asking now: startup, a new row, or a
            // re-pick. The backoff is for wakes, which nobody asked for.
            if let Ok(mut state) = session.state.lock() {
                state.spawn_wait_until = None;
            }

            match probe_launcher(&session.launch) {
                ProbeOutcome::NotFound => {
                    let why = session.note_missing();
                    eprintln!("harness: {why}; StaticDirector is in force until it is installed");
                    (session.forward)(Forwarded::AttachSettled);
                    return;
                }
                ProbeOutcome::Unhealthy(failure) => {
                    let sentence = failure.sentence();
                    session.update_inspect(|inspect| {
                        inspect.alive = false;
                        inspect.initializing = false;
                        inspect.unhealthy = Some(failure);
                    });
                    eprintln!("harness: {sentence} StaticDirector is in force until it is fixed");
                    (session.forward)(Forwarded::AttachSettled);
                    return;
                }
                ProbeOutcome::Healthy => {}
            }

            let attached = session.attach(None);
            match &attached {
                Ok(_) => eprintln!("harness: {} attached", session.launch.name),
                Err(why) => {
                    let why = why.trim_end_matches('.');
                    eprintln!("harness: {why}; StaticDirector is in force until it answers")
                }
            }
            if attached.is_err() {
                session.update_inspect(|inspect| inspect.initializing = false);
            }
            // Chat's ReloadChat after a pick races this thread. A second
            // opening is how `inspect.missing` reaches the landing.
            (session.forward)(Forwarded::AttachSettled);
        });
    }

    /// Connect on the Harness already attached. Down after a failed launch or
    /// a dead child is asked again. Up but not signed in opens `key` afresh, so
    /// a terminal login is proved now and not at the next wake. Answering stands.
    pub(crate) fn repick(self: &Arc<Self>, key: Option<SessionKey>) -> Result<(), String> {
        let inspect = self.inspect();
        if inspect.alive && inspect.login.is_some() {
            let key = key.ok_or_else(|| "未知实例".to_string())?;
            let wire = self.current_wire().ok_or_else(|| LOST.to_string())?;
            return self.open_after_login(&wire, &key);
        }
        if !inspect.alive && !inspect.initializing {
            self.spawn_preflight();
        }
        Ok(())
    }

    /// Take the turn lock from the wake in flight by cancelling it, or `None`
    /// for the one wake that may not. Newest-wins on one session: a reactive
    /// Poke must not give way to the next proactive wake.
    fn supersede(&self, request: &WakeRequest) -> Option<MutexGuard<'_, ()>> {
        if !request.reactive && self.serving_reactive.load(Ordering::SeqCst) {
            return None;
        }
        let wire = self.current_wire()?;
        self.note_withdrawal(Some(request.instance.clone()));
        wire.cancel();
        let until = Instant::now() + HANDOVER;
        loop {
            if let Ok(turn) = self.turn.try_lock() {
                return Some(turn);
            }
            if Instant::now() >= until {
                // A Harness that ignored the cancel keeps its turn, so no turn
                // was withdrawn for this wake and the next cancelled one must
                // not be read as though it were.
                self.note_withdrawal(None);
                return None;
            }
            thread::sleep(HANDOVER_POLL);
        }
    }

    /// Say that the turn in flight is being taken for `winner`'s wake, or that
    /// no turn was taken after all. Written before the cancel goes out. The
    /// loser holds the lock until it has written its log line.
    fn note_withdrawal(&self, winner: Option<String>) {
        if let Ok(mut slot) = self.withdrawing.lock() {
            *slot = winner;
        }
    }

    /// The Instance a turn of `loser`'s was withdrawn for, named by the turn
    /// itself and kept for the `parsed` line the Shell writes for that wake.
    fn claim_withdrawn_turn(&self, loser: &str, reason: &str) -> Option<String> {
        if reason != CANCELLED {
            return None;
        }
        let winner = self.withdrawing.lock().ok()?.take()?;
        if let Ok(mut withdrawn) = self.withdrawn.lock() {
            withdrawn.insert(loser.to_string(), (winner.clone(), Instant::now()));
        }
        Some(winner)
    }

    /// The same withdrawal, taken by the wake that lost the session. Taken
    /// rather than read so it cannot colour this Instance's next wake. The
    /// grace bounds the entry no `parsed` line comes for.
    pub(super) fn claim_withdrawn_wake(&self, instance: &str) -> Option<String> {
        let (winner, at) = self.withdrawn.lock().ok()?.remove(instance)?;
        (at.elapsed() < WITHDRAWAL_GRACE).then_some(winner)
    }

    pub(super) fn turn(&self, request: &WakeRequest, said: &dyn Fn(&str)) -> Result<Reply, String> {
        let _turn = match self.turn.try_lock() {
            Ok(turn) => turn,
            Err(_) => match self.supersede(request) {
                Some(turn) => turn,
                None => return Err(self.refused(request, "Harness 正忙")),
            },
        };
        self.serving_reactive
            .store(request.reactive, Ordering::SeqCst);
        // Declared after the turn lock, so it is cleared before the lock is
        // released. No window has the lock free and this slot still naming a
        // turn that has ended.
        let _serving = Serving::new(self, &request.instance);
        let (session_id, outcome) = self.attempt(request, said)?;
        // `session/load` can succeed with a dead id (`hermes`). The first turn
        // is the evidence. Reopen once, and only when the failure says the
        // session is gone: a provider or network error leaves it worth keeping.
        let key = SessionKey::from_request(request);
        let (session_id, outcome) = match &outcome {
            Err(error) if session_gone(error) && self.reopen_loaded(&key) => {
                self.attempt(request, said)?
            }
            _ => (session_id, outcome),
        };
        let mut withdrawn = false;
        let failure = match &outcome {
            Err(TurnError::Failed(why)) => Some(why.clone()),
            _ => None,
        };
        let answer = match outcome {
            Ok(reply) => {
                // A cap-ended turn is logged as what was shown and why there
                // was no more of it, the same pair the HTTP lane writes.
                action_log::append(
                    self.data.as_path(),
                    "turn",
                    match reply.truncated {
                        true => json!({"text": reply.text, "stop": "max_tokens"}),
                        false => json!({"text": reply.text}),
                    },
                );
                Ok(reply)
            }
            Err(TurnError::Lost | TurnError::Silent) => Err(LOST.to_string()),
            Err(TurnError::Timeout) => {
                action_log::append(
                    self.data.as_path(),
                    "timeout",
                    json!({"session_id": session_id}),
                );
                Err(format!(
                    "Harness 回合超过 {} 秒；已取消",
                    self.timeout.as_secs()
                ))
            }
            Err(TurnError::Stopped(reason)) => {
                // One child serves every Instance, so a cancel for
                // another character's wake reaches this turn without superseding
                // this Instance's slot. The log line must say it was given up.
                let withdrawn_for = self.claim_withdrawn_turn(&request.instance, &reason);
                withdrawn = withdrawn_for.is_some();
                action_log::append(
                    self.data.as_path(),
                    "turn",
                    json!({"stop": reason, "withdrawn_for": withdrawn_for}),
                );
                Err(format!("Harness 已停止：{reason}"))
            }
            Err(TurnError::Busy) => Err("Harness 正忙".to_string()),
            Err(TurnError::AuthRequired) => {
                let refused = self
                    .state
                    .lock()
                    .map(|mut state| self.refuse_login(&mut state))
                    .unwrap_or_else(|_| LOST.to_string());
                action_log::append(self.data.as_path(), "turn", json!({"error": refused}));
                Err(refused)
            }
            Err(TurnError::Failed(why)) => {
                action_log::append(self.data.as_path(), "turn", json!({"error": why}));
                Err(why)
            }
        };
        // Kept for the readers on the other side of the Completer, where
        // `Result<String, String>` narrows to "no proposal". A withdrawal is
        // not among them. Naming our own cancel would report a Harness fault.
        self.update_inspect(|inspect| {
            inspect.last_error = (!withdrawn)
                .then(|| answer.as_ref().err().cloned())
                .flatten();
            inspect.turn_failure = failure;
        });
        answer
    }

    /// One `session/prompt` on the session `attach` hands over. Split out of
    /// `turn` so the load retry pays the same bookkeeping the first attempt
    /// did. `Err` is a wake that never reached the wire, already refused.
    fn attempt(
        &self,
        request: &WakeRequest,
        said: &dyn Fn(&str),
    ) -> Result<(String, Result<Reply, TurnError>), String> {
        let (wire, session_id) = match self.attach(Some(&SessionKey::from_request(request))) {
            Ok(pair) => pair,
            // A rejected effort is the harness answering, so Chat reads it on
            // the same path as a failed turn. Other attach refusals never
            // reached `session/prompt`.
            Err(why) if why.starts_with(EFFORT_REJECTED) => {
                return Ok((String::new(), Err(TurnError::Failed(why))));
            }
            Err(why) => return Err(self.refused(request, &why)),
        };
        let fresh = self
            .state
            .lock()
            .map_err(|_| LOST.to_string())?
            .sessions
            .get(&SessionKey::from_request(request))
            .is_some_and(|opened| {
                opened.id == session_id && opened.history == SessionHistory::Fresh
            });
        let prompt = request.text(fresh);
        // The Instance and the wake kind come through the seam rather than
        // from anything here. One child serves every character, so the process is
        // not whose wake this is.
        action_log::append(
            self.data.as_path(),
            "prompt",
            json!({
                "session_id": session_id,
                "instance": request.instance,
                "wake": wake_kind(request.reactive),
                "chars": prompt.len(),
            }),
        );
        let outcome = wire.prompt(&session_id, &prompt, self.timeout, said);
        // Charge the loss before the outcome is dressed for the caller. A
        // death under every turn must pay the same backoff a failed spawn
        // does. An answering child must not carry a death from hours ago.
        if let Ok(mut state) = self.state.lock() {
            match &outcome {
                Err(TurnError::Lost) => self.lost(&wire, &mut state),
                Err(TurnError::Silent) => self.retire(&wire),
                _ => state.answered(),
            }
            // A finished turn is the proof `session/load` was not, so any
            // later failure on this session is the Harness's own answer.
            if outcome.is_ok() {
                if let Some(opened) = state.sessions.get_mut(&SessionKey::from_request(request)) {
                    if opened.id == session_id {
                        opened.history = SessionHistory::Prompted;
                    }
                }
                self.signed_in(&mut state);
            }
        }
        Ok((session_id, outcome))
    }

    /// The Harness wants a login it does not have. Remembered so the Chat
    /// surface disables its composer and names the command, and forwarded so
    /// a window that is already open hears it now, not at its next opening.
    fn refuse_login(&self, state: &mut State) -> String {
        let command = login_command(&self.launch.name, &state.handshake);
        state.login = Some(command.clone());
        state.auth_tried = Some(Instant::now());
        self.update_inspect(|inspect| inspect.login = Some(command.clone()));
        (self.forward)(Forwarded::AttachSettled);
        not_authenticated(&command)
    }

    /// In-app sign-in for one advertised agent method. `Ok` from the agent is
    /// not signed-in: only a session that then opens clears the landing.
    pub fn sign_in(
        &self,
        method_id: &str,
        instance: &str,
        character: &str,
        blank: bool,
    ) -> Result<(), String> {
        let Some(wire) = self.current_wire() else {
            return Err(LOST.to_string());
        };
        {
            let state = self.state.lock().map_err(|_| LOST.to_string())?;
            if state.login.is_none() {
                return Ok(());
            }
            let known = state.handshake.auth_methods.iter().any(|offer| {
                matches!(
                    offer,
                    crate::acp_wire::AuthOffer::Agent { id, .. }
                        if id.as_str() == method_id && crate::acp_wire::sign_in_offered(method_id)
                )
            });
            if !known {
                return Err("该登录留在你的终端中进行".to_string());
            }
        }
        if self
            .signing_in
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err("登录已在进行中".to_string());
        }
        let _flight = SignInFlight(&self.signing_in);
        // The device flow can sit for minutes. The gate stays free so another
        // Instance can attach; it is taken again only for the open after.
        wire.authenticate(method_id)?;
        let key = SessionKey {
            instance: instance.to_string(),
            character: character.to_string(),
            blank,
        };
        self.open_after_login(&wire, &key)
    }

    /// The open that proves a sign-in, after `authenticate` or a terminal
    /// login. Fresh: a saved `session/load` that returns Ok would clear the
    /// landing even when nothing changed.
    fn open_after_login(&self, wire: &Arc<Wire>, key: &SessionKey) -> Result<(), String> {
        let _gate = self.attach_gate.lock().map_err(|_| LOST.to_string())?;
        {
            let mut state = self.state.lock().map_err(|_| LOST.to_string())?;
            if state.login.is_none() {
                return Ok(());
            }
            // The retry gate would swallow the session/new this click just earned.
            state.auth_tried = None;
        }
        self.open_session(wire, key, true).map(|_| ())
    }

    pub(super) fn offered_sign_in(&self) -> Vec<SignIn> {
        let Ok(state) = self.state.lock() else {
            return Vec::new();
        };
        crate::acp_wire::sign_in_button(state.login.is_some(), &state.handshake.auth_methods)
    }

    /// An answer is the proof the login happened, in a terminal fidget never
    /// sees. The composer it disabled comes back the same way it went.
    fn signed_in(&self, state: &mut State) {
        if self.clear_login(state) {
            (self.forward)(Forwarded::AttachSettled);
        }
    }

    fn clear_login(&self, state: &mut State) -> bool {
        if state.login.take().is_none() {
            return false;
        }
        self.update_inspect(|inspect| inspect.login = None);
        true
    }

    /// Drop a loaded session so the next `attach` opens a fresh one. A refused
    /// `session/new` is the Harness answering, and reopening it would loop.
    /// The file goes first so a restart cannot load the same id back.
    fn reopen_loaded(&self, key: &SessionKey) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        let Some(opened) = state.sessions.get(key) else {
            return false;
        };
        if opened.history != SessionHistory::Loaded {
            return false;
        }
        let dropped = opened.id.clone();
        state.sessions.remove(key);
        drop(state);
        self.drop_saved(key);
        self.update_inspect(|inspect| {
            if inspect.session_id.as_deref() == Some(dropped.as_str()) {
                inspect.session_id = None;
            }
        });
        true
    }

    /// A wake that never reached `session/prompt`. Logged because the Shell
    /// writes a `parsed` line for every reply it takes, this refusal included.
    /// A `parsed` with no line of its own would join the last logged wake.
    fn refused(&self, request: &WakeRequest, why: &str) -> String {
        action_log::append(
            self.data.as_path(),
            "refused",
            json!({
                "instance": request.instance,
                "wake": wake_kind(request.reactive),
                "why": why,
            }),
        );
        why.to_string()
    }

    /// The wire died. Drop it, charge the loss, and let a later wake respawn.
    /// Empty the slot here. `Wire::alive` stays true until the receiver drops.
    /// Shutdown may already have cleared `inspect.alive` when it took the wire.
    fn lost(&self, wire: &Wire, state: &mut State) {
        self.retire(wire);
        self.charge_loss(state);
    }

    /// Drop a wire that is gone or going, without charging for it.
    fn retire(&self, wire: &Wire) {
        wire.shutdown();
        if let Ok(mut slot) = self.wire.lock() {
            *slot = None;
        }
        self.update_inspect(|inspect| {
            inspect.alive = false;
            inspect.initializing = false;
        });
    }

    /// Record that the binary we spawn is not on `PATH`. The name is
    /// `argv[0]`, never the preset. `codex` attaches through `npx` and logs
    /// in through `codex`, so naming the preset would accuse the wrong binary.
    fn note_missing(&self) -> String {
        let command = self.launch.argv[0].clone();
        self.update_inspect(|inspect| {
            inspect.alive = false;
            inspect.missing = Some(command.clone());
            inspect.initializing = false;
            inspect.failed = None;
        });
        not_installed(&command)
    }

    /// Record why a launcher that was there gave no wire, and charge the loss.
    /// The wake gets the sentence; Chat and Settings read the parts.
    fn note_failed(&self, state: &mut State, failure: LaunchFailure) -> String {
        let why = failure.sentence();
        self.charge_loss(state);
        self.update_inspect(|inspect| inspect.failed = Some(failure));
        why
    }

    /// The user's answer to a forwarded permission request. Never chosen here.
    pub fn answer_permission(&self, request: &str, option: &str) {
        let Some(wire) = self.current_wire() else {
            return;
        };
        action_log::append(
            self.data.as_path(),
            "permission_answer",
            json!({"request": request, "option": option}),
        );
        wire.answer(request, option);
    }

    /// The user's answer to a forwarded elicitation form. Decline is valid.
    pub fn answer_elicitation(&self, request: &str, answer: ElicitationAnswer) {
        let Some(wire) = self.current_wire() else {
            return;
        };
        let logged = match &answer {
            ElicitationAnswer::Accept(value) => json!({"request": request, "value": value}),
            ElicitationAnswer::Decline => json!({"request": request, "action": "decline"}),
        };
        action_log::append(self.data.as_path(), "elicitation_answer", logged);
        wire.answer_elicitation(request, answer);
    }

    /// Cancel in-flight work, kill the child, and wait until it is reaped.
    /// The child is in its own process group, so ending this process does not
    /// take it with us. `npx` does not reliably die on stdin EOF.
    pub fn shutdown(&self) {
        // Ctrl+C and `RunEvent::Exit` both call this. The second returns
        // before the reap: waiting out `REAP` again would stall the exit.
        if !self.wanted.swap(false, Ordering::SeqCst) {
            return;
        }
        if let Some(installed) = self.cursor.lock().ok().and_then(|mut slot| slot.take()) {
            installed.remove();
        }
        let Some(wire) = self.wire.lock().ok().and_then(|mut slot| slot.take()) else {
            return;
        };
        self.update_inspect(|inspect| inspect.alive = false);
        wire.shutdown();
        if !wire.wait_for_exit(REAP) {
            eprintln!(
                "harness: `{}` was still running {}s after shutdown",
                self.launch.line(),
                REAP.as_secs()
            );
        }
    }

    /// Config and `enable` before the `acp` spawn. Cursor reads approvals once
    /// per process, so afterwards is too late. A failure is logged and the
    /// spawn goes ahead: a session without tools beats no session.
    fn install_cursor(&self, cwd: &Path) {
        let Some(endpoint) = crate::mcp_http::endpoint() else {
            return;
        };
        match crate::cursor_mcp::install(
            cwd,
            &endpoint.url,
            endpoint.authorization().expose_to_code(),
        ) {
            Ok(installed) => {
                if let Ok(mut slot) = self.cursor.lock() {
                    slot.get_or_insert(installed);
                }
            }
            Err(why) => {
                eprintln!("harness: cursor mcp: {why}");
                return;
            }
        }
        if let Err(why) = crate::cursor_mcp::allow_tools(cwd) {
            eprintln!("harness: cursor permissions: {why}");
        }
        if let Err(why) = crate::cursor_mcp::enable(Path::new(&self.launch.argv[0]), cwd) {
            eprintln!("harness: cursor mcp: {why}");
        }
    }

    /// What the last live set sent, once. Nothing sent is the default.
    pub(super) fn take_applied(&self) -> crate::acp_wire::Applied {
        self.state
            .lock()
            .ok()
            .and_then(|mut state| state.last_applied.take())
            .unwrap_or_default()
    }

    pub(super) fn current_wire(&self) -> Option<Arc<Wire>> {
        self.wire
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .filter(|wire| wire.alive())
    }

    pub(super) fn attach(&self, key: Option<&SessionKey>) -> Result<(Arc<Wire>, String), String> {
        if !self.wanted.load(Ordering::SeqCst) {
            return Err("Harness 已断开".to_string());
        }
        let _gate = self
            .attach_gate
            .lock()
            .map_err(|_| "harness state poisoned")?;
        if !self.wanted.load(Ordering::SeqCst) {
            return Err("Harness 已断开".to_string());
        }
        let wire = match self.current_wire() {
            Some(wire) => wire,
            None => {
                // The probe already refused this launcher. A wake that spawns
                // it anyway is the hang the probe is there to stop.
                if let Some(failure) = self.inspect().unhealthy {
                    return Err(failure.sentence());
                }
                {
                    let mut state = self.state.lock().map_err(|_| "harness state poisoned")?;
                    // A new child does not have the previous process's sessions.
                    state.sessions.clear();
                    // Request ids restart with the child, so leftover ask and
                    // owner entries must not match a new ask by coincidence.
                    if let Ok(mut asked) = self.asked.lock() {
                        asked.clear();
                    }
                    if let Ok(mut owners) = self.owners.lock() {
                        owners.clear();
                    }
                    if let Some(until) = state.spawn_wait_until {
                        if Instant::now() < until {
                            return Err(format!(
                                "harness {} not running; retrying in {}s",
                                self.launch.line(),
                                (until - Instant::now()).as_secs()
                            ));
                        }
                    }
                }
                match self.spawn_and_initialize() {
                    Ok(wire) => wire,
                    Err(why) => {
                        let failure = match why {
                            // A file `PATH` has not got is not a child that might
                            // come back. Backoff would only refuse the next wake
                            // for up to five minutes after the user installs the CLI.
                            SpawnError::Missing => return Err(self.note_missing()),
                            SpawnError::Exited { status, output } => {
                                exited(&self.launch, status, output)
                            }
                            SpawnError::Failed(message) => LaunchFailure::before_launch(message),
                        };
                        let mut state = self.state.lock().map_err(|_| "harness state poisoned")?;
                        return Err(self.note_failed(&mut state, failure));
                    }
                }
            }
        };
        let Some(key) = key else {
            return Ok((wire, String::new()));
        };
        let inputs = self.open_inputs();
        let reach = {
            let state = self.state.lock().map_err(|_| "harness state poisoned")?;
            let reach = match state.sessions.get(key) {
                Some(opened) if opened.opened_on == inputs => {
                    return Ok((wire, opened.id.clone()));
                }
                Some(opened) if inputs.settable_from(&opened.opened_on) => {
                    Reach::Set(opened.id.clone())
                }
                // A blanked value. The saved slot names this same outdated id,
                // so `fresh` skips loading it.
                Some(_) => Reach::Open { fresh: true },
                None => Reach::Open { fresh: false },
            };
            if let (Some(command), Some(tried)) = (&state.login, state.auth_tried) {
                if tried.elapsed() < self.auth_retry {
                    return Err(not_authenticated(command));
                }
            }
            reach
        };
        let id = match reach {
            Reach::Set(id) => self.set_inputs(&wire, key, id, inputs)?,
            Reach::Open { fresh } => self.open_session(&wire, key, fresh)?,
        };
        Ok((wire, id))
    }

    /// Set `inputs` on the open conversation for `key` and keep its id. `opened_on`
    /// takes a value only after the Harness confirms it, so a refusal or an unconfirmed
    /// answer leaves it unchanged.
    fn set_inputs(
        &self,
        wire: &Arc<Wire>,
        key: &SessionKey,
        id: String,
        inputs: OpenInputs,
    ) -> Result<String, String> {
        use crate::acp_wire::Outcome;
        let before = {
            let state = self.state.lock().map_err(|_| LOST.to_string())?;
            match state.sessions.get(key) {
                Some(opened) if opened.id == id => opened.opened_on.clone(),
                _ => return Err("会话已替换".to_string()),
            }
        };
        let effort = inputs.effort.as_deref();
        let applied = match wire.configure(&id, &inputs.model, effort, self.attach_timeout()) {
            Ok(applied) => applied,
            Err(error) => {
                if let OpenError::Refused(field, why) = &error {
                    self.note_not_applied(vec![ConfigFailure {
                        field: *field,
                        why: NotApplied::Refused(why.clone()),
                        tried: inputs.value(*field),
                        restored: before.value(*field),
                    }]);
                }
                return Err(self.open_failed(wire, error, "session/set_config_option"));
            }
        };
        let mut next = before.clone();
        let mut failed = Vec::new();
        for (field, outcome) in &applied.outcomes {
            match outcome {
                Outcome::Confirmed => next.take(*field, &inputs),
                Outcome::Unconfirmed | Outcome::Unadvertised => failed.push(ConfigFailure {
                    field: *field,
                    why: if *outcome == Outcome::Unconfirmed {
                        NotApplied::Unconfirmed
                    } else {
                        NotApplied::Unadvertised
                    },
                    tried: inputs.value(*field),
                    restored: before.value(*field),
                }),
            }
        }
        {
            let mut state = self.state.lock().map_err(|_| LOST.to_string())?;
            match state.sessions.get_mut(key) {
                Some(opened) if opened.id == id => opened.opened_on = next.clone(),
                _ => return Err("会话已替换".to_string()),
            }
            for (field, outcome) in &applied.outcomes {
                if *outcome == Outcome::Confirmed {
                    state.last_good.take(*field, &inputs);
                }
            }
            state.last_applied = Some(applied.clone());
        }
        self.settle_notices(&applied, failed);
        if self.launch.name == "codex" {
            apply_codex_project_config(
                self.data.as_path(),
                Some(inputs.model.as_str()).filter(|model| !model.trim().is_empty()),
                inputs.effort.as_deref(),
            );
        }
        Ok(id)
    }

    /// A confirmed value ends its field's notice. Each failure is recorded and
    /// forwarded, and Settings has restored the value before this returns.
    fn settle_notices(&self, applied: &crate::acp_wire::Applied, failed: Vec<ConfigFailure>) {
        let confirmed = applied.fields(crate::acp_wire::Outcome::Confirmed);
        if !confirmed.is_empty() {
            if let Ok(mut state) = self.state.lock() {
                state.failures.retain(|old| !confirmed.contains(&old.field));
            }
            self.publish_notices();
        }
        if !failed.is_empty() {
            self.note_not_applied(failed);
        }
    }

    /// Record `failed`, one per field, show it in the Harness inspect, and forward it.
    /// The app restores the saved value on this thread, before the wake returns.
    fn note_not_applied(&self, failed: Vec<ConfigFailure>) {
        if let Ok(mut state) = self.state.lock() {
            for new in &failed {
                state.failures.retain(|old| old.field != new.field);
                state.failures.push(new.clone());
            }
        }
        self.publish_notices();
        (self.forward)(Forwarded::NotApplied(failed));
    }

    fn publish_notices(&self) {
        let notices: Vec<NotAppliedNotice> = self
            .state
            .lock()
            .map(|state| {
                state
                    .failures
                    .iter()
                    .map(|failure| NotAppliedNotice {
                        field: failure.field.name(),
                        text: failure.notice(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.update_inspect(|inspect| inspect.not_applied = notices);
    }

    /// The error a wake reports for an open or a set the Harness refused.
    fn open_failed(&self, wire: &Arc<Wire>, error: OpenError, call: &str) -> String {
        match error {
            OpenError::Lost => {
                if let Ok(mut state) = self.state.lock() {
                    self.lost(wire, &mut state);
                }
                LOST.to_string()
            }
            OpenError::AuthRequired => match self.state.lock() {
                Ok(mut state) => self.refuse_login(&mut state),
                Err(_) => LOST.to_string(),
            },
            OpenError::Refused(crate::acp_wire::Field::Effort, why) => {
                format!("{EFFORT_REJECTED}{why}")
            }
            OpenError::Refused(crate::acp_wire::Field::Model, why) | OpenError::Failed(why) => {
                self.update_inspect(|inspect| {
                    inspect.last_error = Some(why.clone());
                    inspect.turn_failure = Some(why.clone());
                });
                format!("{call}: {why}")
            }
        }
    }

    fn spawn_and_initialize(&self) -> Result<Arc<Wire>, SpawnError> {
        // The store first. Empty cwd is `data_dir`, which we own; `checked`
        // would refuse a first-run folder that does not exist yet. A user
        // path still goes through `checked` with no `create_dir_all`.
        self.data.ensure()?;
        let cwd = match &self.cwd {
            Ok(cwd) => {
                cwd.checked()?;
                cwd
            }
            Err(error) => return Err(SpawnError::Failed(error.to_string())),
        };
        if takes_cursor_config(&self.launch) {
            self.install_cursor(cwd.as_path());
        }
        let data = self.data.as_path().to_path_buf();
        let forward = Arc::clone(&self.forward);
        let asked = Arc::clone(&self.asked);
        let owners = Arc::clone(&self.owners);
        let serving = Arc::clone(&self.serving_instance);
        let plays = Arc::clone(&self.plays);
        let mut command = self.launch.command(
            cwd,
            mcp_stdio().is_some(),
            owned_interrupt(),
            self.harness_memory(),
        );
        if self.launch.name == "codex" {
            let inputs = self.open_inputs();
            apply_codex_project_config(
                self.data.as_path(),
                Some(inputs.model.as_str()).filter(|model| !model.trim().is_empty()),
                inputs.effort.as_deref(),
            );
            apply_codex_launch_trust(&mut command, &self.launch.argv, self.data.as_path());
        }
        let spawned = Wire::spawn(
            command,
            self.attach_timeout(),
            Box::new(move |event| {
                note_event(&data, &forward, &asked, &owners, &serving, &plays, event)
            }),
        );
        // Anything but `Missing` means `PATH` had the file to run. Clear the
        // old `missing` on the failing edge too, or Settings keeps telling the
        // user to install a CLI that is already there.
        if !matches!(spawned, Err(SpawnError::Missing)) {
            self.update_inspect(|inspect| inspect.missing = None);
        }
        let wire = spawned.map_err(|why| match why {
            SpawnError::Failed(why) => {
                SpawnError::Failed(format!("`{}` {why}", self.launch.line()))
            }
            other => other,
        })?;
        let handshake = wire.handshake().clone();
        {
            let mut state = self
                .state
                .lock()
                .map_err(|_| SpawnError::Failed("harness state poisoned".to_string()))?;
            state.handshake = handshake.clone();
            // A fresh process is a fresh chance to sign in. The previous
            // retry window does not apply to it.
            state.login = None;
            state.auth_tried = None;
        }
        self.update_inspect(|inspect| {
            inspect.agent = handshake.agent.clone();
            inspect.mcp_http = handshake.mcp_http;
            inspect.alive = true;
            inspect.initializing = false;
            inspect.failed = None;
        });
        let wire = Arc::new(wire);
        if !self.wanted.load(Ordering::SeqCst) {
            wire.shutdown();
            return Err(SpawnError::Failed("Harness 已断开".to_string()));
        }
        if let Ok(mut slot) = self.wire.lock() {
            *slot = Some(Arc::clone(&wire));
        }
        if !self.wanted.load(Ordering::SeqCst) {
            self.shutdown();
            return Err(SpawnError::Failed("Harness 已断开".to_string()));
        }
        Ok(wire)
    }

    /// Read from this Session's settings file, as `dev_flags::seed` reads
    /// effort, so a test's seed cannot move another test's Harness.
    pub(super) fn open_inputs(&self) -> OpenInputs {
        let settings =
            crate::settings::Settings::load(&crate::settings::settings_path(self.data.as_path()));
        let effort = crate::model::env_or_file(
            crate::model::REASONING_EFFORT,
            &settings.director_reasoning_effort,
        );
        OpenInputs {
            model: crate::model::env_or_file(crate::model::MODEL, &settings.director_model),
            effort: Some(effort.trim().to_string()).filter(|effort| !effort.is_empty()),
        }
    }

    /// Settings' "Use harness memory", from this Session's file as
    /// `open_inputs` reads it.
    fn harness_memory(&self) -> bool {
        crate::settings::Settings::load(&crate::settings::settings_path(self.data.as_path()))
            .harness_memory
    }

    /// The probe header's `memory` line. It gives the "Use harness memory"
    /// value the next attach runs with, then what Fidget passes for it.
    pub(super) fn memory_line(&self) -> String {
        let memory = self.harness_memory();
        let state = if memory { "on" } else { "off" };
        let switch = self
            .launch
            .memory_switch(memory, self.launch.codex_config().as_deref());
        format!("setting {state}, {}", switch.line())
    }

    /// `session/load` when the Harness can and the file names this Harness,
    /// else `session/new`. Either way the file ends up naming what is open.
    fn open_session(
        &self,
        wire: &Arc<Wire>,
        key: &SessionKey,
        fresh: bool,
    ) -> Result<String, String> {
        let (saved, mcp, generation) = {
            let state = self.state.lock().map_err(|_| LOST.to_string())?;
            let saved = if fresh {
                None
            } else {
                state
                    .handshake
                    .load_session
                    .then(|| self.saved_id(key))
                    .flatten()
            };
            let mcp = mcp_server(&state.handshake);
            let generation = state.conversation_generation(&key.instance);
            (saved, mcp, generation)
        };
        let cwd = self
            .cwd
            .as_ref()
            .map_err(|error| error.to_string())?
            .as_path();
        let inputs = self.open_inputs();
        // codex-acp replaces its session `mcp_servers` config when ACP also
        // supplies servers, which would discard Fidget's scoped approval.
        let mcp_for_wire = if self.launch.codex_mcp_config().is_some() {
            None
        } else {
            mcp.clone()
        };
        let opened = match wire.open(
            saved.clone(),
            cwd,
            mcp_for_wire,
            self.launch.name == "claude",
            self.attach_timeout(),
            &inputs.model,
            inputs.effort.as_deref(),
        ) {
            // A detach while `session/new` was in flight can lose the race to
            // its answer. The wire is going, so the id is not stored.
            Ok(_) if !self.wanted.load(Ordering::SeqCst) => {
                wire.shutdown();
                return Err("Harness 已断开".to_string());
            }
            Ok(opened) => opened,
            Err(error) => {
                if let OpenError::Refused(field, why) = &error {
                    let restored = self
                        .state
                        .lock()
                        .map(|state| state.last_good.value(*field))
                        .unwrap_or_default();
                    self.note_not_applied(vec![ConfigFailure {
                        field: *field,
                        why: NotApplied::Refused(why.clone()),
                        tried: inputs.value(*field),
                        restored,
                    }]);
                }
                return Err(self.open_failed(wire, error, "session/new"));
            }
        };
        let id = opened.id;
        if self.launch.name == "codex" {
            if let Some(model) = opened.foreign_model.as_deref() {
                let notice = format!(
                    "Codex 使用的是 `{model}`，它不在其可用模型中。Fidget 把「模型」留空，所以这来自 ~/.codex/config.toml 中的 `model`（或所选配置文件）。请在 Fidget 中设置模型，或清除该固定设置。"
                );
                eprintln!("harness: {notice}");
                (self.forward)(Forwarded::Notice {
                    instance: key.instance.clone(),
                    text: notice,
                });
            }
        }
        let mut failures = Vec::new();
        let (replaced, first_open) = {
            let mut state = self.state.lock().map_err(|_| LOST.to_string())?;
            // `drop_conversation` does not wait on this open. Storing the id
            // puts back the conversation it throws away. Its cancel has no
            // prompt, so the withdrawal note is not a turn.
            if state.conversation_generation(&key.instance) != generation {
                self.note_withdrawal(None);
                (true, false)
            } else {
                let (opened_on, last_good, failed) =
                    after_open(&state.last_good, &inputs, &opened.applied);
                state.last_good = last_good;
                failures = failed;
                state.sessions.insert(
                    key.clone(),
                    OpenedSession {
                        id: id.clone(),
                        opened_on,
                        history: if saved.as_deref() == Some(id.as_str()) {
                            SessionHistory::Loaded
                        } else {
                            SessionHistory::Fresh
                        },
                    },
                );
                // The AttachSettled below carries a cleared login too.
                self.clear_login(&mut state);
                self.update_inspect(|inspect| inspect.session_id = Some(id.clone()));
                if let Ok(mut owners) = self.owners.lock() {
                    owners.insert(id.clone(), key.instance.clone());
                }
                (false, state.opened_ids.insert(id.clone()))
            }
        };
        if replaced {
            // The agent already opened this id. Leaving it untracked keeps a
            // session alive that no wake will load.
            if let Err(why) = wire.close(&id) {
                eprintln!("harness: session/close {id}: {why}");
            }
            return Err("会话已替换".to_string());
        }
        self.settle_notices(&opened.applied, failures);
        if first_open && !opened.history.is_empty() {
            (self.forward)(Forwarded::Restored(Restored {
                instance: key.instance.clone(),
                history: opened.history,
            }));
        }
        // An open Chat surface drew its header from an opening asked for
        // before this session existed, and asks again only on its next send.
        (self.forward)(Forwarded::AttachSettled);
        self.save_session(key, &id);
        action_log::append(
            self.data.as_path(),
            "attach",
            // The label, never the choice. An `McpChoice::Http` carries the
            // loopback token and the Action Log is a file on disk.
            json!({
                "harness": self.launch.name,
                "session_id": id,
                "mcp": mcp.as_ref().map(McpChoice::label),
            }),
        );
        // A drop during the write puts the id back on disk. Remove that id
        // only, so a newer open for this Instance is left where it is.
        let stale = self
            .state
            .lock()
            .map(|state| state.conversation_generation(&key.instance) != generation)
            .unwrap_or(false);
        if stale {
            self.forget_saved_id(key, &id);
        }
        Ok(id)
    }

    fn read_saved(&self) -> Option<SavedSession> {
        let text = std::fs::read_to_string(self.data.join(SESSION_FILE)).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn saved_id(&self, key: &SessionKey) -> Option<String> {
        let saved = self.read_saved()?;
        if saved.harness != self.launch.name {
            return None;
        }
        saved
            .sessions
            .into_iter()
            .find_map(|slot| (slot.key() == *key).then_some(slot.session_id))
    }

    /// Cancel this Instance's own turn, recording the withdrawal so it reads
    /// as given up. `wire.cancel()` names no session, so
    /// ask who holds it first. The caller is the frame loop and must not wait.
    fn cancel_own_turn(&self, instance: &str) {
        let ours = self
            .serving_instance
            .lock()
            .is_ok_and(|serving| serving.as_deref() == Some(instance));
        if !ours {
            return;
        }
        let Some(wire) = self.current_wire() else {
            return;
        };
        self.note_withdrawal(Some(instance.to_string()));
        wire.cancel();
    }

    /// Forget this Instance's ACP conversations so the next wake is
    /// `session/new`: every lane opened with the old Instance Prompt. In-memory
    /// ids and saved slots both go, or a restart loads it.
    pub fn drop_conversation(&self, instance: &str) {
        self.cancel_own_turn(instance);
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        *state
            .conversation_gen
            .entry(instance.to_string())
            .or_default() += 1;
        let keys: Vec<SessionKey> = state
            .sessions
            .keys()
            .filter(|key| key.instance == instance)
            .cloned()
            .collect();
        let dropped: Vec<String> = keys
            .iter()
            .filter_map(|key| state.sessions.remove(key).map(|opened| opened.id))
            .collect();
        drop(state);
        self.forget_saved(instance);
        self.update_inspect(|inspect| {
            if inspect
                .session_id
                .as_deref()
                .is_some_and(|id| dropped.iter().any(|dropped| dropped == id))
            {
                inspect.session_id = None;
            }
        });
    }

    /// Apply saved the Completer settings. A turn running on a conversation
    /// whose model or effort changed is cancelled, as a newer wake would. Its
    /// saved slot stays, and the next wake sets the new values on it.
    pub fn inputs_applied(&self) {
        // A field changed again is no longer the one that failed.
        let now = self.open_inputs();
        let cleared = self.state.lock().is_ok_and(|mut state| {
            let before = state.failures.len();
            state
                .failures
                .retain(|failure| now.value(failure.field) == failure.restored);
            state.failures.len() != before
        });
        if cleared {
            self.publish_notices();
        }
        let Some(instance) = self.serving_instance.lock().ok().and_then(|s| s.clone()) else {
            return;
        };
        let changed = self.state.lock().is_ok_and(|state| {
            state
                .sessions
                .iter()
                .any(|(key, opened)| key.instance == instance && opened.opened_on != now)
        });
        if changed {
            self.cancel_own_turn(&instance);
        }
    }

    fn forget_saved(&self, instance: &str) {
        let _file = self
            .session_file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(mut record) = self.read_saved() else {
            return;
        };
        record.sessions.retain(|slot| slot.instance != instance);
        if let Ok(text) = serde_json::to_string(&record) {
            let _ = std::fs::write(self.data.join(SESSION_FILE), format!("{text}\n"));
        }
    }

    fn drop_saved(&self, key: &SessionKey) {
        let _file = self
            .session_file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(mut record) = self.read_saved() else {
            return;
        };
        record.sessions.retain(|slot| slot.key() != *key);
        if let Ok(text) = serde_json::to_string(&record) {
            let _ = std::fs::write(self.data.join(SESSION_FILE), format!("{text}\n"));
        }
    }

    fn forget_saved_id(&self, key: &SessionKey, id: &str) {
        let _file = self
            .session_file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(mut record) = self.read_saved() else {
            return;
        };
        record
            .sessions
            .retain(|slot| !(slot.key() == *key && slot.session_id == id));
        if let Ok(text) = serde_json::to_string(&record) {
            let _ = std::fs::write(self.data.join(SESSION_FILE), format!("{text}\n"));
        }
    }

    fn save_session(&self, key: &SessionKey, id: &str) {
        let _file = self
            .session_file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        #[cfg(test)]
        if SESSION_SAVE_STALL.swap(false, Ordering::SeqCst) {
            SESSION_SAVE_STALLING.store(true, Ordering::SeqCst);
            thread::sleep(SESSION_SAVE_STALL_FOR);
            SESSION_SAVE_STALLING.store(false, Ordering::SeqCst);
        }
        let mut record = self.read_saved().unwrap_or(SavedSession {
            harness: self.launch.name.clone(),
            agent: None,
            sessions: Vec::new(),
            session_id: None,
        });
        record.harness = self.launch.name.clone();
        record.agent = self.inspect().agent;
        record.session_id = None;
        match record.sessions.iter_mut().find(|slot| slot.key() == *key) {
            Some(slot) => slot.session_id = id.to_string(),
            None => record.sessions.push(SavedSlot {
                instance: key.instance.clone(),
                character: key.character.clone(),
                blank: key.blank,
                session_id: id.to_string(),
            }),
        }
        if let Ok(text) = serde_json::to_string(&record) {
            let _ = std::fs::write(self.data.join(SESSION_FILE), format!("{text}\n"));
        }
    }
}

impl Completer for Session {
    fn complete(&self, request: &WakeRequest, said: &dyn Fn(&str)) -> Result<Reply, String> {
        if crate::model::tracing() {
            eprintln!("harness: prompt to {}", self.launch.name);
        }
        let reply = self.turn(request, said);
        if crate::model::tracing() {
            match &reply {
                Ok(reply) if reply.truncated => {
                    eprintln!("harness: reply cut off at the cap {}", reply.text)
                }
                Ok(reply) => eprintln!("harness: reply {}", reply.text),
                Err(why) => eprintln!("harness: {why}"),
            }
        }
        reply
    }

    fn has_tools(&self) -> bool {
        true
    }

    /// One child serves every Instance, so an outstanding ask
    /// belongs to the Instance whose session asked it, mid-turn or between
    /// turns. Another character's wake is not held by this one's question.
    fn awaiting_user(&self, instance: &str) -> bool {
        let serving = self
            .serving_instance
            .lock()
            .ok()
            .and_then(|serving| serving.clone());
        let owners = self.owners.lock().ok();
        self.asked.lock().is_ok_and(|asked| {
            asked
                .values()
                .any(|asker| asker.owed_by(instance, owners.as_deref(), serving.as_deref()))
        })
    }
}

/// Who owes the user an answer to one open ask. The asking session is the
/// fact; the Instance is a lookup through `owners`, so an ask that arrives
/// before the open records its owner still resolves once that owner is known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Asker {
    /// The session the ask came on.
    Session(String),
    /// Whoever holds the turn. A form no session scopes, as a sign-in link.
    Turn,
}

impl Asker {
    pub(super) fn of(session: Option<&str>) -> Self {
        session.map_or(Self::Turn, |session| Self::Session(session.to_string()))
    }

    fn owed_by(
        &self,
        instance: &str,
        owners: Option<&HashMap<String, String>>,
        serving: Option<&str>,
    ) -> bool {
        self.instance(owners, serving) == Some(instance)
    }

    /// The Instance that owes the answer, if one can be named.
    pub(super) fn instance<'a>(
        &self,
        owners: Option<&'a HashMap<String, String>>,
        serving: Option<&'a str>,
    ) -> Option<&'a str> {
        match self {
            Self::Session(session) => match owners.and_then(|owners| owners.get(session)) {
                Some(owner) => Some(owner),
                // A session this child never opened, or not yet recorded.
                None => serving,
            },
            Self::Turn => serving,
        }
    }
}

#[cfg(test)]
static SESSION_SAVE_STALL: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
static SESSION_SAVE_STALLING: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
const SESSION_SAVE_STALL_FOR: Duration = Duration::from_secs(2);

#[cfg(test)]
mod tests;
