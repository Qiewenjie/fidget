//! The user's standing choices, as a file they own.
//!
//! Settings is how the user reaches the Director, hide rules, and launch
//! without finding the sprite. The document is JSON so a hand-edit is a text
//! editor. Missing keys take their defaults, so an older file keeps working
//! when a field is added.

pub mod controller;
pub mod form;
mod patch;
mod session;
mod view;

#[cfg(test)]
pub use patch::CompleterPatch;
pub use patch::{AiDraft, DraftRows};
pub use patch::{BoolField, SettingsPatch, TextField};
#[cfg(test)]
pub(crate) use session::apply_with_store;
pub(crate) use session::restore_failed;
pub use session::{director_settings, SettingsOp, SettingsSession};
pub use view::{byo_rows, InstanceRow, RowValue, SettingsView};

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(test)]
use std::thread;
#[cfg(test)]
use std::time::Duration;

use fidget_core::roster::InstanceSpec;
use fidget_core::visibility::HideRules;
use serde::de::{self, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};

use crate::consent::CapabilityId;

/// Light or dark for Chat, or follow the computer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatAppearance {
    #[default]
    System,
    Light,
    Dark,
}

impl ChatAppearance {
    pub fn title(self) -> &'static str {
        match self {
            Self::System => "跟随系统",
            Self::Light => "浅色",
            Self::Dark => "深色",
        }
    }

    pub fn from_title(title: &str) -> Self {
        match title.trim().to_ascii_lowercase().as_str() {
            "light" | "浅色" => Self::Light,
            "dark" | "深色" => Self::Dark,
            _ => Self::System,
        }
    }
}

impl<'de> Deserialize<'de> for ChatAppearance {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ChatAppearanceVisitor)
    }
}

struct ChatAppearanceVisitor;

impl<'de> Visitor<'de> for ChatAppearanceVisitor {
    type Value = ChatAppearance;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("any JSON value")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        Ok(ChatAppearance::from_title(value))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
        self.visit_str(&value)
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Ok(ChatAppearance::System)
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Ok(ChatAppearance::System)
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Ok(ChatAppearance::System)
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Ok(ChatAppearance::System)
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(ChatAppearance::System)
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(ChatAppearance::System)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        Deserialize::deserialize(deserializer)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(ChatAppearance::System)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(ChatAppearance::System)
    }
}

/// The one settings file whose next save stalls. Every test that writes
/// settings goes through `save`, so a bare flag let a parallel test's save take
/// the stall and leave the waiting test deadlocked on the settings lock.
#[cfg(test)]
static SAVE_STALL: Mutex<Option<PathBuf>> = Mutex::new(None);
#[cfg(test)]
static SAVE_STALLING: AtomicBool = AtomicBool::new(false);
/// One writer of `settings.json`. Not the settings mutex: the frame loop takes
/// that every tick, and two flushes must not overwrite a newer edit with an
/// older snapshot.
fn settings_file() -> &'static Mutex<()> {
    static FILE: Mutex<()> = Mutex::new(());
    &FILE
}

/// Clone the live settings and write them. The caller must not hold `settings`.
pub(crate) fn flush_settings(settings: &Mutex<Settings>, path: &Path) -> io::Result<()> {
    let _file = settings_file()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let snapshot = settings
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    snapshot.save(path)
}

/// Write an owned snapshot. Startup uses this before the settings mutex exists.
pub(crate) fn write_settings_file(settings: &Settings, path: &Path) -> io::Result<()> {
    let _file = settings_file()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    settings.save(path)
}

/// Clone under the file lock, after the settings guard is gone. The frame loop
/// takes `settings` every tick, so the write cannot sit inside that guard.
fn save_after_release(settings: &Arc<Mutex<Settings>>, path: &Path) -> Result<(), String> {
    flush_settings(settings, path).map_err(|error| error.to_string())
}

impl Settings {
    /// Whether a frame may make a sound. Do Not Disturb is quiet but not gone,
    /// so it takes the audio cue and leaves the visual one; the webview is
    /// told, never works it out.
    pub fn sound_allowed(&self) -> bool {
        self.sound && !self.do_not_disturb
    }

