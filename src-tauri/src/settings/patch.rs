//! A Settings patch: the fields one apply changes, and the Settings draft that
//! becomes one.

use super::view::{RowValue, SettingsView};
use super::{form, ChatAppearance, Hotkey};
use crate::model;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// One Apply. A field left `None` is not a change, in a group or beside one.
/// Spawn and Dismiss stay `SettingsOp`s.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct SettingsPatch {
    pub roster: RosterPatch,
    pub completer: CompleterPatch,
    pub presence: PresencePatch,
    pub do_not_disturb: Option<bool>,
    pub sound: Option<bool>,
    pub launch_at_login: Option<bool>,
    pub trace_frames: Option<bool>,
    pub trace_hittest: Option<bool>,
    pub trace_director: Option<bool>,
    pub trace_engine: Option<bool>,
    pub trace_bubble: Option<bool>,
    pub capturable: Option<bool>,
    #[serde(default)]
    pub screen_peek: Option<bool>,
    #[serde(default)]
    pub use_accessibility: Option<bool>,
    #[serde(default)]
    pub use_window_names: Option<bool>,
    pub use_input_monitoring: Option<bool>,
    pub caffeinate_display: Option<bool>,
    pub caffeinate_idle: Option<bool>,
    pub caffeinate_disk: Option<bool>,
    pub caffeinate_system: Option<bool>,
    /// Throw the conversation in flight away and open a fresh one on the same
    /// Completer. Not a file field: a session boundary is a moment, not a
    /// setting.
    #[serde(default)]
    pub new_session: bool,
    pub chat_ui: Option<String>,
    pub chat_appearance: Option<ChatAppearance>,
    pub hover_delay_ms: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
}

/// The Character every Instance switches to.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct RosterPatch {
    pub character: Option<String>,
}

/// HTTP knobs, Harness launch, and the proactive switch, in one Apply.
#[derive(Clone, Default, Deserialize, PartialEq)]
pub struct CompleterPatch {
    pub director_enabled: Option<bool>,
    pub proactive_wakes: Option<bool>,
    pub director_base_url: Option<String>,
    pub director_model: Option<String>,
    pub director_timeout_secs: Option<String>,
    pub director_max_tokens: Option<String>,
    pub director_reasoning_effort: Option<String>,
    pub director_wake_secs: Option<String>,
    /// Present so callers can write the store; `Settings::apply` ignores it
    /// because the key is not a file field.
    pub director_api_key: Option<String>,
    pub director_blank: Option<bool>,
    pub harness: Option<String>,
    pub harness_command: Option<String>,
    pub harness_auth_retry_secs: Option<String>,
    pub harness_turn_timeout_secs: Option<String>,
    pub harness_cwd: Option<String>,
    pub mcp_bin: Option<String>,
    pub byo_harness: Option<String>,
    #[serde(default)]
    pub pi_project_mcp: Option<bool>,
    #[serde(default)]
    pub harness_memory: Option<bool>,
}

/// Whether the sprite is shown, and which applications hide it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct PresencePatch {
    pub hidden: Option<bool>,
    pub hide_in_fullscreen: Option<bool>,
    pub hide_hotkey: Option<Hotkey>,
    pub excluded_applications: Option<Vec<String>>,
}

/// A boolean field of `SettingsPatch`, as the form row writing it names it. An
/// enum rather than a `&str`, so a row cannot name a field no setter knows and
/// write nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum BoolField {
    DirectorEnabled,
    ProactiveWakes,
    DoNotDisturb,
    Sound,
    Hidden,
    HideInFullscreen,
    LaunchAtLogin,
    TraceFrames,
    TraceHittest,
    TraceDirector,
    TraceEngine,
    DirectorBlank,
    /// Apply writes the project `.mcp.json` when Pi is the Harness. Default on.
    PiProjectMcp,
    /// The Harness keeps its own memory. Default on; read on the next attach.
    HarnessMemory,
    /// Capture exclusion, through platform APIs on macOS and Windows. Linux has
    /// no exclusion API (ADR-0024), but the row is present and the patch field
    /// is ungated.
    Capturable,
    /// The adapter's scheduled screen peeks. Default on; the adapter
    /// re-reads the file field every round.
    ScreenPeek,
    // The consent rows. All three platforms offer WindowNames; Accessibility is
    // macOS only. The patch fields are not gated; the file carries them.
    #[cfg(target_os = "macos")]
    UseAccessibility,
    UseWindowNames,
    /// The idle event tap, which macOS alone has a grant to ask for.
    #[cfg(target_os = "macos")]
    UseInputMonitoring,
    /// Caffeinate flags. Only macOS draws Disk.
    CaffeinateDisplay,
    CaffeinateIdle,
    #[cfg(target_os = "macos")]
    CaffeinateDisk,
    CaffeinateSystem,
}

