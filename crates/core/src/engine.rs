//! The Engine: `WorldSnapshot` in, `Frame` out, once per tick.
//!
//! Pure and synchronous. It reads no clock, holds no timers and performs no
//! I/O, so time reaches it only as elapsed milliseconds on a snapshot. That is
//! what lets every spatial property be tested by constructing snapshots and
//! asserting frames, with no windowing system, no model and no waiting.

use crate::character::{
    Behavior, CursorReaction, GravityScale, IdleBeat, IdleMember, IdlePlan, OnePass, Primitive,
    RingChoice, DEFAULT_IDLE_GESTURE_EVERY_S, DEFAULT_SLEEP_AFTER_S, DEFAULT_SLEEP_FOR_S,
};
use crate::director::Seeded;
use crate::possession::{Charge, Intent, Walk};
use crate::turn_motion::Moment;
pub use crate::window_source::{Rect, WindowId};
use std::collections::{BTreeMap, VecDeque};

mod destination;
mod geometry;
mod idle;
mod landing;
mod motion;
mod playback;
mod transition;
use destination::{heading_to, Destination, Heading};
pub use destination::{Distance, Extent, GlobalX, MoveRefusal, MoveRequest};
use geometry::*;
use idle::OwnIdle;
pub use landing::{bring_landings, bring_off_fullscreen};
use motion::thrown_velocity;
use playback::{animation_for, stopped_by_a_poke, Taken};

/// A point in the one coordinate space the Engine works in: points, y growing
/// downward, spanning every visible display.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// Where a landing touched, and the unit normal of what it touched: `(0, -1)`
/// on the floor or a Perch, `(1, 0)` off a left wall, `(-1, 0)` off a right.
/// The renderer lays the ripple along the surface, inset along the normal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RippleContact {
    pub point: Point,
    pub normal: Point,
}

/// A sprite's current feet and the width needed to place it beside others.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpriteFootprint {
    pub feet: Point,
    pub width: f64,
}

/// One visible window and where it is. The id says the window under the sprite
/// this tick is the one it stood on last tick, which geometry cannot say.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    pub id: WindowId,
    pub rect: Rect,
}

/// Where the sprite is anchored and which physics apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum State {
    Grounded,
    Falling,
    Dragged,
    Perched,
    Climbing,
    Asleep,
}

/// An interaction verb the user performed since the previous tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verb {
    /// Present on every tick the sprite is held, not just on the press.
    Grab,
    /// A Grab released while moving. The Shell measures the cursor's velocity;
    /// the Engine only flies it. Nothing else is a Throw, so one that arrives
    /// while the sprite is not being held is ignored.
    Throw { velocity: Point },
    /// A click on the sprite.
    Poke,
    /// A right-click on the sprite. Opens the context menu.
    Menu,

    /// A double-click on the sprite. Opens the Chat surface the Shell draws.
    /// The verb set is fixed at five: every verb taxes every Character, and a
    /// sixth would mean a ninth Required Animation.
    Summon,
}

/// The one cue an interaction earned this tick, for the Shell to draw and play.
/// Only the Engine knows both the verbs and the `State::Dragged` transitions.
/// Vocabulary is global: no Character declares a pitch or a colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue {
    /// A left click.
    Poke,
    /// A double click. The Shell plays it over a Poke cue still in flight: the
    /// first click of the pair emitted its Poke before anything could know a
    /// second was coming.
    Summon,
    /// A right click.
    Menu,
    /// The sprite left its footing for the cursor.
    Pickup,
    /// The sprite landed, on the floor or a Perch, after being let go at rest.
    Drop,
    /// The sprite landed after being let go moving. The Drop cue played harder
    /// rather than a sixth shape and a sixth sound.
    Throw,
    /// The keyboard took the sprite.
    Possess,
    /// The keyboard let it go, by any route. A pause is neither edge.
    Unpossess,
}

impl Cue {
    /// The name the webview's cue machine keys its visual and its sound by.
    /// A name, not a serialized enum, as with `Frame::animation`: the webview
    /// side is already a table lookup.
    pub fn name(self) -> &'static str {
        match self {
            Self::Poke => "poke",
            Self::Summon => "summon",
            Self::Menu => "menu",
            Self::Pickup => "pickup",
            Self::Drop => "drop",
            Self::Throw => "throw",
            Self::Possess => "possess",
            Self::Unpossess => "unpossess",
        }
    }

    /// `Grab` and `Throw` carry none: a cue keyed on `Grab` would fire every
    /// tick of a drag, and a `Throw` is answered by the transition out of
    /// `Dragged`, which a slow release, emitting no verb, needs anyway.
    fn of_verb(verb: &Verb) -> Option<Self> {
        match verb {
            Verb::Poke => Some(Self::Poke),
            Verb::Summon => Some(Self::Summon),
            Verb::Menu => Some(Self::Menu),
            Verb::Grab | Verb::Throw { .. } => None,
        }
    }
}

/// Which way a walk goes, when the caller says. A Primitive carries no
/// direction, so a walk without one goes the way the sprite last faced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
}

impl Direction {
    /// This direction as the `facing` the Engine steers by.
    pub fn facing(self) -> f64 {
        match self {
            Self::Left => -1.0,
            Self::Right => 1.0,
        }
    }
}

/// Who owns the Animation on screen: the producer of the playback, not the
/// latest request. The Chat status shows it so the same art from different
/// causes reads differently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimationSource {
    /// The Engine's own unrequested idle loops and idle-gestures.
    IdleLoop,
    /// State and physics playback: falls, landings, climbs, rides, sleep.
    Engine,
    /// The Static Director's weighted pick, including a failed call's fallback.
    LocalDirector,
    /// What an AI Director reply asked for, streamed or final.
    AiRequested,
    /// What an MCP Expression tool asked for. The route, not an author.
    AiMcp,
    /// What the user's own hand, keys or cursor set off.
    UserInvoked,
    /// Harness turn beats and the question-wait ask, which no reply proposed.
    AiFeedback,
    /// The first-run gesture tips.
    Onboarding,
}

/// A line to speak, and who produced it. The bubble's hold keeps the source
/// for as long as the line holds the feet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dialogue {
    pub text: String,
    pub source: AnimationSource,
}

/// Who started the playback on screen, and the Behavior it came from. `None`
/// for a Behavior is the Engine's own moment, a startle or a turn beat.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PlaybackOwner {
    source: AnimationSource,
    behavior: Option<String>,
}

/// What the Director proposed since the previous tick. Advisory: the Engine
/// plays the named Behavior only if the Character declares it and the State
/// permits its Primitives. The line is spoken regardless: dialogue moves nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BehaviorProposal {
    pub behavior: String,
    pub dialogue: Option<String>,
    /// Which way a walk in `behavior` goes. `None` keeps the last heading.
    pub direction: Option<Direction>,
    /// Who asked. The producer says so where it builds the proposal; nothing
    /// downstream infers it from the name or the wake.
    pub source: AnimationSource,
}

