//! Fixtures the module tests share, and tests of the crate root's own items.
use super::*;
use fidget_core::character::{
    Character, CursorReaction, GravityScale, PackageBytes, CHARACTER_MANIFEST_FILE,
    DEFAULT_IDLE_GESTURE_EVERY_S, DEFAULT_MODEL_BASE, DEFAULT_MODEL_POWER, DEFAULT_SLEEP_AFTER_S,
    DEFAULT_SLEEP_FOR_S, REQUIRED_ANIMATIONS,
};
use fidget_core::engine::AnimationSource;

pub(super) fn stub_character(name: &str) -> Character {
    Character {
        name: name.to_string(),
        personality: String::new(),
        animations: BTreeMap::new(),
        behaviors: BTreeMap::new(),
        art: BTreeMap::new(),
        smooth: false,
        scale: 1,
        model_base: DEFAULT_MODEL_BASE,
        model_power: DEFAULT_MODEL_POWER,
        near_reaction: CursorReaction::default(),
        rush_reaction: CursorReaction::default(),
        gravity_scale: GravityScale::DEFAULT,
        idle_gesture_every_s: DEFAULT_IDLE_GESTURE_EVERY_S,
        sleep_after_s: DEFAULT_SLEEP_AFTER_S,
        sleep_for_s: DEFAULT_SLEEP_FOR_S,
        source: None,
    }
}

/// A two-display Mac.
pub(super) const PRIMARY: Rect = Rect {
    x: 0.0,
    y: 0.0,
    width: 1920.0,
    height: 1080.0,
};

pub(super) const SECOND: Rect = Rect {
    x: 1920.0,
    y: 0.0,
    width: 1512.0,
    height: 982.0,
};

pub(super) fn stub_inspect() -> model::DirectorInspect {
    model::DirectorInspect {
        enabled: true,
        configured: true,
        proactive_wakes: true,
        wake_secs: 60,
        last_payload: None,
        harness: None,
        model: "gpt-4o-mini".to_string(),
        host: "api.openai.com".to_string(),
    }
}

/// A 2x2 RGBA frame whose top-left pixel is transparent.
const PATCHY: &[u8] = include_bytes!("../../crates/core/tests/fixtures/alpha-2x2.png");

/// A 2x2 RGBA frame with every pixel drawn, so its URL is told apart from
/// `PATCHY`'s.
const SOLID: &[u8] = include_bytes!("../../crates/core/tests/fixtures/opaque-2x2.png");

/// One Animation as these tests declare it: its name, then each frame as a
/// file name and the bytes behind it.
type Declared<'a> = (&'a str, &'a [(&'a str, &'a [u8])]);

