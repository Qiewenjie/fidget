//! The open Settings window's session: a patch applied to the Settings, the key
//! store and the running Completer.

use super::patch::SettingsPatch;
use super::view::{InstanceRow, SettingsView};
use super::{flush_settings, save_after_release, ChatAppearance, Hotkey, Settings};
use crate::consent::CapabilityId;
use crate::model::{DirectorInspect, DirectorSettings};
use crate::secrets::{SecretStore, DIRECTOR_API_KEY};
use crate::{consent, dev_flags, model};
use fidget_core::visibility::HideRules;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
#[cfg(test)]
use std::thread;
#[cfg(test)]
use std::time::Duration;
use tauri::AppHandle;

/// Work the settings window asks the frame loop to do.
#[derive(Clone, Debug)]
pub enum SettingsOp {
    Spawn {
        character: String,
        name: String,
    },
    Dismiss {
        id: String,
    },
    SwitchAll {
        character: String,
    },
    /// Completer target changed. Resolved off the frame thread so the loop
    /// never reads Keychain. Drops in-flight session history (ADR-0008).
    Retarget {
        settings: DirectorSettings,
        enabled: bool,
        proactive_allowed: bool,
        configured: bool,
        attached: crate::harness::Attached,
    },
    /// Director switch or Completer source changed: already-open Chat
    /// surfaces must re-run `attached()` from a full opening. Not a second
    /// session (ADR-0008).
    ReloadChat,
    /// Throw every live Instance's conversation away and open a fresh one. Not
    /// a Retarget: the Completer is rebuilt from the settings the loop already
    /// holds.
    NewSession,
    /// Chat UI selection changed: swap the root class on every chat surface.
    ChatUIChanged {
        chat_ui: String,
    },
    ChatAppearanceChanged {
        chat_appearance: ChatAppearance,
    },
}

/// Write the Director API key to the secret store, never to the settings file.
/// Empty after the env-key trim is delete, so a quoted blank never becomes a
/// Bearer of quotes.
fn write_director_key(store: &dyn SecretStore, patch: &SettingsPatch) -> Result<(), String> {
    match patch.completer.director_api_key.as_deref() {
        None => Ok(()),
        Some(value) => match model::trim_key(value) {
            Some(key) => store.set(DIRECTOR_API_KEY, &key),
            None => store.delete(DIRECTOR_API_KEY),
        },
    }
}

/// Env, then the file, then the store. The store is a Keychain dialog on macOS.
/// A store read error is `Err`, not Unset, or Retarget drops a remote Completer
/// to Static.
pub fn director_settings(
    settings: &Settings,
    secrets: &dyn SecretStore,
    _: crate::harness::Attached,
) -> Result<DirectorSettings, String> {
    resolve_director(settings, secrets, crate::harness::attached().is_some())
}

/// The test seam for `director_settings`. `harness::attach` holds its Session
/// in a process-wide slot for the app's lifetime, so a test that attached
/// one would decide the answer for every other test in the binary.
fn resolve_director(
    settings: &Settings,
    secrets: &dyn SecretStore,
    harness_attached: bool,
) -> Result<DirectorSettings, String> {
    let stored = if model::env_owns_key() || harness_attached {
        None
    } else {
        secrets.get(DIRECTOR_API_KEY)?
    };
    Ok(model::resolve(
        &settings.director_base_url,
        &settings.director_model,
        stored.as_deref(),
    ))
}

/// Fold a patch into `settings` and reseed the live development flags. A switch
/// is live state as well as a file field; both `apply` paths go through here,
/// so the test seam cannot pass while the seeding is gone.
fn apply_and_seed(settings: &mut Settings, patch: SettingsPatch) {
    settings.apply(patch);
    dev_flags::seed(settings);
}

#[cfg(test)]
static KEY_STALL: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
static KEY_STALLING: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
static RETARGET_STALL: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
static RETARGET_STALLING: AtomicBool = AtomicBool::new(false);

/// Keychain write, after a settings lock that is not held across the store.
/// A dialog or a slow store must not stall the frame loop.
fn write_key_off_the_settings_lock(
    settings: &Arc<Mutex<Settings>>,
    store: &dyn SecretStore,
    patch: &SettingsPatch,
) -> Result<(), String> {
    drop(settings.lock().map_err(|error| error.to_string())?);
    #[cfg(test)]
    if KEY_STALL.swap(false, Ordering::SeqCst) {
        KEY_STALLING.store(true, Ordering::SeqCst);
        thread::sleep(Duration::from_secs(2));
        KEY_STALLING.store(false, Ordering::SeqCst);
    }
    write_director_key(store, patch)
}