/// Everything the Engine is told about the world for one tick.
#[derive(Clone, Debug, Default)]
pub struct WorldSnapshot {
    /// The part of each visible display a sprite may occupy: the Shell strips
    /// furniture it must not go behind. The Dock is known only by its Perch's
    /// reserved id, which makes its side a wall.
    pub displays: Vec<Rect>,
    /// Visible windows in descending z-order.
    pub windows: Vec<Window>,
    pub cursor: Point,
    /// Where the press under way landed (`Pointer::pressed_at`). A Grab begins
    /// a few points past it, and this is the point that stays under the pointer.
    pub pressed_at: Option<Point>,
    /// Interaction verbs pending since the previous tick: what the user did.
    pub verbs: Vec<Verb>,
    /// A Poke settled into one the Director hears (`Pointer::poke_settled`).
    pub poke_settled: bool,
    /// Milliseconds since the previous tick.
    pub elapsed_ms: u32,
    /// A Behavior proposal delivered since the previous tick, if the Director
    /// made one. Advisory: the Engine is free to refuse it.
    pub proposal: Option<BehaviorProposal>,

    /// Bumps when the assembler re-reads the window list. Zero means unknown,
    /// so every tick is a fresh sample. A reused generation is a tick between
    /// polls, so a riding sprite coasts or hitch-steps.
    pub poll_generation: u64,
    /// This Instance's quick message has the caret. Walk and chase stop;
    /// idle, sit and a perch in place do not.
    pub composing: bool,
    /// Who the sprite speaks for while a speech bubble or the quick-message
    /// pill is showing. Walk and chase stop and none starts; a sprite on its
    /// feet draws `talk` meanwhile, as theirs.
    pub speaking_for: Option<AnimationSource>,
    /// The user sent a line to the AI this tick. Not a sixth verb: the Shell
    /// already hears that line on the chat channel and sets this for one tick.
    pub chat: bool,
    /// What the keys ask of a possessed sprite this tick. Read only while
    /// possessed; the default asks for nothing.
    pub possession: Intent,
}

/// What a possession digit did this tick, by the Animation it names.
#[derive(Clone, Debug, PartialEq)]
pub enum DigitAnimation {
    /// One pass started.
    Played(String),
    /// The State forbids it, as it would a proposal.
    Refused(String),
}

/// Everything the renderer is told after one tick.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// The sprite's contact point — where its feet are, not its top-left. The
    /// renderer offsets by the art's size, which the Engine does not know.
    pub position: Point,
    pub velocity: Point,
    pub state: State,
    /// The Animation to play, by the name every Character Package must supply.
    pub animation: &'static str,
    /// Who owns the art `art_name` resolves to.
    pub animation_source: AnimationSource,

    /// How long the current Animation has been playing, in milliseconds. Not a
    /// frame index: `character::Animation::frame_at` maps it via the Manifest.
    pub animation_ms: u32,

    /// The draw that picks a ring member, held for the whole Animation.
    /// The Engine's own idle does not use it: `idle_beat` names the loop or
    /// the gesture, and a weighed draw would play a different animation.
    pub variant_draw: u64,
    /// Set while the Engine plays its own idle. `None` for a Behavior's idle
    /// and for every other Animation, which still weigh `variant_draw`.
    pub idle_beat: Option<IdleBeat>,
    /// A line to speak on this frame only. Dialogue is an event, not a state.
    pub dialogue: Option<Dialogue>,

    /// The Behavior a proposal started on this frame. For the Shell: what was
    /// asked and what the user saw are different lists, and repetition is
    /// suppressed on the second. Never a digit's Animation: see `digit`.
    pub behavior: Option<String>,

    /// The Animation a possession digit played or was refused this frame.
    /// Its own field, because `behavior` feeds the Director's memory of
    /// Behaviors and a digit names an Animation the Director cannot propose.
    pub digit: Option<DigitAnimation>,

    /// The Behavior whose Primitives are still playing, on every tick of the
    /// span. `None` for Engine-played moments no Director named.
    pub playing_behavior: Option<String>,

    /// The Primitive on screen. `None` once a chain has run out, even while
    /// a walk it started carries on under its own velocity, and while a
    /// named idle-gesture step is the one playing.
    pub playing_primitive: Option<Primitive>,
    /// The idle-gesture a Behavior step is playing, one pass. `None` for a
    /// Primitive. `draw` uses this name; the Engine's own idle uses `idle_beat`.
    pub playing_gesture: Option<String>,
    /// Whether this tick carried the sprite with a moving Perch. The Shell
    /// polls the window list at the frame rate only then.
    pub riding: bool,
    /// Which way the sprite is pointed, as -1.0 (left) or 1.0 (right). Only
    /// horizontal travel turns it, so a stop keeps the last heading and the
    /// renderer can mirror the art by it without flicker at rest.
    pub facing: f64,
    /// Whether the user addressed the character this tick: a settled Poke, a
    /// Summon, a Menu, a pickup or a Throw. The Shell wakes the
    /// session from this bit.
    pub addressed: bool,
    /// The cue this interaction earned, if one landed. A one-tick pulse like
    /// `dialogue`, and at most one a tick — the precedence is in `tick`.
    pub cue: Option<Cue>,

    /// Where this tick's landing touched, for the Drop/Throw ripple. Set on
    /// every landing (floor, Perch, wall), whether or not a cue sounds.
    pub contact: Option<RippleContact>,

    /// A declared Behavior proposed this tick and turned down by `permitted`.
    /// Reported so a refusal and a model that proposed nothing differ in the
    /// trace. `crates/core` does no I/O, so the Shell prints it.
    pub refused: Option<String>,

    /// How full the jump bar is while a possessed sprite's Space is held, from
    /// 0 to 1. `None` hides the bar.
    pub charge: Option<f64>,
    /// The keys drive the sprite this frame, so what it does is not its own.
    pub possessed: bool,
}

impl Frame {
    /// Animation name `Character::draw` should resolve: the Animation a Behavior
    /// is playing, otherwise the Engine's animation token.
    pub fn art_name(&self) -> &str {
        self.playing_gesture.as_deref().unwrap_or(self.animation)
    }

    /// What `Character::draw` should weigh this frame with. A Behavior names
    /// one Animation: the family base's name is also the ring, and weighing it
    /// would play a sibling.
    pub fn ring_choice(&self) -> RingChoice<'_> {
        if let Some(name) = self.playing_gesture.as_deref() {
            return RingChoice::Named(name);
        }
        RingChoice::from_beat(self.idle_beat.as_ref(), self.variant_draw)
    }
}

/// How long one Primitive holds the screen.
///
/// ponytail: one duration for every Primitive but `react` and `possessed`,
/// which play one pass of their art (`Engine::turn_ms`) as the Engine's own
/// idle does. The rest are not timed to their art, so cannot play until it
/// runs out. Art shorter than the turn holds its last frame. Give another
/// Primitive a pass when a Character's art needs one.
const PRIMITIVE_MS: u32 = 600;

/// How long a poked sprite stands still after reacting. One pass of `react`
/// is the art, not a pause that reads as noticing you. 2.5 s registers without
/// a click ever feeling like a freeze.
const POKE_COOLDOWN_MS: u32 = 2_500;

/// How long the cursor rests inside the dwell radius before that counts as
/// the user staying, and resets sleep. Resting on the sprite never
/// addresses the Director by itself.
const SLEEP_DWELL_MS: u32 = 10_000;

/// How long a sprite rests on a Perch before leaving sit and idling in place.
/// Long enough to read as settling, short of nodding off. It bounds how much of
/// a long idle animation a perched sprite plays before the next wake.
const PERCHED_IDLE_AFTER_MS: u32 = 4_000;

/// Points per second the sprite hauls itself up a screen edge. A tuning knob.
const CLIMB_SPEED: f64 = 200.0;

/// Points per second the sprite walks along whatever it is standing on. A
/// tuning knob, slower than a climb: hauling yourself up an edge is urgent and
/// strolling along a title bar is not.
pub(crate) const WALK_SPEED: f64 = 120.0;