    pub fn apply(&mut self, patch: SettingsPatch) {
        if let Some(value) = patch.completer.director_enabled {
            self.director_enabled = value;
        }
        if let Some(value) = patch.completer.proactive_wakes {
            self.proactive_wakes = value;
        }
        if let Some(value) = patch.do_not_disturb {
            if value != self.do_not_disturb && crate::dev_flags::TRACE_BUBBLE.is_on() {
                eprintln!("settings: dnd={}", if value { "on" } else { "off" });
            }
            self.do_not_disturb = value;
        }
        if let Some(value) = patch.sound {
            self.sound = value;
        }
        if let Some(value) = patch.presence.hidden {
            self.hidden = value;
        }
        if let Some(value) = patch.presence.hide_in_fullscreen {
            self.hide_in_fullscreen = value;
        }
        if let Some(value) = patch.presence.hide_hotkey {
            self.hide_hotkey = value;
        }
        if let Some(value) = patch.launch_at_login {
            self.launch_at_login = value;
        }
        if let Some(value) = patch.presence.excluded_applications {
            self.excluded_applications = value;
        }
        if let Some(value) = patch.roster.character {
            self.character = value;
        }
        if let Some(value) = patch.completer.director_base_url {
            self.director_base_url = value;
        }
        if let Some(value) = patch.completer.director_model {
            self.director_model = value;
        }
        if let Some(value) = patch.completer.director_timeout_secs {
            self.director_timeout_secs = value;
        }
        if let Some(value) = patch.completer.director_max_tokens {
            self.director_max_tokens = value;
        }
        if let Some(value) = patch.completer.director_reasoning_effort {
            self.director_reasoning_effort = value;
        }
        if let Some(value) = patch.completer.director_wake_secs {
            self.director_wake_secs = value;
        }
        if let Some(value) = patch.completer.harness {
            // A command line in the source field is drawn in the command-line
            // row, which writes the other field. Move it first, so picking the
            // Custom entry is not a silent Off.
            if let Some(line) = form::harness_command_line(&self.harness) {
                if self.harness_command.trim().is_empty() {
                    self.harness_command = line.to_string();
                }
            }
            self.harness = value;
        }
        if let Some(value) = patch.completer.harness_command {
            self.harness_command = value;
        }
        if let Some(value) = patch.completer.harness_auth_retry_secs {
            self.harness_auth_retry_secs = value;
        }
        if let Some(value) = patch.completer.harness_turn_timeout_secs {
            self.harness_turn_timeout_secs = value;
        }
        if let Some(value) = patch.completer.byo_harness {
            self.byo_harness = value;
        }
        if let Some(value) = patch.completer.mcp_bin {
            self.mcp_bin = value;
        }
        if let Some(value) = patch.completer.harness_cwd {
            self.harness_cwd = value;
        }
        if let Some(value) = patch.hover_delay_ms {
            self.hover_delay_ms = value;
        }
        if let Some(value) = patch.trace_frames {
            self.trace_frames = value;
        }
        if let Some(value) = patch.trace_hittest {
            self.trace_hittest = value;
        }
        if let Some(value) = patch.trace_director {
            self.trace_director = value;
        }
        if let Some(value) = patch.trace_engine {
            self.trace_engine = value;
        }
        if let Some(value) = patch.trace_bubble {
            self.trace_bubble = value;
        }
        if let Some(value) = patch.completer.director_blank {
            self.director_blank = value;
        }
        if let Some(value) = patch.completer.pi_project_mcp {
            self.pi_project_mcp = value;
        }
        if let Some(value) = patch.completer.harness_memory {
            self.harness_memory = value;
        }
        if let Some(value) = patch.capturable {
            self.capturable = value;
        }
        if let Some(value) = patch.screen_peek {
            self.screen_peek = value;
        }
        if let Some(value) = patch.use_accessibility {
            self.use_accessibility = value;
        }
        if let Some(value) = patch.use_window_names {
            self.use_window_names = value;
        }
        if let Some(value) = patch.use_input_monitoring {
            self.use_input_monitoring = value;
        }
        // An empty flag set is not saved, because caffeinate needs at least one.
        let next = [
            patch.caffeinate_display.unwrap_or(self.caffeinate_display),
            patch.caffeinate_idle.unwrap_or(self.caffeinate_idle),
            patch.caffeinate_disk.unwrap_or(self.caffeinate_disk),
            patch.caffeinate_system.unwrap_or(self.caffeinate_system),
        ];
        if caffeinate_flags(next[0], next[1], next[2], next[3]).is_ok() {
            [
                self.caffeinate_display,
                self.caffeinate_idle,
                self.caffeinate_disk,
                self.caffeinate_system,
            ] = next;
        }
        if let Some(value) = patch.chat_ui {
            self.chat_ui = value;
        }
        if let Some(value) = patch.chat_appearance {
            self.chat_appearance = value;
        }
        if let Some(value) = patch.language {
            self.language = value;
        }
        // director_api_key is intentionally ignored: the key lives in the
        // secret store, never in the JSON document.
    }

