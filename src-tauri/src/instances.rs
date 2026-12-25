//! Loading Characters and spawning, switching and remembering Character
//! Instances.

use super::settings::{InstanceRow, Settings};
use super::settings_window::persist_settings;
use super::{
    art_urls, completer, frame_loop, model, paced, package, platform, CharacterArt, FirstDraw,
    InstanceState,
};
use fidget_core::character::Character;
use fidget_core::director::{Happened, ModelDirector, Recency, Seeded, StaticDirector};
use fidget_core::engine::Point;
use fidget_core::input::Pointer;
use fidget_core::roster;
use fidget_core::roster::{InstanceId, InstanceSpec, Roster};
use fidget_core::speech::SpeechBubble;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::Manager;

/// Where the shipped Character Packages sit inside the app's resources. Kept in
/// step with `bundle.resources` in `tauri.conf.json`.
const BUNDLED_CHARACTERS: &str = "characters";

/// Write the roster to settings, including the Instance id: the prompt hangs
/// off it, and without it the next launch mints a fresh uuid and loses the
/// user's words (ADR-0012).
pub(super) fn remember_instances(
    roster: &Roster,
    settings: &Arc<Mutex<Settings>>,
    path: &std::path::Path,
) {
    if settings.lock().is_ok_and(|mut guard| {
        guard.instances = roster_specs(roster);
        true
    }) {
        persist_settings(settings, path);
    }
}

/// The roster as settings stores it. One mapping for startup and later
/// persists, so a path that dropped the id cannot mint a fresh uuid and
/// lose the user's words (ADR-0012).
pub(super) fn roster_specs(roster: &Roster) -> Vec<InstanceSpec> {
    roster
        .list()
        .into_iter()
        .map(|(id, name)| {
            let instance = roster.get(&id);
            InstanceSpec {
                character: instance
                    .map(|instance| instance.character_name().to_string())
                    .unwrap_or_default(),
                name,
                prompt: instance
                    .map(|instance| instance.prompt().to_string())
                    .unwrap_or_default(),
                id: Some(id),
            }
        })
        .collect()
}

// One over the clippy cap. Roster, Completer, and Chat all hear one switch,
// and splitting them would hide that they move together.
#[allow(clippy::too_many_arguments)]
pub(super) fn switch_instance(
    roster: &mut Roster,
    lives: &mut [InstanceState],
    slots: &mut completer::Slots,
    instance_id: &InstanceId,
    character: Arc<Character>,
    config: &model::DirectorConfig,
    settings: &model::DirectorSettings,
    app: &tauri::AppHandle,
) {
    roster.retarget(instance_id, &character);
    if let Some(live) = lives.iter_mut().find(|live| live.id == *instance_id) {
        live.character = character;
        live.director = StaticDirector::new(live.character.behaviors.clone(), 0);
        live.pace = paced(config, &live.character);
        // The previous Character's Harness session stays. It is keyed by
        // Character, so switching back still has it.
        frame_loop::replace_session(
            app,
            slots,
            live,
            settings,
            config.configured,
            "角色已更换",
            frame_loop::HarnessSession::Keep,
        );
        live.recent.clear();
        live.happened = Happened::Proactive;
        live.addressed = true;
    }
}

pub(super) fn publish_instances(roster: &Roster, dest: &Arc<Mutex<Vec<InstanceRow>>>) {
    if let Ok(mut rows) = dest.lock() {
        *rows = roster
            .list()
            .into_iter()
            .map(|(id, name)| {
                let instance = roster.get(&id);
                InstanceRow {
                    id,
                    name,
                    character: instance
                        .map(|instance| instance.character_name().to_string())
                        .unwrap_or_default(),
                    // The Chat surface asks for this through `chat_opening`,
                    // which sees the roster only through these rows.
                    prompt: instance
                        .map(|instance| instance.prompt().to_string())
                        .unwrap_or_default(),
                }
            })
            .collect();
    }
}

/// Chat's landing opens by itself on a first launch with no AI source, so a
/// new user is pointed at connecting one. Every OS: it is onboarding.
pub(super) fn opens_first_run_chat(first_launch: bool, source_configured: bool) -> bool {
    first_launch && !source_configured
}

/// The environment variable naming the Instances to run. An env var rather
/// than a flag because that is how fidget is already configured, and a
/// second mechanism for the same kind of answer is a second place to look it up.
const INSTANCES_VAR: &str = "FIDGET_INSTANCES";