/// Points per second a possessed sprite walks, half again `WALK_SPEED`: a held
/// arrow should get somewhere, not stroll.
const POSSESSED_WALK_SPEED: f64 = 180.0;

/// Points per second squared, a tuning knob: a fall that reads as heavy rather
/// than floaty is found by watching. 3600 keeps a Throw on the display long
/// enough to see, instead of spending the flight above the usable frame.
const GRAVITY: f64 = 3600.0;

/// Points per second a Jump launches upward at. A tuning knob. The peak is
/// `JUMP_SPEED` squared over twice `GRAVITY`, so at default gravity 900 clears
/// about 110 points — roughly a sprite's height — and lands within half a
/// second.
const JUMP_SPEED: f64 = 900.0;

/// How much of the art must stay below the usable top for the feet to land.
/// Half: a sprite clipped at the crown still reads as itself. A whole sprite's
/// height refuses every window near the top of a display, a dead zone sized for
/// the tallest Character and charged to all of them.
const CEILING_VISIBLE_SHARE: f64 = 0.5;

/// The clearance an Engine built without an art height uses: 32px at 4×.
/// Production always supplies one; bare `Engine::new` tests rely on this.
const CEILING_CLEARANCE_UNKNOWN: f64 = 128.0;

/// How far from a horizontal display edge standing feet stay. The Engine does
/// not know the art's size; 64 is 16px at 4×, a typical width. Climb frames
/// put the wall mid-frame, so climbing ignores this inset.
const EDGE_CLEARANCE: f64 = 64.0;

/// Points per second squared. The yank gate is this times `YANK_WINDOW_S`: a
/// Perch speed change beyond that, against the speed one idle poll ago, drops
/// the sprite. A 16 ms slope would read WindowServer jitter as a yank.
pub const RIDE_ACCELERATION: f64 = 10_000.0;

/// How far back the yank gate looks. Fast poll still tracks the window;
/// only the fall decision stays on this cadence.
const YANK_WINDOW_S: f64 = 0.1;

/// Cursor proximity radius in points. Close enough to react before the hand is
/// on the sprite, far enough not to jump at every scroll or window move.
const NEAR_RADIUS: f64 = 150.0;

/// How close the cursor must be to count toward the sleep dwell, in points.
/// 30 is a typical sprite half-width.
const DWELL_RADIUS: f64 = 30.0;

/// Minimum cursor speed to count as a Rush, in points per second. A flick
/// past startles the same as a flick at it. Fast enough to read as a startle,
/// slow enough that ordinary travel near the sprite does not trigger it.
const RUSH_VELOCITY: f64 = 800.0;

/// How long the chase Primitive pursues the cursor before giving up, in ms.
/// Long enough to catch a moving or distant cursor, short enough that a chase
/// that never closes disengages. Boredom is the realism.
const CHASE_TIMEOUT_MS: u32 = 8000;

/// How close the sprite's x must get to the x it walks toward, in points.
/// Close enough to read as getting there, loose enough not to overshoot and
/// backtrack.
pub(crate) const ARRIVAL_THRESHOLD: f64 = 30.0;

pub struct Engine {
    position: Point,
    velocity: Point,
    state: State,
    /// Untouched milliseconds on its feet or playing an awake Behavior.
    awake_ms: u32,
    /// Milliseconds the sprite has been quietly resting while Perched: not
    /// riding, not walking, no Primitive playing.
    perched_rest_ms: u32,
    animation: &'static str,

    animation_ms: u32,

    /// The draw the renderer weighs against a ring other than the Engine's
    /// own idle. Idle names its member on `idle_beat` instead of reweighing.
    variant_draw: u64,
    variants: Seeded,
    /// Calm loops in draw order: base `idle`, then `variant_of` it.
    idle_loops: Vec<IdleMember>,
    /// Idle-gestures in name order. Empty stays on the loop and rolls no gap.
    idle_gestures: Vec<IdleMember>,
    /// What digits 1 to 9 play while possessed, in digit order.
    digits: Vec<IdleMember>,
    /// The art `react` and `possessed` play through once. `None` plays a turn.
    react_art: Option<OnePass>,
    possessed_art: Option<OnePass>,
    /// Inclusive seconds. Rolled into milliseconds when a loop starts.
    idle_gesture_every_s: (u32, u32),
    /// Inclusive seconds before sleep, and asleep. Rolled per stretch.
    sleep_after_s: (u32, u32),
    sleep_for_s: (u32, u32),
    /// The rolled awake limit for this stretch. `None` until the first check.
    sleep_after_ms: Option<u32>,
    /// Milliseconds of sleep left. Rolled when the sprite nods off.
    asleep_left_ms: u32,
    own_idle: OwnIdle,
    /// A proposal that arrived during an idle-gesture. Applied when the pass
    /// ends. A user interaction clears it.
    deferred: Option<BehaviorProposal>,
    /// Set when a deferred proposal starts at the end of a gesture, so this
    /// frame can name it. Taken on the way out of `tick`.
    latched_behavior: Option<String>,
    latched_refusal: Option<String>,
    /// The Behaviors the Character declares, which a proposal names.
    behaviors: BTreeMap<String, Behavior>,

    sprite_height: Option<f64>,
    /// Points per second squared.
    gravity: f64,
    /// The windows of the previous tick, to tell a window that has come to
    /// contain the sprite from one that contained it all along. See
    /// `swallowed_by`.
    previous_windows: Vec<Window>,
    /// Where the sprite stood at the end of the previous tick — the other half
    /// of what says whether a window has come to contain it.
    previous_position: Point,

    /// The Behavior's Primitives, last first, so the one on screen is on top.
    /// Not a State: a Behavior plays while standing, falling or perched, and a
    /// State would mean deciding what it resumes as.
    playing: Vec<Primitive>,

    /// One pass of a named Animation, from a starring Behavior or a digit.
    /// Mutually exclusive with a non-empty `playing` list.
    playing_animation: Option<String>,

    /// Who started `playing` / `playing_animation`, and the Behavior it came
    /// from, which the merged list cannot name. Cleared with them so the
    /// pair is never half true.
    playing_owner: Option<PlaybackOwner>,

    primitive_ms: u32,
    /// Which way the sprite is pointed, as -1 or 1. A walk needs a direction
    /// and the Primitive carries none, so it goes the way it was last heading.
    facing: f64,
    /// Whether this tick translated the sprite with a moving Perch. Decides
    /// the Hold animation; not a State — the sprite is still Perched.
    riding: bool,
    /// Last observed velocity of the ridden Perch, for the acceleration gate
    /// and for coasting between polls.
    perch_velocity: Point,
    /// Last observed acceleration of the ridden Perch. Constant-velocity
    /// coasting hitch-steps when a drag speeds up or slows; keeping the
    /// derivative lets the in-between ticks follow the curve.
    perch_acceleration: Point,
    /// Seconds since the last fresh window sample, so a coast integrates
    /// from the sample rather than compounding Euler error each tick.
    coast_s: f64,
    /// The assembler's last `poll_generation`. Equal generations mean the
    /// window list was reused and a ride has to coast rather than wait.
    last_poll_generation: u64,