/// A Character whose Animations are `animations`, plus one frame each for
/// every required Animation they do not name.
fn character_declaring(animations: &[Declared<'_>]) -> Character {
    let mut manifest = String::from("name = \"Blip\"\n");
    let mut files = PackageBytes::new();

    let mut declare = |name: &str, frames: &[(&str, &[u8])]| {
        let names: Vec<String> = frames.iter().map(|(file, _)| format!("{file:?}")).collect();
        manifest.push_str(&format!(
            "[animations.{name}]\nframes = [{}]\n",
            names.join(", ")
        ));
        for (file, bytes) in frames {
            files.insert((*file).to_string(), bytes.to_vec());
        }
    };

    for required in REQUIRED_ANIMATIONS {
        if !animations.iter().any(|(name, _)| *name == required) {
            declare(required, &[(&format!("{required}.png"), PATCHY)]);
        }
    }
    for (name, frames) in animations {
        declare(name, frames);
    }

    files.insert(CHARACTER_MANIFEST_FILE.to_string(), manifest.into_bytes());
    fidget_core::character::load(&files).expect("the package is valid")
}

fn url(bytes: &[u8]) -> String {
    format!("data:image/png;base64,{}", STANDARD.encode(bytes))
}

/// The invariant `art_urls` exists to hold: the webview indexes this list
/// by the index the frame loop computed over `Animation::frames`, so a
/// dropped or reordered URL would put a different frame on screen.
#[test]
fn an_animations_urls_stand_in_the_order_its_frames_do() {
    let character = character_declaring(&[(
        "walk",
        &[("a.png", PATCHY), ("b.png", SOLID), ("c.png", PATCHY)],
    )]);
    let art = art_urls(&character);

    assert_eq!(art["walk"], vec![url(PATCHY), url(SOLID), url(PATCHY)]);
    assert_eq!(art["walk"].len(), character.animations["walk"].frames.len());
}

/// The frame two Animations share is encoded once and named twice, at each
/// Animation's own index: a shared URL that only appeared once would shift
/// every later frame of the second Animation.
#[test]
fn a_frame_two_animations_share_stands_at_each_animations_own_index() {
    let character = character_declaring(&[
        ("idle", &[("shared.png", PATCHY), ("bob.png", SOLID)]),
        ("sit", &[("down.png", SOLID), ("shared.png", PATCHY)]),
    ]);
    let art = art_urls(&character);

    assert_eq!(art["idle"], vec![url(PATCHY), url(SOLID)]);
    assert_eq!(art["sit"], vec![url(SOLID), url(PATCHY)]);
}

/// The aim waits in the slot for the next snapshot, which takes it once.
#[test]
fn the_next_snapshot_carries_the_aim_once() {
    let slot = RevealSlot::default();
    assert_eq!(slot.take(), None, "nothing asked, nothing to point at");
    slot.aim(settings::form::Reveal::AiSource);
    let target = slot.take().expect("an aim was set");
    assert_eq!(
        (target.tab.as_str(), target.row.as_str()),
        ("AI", "harness")
    );
    assert_eq!(
        slot.take(),
        None,
        "a later snapshot does not steal focus again"
    );
}

/// The carried line keeps the source it was said with. The same words
/// from another producer are a new pulse, since nothing deduplicates text.
#[test]
fn a_carried_line_replays_with_the_source_it_was_said_with() {
    let t0 = Instant::now();
    let at = |secs| t0 + Duration::from_secs(secs);
    let toured = Dialogue {
        text: "hi".to_string(),
        source: AnimationSource::Onboarding,
    };
    let mut spoken = None;
    draw_response(&mut spoken, Some(&said("hi")), Some(0), true, t0);
    assert_eq!(
        draw_response(&mut spoken, Some(&toured), Some(0), true, at(1)),
        Some(toured.clone()),
        "the same text again is a new pulse, and replaces the source"
    );
    assert_eq!(
        draw_response(&mut spoken, None, Some(1), true, at(2)),
        Some(toured.clone()),
        "the new owner hears the stored line with its stored source"
    );

    let mut spoken = None;
    draw_response(&mut spoken, Some(&toured), Some(0), false, t0);
    assert_eq!(
        draw_response(&mut spoken, None, Some(0), true, at(1)),
        Some(toured),
        "an unheard line keeps its source until the page listens"
    );
    let late = t0 + CARRY_WINDOW + Duration::from_secs(1);
    assert_eq!(draw_response(&mut spoken, None, Some(1), true, late), None);
}

/// A line said on one display and carried across the seam is said
/// again to the new owner, once, while it could still be showing — and
/// never to the owner that already heard it.
#[test]
fn a_line_crosses_the_seam_with_the_sprite_once_and_only_while_fresh() {
    let t0 = Instant::now();
    let mut spoken = None;

    assert_eq!(
        draw_response(
            &mut spoken,
            Some(&said("Yare yare daze.")),
            Some(0),
            true,
            t0
        )
        .map(|line| line.text)
        .as_deref(),
        Some("Yare yare daze."),
        "the pulse itself goes to the owner of the tick"
    );
    assert_eq!(
        draw_response(
            &mut spoken,
            None,
            Some(0),
            true,
            t0 + Duration::from_secs(1)
        ),
        None,
        "the same owner is not told twice"
    );
    assert_eq!(
        draw_response(
            &mut spoken,
            None,
            Some(1),
            true,
            t0 + Duration::from_secs(2)
        )
        .map(|line| line.text)
        .as_deref(),
        Some("Yare yare daze."),
        "mid-reading, the new owner is told the line"
    );
    assert_eq!(
        draw_response(
            &mut spoken,
            None,
            Some(1),
            true,
            t0 + Duration::from_secs(3)
        ),
        None,
        "and then not again while it stays there"
    );
    assert_eq!(
        draw_response(
            &mut spoken,
            None,
            Some(0),
            true,
            t0 + CARRY_WINDOW + Duration::from_secs(1)
        ),
        None,
        "a line older than any reading window is not resurrected by a crossing"
    );

    let mut spoken = None;
    draw_response(&mut spoken, Some(&said("first")), Some(0), true, t0);
    assert_eq!(
        draw_response(
            &mut spoken,
            Some(&said("second")),
            Some(0),
            true,
            t0 + Duration::from_secs(1)
        )
        .map(|line| line.text)
        .as_deref(),
        Some("second"),
        "a new line replaces the remembered one"
    );
    assert_eq!(
        draw_response(
            &mut spoken,
            None,
            Some(1),
            true,
            t0 + Duration::from_secs(2)
        )
        .map(|line| line.text)
        .as_deref(),
        Some("second"),
        "and it is the new line that crosses"
    );
}

/// Production change that would fail this: a reply line pulsed to an
/// overlay page that isn't listening yet and never pulsed again (#2037).
#[test]
fn a_reply_said_before_the_page_listens_is_shown_once_it_listens() {
    let t0 = Instant::now();
    let at = |secs| t0 + Duration::from_secs(secs);
    let mut spoken = None;
    assert_eq!(
        draw_response(&mut spoken, Some(&said("hi")), Some(0), false, t0),
        None
    );
    assert_eq!(
        draw_response(&mut spoken, None, Some(0), false, at(1)),
        None
    );
    assert_eq!(
        draw_response(&mut spoken, None, Some(0), true, at(2))
            .map(|line| line.text)
            .as_deref(),
        Some("hi")
    );
    assert_eq!(draw_response(&mut spoken, None, Some(0), true, at(3)), None);

    let mut spoken = None;
    draw_response(&mut spoken, Some(&said("hi")), Some(0), false, t0);
    let late = t0 + CARRY_WINDOW + Duration::from_secs(1);
    assert_eq!(
        draw_response(&mut spoken, None, Some(0), true, late),
        None,
        "a page that listens after the line would have expired never shows it"
    );
}

#[test]
fn dialogue_reaches_bubble_under_dnd() {
    let t0 = Instant::now();
    let mut spoken = None;

    let dialogue = draw_response(&mut spoken, Some(&said("hello there")), Some(0), true, t0);

    assert_eq!(
        dialogue.map(|line| line.text).as_deref(),
        Some("hello there"),
        "under DND, dialogue still reaches draw_response and the bubble"
    );
}

/// Every overlay is told about every Instance, and only the
/// one that owns the bubble is told the line, the indicator and the cue.
#[test]
fn only_the_bubble_owner_is_told_the_line_the_indicator_and_the_cue() {
    let left = Rect {
        x: 0.0,
        y: 0.0,
        width: 1920.0,
        height: 1080.0,
    };
    let right = Rect { x: 1920.0, ..left };
    let placed = Placed {
        id: "one".to_string(),
        character: "bmo".to_string(),
        sprite: SpriteRect {
            x: 2000,
            y: 400,
            scale: 2,
        },
        width: 128,
        height: 128,
        animation: "idle".to_string(),
        frame_index: 0,
        mirror: 1,
        dialogue: Some("Yare yare daze.".to_string()),
        dialogue_real: false,
        thinking: true,
        asking: true,
        hovered: true,
        menu_open: true,
        cue: Some(Cue::Drop),
        contact: Some(fidget_core::engine::RippleContact {
            point: fidget_core::engine::Point {
                x: 2064.0,
                y: 528.0,
            },
            normal: fidget_core::engine::Point { x: 0.0, y: -1.0 },
        }),
        owner: Some(1),
        qm: None,
        possessed: true,
        paused: false,
        charge: None,
        digits: vec!["nod-off".to_string(), "wave".to_string()],
        mask: fidget_core::overlay::AlphaMask::from_png(PATCHY, 128)
            .expect("the 2x2 fixture decodes")
            .into(),
    };

    let owner = SpritePlacement::new(&placed, right, 1);
    assert_eq!(
        owner.digits,
        ["nod-off".to_string(), "wave".to_string()],
        "the card numbers the list the shell mapped"
    );
    assert_eq!(owner.dialogue.as_deref(), Some("Yare yare daze."));
    assert!(owner.thinking);
    assert!(owner.asking);
    assert!(owner.bubble);
    assert_eq!(owner.cue, Some("drop"));
    assert_eq!(
        (owner.ripple_x, owner.ripple_y, owner.ripple_normal),
        (
            Some(144),
            Some(528),
            Some(fidget_core::engine::Point { x: 0.0, y: -1.0 })
        ),
        "the ripple under the feet, in the owner's coordinates"
    );

    let elsewhere = SpritePlacement::new(&placed, left, 0);
    assert!(
        elsewhere.digits.is_empty(),
        "one card, on the display that owns the bubble"
    );
    assert_eq!(elsewhere.dialogue, None, "no line to latch off the owner");
    assert!(!elsewhere.thinking, "no indicator to arm off the owner");
    assert!(
        !elsewhere.asking,
        "one pointer to Chat, not one per display"
    );
    assert!(!elsewhere.bubble);
    assert_eq!(elsewhere.cue, None, "or the cue sounds once per display");
    assert_eq!(
        (
            elsewhere.ripple_x,
            elsewhere.ripple_y,
            elsewhere.ripple_normal
        ),
        (None, None, None),
        "and its ripple is drawn once"
    );
    assert!(
        owner.hovered,
        "the overlay that draws the pill hears the cursor"
    );
    assert!(
        !elsewhere.hovered,
        "or a second display opens its own pill and takes the keyboard"
    );
    assert!(owner.menu_open, "the pill's overlay knows the menu is open");
    assert!(!elsewhere.menu_open, "like the hover it suspends");

    assert_eq!(
        (elsewhere.animation, elsewhere.frame_index, elsewhere.mirror),
        (owner.animation, owner.frame_index, owner.mirror),
        "both draw the same art"
    );
    assert_eq!(
        (owner.x, elsewhere.x),
        (80, 2000),
        "each in its own overlay's coordinates, so the halves meet on the seam"
    );
}

/// A typed draft is never lost on a crossing: it rides with the Instance,
/// and only the overlay that owns the bubble is told it, like the line.
#[test]
fn only_the_bubble_owner_is_told_the_draft() {
    let left = Rect {
        x: 0.0,
        y: 0.0,
        width: 1920.0,
        height: 1080.0,
    };
    let right = Rect { x: 1920.0, ..left };
    let draft = fidget_core::quick_message::QmDraft {
        text: "half a thought".to_string(),
        focused: true,
    };
    let placed = Placed {
        id: "one".to_string(),
        character: "bmo".to_string(),
        sprite: SpriteRect {
            x: 2000,
            y: 400,
            scale: 2,
        },
        width: 128,
        height: 128,
        animation: "idle".to_string(),
        frame_index: 0,
        mirror: 1,
        dialogue: None,
        dialogue_real: false,
        thinking: false,
        asking: false,
        hovered: false,
        menu_open: false,
        cue: None,
        contact: None,
        owner: Some(1),
        qm: Some(draft.clone()),
        possessed: false,
        paused: false,
        charge: None,
        digits: Vec::new(),
        mask: fidget_core::overlay::AlphaMask::from_png(PATCHY, 128)
            .expect("the 2x2 fixture decodes")
            .into(),
    };

    assert_eq!(SpritePlacement::new(&placed, right, 1).qm, Some(&draft));
    assert_eq!(
        SpritePlacement::new(&placed, left, 0).qm,
        None,
        "one pill, on the display that owns the bubble"
    );
}

fn said(text: &str) -> Dialogue {
    Dialogue {
        text: text.to_string(),
        source: AnimationSource::AiRequested,
    }
}

#[test]
fn an_overlay_label_is_the_prefix_chat_and_settings_do_not_share() {
    assert!(crate::is_overlay_label(&crate::overlay_label(0)));
    assert!(crate::is_overlay_label(&crate::overlay_label(1)));
    assert!(!crate::is_overlay_label(&crate::chat_label("bmo")));
    assert!(!crate::is_overlay_label("settings"));
}

#[test]
fn a_launch_instance_waits_for_its_overlay_to_draw_then_runs_for_good() {
    let tick = Duration::from_millis(16);
    let mut hold = FirstDraw::Waiting {
        held: Duration::ZERO,
    };
    assert!(!hold.runs("bmo", tick, false, true), "not drawn: no time");
    assert!(!hold.runs("bmo", tick, false, true));
    assert!(
        hold.runs("bmo", tick, true, true),
        "the draw releases it on that tick"
    );
    assert_eq!(hold, FirstDraw::Running);
    assert!(
        hold.runs("bmo", tick, false, true),
        "a reload's lost witness re-holds nothing"
    );
}

#[test]
fn a_launch_instance_nobody_can_see_does_not_wait() {
    let mut hold = FirstDraw::Waiting {
        held: Duration::ZERO,
    };
    assert!(hold.runs("bmo", Duration::from_millis(16), false, false));
    assert_eq!(hold, FirstDraw::Running);
}

#[test]
fn a_draw_that_never_comes_releases_at_the_ceiling() {
    let mut hold = FirstDraw::Waiting {
        held: Duration::ZERO,
    };
    let tick = Duration::from_millis(100);
    let waited = (0..)
        .take_while(|_| !hold.runs("bmo", tick, false, true))
        .count();
    assert_eq!(tick * waited as u32 + tick, FIRST_DRAW_CEILING);
    assert_eq!(hold, FirstDraw::Running);
}

#[test]
fn a_summoned_instance_never_waits() {
    assert!(FirstDraw::Running.runs("bmo", Duration::from_millis(16), false, true));
}

/// One overlay drawing one Character does not release another Instance
/// whose art it has not decoded yet.
#[test]
fn a_draw_counts_only_for_the_instance_and_overlay_that_reported_it() {
    let label = "overlay-drew-test";
    crate::platform::set_overlay_drew(label, "first-drawn");
    assert!(crate::platform::overlay_drew(label, "first-drawn"));
    assert!(!crate::platform::overlay_drew(label, "not-yet-drawn"));
    assert!(!crate::platform::overlay_drew(
        "overlay-other-test",
        "first-drawn"
    ));
}

/// `character` copies this string onto the wire, encoded once by the first
/// call: the art does not change while the app runs.
#[test]
fn characters_response_matches_the_json_of_the_bundled_art() {
    let characters = bundled_character_art();
    assert!(
        characters.contains_key("BMO") && characters.contains_key("Buddy Bot"),
        "the repo ships BMO and Buddy Bot"
    );
    let mut named = serde_json::Map::new();
    for (name, sheet) in &characters {
        named.insert(
            name.clone(),
            serde_json::json!({
                "art": sheet.art,
                "smooth": sheet.smooth,
            }),
        );
    }
    let expected = serde_json::json!({ "characters": named });
    let response = character_response(&ArtJson::new(ArtUrls { characters }));
    let body: serde_json::Value =
        serde_json::from_str(&character_json_body(response)).expect("character returns JSON");
    assert_eq!(body, expected);
}

#[test]
fn instance_title_is_the_roster_name() {
    let rows = vec![instance_row("a", "Beemo"), instance_row("b", "Pip")];
    assert_eq!(
        instance_title(&rows, "b"),
        "Pip",
        "the window opens titled by the Instance the click named"
    );
}

#[test]
fn instance_title_falls_back_to_the_id_when_the_row_is_gone() {
    // A Character switch can drop the row between the click and this
    // lookup; the id is a title the window can still open under.
    let rows = vec![instance_row("a", "Beemo")];
    assert_eq!(
        instance_title(&rows, "orphan"),
        "orphan",
        "an unknown id still yields a title so Chat opens"
    );
    assert_eq!(
        instance_title(&[], "lonely"),
        "lonely",
        "an empty roster falls back to the id, not a panic"
    );
}

fn bundled_character_art() -> BTreeMap<String, CharacterArt> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../characters");
    let mut art = BTreeMap::new();
    for path in package::installed(&[root]) {
        let files = package::read(&path).expect("a bundled package reads");
        let character = fidget_core::character::load(&files).expect("a bundled package loads");
        art.insert(
            character.name.clone(),
            CharacterArt {
                art: art_urls(&character),
                smooth: character.smooth,
            },
        );
    }
    assert!(!art.is_empty(), "the repo ships Character Packages");
    art
}

fn character_json_body(response: tauri::ipc::Response) -> String {
    match tauri::ipc::IpcResponse::body(response).expect("character returns a body") {
        tauri::ipc::InvokeResponseBody::Json(json) => json,
        tauri::ipc::InvokeResponseBody::Raw(_) => {
            panic!("character must return JSON")
        }
    }
}

fn instance_row(id: &str, name: &str) -> InstanceRow {
    InstanceRow {
        id: id.to_string(),
        name: name.to_string(),
        character: "bmo".to_string(),
        prompt: String::new(),
    }
}

#[test]
fn a_choice_is_told_once() {
    let slot = QuickMessageAside::default();
    assert_eq!(slot.take(), None);
    slot.note("settings");
    assert_eq!(slot.take(), Some("settings"));
    assert_eq!(slot.take(), None, "the next frame does not repeat it");
}