/// Keychain read for Retarget, same rule as the write: look, then let go,
/// then ask the store.
fn retarget_off_the_settings_lock(
    settings: &Arc<Mutex<Settings>>,
    snapshot: &Settings,
    store: &dyn SecretStore,
    attached: crate::harness::Attached,
) -> Result<SettingsOp, String> {
    drop(settings.lock().map_err(|error| error.to_string())?);
    #[cfg(test)]
    if RETARGET_STALL.swap(false, Ordering::SeqCst) {
        RETARGET_STALLING.store(true, Ordering::SeqCst);
        thread::sleep(Duration::from_secs(2));
        RETARGET_STALLING.store(false, Ordering::SeqCst);
    }
    retarget_payload(snapshot, store, attached)
}

/// Restore the values a Harness did not take, in memory and in the file, so a
/// restart does not bring them back. The wake that found the failure calls this
/// before it returns.
pub(crate) fn restore_failed(
    settings: &Arc<Mutex<Settings>>,
    path: &Path,
    failures: &[crate::harness::ConfigFailure],
) -> Result<(), String> {
    let mut live = settings.lock().map_err(|error| error.to_string())?;
    for failure in failures {
        match failure.field {
            crate::acp_wire::Field::Model => live.director_model = failure.restored.clone(),
            crate::acp_wire::Field::Effort => {
                live.director_reasoning_effort = failure.restored.clone();
            }
        }
    }
    dev_flags::seed(&live);
    drop(live);
    flush_settings(settings, path).map_err(|error| error.to_string())
}

/// The test seam for `SettingsSession::apply`, without the lock, the file and
/// the ops channel.
#[cfg(test)]
pub(crate) fn apply_with_store(
    settings: &mut Settings,
    store: &dyn SecretStore,
    patch: SettingsPatch,
) -> Result<(), String> {
    write_director_key(store, &patch)?;
    apply_and_seed(settings, patch);
    Ok(())
}

/// `Some` on the key always retargets: we cannot compare a secret to the
/// file. URL and model retarget only when the value actually changed — both
/// windows commit on every blur, an untouched field included.
fn completer_retargets(settings: &Settings, patch: &SettingsPatch) -> bool {
    patch.completer.director_api_key.is_some()
        || patch
            .completer
            .director_base_url
            .as_ref()
            .is_some_and(|url| url != &settings.director_base_url)
        || patch
            .completer
            .director_model
            .as_ref()
            .is_some_and(|model| model != &settings.director_model)
        // The timeout and the turn ceiling are baked into the Endpoint by
        // `model::endpoint_from`, so a change to either only reaches the
        // Director through a rebuild.
        || patch
            .completer
            .director_timeout_secs
            .as_ref()
            .is_some_and(|secs| secs != &settings.director_timeout_secs)
        || patch
            .completer
            .harness_turn_timeout_secs
            .as_ref()
            .is_some_and(|secs| secs != &settings.harness_turn_timeout_secs)
        || patch
            .completer
            .director_max_tokens
            .as_ref()
            .is_some_and(|cap| cap != &settings.director_max_tokens)
        // So is the reasoning effort, and the rebuild is also what puts
        // `Endpoint::takes_effort` back to optimistic, which is the whole of
        // that flag's reset path.
        || patch
            .completer
            .director_reasoning_effort
            .as_ref()
            .is_some_and(|effort| effort != &settings.director_reasoning_effort)
        // Blank-AI mode decides the opening turn, which a session gets once, so
        // the toggle rebuilds the Director rather than leave half a session
        // shaped by a Character.
        || patch
            .completer
            .director_blank
            .is_some_and(|blank| blank != settings.director_blank)
        // Every source change retargets: `harness::retarget` has moved the
        // handle before the payload is built, and `completer_from` reads the
        // moved one. The wake interval travels the same way, via
        // `model::config_from`.
        || patch
            .completer
            .director_wake_secs
            .as_ref()
            .is_some_and(|secs| secs != &settings.director_wake_secs)
        || harness_retargets(settings, patch)
}