    /// The Perch last stood on. Its id matches the window in the next sample
    /// after a coast has left the stale rectangle; the rectangle is the origin
    /// a coast integrates from.
    last_perch: Option<Window>,
    /// How far along that Perch the sprite stands, so a snap back onto a
    /// fresh sample keeps the place it was holding.
    hold_offset_x: f64,
    /// Feet minus the press point when a Grab began, so that point stays put.
    grab_offset: Point,
    /// The Drop or Throw cue this fall earned at release. Set when leaving
    /// Dragged, played and cleared on the first contact. None for falls with
    /// no prior release (startup fall, walk-off, yank).
    pub(crate) release_cue: Option<Cue>,
    /// Seconds since the last fresh window sample. Velocity and acceleration
    /// are that interval, not a constant poll, because idle and ride differ.
    since_sample_s: f64,
    /// Perch velocity from about `YANK_WINDOW_S` ago. The fall decision
    /// compares against this, not the last 16 ms sample.
    yank_reference: Point,
    since_yank_ref_s: f64,
    /// Quiet but not gone. Director proposals are refused and unprompted
    /// dialogue is not spoken, while Poke/Grab/Throw still work and the
    /// Character stays visible.
    do_not_disturb: bool,
    /// The user possesses this sprite from the keyboard. A switch, not a State: it
    /// still falls and is grabbed the usual way, but never sleeps, climbs only
    /// on Up, and refuses proposals while their Speech still shows.
    possessed: bool,
    /// The possession edge `set_possessed` saw, cued on the next tick.
    possession_cue: Option<Cue>,
    /// This fall left the feet while possessed, so a held arrow steers it. A
    /// release from the hand is not one: a throw flies as thrown.
    steering: bool,
    /// Harness turn beats waiting out the one on screen. `play` leaves each
    /// unnamed, so a Character cannot replace it, and the next waits until
    /// that one-shot ends so a payoff cannot erase a failed beat.
    moment_queue: VecDeque<Moment>,
    /// True while a one-shot Primitive is on screen. A chain does not set it.
    moment_holding: bool,

    near_reaction: CursorReaction,
    rush_reaction: CursorReaction,

    cursor_near: bool,
    /// Milliseconds the cursor has rested on the sprite without pressing.
    cursor_dwell_ms: u32,
    /// Last observed cursor position, for Rush velocity calculation.
    last_cursor: Point,
    /// Last observed cursor velocity, for Rush detection.
    cursor_velocity: Point,
    /// Whether a Rush has already been reported this Near session.
    rush_reported: bool,

    chase_ms: u32,
    /// Milliseconds left of standing still after a Poke. While it runs, a
    /// proposal that would move the sprite is refused; a Grab, a Throw or
    /// losing the ground ends it at once.
    poke_cooldown_ms: u32,

    /// Typing or a bubble holds the feet this tick. Copied off the snapshot
    /// at the start so a proposal later in the tick sees the same hold.
    feet_held: bool,

    /// Where a move is walking to.
    destination: Option<Destination>,
    /// Who set the walk under way going. Velocity outlives the Primitive that
    /// set it, so the walk is drawn as that owner's until the feet stop.
    motion_source: Option<AnimationSource>,
    /// Reach at the last tick's feet, so a move can be judged between ticks.
    move_reach: Option<Reach>,

    /// Whether the previous tick carried `Verb::Menu`. The Shell re-injects it
    /// every tick the popup is held, so the press edge is the cue; a gap clears
    /// this and the next press cues again.
    menu_held: bool,
}

impl Engine {
    /// A sprite placed at `position`, falling until the world says otherwise.
    pub fn new(position: Point) -> Self {
        Self {
            position,
            velocity: Point::default(),
            state: State::Falling,
            awake_ms: 0,
            perched_rest_ms: 0,
            animation: animation_for(State::Falling),
            animation_ms: 0,
            variant_draw: 0,
            variants: Seeded::new(0),
            idle_loops: Vec::new(),
            idle_gestures: Vec::new(),
            digits: Vec::new(),
            react_art: None,
            possessed_art: None,
            idle_gesture_every_s: DEFAULT_IDLE_GESTURE_EVERY_S,
            sleep_after_s: DEFAULT_SLEEP_AFTER_S,
            sleep_for_s: DEFAULT_SLEEP_FOR_S,
            sleep_after_ms: None,
            asleep_left_ms: 0,
            own_idle: OwnIdle::Off,
            deferred: None,
            latched_behavior: None,
            latched_refusal: None,
            behaviors: BTreeMap::new(),
            sprite_height: None,
            gravity: GRAVITY,
            previous_windows: Vec::new(),
            previous_position: position,
            playing: Vec::new(),
            playing_animation: None,
            playing_owner: None,
            primitive_ms: 0,
            facing: 1.0,
            riding: false,
            perch_velocity: Point::default(),
            perch_acceleration: Point::default(),
            coast_s: 0.0,
            last_poll_generation: 0,
            last_perch: None,
            hold_offset_x: 0.0,
            grab_offset: Point::default(),
            release_cue: Some(Cue::Drop),
            since_sample_s: 0.0,
            yank_reference: Point::default(),
            since_yank_ref_s: 0.0,
            do_not_disturb: false,
            possessed: false,
            possession_cue: None,
            steering: false,
            moment_queue: VecDeque::new(),
            moment_holding: false,
            near_reaction: CursorReaction::default(),
            rush_reaction: CursorReaction::default(),
            cursor_near: false,
            cursor_dwell_ms: 0,
            last_cursor: Point::default(),
            cursor_velocity: Point::default(),
            rush_reported: false,
            chase_ms: 0,
            poke_cooldown_ms: 0,
            feet_held: false,
            destination: None,
            motion_source: None,
            move_reach: None,
            menu_held: false,
        }
    }

    /// The Behaviors this Character declares. Nothing else reaches the Engine
    /// from a Character Package: art is the renderer's, and a Behavior is
    /// Primitives the Engine already owns.
    pub fn with_behaviors(mut self, behaviors: BTreeMap<String, Behavior>) -> Self {
        self.behaviors = behaviors;
        self
    }

    /// How tall this Instance's art stands, in points. Without it the Engine
    /// falls back to a guess sized for the tallest Character, charged to all.
    pub fn with_sprite_height(mut self, height: f64) -> Self {
        self.sprite_height = height.is_finite().then_some(height).filter(|h| *h > 0.0);
        self
    }

    /// How hard this Instance falls, as a multiple of `GRAVITY`.
    pub fn with_gravity_scale(mut self, scale: GravityScale) -> Self {
        self.gravity = GRAVITY * scale.get();
        self
    }

    /// The seed for this Instance's variant draws, so two of one Character do
    /// not idle in lockstep. Passed in: the Engine has no clock, and a draw no
    /// test can reproduce is worse than none. The first reaches the spawn.
    pub fn with_variant_seed(mut self, seed: u64) -> Self {
        self.variants = Seeded::new(seed);
        self.variant_draw = self.variants.draw();
        self
    }

    /// Loops, idle-gestures, and the gap range. A retarget drops the beat,
    /// because the previous member may not exist on the new art.
    pub fn with_idle_plan(mut self, plan: IdlePlan) -> Self {
        self.set_idle_plan(plan);
        self
    }

    /// Replace the idle loops, gestures, and timing ranges; drops the beat.
    pub fn set_idle_plan(&mut self, plan: IdlePlan) {
        self.idle_gesture_every_s = plan.idle_gesture_every_s;
        self.sleep_after_s = plan.sleep_after_s;
        self.sleep_for_s = plan.sleep_for_s;
        self.sleep_after_ms = None;
        self.idle_loops = plan.loops;
        self.idle_gestures = plan.gestures;
        self.digits = plan.digits;
        self.react_art = plan.react;
        self.possessed_art = plan.possessed;
        self.own_idle = OwnIdle::Off;
        self.deferred = None;
    }