/// Which Instances the launch configuration asks for. The environment wins
/// when a developer set it; otherwise settings. Empty is still first-run:
/// `load_instances` turns it into the one character the app has always run.
pub(super) fn requested_instances(settings: &Settings) -> Result<Vec<InstanceSpec>, String> {
    match std::env::var(INSTANCES_VAR) {
        Ok(raw) => roster::parse_specs(&raw),
        Err(_) if !settings.instances.is_empty() => Ok(settings.instances.clone()),
        Err(_) => Ok(Vec::new()),
    }
}

pub(super) fn load_all_characters(
    app: &tauri::AppHandle,
) -> (
    BTreeMap<String, CharacterArt>,
    BTreeMap<String, Arc<Character>>,
) {
    let bundled = app
        .path()
        .resource_dir()
        .ok()
        .map(|dir| dir.join(BUNDLED_CHARACTERS));
    characters_in(&package::search_paths(bundled))
}

fn characters_in(
    search_paths: &[PathBuf],
) -> (
    BTreeMap<String, CharacterArt>,
    BTreeMap<String, Arc<Character>>,
) {
    // Earlier directories win, so a package the user added is the one a
    // switch loads. Grouped by name before any load, so a shadowed copy's art
    // is decoded only when every earlier copy fails to load.
    let mut groups: Vec<(Option<String>, Vec<_>)> = Vec::new();
    for path in package::installed(search_paths) {
        let Ok(files) = package::read(&path) else {
            continue;
        };
        let name = fidget_core::character::declared_name(&files);
        match groups
            .iter_mut()
            .find(|(seen, _)| name.is_some() && *seen == name)
        {
            Some((_, copies)) => copies.push(files),
            None => groups.push((name, vec![files])),
        }
    }

    // One thread per Character: decoding every installed Character's art one
    // after another is most of a debug launch on a CI runner (#1765).
    let loaded: Vec<_> = std::thread::scope(|scope| {
        let loads: Vec<_> = groups
            .iter()
            .map(|(_, copies)| {
                scope.spawn(|| {
                    let character = copies
                        .iter()
                        .find_map(|files| fidget_core::character::load(files).ok())?;
                    Some((art_urls(&character), character))
                })
            })
            .collect();
        loads
            .into_iter()
            .map(|load| {
                load.join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });

    let mut art = BTreeMap::new();
    let mut cache = BTreeMap::new();
    for (urls, character) in loaded.into_iter().flatten() {
        if cache.contains_key(&character.name) {
            continue;
        }
        art.insert(
            character.name.clone(),
            CharacterArt {
                art: urls,
                smooth: character.smooth,
            },
        );
        cache.insert(character.name.clone(), Arc::new(character));
    }
    (art, cache)
}

/// Load the Character each requested Instance names, sharing one load
/// among namesakes. None asked still runs the one character the app has always
/// run; an Instance with no name of its own takes the Character's.
pub(super) fn load_instances(
    app: &tauri::AppHandle,
    wanted: &[InstanceSpec],
    settings: &Settings,
) -> Result<Vec<(InstanceSpec, Arc<Character>)>, String> {
    if wanted.is_empty() {
        let wanted = std::env::var_os(package::CHARACTER_VAR).or_else(|| {
            (!settings.character.is_empty()).then(|| std::ffi::OsString::from(&settings.character))
        });
        let character = Arc::new(load_named(app, wanted)?);
        let name = character.name.clone();
        return Ok(vec![(
            InstanceSpec::fresh(character.name.clone(), name),
            character,
        )]);
    }

    let mut loaded: BTreeMap<String, Arc<Character>> = BTreeMap::new();
    let mut instances = Vec::with_capacity(wanted.len());

    for spec in wanted {
        let character = match loaded.get(&spec.character) {
            Some(character) => Arc::clone(character),
            None => {
                let character = Arc::new(load_named(
                    app,
                    Some(std::ffi::OsString::from(&spec.character)),
                )?);
                loaded.insert(spec.character.clone(), Arc::clone(&character));
                character
            }
        };

        let name = if spec.name.is_empty() {
            character.name.clone()
        } else {
            spec.name.clone()
        };
        instances.push((
            InstanceSpec {
                character: spec.character.clone(),
                name,
                // Carried rather than dropped: these two are how the Instance
                // that ran last time is the Instance that runs now (ADR-0012).
                id: spec.id.clone(),
                prompt: spec.prompt.clone(),
            },
            character,
        ));
    }

    Ok(instances)
}

/// A lone leftover default `{ character: "Timber Wolf", name: "buddy-bot" }` takes
/// this Character's name before the overlay log prints it and before spawn
/// persists it. Several Instances keep the names that tell them apart.
pub(super) fn follow_lone_default(
    loaded: &mut [(InstanceSpec, Arc<Character>)],
    known: &BTreeMap<String, Arc<Character>>,
) {
    if loaded.len() != 1 {
        return;
    }
    let names: Vec<&str> = known.keys().map(String::as_str).collect();
    let (spec, character) = &mut loaded[0];
    spec.name = roster::adopted_name(&spec.name, &character.name, names);
}

/// Spawn every requested Instance into a Roster, and build the Shell state
/// each keeps beside its Engine.
pub(super) fn spawn_instances(
    loaded: &[(InstanceSpec, Arc<Character>)],
    start: Point,
    config: &model::DirectorConfig,
    settings: &model::DirectorSettings,
    known_names: impl IntoIterator<Item = String>,
) -> (Roster, Vec<InstanceState>) {
    let mut roster = Roster::new();
    roster.set_known_names(known_names);
    let mut lives = Vec::with_capacity(loaded.len());

    // The wall clock, so two runs are not the same afternoon, the one thing
    // the Engine's purity forbids. Mixed with the Instance's place in the
    // list: same-nanosecond Instances would otherwise share a seed and lockstep.
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos() as u64);

    // Where each Instance's wake clock starts. Drawn from the same launch
    // seed rather than the clock again: `as_nanos` three times in a row
    // differs in low bits only, and would put every character within a millisecond.
    let mut phases = Seeded::new(seed);

    let widths: Vec<f64> = loaded
        .iter()
        .map(|(_, character)| sprite_width(character))
        .collect();
    let positions = starting_positions(start, &widths);

    for (index, (spec, character)) in loaded.iter().enumerate() {
        let id = roster.restore(
            character,
            spec.name.clone(),
            positions[index],
            spec.id.clone(),
            spec.prompt.clone(),
        );

        lives.push(InstanceState {
            id: id.clone(),
            character: Arc::clone(character),
            director: StaticDirector::new(character.behaviors.clone(), seed ^ index as u64),
            // ponytail: N Instances with a key make N times the model calls, on N
            // independent `Pace` clocks with no shared budget. Fine for the handful a
            // desktop holds. The cap belongs in `Slots`, which sees every Instance, once
            // there is a panel to show the spend.
            model: config.configured.then(|| {
                Arc::new(ModelDirector::new(
                    completer::completer_from(settings)
                        .expect("configured means a Completer exists"),
                    character.behaviors.keys().cloned(),
                    id.clone(),
                    character.name.clone(),
                    model::blank(),
                ))
            }),
            recent: Vec::new(),
            recency: Recency::default(),
            pace: paced(config, character),
            // Started somewhere inside the interval rather than at nothing, so
            // N characters do not all decide on the same tick. Deciding together
            // still reads as coordinated and puts N model calls in one instant.
            since_wake: phase_of(config.wake_every, phases.draw()),
            since_state: Duration::ZERO,
            since_proactive: Duration::ZERO,
            previous_idle: Duration::MAX,
            last_state: None,
            last_position: positions[index],
            addressed: false,
            happened: Happened::Proactive,
            chat_turn: false,
            chat_said: false,
            pointer: Pointer::with_double_click_ms(platform::double_click_interval_ms()),
            spoken: None,
            speech: SpeechBubble::default(),
            drawn_last: None,
            hovering: false,
            qm: None,
            traced_last: None,
            status_last: None,
            status_wake_ms: None,
            happened_last: None,
            verbs: Vec::new(),
            menu_hold: None,
            first_draw: FirstDraw::Waiting {
                held: Duration::ZERO,
            },
        });
    }

    (roster, lives)
}

/// How far through the wake interval an Instance's clock starts. A draw
/// each, never an even spread (that is its own mechanical lockstep), and
/// never the whole interval. Randomness is injected so the arithmetic is testable.
fn phase_of(interval: Duration, draw: u64) -> Duration {
    let millis = u64::try_from(interval.as_millis()).unwrap_or(u64::MAX);
    if millis == 0 {
        return Duration::ZERO;
    }
    Duration::from_millis(draw % millis)
}

/// How wide a Character's sprite usually is, in points. The idle Animation's
/// frame, blown up by scale. Animations may declare different frame sizes,
/// so this is usual rather than always.
pub(super) fn sprite_width(character: &Character) -> f64 {
    character
        .draw("idle", 0, 0, 1.0)
        .map_or(0.0, |drawn| f64::from(drawn.frame_size.0))
        * f64::from(character.scale)
}

/// Where each Instance comes into the world. Several dropped on one point
/// would land in a stack; each is placed the previous sprite's width past
/// it. Nothing clamps here; far enough out, the Engine's walls stop them.
fn starting_positions(start: Point, widths: &[f64]) -> Vec<Point> {
    let mut x = start.x;
    widths
        .iter()
        .map(|width| {
            let at = Point { x, y: start.y };
            x += width;
            at
        })
        .collect()
}

/// The folder stem (`trump`) or the Character name (`Trump`) both name a package.
fn names_the_package(path: &Path, character_name: &str, wanted: &OsStr) -> bool {
    path.file_stem() == Some(wanted) || OsStr::new(character_name) == wanted
}

/// The Character an Instance asked for, or Buddy Bot when that one does not load.
fn load_named(
    app: &tauri::AppHandle,
    wanted: Option<std::ffi::OsString>,
) -> Result<Character, String> {
    // The shipped Characters are an app resource, which `tauri-build` copies
    // next to the binary for `cargo run` as well as into a bundle.
    let bundled = app
        .path()
        .resource_dir()
        .ok()
        .map(|dir| dir.join(BUNDLED_CHARACTERS));

    let chosen = choose_character(&package::search_paths(bundled), wanted.as_deref())?;
    if let Some(why) = chosen.fell_back_from {
        fidget::eprintln_and_log!("character: {why}");
        fidget::eprintln_and_log!("character: falling back to {}", package::DEFAULT_CHARACTER);
    }
    eprintln!(
        "character: {} from {}",
        chosen.character.name,
        chosen.from.display()
    );
    Ok(chosen.character)
}

/// The Character that starts, and why it is the default instead of the one asked for.
struct Chosen {
    character: Character,
    from: PathBuf,
    fell_back_from: Option<String>,
}

/// A stale setting or a mistyped name still starts a fidget. Only a missing
/// default stops startup, with the error about the name that was asked for.
fn choose_character(search_paths: &[PathBuf], wanted: Option<&OsStr>) -> Result<Chosen, String> {
    let why = match load_from(search_paths, wanted) {
        Ok((character, from)) => {
            return Ok(Chosen {
                character,
                from,
                fell_back_from: None,
            })
        }
        Err(why) => why,
    };
    let default = OsStr::new(package::DEFAULT_CHARACTER);
    if wanted.is_none_or(|wanted| wanted == default) {
        return Err(why);
    }
    let (character, from) = load_from(search_paths, Some(default)).map_err(|_| why.clone())?;
    Ok(Chosen {
        character,
        from,
        fell_back_from: Some(why),
    })
}

/// The first package in `search_paths` that loads and answers to `wanted`.
/// Every rejection is reported, and finding none names every directory searched.
fn load_from(
    search_paths: &[PathBuf],
    wanted: Option<&OsStr>,
) -> Result<(Character, PathBuf), String> {
    let installed = package::installed(search_paths);
    let candidates = match wanted {
        Some(name) => {
            // Folder stem first (`trump`). A switch persists Character.name
            // (`Trump`); that is not a stem, so fall through to every package
            // and match after load.
            let by_stem = package::named(installed.clone(), Some(name));
            if by_stem.is_empty() {
                installed
            } else {
                by_stem
            }
        }
        None => package::preferring(installed, package::DEFAULT_CHARACTER),
    };

    for candidate in &candidates {
        let files = match package::read(candidate) {
            Ok(files) => files,
            Err(package::ReadError::NotAPackage(_)) => continue,
            Err(why) => {
                eprintln!("character: {why}");
                continue;
            }
        };

        match fidget_core::character::load(&files) {
            Ok(character) => {
                if let Some(wanted) = wanted {
                    if !names_the_package(candidate, &character.name, wanted) {
                        continue;
                    }
                }
                return Ok((character, candidate.clone()));
            }
            // A rejection like any other: one broken package should not cost
            // the user every Character behind it in the search.
            Err(errors) => eprintln!(
                "character: {} is not a valid Character Package:\n  - {}",
                candidate.display(),
                errors.join("\n  - ")
            ),
        }
    }

    let looked_in = search_paths
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");

    // Which of the two failed matters: a Character that is not installed is a
    // typo in the name, and every Character failing to load is a broken build.
    Err(match wanted {
        Some(wanted) => format!(
            "没有名为 {} 的角色包被加载。Fidget 查找了：{looked_in}",
            wanted.to_string_lossy()
        ),
        None => format!("没有角色包被加载。Fidget 查找了：{looked_in}"),
    })
}

#[cfg(test)]
mod tests;