/// Whether the Harness this process would spawn differs from the one it has, by
/// `Target` (Launch plus resolved cwd), not by the saved row, which
/// `FIDGET_HARNESS` can own. The `hermes` preset and a custom `hermes acp` are
/// one `Launch`, so neither respawns the other.
fn harness_retargets(settings: &Settings, patch: &SettingsPatch) -> bool {
    let source_changed = harness_source_changed(settings, patch);
    let cwd_raw_changed = patch
        .completer
        .harness_cwd
        .as_ref()
        .is_some_and(|cwd| cwd != &settings.harness_cwd);
    if !source_changed && !cwd_raw_changed {
        return false;
    }
    let mut next = settings.clone();
    next.apply(patch.clone());
    crate::harness::Target::from_settings(next.harness_source().as_deref(), &next.harness_cwd)
        != crate::harness::Target::from_settings(
            settings.harness_source().as_deref(),
            &settings.harness_cwd,
        )
}

/// Whether a saved Language edit changed the language the Director will ask for.
fn language_requires_new_session(
    language_patched: bool,
    previous: Option<&str>,
    current: Option<&str>,
) -> bool {
    language_patched && previous != current
}

/// Whether an open Chat surface must hear a new opening: a Director switch, a
/// source change, or any retarget, since the header names model and host. A key
/// or timeout change re-pushes an identical opening, because one rule is
/// cheaper than two.
fn chat_surface_reloads(settings: &Settings, patch: &SettingsPatch) -> bool {
    // A new session empties the transcript the surface is showing, and the
    // opening it draws over that is one the window only asked for once.
    patch.new_session
        || patch
            .completer
            .director_enabled
            .is_some_and(|on| on != settings.director_enabled)
        || harness_source_changed(settings, patch)
        || completer_retargets(settings, patch)
}

fn harness_source_changed(settings: &Settings, patch: &SettingsPatch) -> bool {
    if patch.completer.harness.is_none() && patch.completer.harness_command.is_none() {
        return false;
    }
    let mut next = settings.clone();
    next.apply(patch.clone());
    next.harness_source() != settings.harness_source()
}

/// Fingerprint plus an error string: a get `Err` is not Unset. Log like the
/// other store call sites so a locked Keychain is visible.
fn stored_key_status(store: &dyn SecretStore) -> (bool, String, String) {
    match store.get(DIRECTOR_API_KEY) {
        Ok(Some(key)) => (true, model::key_fingerprint(&key), String::new()),
        Ok(None) => (false, String::new(), String::new()),
        Err(why) => {
            eprintln!("director: secret store: {why}");
            (false, String::new(), why)
        }
    }
}

/// Resolve Director settings on the settings thread. The frame loop only applies them.
fn retarget_payload(
    settings: &Settings,
    store: &dyn SecretStore,
    attached: crate::harness::Attached,
) -> Result<SettingsOp, String> {
    let director = director_settings(settings, store, attached)?;
    let mut cfg = model::config_from(&director, attached);
    cfg.apply_switch(settings.director_enabled);
    Ok(SettingsOp::Retarget {
        settings: director,
        enabled: cfg.enabled,
        proactive_allowed: settings.proactive_wakes,
        configured: cfg.configured,
        attached,
    })
}

fn chat_appearance_op(before: ChatAppearance, patch: &SettingsPatch) -> Option<SettingsOp> {
    patch
        .chat_appearance
        .filter(|&next| next != before)
        .map(|chat_appearance| SettingsOp::ChatAppearanceChanged { chat_appearance })
}

/// Everything Settings needs to read and write.
pub struct SettingsSession {
    pub settings: Arc<Mutex<Settings>>,
    pub path: PathBuf,
    pub rules: Arc<Mutex<HideRules>>,
    pub inspect: Arc<Mutex<DirectorInspect>>,
    pub instances: Arc<Mutex<Vec<InstanceRow>>>,
    pub installed: Vec<String>,
    pub ops: mpsc::Sender<SettingsOp>,
    pub app: AppHandle,
    pub on_rebind: fn(&AppHandle, &Hotkey),
    pub secrets: Arc<dyn SecretStore>,
    /// Last successful store fingerprint. Become-key must not hit Keychain
    /// every focus; a failed read is not cached, so unlocking can recover.
    pub key_cache: Mutex<Option<(bool, String)>>,
    pub attached: crate::harness::Attached,
}