    /// What `harness::from_settings` reads from the two source rows, in
    /// `FIDGET_HARNESS` grammar: the command line under `custom`, else the
    /// preset; `None` for Off or blank.
    pub fn harness_source(&self) -> Option<String> {
        match self.harness.trim() {
            "" => None,
            form::HARNESS_CUSTOM_VALUE => {
                Some(self.harness_command.trim().to_string()).filter(|line| !line.is_empty())
            }
            preset => Some(preset.to_string()),
        }
    }

    pub fn wants_consent(&self, id: CapabilityId) -> bool {
        match id {
            #[cfg(target_os = "macos")]
            CapabilityId::Accessibility => self.use_accessibility,
            CapabilityId::WindowNames => self.use_window_names,
            #[cfg(target_os = "macos")]
            CapabilityId::InputMonitoring => self.use_input_monitoring,
        }
    }
}

/// The default hide hotkey. Three modifiers, because a global shortcut is taken
/// from every app and B alone belongs to most.
pub const DEFAULT_HIDE_HOTKEY: Hotkey = Hotkey {
    control: true,
    option: true,
    shift: false,
    command: true,
    key: 'B',
};

fn default_true() -> bool {
    true
}

/// Everything settings owns. Defaults are the v1 first-run answers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Session Director on. Off leaves Static weights running the life.
    pub director_enabled: bool,
    /// Proactive session wakes. Off keeps the Director for Poke and Summon.
    pub proactive_wakes: bool,
    /// Quiet: on screen, not starting things. Persists so a restart stays quiet.
    pub do_not_disturb: bool,
    /// The cues a gesture plays are heard, not only seen.
    pub sound: bool,
    /// Off screen, same flag the hotkey flips.
    pub hidden: bool,
    /// Fade away when a fullscreen application is frontmost.
    pub hide_in_fullscreen: bool,
    /// The global shortcut that toggles Go-away.
    pub hide_hotkey: Hotkey,
    pub launch_at_login: bool,
    pub excluded_applications: Vec<String>,
    /// Last chosen Character Package. Empty means the loader's default.
    pub character: String,
    /// Instances to spawn on launch. Empty means the one character first-run runs.
    pub instances: Vec<InstanceSpec>,
    /// Empty means unset — Completer resolution falls through to env then defaults.
    pub director_base_url: String,
    /// Empty means unset — Completer resolution falls through to env then defaults.
    pub director_model: String,
    /// Model API timeout, in seconds. Empty means unset, as on the two above.
    /// A Harness turn is `harness_turn_timeout_secs`.
    pub director_timeout_secs: String,
    /// Turn ceiling, in tokens. Empty means unset, as on the two above.
    pub director_max_tokens: String,
    /// How hard to ask the Completer to think. Empty means unset: the Model
    /// API omits the field, and a Harness does not call `session/set_config_option`.
    pub director_reasoning_effort: String,
    /// First ambient wait, in seconds. Empty means unset, and leaves
    /// `Pace::FIRST`. The Character's `model_base` and `model_power` grow the
    /// wait from here; this is only where it starts.
    pub director_wake_secs: String,
    /// Which Harness is the Completer, in `FIDGET_HARNESS` values: empty, a
    /// preset, or `custom` (see `harness_command`). The variable outranks it.
    pub harness: String,
    /// The command line `custom` runs, split on whitespace as the variable's
    /// own value is. Kept when a preset is picked, so coming back to Custom
    /// does not lose what was typed.
    pub harness_command: String,
    /// Seconds an unauthenticated Harness waits before `session/new` is
    /// retried. Empty keeps `harness::AUTH_RETRY`. Read when a Session is
    /// built, so it lands on the next attach.
    pub harness_auth_retry_secs: String,
    /// How long a Harness `session/prompt` may run, in seconds. Empty means
    /// unset, and leaves `harness::TURN_TIMEOUT`. Not the Model API field.
    pub harness_turn_timeout_secs: String,
    /// Which Harness the AI tab's registration box is written for. A view
    /// preference kept across launches; blank rests on the first
    /// `form::HARNESS_PRESETS` name, and nothing else reads it.
    pub byo_harness: String,
    /// Where the stdio MCP server binary is. Empty means beside the app, then
    /// the app binary's own `--mcp-stdio`. For power users and CI,
    /// which is why it is a Development row and not a Director one.
    pub mcp_bin: String,
    /// ACP cwd / spawn dir. Empty is the data folder. Session file and Action
    /// Log stay in the data folder.
    pub harness_cwd: String,
    /// How long the pointer rests on the Character before the quick message
    /// pill opens, in ms. Empty means unset, and leaves `HOVER_DELAY_MS`.
    /// Every frame carries it, so a change lands on the next hover.
    pub hover_delay_ms: String,
    /// Apply writes the project `.mcp.json` when the attached Harness is Pi.
    /// On, including for a file that predates the field.
    #[serde(default = "default_true")]
    pub pi_project_mcp: bool,
    /// "Use harness memory": the Harness's own memory, on where it can
    /// be and off where it can be turned off. On for a file that predates it.
    #[serde(default = "default_true")]
    pub harness_memory: bool,
    /// Development switches. Off is the shipped answer for all of them; see
    /// `dev_flags`, which holds the live value each read site loads.
    pub trace_frames: bool,
    pub trace_hittest: bool,
    pub trace_director: bool,
    pub trace_engine: bool,
    pub trace_bubble: bool,
    /// Blank-AI mode: built-in prompt layers emptied, Instance Prompt kept.
    pub director_blank: bool,
    /// Appear in screenshots and screen shares. True (default) means the fidget
    /// is capturable; false excludes it. macOS and Windows read it; the field
    /// is unconditional so the document round-trips on every platform.
    pub capturable: bool,
    /// The adapter may look at the screen on its own schedule and answer in
    /// a bubble. The adapter re-reads this field every round, so turning it
    /// off here stops the next peek; on for a file that predates the field.
    #[serde(default = "default_true")]
    pub screen_peek: bool,
    /// Use Accessibility where the OS has granted it. Off does not revoke TCC.
    pub use_accessibility: bool,
    /// Use the window-names consent (ADR-0032) where the OS granted it: Screen
    /// Recording on macOS, ScreenCast portal on Wayland. Off does not revoke
    /// the grant.
    #[serde(default)]
    pub use_window_names: bool,
    /// Listen for mouse events so the frame loop can sleep while the desktop is
    /// idle. macOS alone acts on it; the field is unconditional so the
    /// document round-trips on every platform.
    #[serde(default)]
    pub use_input_monitoring: bool,
    /// `caffeinate -d`. A missing key reads as on, the default.
    #[serde(default = "default_true")]
    pub caffeinate_display: bool,
    /// `caffeinate -i`.
    #[serde(default = "default_true")]
    pub caffeinate_idle: bool,
    /// `caffeinate -m`.
    #[serde(default = "default_true")]
    pub caffeinate_disk: bool,
    /// `caffeinate -s`.
    #[serde(default = "default_true")]
    pub caffeinate_system: bool,
    /// Whether the first-run gesture tour has been shown. Once only, persisted
    /// per-app rather than per-Instance: a second fidget spawned later sees
    /// this flag set.
    pub first_run_tour_shown: bool,
    /// The user dismissed the window-names notice. One dismissal is for good.
    /// No form row: the notice's own button writes it, and a file from before
    /// the field existed must still parse.
    #[serde(default)]
    pub names_hint_dismissed: bool,
    /// Which Chat UI design is selected: minimal, terminal, or glass.
    pub chat_ui: String,
    #[serde(default)]
    pub chat_appearance: ChatAppearance,
    /// Reply language code, or blank for the computer's preferred language.
    #[serde(default)]
    pub language: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            director_enabled: true,
            proactive_wakes: true,
            do_not_disturb: false,
            sound: true,
            hidden: false,
            hide_in_fullscreen: true,
            hide_hotkey: DEFAULT_HIDE_HOTKEY,
            launch_at_login: false,
            excluded_applications: Vec::new(),
            character: String::new(),
            instances: Vec::new(),
            director_base_url: String::new(),
            director_model: String::new(),
            director_timeout_secs: String::new(),
            director_max_tokens: String::new(),
            director_reasoning_effort: String::new(),
            director_wake_secs: String::new(),
            harness: String::new(),
            harness_command: String::new(),
            harness_auth_retry_secs: String::new(),
            harness_turn_timeout_secs: String::new(),
            byo_harness: String::new(),
            mcp_bin: String::new(),
            harness_cwd: String::new(),
            hover_delay_ms: String::new(),
            pi_project_mcp: true,
            harness_memory: true,
            trace_frames: false,
            trace_hittest: false,
            trace_director: false,
            trace_engine: false,
            trace_bubble: false,
            director_blank: false,
            capturable: true,
            screen_peek: true,
            use_accessibility: false,
            use_window_names: false,
            use_input_monitoring: false,
            caffeinate_display: true,
            caffeinate_idle: true,
            caffeinate_disk: true,
            caffeinate_system: true,
            first_run_tour_shown: false,
            names_hint_dismissed: false,
            chat_ui: "minimal".to_string(),
            chat_appearance: ChatAppearance::System,
            language: String::new(),
        }
    }
}