    /// A test gap shorter than the loader's 5 second floor. The manifest
    /// cannot say it. Clears the beat so the next idle rolls this range.
    pub fn with_idle_gesture_every_s(mut self, range: (u32, u32)) -> Self {
        self.idle_gesture_every_s = range;
        self.own_idle = OwnIdle::Off;
        self
    }

    /// A short range keeps a test from waiting minutes. Clears the rolled limit.
    pub fn with_sleep_after_s(mut self, range: (u32, u32)) -> Self {
        self.set_sleep_after_s(range);
        self
    }

    /// Inclusive seconds of quiet rest before sleep; clears the rolled limit.
    pub fn set_sleep_after_s(&mut self, range: (u32, u32)) {
        self.sleep_after_s = range;
        self.sleep_after_ms = None;
        // The accrued stretch belonged to the previous range.
        self.awake_ms = 0;
    }

    /// Builder for the inclusive seconds a sleep lasts once it starts.
    pub fn with_sleep_for_s(mut self, range: (u32, u32)) -> Self {
        self.set_sleep_for_s(range);
        self
    }

    /// Inclusive seconds a sleep lasts once the sprite has nodded off.
    pub fn set_sleep_for_s(&mut self, range: (u32, u32)) {
        self.sleep_for_s = range;
    }

    /// The Character's cursor reactions.
    pub fn with_cursor_reactions(mut self, near: CursorReaction, rush: CursorReaction) -> Self {
        self.near_reaction = near;
        self.rush_reaction = rush;
        self
    }

    /// Toggle Do Not Disturb. Unprompted wakes stop and proposals are refused;
    /// prompted replies, Poke, Grab and Throw still work. A walk under way sits
    /// down, since walk velocity outlives the Primitive that started it.
    pub fn set_do_not_disturb(&mut self, enabled: bool) {
        self.do_not_disturb = enabled;
        if enabled
            && matches!(self.state, State::Grounded | State::Perched)
            && (self.is_walking()
                || matches!(self.on_screen(), Some(Primitive::Walk | Primitive::Chase)))
        {
            let _ = self.play(&[Primitive::Sit], AnimationSource::Engine);
            self.end_walk();
        }
    }

    pub fn do_not_disturb(&self) -> bool {
        self.do_not_disturb
    }

    /// Hand the sprite to the keyboard, or give it back. Either way the walk
    /// under way ends, chosen or from the keys, or it would stride on with no arrow
    /// held. The keys own the feet from the next tick, and possession start
    /// plays `possessed`.
    pub fn set_possessed(&mut self, possessed: bool) {
        let starting = possessed && !self.possessed;
        match (self.possessed, possessed) {
            (false, true) => self.possession_cue = Some(Cue::Possess),
            (true, false) => self.possession_cue = Some(Cue::Unpossess),
            _ => {}
        }
        self.possessed = possessed;
        if matches!(self.on_screen(), Some(Primitive::Walk | Primitive::Chase)) {
            self.stop_playing();
        }
        if starting {
            self.play(&[Primitive::Possessed], AnimationSource::UserInvoked);
        }
        // Walk velocity outlives what set it, a Primitive or a held arrow.
        if self.is_walking() || self.steering {
            self.end_walk();
        }
        self.steering = false;
    }

    /// Whether the sprite is possessed: the keyboard moves it, not the Director.
    pub fn possessed(&self) -> bool {
        self.possessed
    }

    /// Queue `moment`. One pending outcome: failed wins over succeeded, and
    /// the payoff replaces a pending succeeded. A beat that cannot play is
    /// dropped when a later one can, so it does not return after that one.
    pub fn cue_moment(&mut self, moment: Moment) {
        match moment {
            Moment::Working => {
                if !self.moment_queue.contains(&Moment::Working) {
                    self.moment_queue.push_back(Moment::Working);
                }
            }
            Moment::Succeeded => {
                let outcome = self.moment_queue.iter().any(|queued| {
                    matches!(queued, Moment::Succeeded | Moment::Failed | Moment::Payoff)
                });
                if !outcome {
                    self.moment_queue.push_back(Moment::Succeeded);
                }
            }
            Moment::Failed => {
                self.moment_queue
                    .retain(|queued| *queued != Moment::Succeeded);
                if !self.moment_queue.contains(&Moment::Failed) {
                    let before_payoff = self
                        .moment_queue
                        .iter()
                        .position(|queued| *queued == Moment::Payoff);
                    if let Some(index) = before_payoff {
                        self.moment_queue.insert(index, Moment::Failed);
                    } else {
                        self.moment_queue.push_back(Moment::Failed);
                    }
                }
            }
            Moment::Payoff => {
                self.moment_queue
                    .retain(|queued| *queued != Moment::Succeeded);
                if !self.moment_queue.contains(&Moment::Payoff) {
                    self.moment_queue.push_back(Moment::Payoff);
                }
            }
        }
    }

    /// Where the sprite's feet are.
    pub fn feet(&self) -> Point {
        self.position
    }

    /// Stand the sprite at `feet` and drop the motion that would carry it off.
    /// A walk, a perch and a fall all outlive the request, and an idle clock
    /// already near sleep would nod off on the tick it arrived.
    pub fn stand_at(&mut self, feet: Point) {
        self.position = feet;
        self.previous_position = feet;
        self.previous_windows.clear();
        self.move_reach = None;
        self.velocity = Point::default();
        self.motion_source = None;
        self.state = State::Grounded;
        self.animation = animation_for(State::Grounded);
        self.animation_ms = 0;
        self.own_idle = OwnIdle::Off;
        self.deferred = None;
        self.awake_ms = 0;
        self.sleep_after_ms = None;
        self.perched_rest_ms = 0;
        self.stop_playing();
        self.end_move(self.state);
        self.last_perch = None;
        self.hold_offset_x = 0.0;
        self.rest_perch();
        self.riding = false;
        self.chase_ms = 0;
        self.poke_cooldown_ms = 0;
    }

    /// Swap the Character this Engine plays without moving the sprite. A switch
    /// is new Behaviors and cursor reactions, not a new body: dropping it to
    /// fall as someone else would be a teleport the user did not ask for.
    pub fn retarget(
        &mut self,
        behaviors: BTreeMap<String, Behavior>,
        near: CursorReaction,
        rush: CursorReaction,
    ) {
        self.behaviors = behaviors;
        self.near_reaction = near;
        self.rush_reaction = rush;
        self.stop_playing();
    }