/// A text field of `SettingsPatch`, typed for the reason `BoolField` is. No
/// `hide_hotkey`: its row is an `InspectBlock` that writes nothing, since a
/// text field is not a key recorder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum TextField {
    Character,
    DirectorBaseUrl,
    DirectorModel,
    DirectorTimeoutSecs,
    DirectorMaxTokens,
    DirectorReasoningEffort,
    DirectorWakeSecs,
    DirectorApiKey,
    /// The Completer source popup. Written as a title and stored as the value
    /// `FIDGET_HARNESS` would take; `form::harness_choice` is the one place
    /// that translates.
    Harness,
    HarnessCommand,
    HarnessAuthRetrySecs,
    HarnessTurnTimeoutSecs,
    /// Which Harness the registration box is written for. A view preference
    /// and nothing else: no launch reads it.
    ByoHarness,
    McpBin,
    HarnessCwd,
    ExcludedApplications,
    ChatUI,
    ChatAppearance,
    HoverDelayMs,
    Language,
}

impl SettingsPatch {
    /// Write the boolean field a checkbox declares. The one place a row's field
    /// becomes a patch; a `BoolField` this match does not cover is a compile
    /// error.
    pub fn set_bool(&mut self, field: BoolField, value: bool) {
        match field {
            BoolField::DirectorEnabled => self.completer.director_enabled = Some(value),
            BoolField::ProactiveWakes => self.completer.proactive_wakes = Some(value),
            BoolField::DoNotDisturb => self.do_not_disturb = Some(value),
            BoolField::Sound => self.sound = Some(value),
            BoolField::Hidden => self.presence.hidden = Some(value),
            BoolField::HideInFullscreen => self.presence.hide_in_fullscreen = Some(value),
            BoolField::LaunchAtLogin => self.launch_at_login = Some(value),
            BoolField::TraceFrames => self.trace_frames = Some(value),
            BoolField::TraceHittest => self.trace_hittest = Some(value),
            BoolField::TraceDirector => self.trace_director = Some(value),
            BoolField::TraceEngine => self.trace_engine = Some(value),
            BoolField::DirectorBlank => self.completer.director_blank = Some(value),
            BoolField::PiProjectMcp => self.completer.pi_project_mcp = Some(value),
            BoolField::HarnessMemory => self.completer.harness_memory = Some(value),
            BoolField::Capturable => self.capturable = Some(value),
            BoolField::ScreenPeek => self.screen_peek = Some(value),
            #[cfg(target_os = "macos")]
            BoolField::UseAccessibility => self.use_accessibility = Some(value),
            BoolField::UseWindowNames => self.use_window_names = Some(value),
            #[cfg(target_os = "macos")]
            BoolField::UseInputMonitoring => self.use_input_monitoring = Some(value),
            BoolField::CaffeinateDisplay => self.caffeinate_display = Some(value),
            BoolField::CaffeinateIdle => self.caffeinate_idle = Some(value),
            #[cfg(target_os = "macos")]
            BoolField::CaffeinateDisk => self.caffeinate_disk = Some(value),
            BoolField::CaffeinateSystem => self.caffeinate_system = Some(value),
        }
    }

    /// Write the text field a row declares, and say whether it took the value.
    /// False only for a blank API key, which `key_was_typed` treats as an
    /// untouched field.
    pub fn set_text(&mut self, field: TextField, value: &str) -> bool {
        match field {
            TextField::Character => self.roster.character = Some(value.to_string()),
            TextField::DirectorBaseUrl => {
                self.completer.director_base_url = Some(value.to_string())
            }
            TextField::DirectorModel => self.completer.director_model = Some(value.to_string()),
            TextField::DirectorTimeoutSecs => {
                self.completer.director_timeout_secs = Some(value.to_string())
            }
            TextField::DirectorMaxTokens => {
                self.completer.director_max_tokens = Some(value.to_string())
            }
            // Trimmed, not validated: a stray space around `high` is a typo,
            // but `high` itself is only the user's host's business.
            TextField::DirectorReasoningEffort => {
                self.completer.director_reasoning_effort = Some(value.trim().to_string())
            }
            TextField::DirectorWakeSecs => {
                self.completer.director_wake_secs = Some(value.to_string())
            }
            // The popup hands over its title; the file keeps the value
            // `harness::launch` reads, so Off is blank and Custom is `custom`.
            TextField::Harness => self.completer.harness = Some(form::harness_choice(value)),
            TextField::HarnessCommand => {
                self.completer.harness_command = Some(value.trim().to_string())
            }
            TextField::HarnessAuthRetrySecs => {
                self.completer.harness_auth_retry_secs = Some(value.to_string())
            }
            TextField::HarnessTurnTimeoutSecs => {
                self.completer.harness_turn_timeout_secs = Some(value.to_string())
            }
            // Trimmed like the command line beside it: a path pasted out of a
            // terminal carries the space that follows it.
            TextField::ByoHarness => self.completer.byo_harness = Some(value.trim().to_string()),
            TextField::McpBin => self.completer.mcp_bin = Some(value.trim().to_string()),
            TextField::HarnessCwd => self.completer.harness_cwd = Some(value.trim().to_string()),
            TextField::DirectorApiKey if key_was_typed(value) => {
                self.completer.director_api_key = Some(value.to_string())
            }
            TextField::DirectorApiKey => return false,
            // One name per line, the shape both windows' multiline field holds.
            TextField::ExcludedApplications => {
                self.presence.excluded_applications =
                    Some(value.lines().map(|line| line.trim().to_string()).collect())
            }
            TextField::ChatUI => self.chat_ui = Some(form::chat_ui_choice(value)),
            TextField::ChatAppearance => {
                self.chat_appearance = Some(ChatAppearance::from_title(value))
            }
            TextField::HoverDelayMs => self.hover_delay_ms = Some(value.to_string()),
            TextField::Language => self.language = Some(form::language_choice(value)),
        }
        true
    }
}