impl SettingsSession {
    pub fn view(&self) -> SettingsView {
        let settings = self
            .settings
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone());
        let instances = self
            .instances
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone());
        // The attachment is re-read here, as `chat_opening` does, rather than
        // taken from `inspect`: a login run mid-session leaves the
        // not-authenticated state, and nothing pushes that.
        let (last_payload, harness) = match self.inspect.lock() {
            Ok(mut inspect) => {
                inspect.harness = crate::harness::attached().map(|session| session.inspect());
                (inspect.last_payload.clone(), inspect.harness.clone())
            }
            Err(_) => (None, None),
        };
        SettingsView::from_parts(
            &settings,
            last_payload,
            self.installed.clone(),
            instances,
            self.key_status_for_view(),
            harness,
        )
    }

    /// Flip on: persist intent, then the system prompt if the OS has not
    /// granted yet. Flip off: persist intent and stop using the grant; the
    /// OS grant stays until Privacy & Security revokes it.
    pub fn enable_consent(&self, id: CapabilityId) {
        consent::enable(id, consent::live());
    }

    pub fn apply(&self, patch: SettingsPatch) -> Result<(), String> {
        let switching = patch.roster.character.clone();
        let rebind = patch.presence.hide_hotkey;
        let requested_new_session = patch.new_session;
        let launch_at_login = patch.launch_at_login;
        write_key_off_the_settings_lock(&self.settings, self.secrets.as_ref(), &patch)?;
        if let Some(raw) = patch.completer.director_api_key.as_deref() {
            self.remember_written_key(raw);
        }
        #[cfg(target_os = "macos")]
        let prompt_ax = patch.use_accessibility == Some(true);
        let prompt_wt = patch.use_window_names == Some(true);
        #[cfg(target_os = "macos")]
        let prompt_im = patch.use_input_monitoring == Some(true);
        let next = {
            let settings = self.settings.lock().map_err(|error| error.to_string())?;
            let mut next = settings.clone();
            next.apply(patch.clone());
            next
        };
        // Pi's project file is disk, and the frame loop takes `settings` every tick.
        sync_pi_project_mcp(&next)?;
        let mut settings = self.settings.lock().map_err(|error| error.to_string())?;
        let retarget = completer_retargets(&settings, &patch);
        let move_harness = harness_retargets(&settings, &patch);
        let reload_chat = chat_surface_reloads(&settings, &patch);
        let chat_ui_changed = patch
            .chat_ui
            .as_ref()
            .is_some_and(|ui| *ui != settings.chat_ui);
        let new_chat_ui = patch.chat_ui.clone();
        let appearance_op = chat_appearance_op(settings.chat_appearance, &patch);
        let language_patched = patch.language.is_some();
        let previous_reply_language = crate::i18n::reply_language();
        // Seeded before `retarget_payload`, which rebuilds the Endpoint from
        // the live timeout and turn ceiling.
        apply_and_seed(&mut settings, patch);
        if language_patched {
            crate::i18n::apply(&settings.language);
        }
        let language_changed = language_requires_new_session(
            language_patched,
            previous_reply_language,
            crate::i18n::reply_language(),
        );
        let new_session = requested_new_session || language_changed;
        let reload_chat = reload_chat || language_changed;
        #[cfg(target_os = "macos")]
        consent::set_wanted(CapabilityId::Accessibility, settings.use_accessibility);
        consent::set_wanted(CapabilityId::WindowNames, settings.use_window_names);
        if let Ok(mut rules) = self.rules.lock() {
            rules.set_away(settings.hidden);
            rules.set_hide_in_fullscreen(settings.hide_in_fullscreen);
        }
        let snapshot = settings.clone();
        drop(settings);
        // The frame loop takes `settings` every tick. The file write stays
        // off that lock; `flush_settings` is what serializes the writers.
        save_after_release(&self.settings, &self.path)?;

        if let Some(name) = switching {
            let _ = self.ops.send(SettingsOp::SwitchAll { character: name });
        }
        // Before Retarget: `director_settings` skips the keychain while a
        // handle exists, and `completer_from` prefers that handle.
        let mut dropped_harness = false;
        if move_harness {
            crate::harness::retarget(
                crate::harness::Target::from_settings(
                    snapshot.harness_source().as_deref(),
                    &snapshot.harness_cwd,
                ),
                model::director_in_force(snapshot.director_enabled),
            );
            dropped_harness = crate::harness::attached().is_none();
        }
        if retarget {
            if let Some(attached) = crate::harness::attached() {
                attached.inputs_applied();
            }
            match retarget_off_the_settings_lock(
                &self.settings,
                &snapshot,
                self.secrets.as_ref(),
                self.attached,
            ) {
                Ok(op) => {
                    let _ = self.ops.send(op);
                }
                Err(why) => {
                    eprintln!("director: secret store: {why}");
                    if dropped_harness {
                        let director = model::resolve(
                            &snapshot.director_base_url,
                            &snapshot.director_model,
                            None,
                        );
                        let mut cfg = model::config_from(&director, self.attached);
                        cfg.apply_switch(snapshot.director_enabled);
                        let _ = self.ops.send(SettingsOp::Retarget {
                            settings: director,
                            enabled: cfg.enabled,
                            proactive_allowed: snapshot.proactive_wakes,
                            configured: cfg.configured,
                            attached: self.attached,
                        });
                    }
                }
            }
        }
        // After Retarget, so a patch that did both leaves the new Completer in
        // place before the conversation on it is opened.
        if new_session {
            let _ = self.ops.send(SettingsOp::NewSession);
        }
        if reload_chat {
            let _ = self.ops.send(SettingsOp::ReloadChat);
        }
        if chat_ui_changed {
            if let Some(ui) = new_chat_ui {
                let _ = self.ops.send(SettingsOp::ChatUIChanged { chat_ui: ui });
            }
        }
        if let Some(op) = appearance_op {
            let _ = self.ops.send(op);
        }
        if let Some(spec) = rebind {
            (self.on_rebind)(&self.app, &spec);
        }
        #[cfg(target_os = "macos")]
        if prompt_ax {
            self.enable_consent(CapabilityId::Accessibility);
        }
        if prompt_wt {
            self.enable_consent(CapabilityId::WindowNames);
        }
        #[cfg(target_os = "macos")]
        if prompt_im {
            self.enable_consent(CapabilityId::InputMonitoring);
        }
        if let Some(wanted) = launch_at_login {
            crate::login_item::apply(
                wanted,
                crate::login_item::process_is_bundled(),
                crate::login_item::plugin(&self.app).as_ref(),
            );
        }
        Ok(())
    }

    fn remember_written_key(&self, raw: &str) {
        let cached = match model::trim_key(raw) {
            Some(key) => Some((true, model::key_fingerprint(&key))),
            None => Some((false, String::new())),
        };
        if let Ok(mut cache) = self.key_cache.lock() {
            *cache = cached;
        }
    }

    fn key_status_for_view(&self) -> (bool, String, String) {
        if let Ok(cache) = self.key_cache.lock() {
            if let Some((set, fingerprint)) = cache.as_ref() {
                return (*set, fingerprint.clone(), String::new());
            }
        }
        let (set, fingerprint, error) = stored_key_status(self.secrets.as_ref());
        if error.is_empty() {
            if let Ok(mut cache) = self.key_cache.lock() {
                *cache = Some((set, fingerprint.clone()));
            }
        }
        (set, fingerprint, error)
    }

    /// Hand the current Action Log to the desktop's opener, in Rust rather
    /// than in the page, which keeps the file system out of JavaScript.
    pub fn open_action_log(&self) -> Result<(), String> {
        crate::platform::open_path(&crate::action_log::current_path())
    }

    /// Drop a peek request in the perception inbox for the adapter, in Rust
    /// rather than in the page, for the same reason as `open_action_log`.
    pub fn peek_now(&self) -> Result<(), String> {
        crate::perception::request_peek_now()
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// The loop pushes `settings-refresh` on the tick that runs the op, so
    /// the window redraws from the roster rather than from a guess.
    pub fn spawn(&self, character: String, name: String) {
        let _ = self.ops.send(SettingsOp::Spawn { character, name });
    }

    pub fn dismiss(&self, id: String) {
        let _ = self.ops.send(SettingsOp::Dismiss { id });
    }
}

/// The project file for an Apply that is about to attach Pi, when the hatch
/// is on. A missing endpoint or a file we cannot edit fails the Apply before
/// the Harness moves.
fn sync_pi_project_mcp(settings: &Settings) -> Result<(), String> {
    if !settings.pi_project_mcp {
        return Ok(());
    }
    crate::harness::sync_pi_project_mcp(settings.harness_source().as_deref(), &settings.harness_cwd)
}

#[cfg(test)]
mod tests;