/// The flags the stored file and the form's view share. An empty set is `Err`.
fn caffeinate_flags(
    display: bool,
    idle: bool,
    disk: bool,
    system: bool,
) -> Result<fidget_core::caffeinate::Flags, fidget_core::caffeinate::Empty> {
    use fidget_core::caffeinate::{Flag, Flags};
    Flags::new(
        [
            (Flag::Display, display),
            (Flag::Idle, idle),
            // Only macOS has a disk assertion and draws the row, so elsewhere a
            // stored Disk cannot be the flag that keeps the set non-empty.
            (Flag::Disk, disk && cfg!(target_os = "macos")),
            (Flag::System, system),
        ]
        .into_iter()
        .filter_map(|(flag, on)| on.then_some(flag)),
    )
}

impl Settings {
    pub fn caffeinate_flags(
        &self,
    ) -> Result<fidget_core::caffeinate::Flags, fidget_core::caffeinate::Empty> {
        caffeinate_flags(
            self.caffeinate_display,
            self.caffeinate_idle,
            self.caffeinate_disk,
            self.caffeinate_system,
        )
    }

    /// Read the document at `path`. A missing or unparsable file is first-run
    /// defaults, so a typo in a hand-edit never costs the fidget its launch.
    pub fn load(path: &Path) -> Self {
        Self::load_launch(path).0
    }