/// A custom command line as a log may carry it: the program and the argument
/// count. A flag can hold a Harness credential, which is never logged or
/// fingerprinted; the program name is a binary, so it cannot be one.
fn command_line_debug(line: &str) -> String {
    let mut words = line.split_whitespace();
    match words.next() {
        None => String::new(),
        Some(program) => format!("{program} +{} arg(s)", words.count()),
    }
}

impl fmt::Debug for CompleterPatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompleterPatch")
            .field("director_enabled", &self.director_enabled)
            .field("proactive_wakes", &self.proactive_wakes)
            .field("director_base_url", &self.director_base_url)
            .field("director_model", &self.director_model)
            .field("director_timeout_secs", &self.director_timeout_secs)
            .field("director_max_tokens", &self.director_max_tokens)
            .field("director_reasoning_effort", &self.director_reasoning_effort)
            .field("director_wake_secs", &self.director_wake_secs)
            .field(
                "director_api_key",
                &self.director_api_key.as_deref().map(model::key_fingerprint),
            )
            .field("director_blank", &self.director_blank)
            .field("harness", &self.harness)
            .field(
                "harness_command",
                &self.harness_command.as_deref().map(command_line_debug),
            )
            .field("harness_auth_retry_secs", &self.harness_auth_retry_secs)
            .field("harness_turn_timeout_secs", &self.harness_turn_timeout_secs)
            .field("harness_cwd", &self.harness_cwd)
            .field("mcp_bin", &self.mcp_bin)
            .field("byo_harness", &self.byo_harness)
            .field("pi_project_mcp", &self.pi_project_mcp)
            .field("harness_memory", &self.harness_memory)
            .finish()
    }
}

/// Whether what a secure field holds is a key somebody typed. Both windows
/// leave the field blank on refresh, and empty reaching `write_director_key`
/// deletes the stored key, so a blur over an untouched field is not an edit.
fn key_was_typed(text: &str) -> bool {
    model::trim_key(text).is_some()
}

/// The AI tab's batched rows as the page drew them at Apply, by row id and in
/// the shapes `row_values` hands the page. A row it did not send reads as live.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct DraftRows {
    #[serde(flatten)]
    pub values: BTreeMap<String, RowValue>,
    /// Clear key draws a blank field, and a blank key field is an untouched
    /// one, so the staged delete crosses as its own flag.
    #[serde(default)]
    pub clear_key: bool,
}

/// What the page drew, read against the description it drew from.
pub struct AiDraft<'a> {
    pub rows: DraftRows,
    pub description: &'a form::FormDescription,
}

impl<'a> AiDraft<'a> {
    /// The AI tab as live state draws it: nothing staged.
    pub fn live(description: &'a form::FormDescription) -> Self {
        Self {
            rows: DraftRows::default(),
            description,
        }
    }

    /// The changed AI values Apply sends, or `None` when clean. A frozen row
    /// never applies: `model::resolve` gives the exported variable the last
    /// word. `set_text` refuses a blank key, so a typed key beats a staged
    /// clear.
    pub fn patch(&self, view: &SettingsView) -> Option<SettingsPatch> {
        let live = view.row_values();
        let description = self.description;
        let mut patch = SettingsPatch::default();
        for (id, value) in &self.rows.values {
            if !description.batched(id) || description.frozen(id) || live.get(id) == Some(value) {
                continue;
            }
            match value {
                RowValue::Bool(on) => {
                    if let Some(field) = description.bool_write(id) {
                        patch.set_bool(field, *on);
                    }
                }
                RowValue::Text(text) => {
                    if let Some(field) = description.text_write(id) {
                        patch.set_text(field, text);
                    }
                }
                RowValue::Instances(_) => {}
            }
        }
        // Nothing stored is nothing to delete, so that clear is not an edit.
        if self.rows.clear_key
            && patch.completer.director_api_key.is_none()
            && !description.frozen(form::DIRECTOR_API_KEY_ID)
            && view.clear_key_enabled()
        {
            patch.completer.director_api_key = Some(String::new());
        }
        (patch != SettingsPatch::default()).then_some(patch)
    }
}

#[cfg(test)]
impl<'a> AiDraft<'a> {
    /// The draft for `rows`, parsed the way Apply's payload is.
    pub fn drawn(description: &'a form::FormDescription, rows: serde_json::Value) -> Self {
        Self {
            rows: serde_json::from_value(rows).expect("the page's draft"),
            description,
        }
    }
}

#[cfg(test)]
mod tests;