    pub fn tick(&mut self, snapshot: &WorldSnapshot) -> Frame {
        let dt = f64::from(snapshot.elapsed_ms) / 1000.0;
        self.feet_held = snapshot.composing || snapshot.speaking_for.is_some();

        // A Behavior counts as awake time even off its feet. Unscripted air
        // and a hand pause the clock. A user interaction or timed wake
        // starts the awake time over.
        let long_dwell = self.long_dwell(snapshot);
        let timed_wake = self.count_sleep(snapshot.elapsed_ms);
        if self.resets_sleep(snapshot, long_dwell) || timed_wake {
            self.awake_ms = 0;
            self.sleep_after_ms = None;
        } else if matches!(self.state, State::Grounded | State::Perched)
            || (self.playing_behavior().is_some()
                && !matches!(self.state, State::Asleep | State::Dragged))
        {
            self.awake_ms = self.awake_ms.saturating_add(snapshot.elapsed_ms);
        }

        let quietly_resting_perched = matches!(self.state, State::Perched)
            && !self.riding
            && self.velocity.x == 0.0
            && self.on_screen().is_none()
            && snapshot.verbs.is_empty();
        if quietly_resting_perched {
            self.perched_rest_ms = self.perched_rest_ms.saturating_add(snapshot.elapsed_ms);
        } else {
            self.perched_rest_ms = 0;
        }

        // Chase times out on wall time, not Primitive turns, so the clock
        // runs while Chase is on screen.
        if self.on_screen() == Some(Primitive::Chase) {
            self.chase_ms = self.chase_ms.saturating_add(snapshot.elapsed_ms);
        }

        // What was already playing ages before anything new starts, so a
        // Primitive begun this tick gets its whole turn rather than losing this
        // tick's milliseconds to the one it replaced.
        let mut started = self.advance(snapshot.elapsed_ms);

        // `woke` marks a sprite a verb roused, so the footing it is put back
        // on is not mistaken for one it arrived at. See the landing below.
        let wake = timed_wake || self.resets_sleep(snapshot, long_dwell);
        let (state, woke, dragged) = transition::on_verbs(self.state, &snapshot.verbs, wake);

        // A grab or a release ends the cooldown, or it would refuse the first
        // walk after landing. A fall the world causes clears it a tick late, at
        // `on_contact`. Harmless: `permitted` refuses a walk while Falling.
        self.poke_cooldown_ms = if stopped_by_a_poke(state) {
            self.poke_cooldown_ms.saturating_sub(snapshot.elapsed_ms)
        } else {
            0
        };

        if !snapshot.verbs.is_empty() && self.on_screen() == Some(Primitive::Chase) {
            self.stop_playing();
            self.chase_ms = 0;
        }

        let mut thrown_now = false;
        match dragged {
            Some(transition::Edge::PickedUp) => {
                // The press lands on the art, not the feet, and that point stays
                // under the pointer. Snapping the feet to it hangs the cursor
                // below the sprite. With no press point, the cursor is used.
                let pressed = snapshot.pressed_at.unwrap_or(snapshot.cursor);
                self.grab_offset = Point {
                    x: self.position.x - pressed.x,
                    y: self.position.y - pressed.y,
                };
            }
            Some(transition::Edge::LetGo) => {
                let thrown = thrown_velocity(snapshot);
                thrown_now = thrown.is_some();
                self.velocity = thrown.unwrap_or_default();
                self.motion_source = None;
            }
            None => {}
        }
        // A Grab outranks the world, usable floor included.
        if state == State::Dragged {
            self.position.x = snapshot.cursor.x + self.grab_offset.x;
            self.position.y = snapshot.cursor.y + self.grab_offset.y;
            self.velocity = Point::default();
            self.motion_source = None;
        }

        // The cursor already arrives every tick for hit-testing, so noticing
        // costs no new sensing.
        let cursor_distance =
            (snapshot.cursor.x - self.position.x).hypot(snapshot.cursor.y - self.position.y);
        let was_near = self.cursor_near;
        self.cursor_near = cursor_distance < NEAR_RADIUS;

        let cursor_moved = Point {
            x: snapshot.cursor.x - self.last_cursor.x,
            y: snapshot.cursor.y - self.last_cursor.y,
        };
        self.cursor_velocity = if snapshot.elapsed_ms > 0 {
            Point {
                x: cursor_moved.x * 1000.0 / f64::from(snapshot.elapsed_ms),
                y: cursor_moved.y * 1000.0 / f64::from(snapshot.elapsed_ms),
            }
        } else {
            Point::default()
        };
        self.last_cursor = snapshot.cursor;

        // Crossing into Near plays `near_reaction`, even under DND. Not while
        // possessed: the cursor is not what the user is steering with.
        if self.cursor_near && !was_near && !self.possessed {
            self.rush_reported = false;
            started |= self.react_to_cursor(self.near_reaction, snapshot.cursor);
        }

        // Leaving Near does not cancel a walk the reaction started. Chase is
        // what follows a cursor; this walk keeps going until it runs out.
        if !self.cursor_near && was_near {
            self.cursor_dwell_ms = 0;
            self.rush_reported = false;
        }

        // Rush (startle): once per Near session, or a fast cursor still in the
        // radius retriggers every tick.
        if self.cursor_near && !self.rush_reported && !self.possessed {
            let velocity_magnitude = self.cursor_velocity.x.hypot(self.cursor_velocity.y);
            let rushing = velocity_magnitude > RUSH_VELOCITY;
            if rushing {
                self.rush_reported = true;
                started |= self.react_to_cursor(self.rush_reaction, snapshot.cursor);
            }
        }

        // A resting cursor only feeds the sleep dwell (`long_dwell`): hover
        // alone never addresses the Director or starts a line. A click is
        // how the user talks to the sprite.
        let mut addressed = false;
        if cursor_distance < DWELL_RADIUS && !self.possessed {
            self.cursor_dwell_ms = self.cursor_dwell_ms.saturating_add(snapshot.elapsed_ms);
        } else {
            self.cursor_dwell_ms = 0;
        }

        // A walk's velocity outlives its Behavior until the Perch runs out; a
        // still Primitive stops it, or `walk sit` slides. Chase steers on x;
        // arrival is a swat, not overlap, and a timeout ends an endless chase.
        if matches!(state, State::Grounded | State::Perched) {
            match self.on_screen() {
                Some(Primitive::Walk) => {
                    self.velocity.x = self.facing * WALK_SPEED;
                    self.motion_source = Some(self.playing_source());
                }
                Some(Primitive::Chase) => match heading_to(self.position.x, snapshot.cursor.x) {
                    Heading::Arrived => {
                        // The swat ends the pursuit that earned it, so it is
                        // that pursuit's: captured before the stop drops it.
                        let chased_for = self.playing_source();
                        self.end_walk();
                        self.stop_playing();
                        started |= self.play(&[Primitive::React], chased_for);
                    }
                    Heading::Toward(_) if self.chase_ms >= CHASE_TIMEOUT_MS => {
                        self.end_walk();
                        self.stop_playing();
                        started = true;
                    }
                    Heading::Toward(toward) => {
                        self.stride(toward, snapshot.cursor.x, dt);
                        self.motion_source = Some(self.playing_source());
                    }
                },

                // Up and forward is an arc. `integrate` reads the rise as lost
                // footing, `transition` makes it a fall that lands as usual.
                Some(Primitive::Jump) => {
                    self.velocity = Point {
                        x: self.facing * WALK_SPEED,
                        y: -JUMP_SPEED,
                    };
                    self.motion_source = Some(self.playing_source());
                }
                Some(Primitive::Idle | Primitive::Sit | Primitive::Sleep | Primitive::Hold) => {
                    self.end_walk()
                }
                _ => {}
            }
        }

        // Typing or a bubble holds the feet. Idle, sit and perch stay; a walk
        // under way stops rather than striding in place. A jump still leaves.
        if self.feet_held && matches!(state, State::Grounded | State::Perched) {
            if matches!(self.on_screen(), Some(Primitive::Walk | Primitive::Chase)) {
                self.stop_playing();
            }
            if self.on_screen() != Some(Primitive::Jump) {
                self.end_walk();
            }
        }

        // A move strides after the hold above, as the keys do, so a bubble
        // stops a walk the sprite chose and not this one.
        self.apply_destination(state, dt, snapshot);

        // The keys own a possessed sprite's feet, after every hold above: a
        // bubble or a quick message stops a walk the sprite chose, not this.
        if self.possessed {
            started |= self.apply_possession(state, snapshot);
        }

        let contact = self.integrate(state, dt, snapshot);

        // Sleep waits until after a proposal: one that starts this tick is a
        // Behavior to finish, not a pose to cut. Physics settles the footing
        // first, with `rested` false.
        self.state = transition::on_contact(state, contact, false);
        self.steering = self.possessed
            && self.state == State::Falling
            && (self.steering || matches!(state, State::Grounded | State::Perched));

        // State is already stored, so it no longer says whether the hand
        // picked the sprite up or let go. The edge does.
        let mut cue = None;
        match dragged {
            Some(transition::Edge::PickedUp) => {
                cue = Some(Cue::Pickup);
                self.release_cue = None;
            }
            Some(transition::Edge::LetGo) => {
                self.release_cue = Some(if thrown_now { Cue::Throw } else { Cue::Drop });
            }
            None => {}
        }

        // The release's cue sounds on arrival: floor, Perch, or wall, once.
        // Every landing reports where it touched for the cue ripple.
        let mut ripple = None;
        match contact {
            Some(transition::Contact::Landed(_)) if state == State::Falling => {
                cue = cue.or(self.release_cue.take());
                ripple = Some(RippleContact {
                    point: self.position,
                    normal: Point { x: 0.0, y: -1.0 },
                });
            }
            Some(transition::Contact::Wall { side }) if state == State::Falling => {
                let x = self.position.x;
                cue = cue.or(self.release_cue.take());
                if let Some(display) = snapshot.displays.iter().find(|d| {
                    d.spans_x(x) && self.position.y >= d.y && self.position.y <= d.y + d.height
                }) {
                    ripple = Some(RippleContact {
                        point: Point {
                            x,
                            y: display.y + display.height / 2.0,
                        },
                        normal: Point { x: -side, y: 0.0 },
                    });
                }
            }
            _ => {}
        }

        if self.velocity.x != 0.0 {
            self.facing = self.velocity.x.signum();
        }

        // Inset a standing sprite at a display edge so it shows whole, facing
        // away. Dragged, Falling, riding and coasting own their edges; climb
        // frames put the wall mid-frame. A held walk still reaches the wall.
        let stationary = matches!(self.state, State::Grounded | State::Perched | State::Asleep)
            && self.velocity.x == 0.0
            && !self.riding
            && self.coast_s == 0.0;
        if stationary {
            if let Some((edge_x, face_direction)) = at_horizontal_edge(self.position.x, snapshot) {
                // A Perch narrower than `EDGE_CLEARANCE` would lose the sprite
                // if the inset ran anyway.
                let can_inset = if self.state == State::Perched {
                    perch_at(
                        Point {
                            x: edge_x,
                            y: self.position.y,
                        },
                        &snapshot.windows,
                    )
                    .is_some()
                } else {
                    true
                };

                if can_inset {
                    self.position.x = edge_x;
                }
                self.facing = face_direction;
            }
        }

        // Lost footing abandons the rest of a Behavior, a thing done standing.
        // A Jump lost it on purpose and keeps the screen for its turn, or the
        // flight would draw as a plain fall.
        if self.on_screen() != Some(Primitive::Jump) && !self.permitted(&self.playing) {
            self.stop_playing();
            started = true;
        }

        // Arrival plays `land`, since no Director can propose it in time. Not
        // for a sprite woken onto its old footing; that fall only asks what is
        // underneath. A wake with nothing under it still falls and lands later.
        if matches!(contact, Some(transition::Contact::Landed(_))) && !woke {
            started |= self.play(&[Primitive::Land], AnimationSource::Engine);
        }

        // Riding is an event the Director cannot propose in time, the same
        // as landing. An awake sprite holds on. An Asleep sprite stays
        // asleep: window motion is not a user wake, so the sleep
        // countdown keeps running while the perch carries it.
        if self.riding {
            if self.state != State::Asleep {
                self.state = State::Perched;
                if self.on_screen() != Some(Primitive::Hold) {
                    started |= self.play(&[Primitive::Hold], AnimationSource::Engine);
                }
            }
        } else if self.on_screen() == Some(Primitive::Hold) {
            self.stop_playing();
            started = true;
        }

        // An undeclared Behavior is refused, not reported, and interrupts
        // nothing. After the move, so the gate reads the State the tick ends
        // in; a walk steps on the next tick (SPEC.md). DND refuses first.
        let mut behavior = None;
        // The State gate's refusals only. Do Not Disturb is a silence the
        // user asked for, and an undeclared name is traced at the parse.
        let mut refused = None;
        // Possessed, the user is the one deciding. The Speech still shows: the
        // Frame carries the proposal's dialogue whatever happens here.
        if let Some(proposal) = &snapshot.proposal {
            if self.state == State::Asleep {
                // Asleep is a full stop. A declared name is a refusal the
                // trace can show; an unknown name was already traced at parse.
                if !proposal.behavior.is_empty() && self.behaviors.contains_key(&proposal.behavior)
                {
                    refused = Some(proposal.behavior.clone());
                }
            } else if self.gesture_mid_pass() && !self.do_not_disturb && !self.possessed {
                // One slot. A later proposal in the same pass replaces it.
                // Covers both the Engine's own-idle gesture and a Behavior
                // animation mid-pass.
                self.deferred = Some(proposal.clone());
            } else if !self.do_not_disturb && !self.possessed {
                match self.take_proposal(proposal) {
                    Taken::Started(name) => {
                        started = true;
                        behavior = Some(name);
                    }
                    Taken::Refused(name) => refused = Some(name),
                    Taken::Talk => started = true,
                    Taken::Ignored => {}
                }
            }
        }

        // Director proposals stay out while possessed. A digit is the user
        // asking, so it takes the same `permitted` gate.
        let mut digit = None;
        if self.possessed {
            if let Some(name) = self.animation_for_digit(snapshot.possession.play) {
                // One pass, nameless, so no Behavior's `then` follows it.
                digit = Some(
                    if self.play_animation(&name, AnimationSource::UserInvoked) {
                        started = true;
                        DigitAnimation::Played(name)
                    } else {
                        DigitAnimation::Refused(name)
                    },
                );
            }
        }
        let digit_started = matches!(digit, Some(DigitAnimation::Played(_)));

        // After a proposal and before a Poke. A one-shot finishes before the
        // next beat. One that cannot play is dropped, so it cannot return
        // after the payoff.
        if !self.moment_holding {
            let playable = self
                .moment_queue
                .iter()
                .position(|moment| self.permitted_primitive(moment.primitive()));
            if let Some(index) = playable {
                self.moment_queue.drain(0..index);
                if let Some(moment) = self.moment_queue.pop_front() {
                    if self.play(&[moment.primitive()], AnimationSource::AiFeedback) {
                        started = true;
                    } else {
                        self.moment_queue.push_front(moment);
                    }
                }
            }
        }

        // A Poke is always answered, restarting its reaction. A Summon replaces
        // its second click's Poke, so it answers the same: a double-click doing
        // less than a click reads as a miss. Menu's answer is the tray menu.
        if snapshot
            .verbs
            .iter()
            .any(|verb| matches!(verb, Verb::Poke | Verb::Summon))
        {
            // Noticing you does not keep strolling past, or climbing on.
            if stopped_by_a_poke(self.state) {
                self.end_walk();
                self.poke_cooldown_ms = POKE_COOLDOWN_MS;
            }
            started |= self.play(&[Primitive::React], AnimationSource::UserInvoked);
        }
        // Every way the user reaches for the sprite addresses the Director
        // here and only here. A Poke counts once settled: on its own tick it
        // may be the first half of a Summon.
        // A pickup does not address the Director: dragging her around is
        // not a poke, and must not make her react or speak. Only a settled
        // click (or a throw, summon or menu) does.
        addressed |= snapshot.poke_settled
            || thrown_now
            || snapshot
                .verbs
                .iter()
                .any(|verb| matches!(verb, Verb::Summon | Verb::Menu));

        // One cue a tick: a hand transition, else a click verb, else a started
        // digit Animation, else a possession edge, which waits for a free tick.
        // Menu repeats every held tick like Grab, so it cues on the press edge.
        let menu_now = snapshot.verbs.iter().any(|verb| matches!(verb, Verb::Menu));
        let cue = cue
            .or_else(|| {
                snapshot
                    .verbs
                    .iter()
                    .find_map(|verb| match Cue::of_verb(verb) {
                        Some(Cue::Menu) if self.menu_held => None,
                        other => other,
                    })
            })
            .or(digit_started.then_some(Cue::Poke))
            .or_else(|| self.possession_cue.take());
        self.menu_held = menu_now;

        // Nothing left on screen, and the awake clock has run out. An
        // idle-gesture still in its pass waits until the pass ends.
        let was_asleep = self.state == State::Asleep;
        if self.ready_to_sleep() {
            self.state = State::Asleep;
        }
        if self.state == State::Asleep && !was_asleep {
            self.asleep_left_ms = self.roll_seconds(self.sleep_for_s);
        }

        // A Behavior is drawn over whatever the sprite is doing, so a Poke
        // shows even mid-fall. It changes nothing about where the sprite is.
        // Advance the idle machine before the family is published: a gesture
        // that ends this tick may start the proposal it was holding.
        let was_own = self.own_idle.is_on();
        if self.animation_name(snapshot) == "idle" && self.uses_own_idle() {
            if !was_own {
                self.begin_loop();
            }
            self.advance_own_idle(snapshot.elapsed_ms);
        }
        if let Some(name) = self.latched_behavior.take() {
            behavior = Some(name);
            started = true;
        }
        if let Some(name) = self.latched_refusal.take() {
            refused = Some(name);
        }

        let (animation, animation_source) = self.select_animation(snapshot);
        // One draw per family, not per Primitive turn, or a 600ms Idle would
        // flicker animations. The Engine's own idle names its member on the beat.
        let engine_idle = animation == "idle" && self.uses_own_idle();
        let behavior_idle =
            animation == "idle" && self.on_screen() == Some(Primitive::Idle) && !self.idle_typed();
        let new_family = animation != self.animation;
        if new_family {
            self.animation = animation;
            if !engine_idle {
                self.variant_draw = self.variants.draw();
            }
        } else if behavior_idle && was_own {
            // The machine may be mid-gesture. The Behavior draws once here,
            // from the loop member's first frame.
            self.variant_draw = self.variants.draw();
            self.animation_ms = 0;
        }

        // `react` is `loop = once`, so a second Poke restarts its clock or
        // shows nothing. `land` re-enters by a fall, a change of name. The rest
        // keep their clock, or each turn draws only the animation's first 600ms.
        let startled = self.on_screen() == Some(Primitive::React);
        // A paused climb holds one pose rather than climbing in place.
        // A gesture step starts at its first frame, then the clock runs.
        if self.playing_gesture().is_some() && started {
            self.leave_own_idle();
            self.animation_ms = 0;
        } else if engine_idle {
            // `advance_own_idle` already moved `animation_ms`.
        } else if new_family || (started && startled) {
            self.leave_own_idle();
            self.animation_ms = 0;
        } else if animation != "climb" || self.climb_speed(snapshot) != 0.0 {
            self.leave_own_idle();
            self.animation_ms = self.animation_ms.saturating_add(snapshot.elapsed_ms);
        } else {
            self.leave_own_idle();
        }

        self.previous_windows.clone_from(&snapshot.windows);
        self.move_reach = standing_reach(self.position, self.state, snapshot);
        self.previous_position = self.position;
        self.last_poll_generation = snapshot.poll_generation;
        if matches!(self.state, State::Perched | State::Asleep) {
            if let Some(perch) = perch_at(self.position, &snapshot.windows) {
                self.last_perch = Some(perch);
                self.hold_offset_x = self.position.x - perch.rect.x;
            }
        } else {
            self.rest_perch();
            self.last_perch = None;
            self.hold_offset_x = 0.0;
        }

        let playing_gesture = self.playing_gesture().map(str::to_string);
        Frame {
            position: self.position,
            velocity: self.velocity,
            state: self.state,
            animation: self.animation,
            animation_source,
            animation_ms: self.animation_ms,
            variant_draw: self.variant_draw,
            idle_beat: self.own_idle.beat(),
            // The line is its proposal's whether or not the Behavior won the
            // screen: dialogue moves nothing, so nothing gates it.
            dialogue: snapshot.proposal.as_ref().and_then(|proposal| {
                proposal.dialogue.clone().map(|text| Dialogue {
                    text,
                    source: proposal.source,
                })
            }),
            behavior,
            digit,
            playing_behavior: self.playing_behavior().map(str::to_string),
            playing_primitive: self.on_screen(),
            playing_gesture,
            riding: self.riding,
            facing: self.facing,
            addressed,
            cue,
            contact: ripple,
            refused,
            charge: snapshot
                .possession
                .charging
                .filter(|_| self.possessed)
                .map(Charge::fraction),
            possessed: self.possessed,
        }
    }