    /// `load`, and whether this is a first launch: no file at `path` yet.
    /// Setup saves what this returns, so the check cannot land after that save.
    pub fn load_launch(path: &Path) -> (Self, bool) {
        match fs::read_to_string(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => (Self::default(), true),
            Err(_) => (Self::default(), false),
            Ok(text) => (serde_json::from_str(&text).unwrap_or_default(), false),
        }
    }

    /// First launch may write under an app-data dir that does not exist yet.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        #[cfg(test)]
        if SAVE_STALL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take_if(|stalled| stalled == path)
            .is_some()
        {
            SAVE_STALLING.store(true, Ordering::SeqCst);
            thread::sleep(Duration::from_secs(2));
            SAVE_STALLING.store(false, Ordering::SeqCst);
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // A save from a process whose in-memory copy predates an external
        // edit must not silently drop the wake interval back to the
        // two-minute default: an empty in-memory value keeps the file's.
        // Typing a new value still wins; only blank-over-set is refused.
        let mut merged;
        let to_write = if self.director_wake_secs.trim().is_empty() {
            match fs::read_to_string(path)
                .ok()
                .and_then(|text| serde_json::from_str::<Settings>(&text).ok())
            {
                Some(on_disk) if !on_disk.director_wake_secs.trim().is_empty() => {
                    merged = self.clone();
                    merged.director_wake_secs = on_disk.director_wake_secs;
                    &merged
                }
                _ => self,
            }
        } else {
            self
        };
        let text = serde_json::to_string_pretty(to_write)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        // Write beside then rename, so a concurrent reader never sees a
        // truncated document and falls back to defaults it then saves.
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, text)?;
        fs::rename(&tmp, path)
    }
}

/// Where settings lives, in the data folder the user owns.
pub fn settings_path(data_dir: &Path) -> PathBuf {
    data_dir.join("settings.json")
}

/// The modifiers and letter of the global hide shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hotkey {
    pub control: bool,
    pub option: bool,
    pub shift: bool,
    pub command: bool,
    pub key: char,
}

/// How the keyboard in front of a user names the modifier keys: a spelling, not
/// a second hotkey, since the plugin registers one binding. An argument, so a
/// Mac test can assert what Linux would read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModifierWords {
    Mac,
    Linux,
    Windows,
}

impl ModifierWords {
    /// The words this build's OS uses. X11 and Wayland both say Super.
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Mac
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    /// Control, Option and Command under these words. Shift is Shift
    /// everywhere, so it is not in the table.
    fn names(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Mac => ("Control", "Option", "Command"),
            Self::Linux => ("Ctrl", "Alt", "Super"),
            Self::Windows => ("Ctrl", "Alt", "Win"),
        }
    }
}

impl Hotkey {
    /// The configured chord, or the shipped default for an unsupported key.
    pub fn in_force(&self) -> &Self {
        if key_code_name(self.key).is_some() {
            self
        } else {
            &DEFAULT_HIDE_HOTKEY
        }
    }

    /// Print the chord in `words`, e.g. `Control-Option-Command-B` or
    /// `Ctrl-Alt-Super-B`.
    pub fn display(&self, words: ModifierWords) -> String {
        let hotkey = self.in_force();
        let (control, option, command) = words.names();
        let mut parts = Vec::with_capacity(5);
        if hotkey.control {
            parts.push(control);
        }
        if hotkey.option {
            parts.push(option);
        }
        if hotkey.shift {
            parts.push("Shift");
        }
        if hotkey.command {
            parts.push(command);
        }
        let letter = hotkey.key.to_ascii_uppercase().to_string();
        parts.push(&letter);
        parts.join("-")
    }
}

/// Flip Go-away and keep `Settings.hidden` on the same flag, so a restart or
/// a later patch cannot undo a hotkey hide the menu already persisted.
pub fn toggle_away(rules: &mut HideRules, settings: &mut Settings) {
    rules.toggle();
    settings.hidden = rules.is_away();
}

/// The shortcut plugin's `Code` name for a letter, e.g. `KeyH`. Letters only,
/// so a name the plugin cannot parse never silently becomes `KeyB`.
pub fn key_code_name(key: char) -> Option<String> {
    if key.is_ascii_alphabetic() {
        Some(format!("Key{}", key.to_ascii_uppercase()))
    } else {
        None
    }
}

#[cfg(test)]
mod tests;