    /// Apply this tick's keys to a possessed sprite, true when Space launched
    /// it. A launch plays Jump the way a proposal does, so the flight, `land`
    /// and the drop Cue are every fall's. In hand the keys do nothing.
    fn apply_possession(&mut self, state: State, snapshot: &WorldSnapshot) -> bool {
        let on_feet = matches!(state, State::Grounded | State::Perched);
        let climbing = state == State::Climbing;
        if !on_feet && !climbing && !(state == State::Falling && self.steering) {
            return false;
        }

        let heading = snapshot.possession.walk.map(|walk| match walk {
            Walk::Left => -1.0,
            Walk::Right => 1.0,
        });
        if climbing {
            // A climber faces its wall. An arrow away lets go and Space jumps
            // off, and either one leaves the wall at a walk.
            let away = -self.facing;
            if heading == Some(away) || snapshot.possession.launch.is_some() {
                self.velocity.x = away * POSSESSED_WALK_SPEED;
            }
        } else {
            if let Some(heading) = heading {
                self.facing = heading;
            }
            // Into the outermost edge the walk stops where a standing sprite
            // shows whole, rather than walking off and catching the wall.
            self.velocity.x = match heading {
                Some(heading) if !edge_ahead(self.position.x, heading, snapshot) => {
                    heading * POSSESSED_WALK_SPEED
                }
                _ => 0.0,
            };
        }

        let Some(charge) = snapshot.possession.launch else {
            return false;
        };
        if !(on_feet || climbing) || !self.play(&[Primitive::Jump], AnimationSource::UserInvoked) {
            return false;
        }
        let speed = self.launch_speed(charge, snapshot);
        self.velocity.y = -speed;
        // `jump` holds the screen for the rise and `fall` takes over at the
        // apex, where the upward speed runs out.
        self.primitive_ms = (speed / self.gravity * 1000.0).ceil() as u32;
        self.release_cue = Some(Cue::Drop);
        true
    }
}

#[cfg(test)]
mod tests;
