//! The own idle loop, gestures and sleep.
use super::*;

/// `PRIMITIVE_MS` is the Primitive's turn, not the art's length, so the
/// clock runs across Idle turns instead of restarting on each. Landing
/// rests at 0, and the Engine's own idle after the Behavior rests again.
#[test]
fn a_behaviors_idle_keeps_one_clock_across_its_primitive_turns() {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 }).with_behaviors(BTreeMap::from([(
        "ponder".to_string(),
        Behavior {
            primitives: vec![Primitive::Idle, Primitive::Idle, Primitive::Idle],
            animation: None,
            then: None,
            weight: DEFAULT_WEIGHT,
            trigger: None,
            idle_type: false,
        },
    )]));
    let base = settle(&mut engine, &snapshot(100)).animation_ms;
    assert!(base > 0, "the idle loop's clock runs, landed at {base}ms");

    let started = engine.tick(&proposing("ponder"));
    assert_eq!(started.behavior.as_deref(), Some("ponder"), "it plays");

    let mut clock = vec![started.animation_ms];
    for _ in 0..18 {
        let frame = engine.tick(&snapshot(100));
        assert_eq!(frame.animation, "idle", "and idles throughout");
        clock.push(frame.animation_ms);
    }

    assert_eq!(
        &clock[..18],
        (1..=18)
            .map(|tick| tick * 100)
            .collect::<Vec<_>>()
            .as_slice(),
        "three Primitive turns of the same Animation are one loop"
    );
    assert_eq!(
        clock[18], 100,
        "once the Behavior ends, the next idle loop starts its own clock"
    );
}

/// Summon opens chat and Menu opens the tray. Neither moves the sprite.
/// Summon wakes a sleeper. Menu does not. Both address the Director.
#[test]
fn a_summon_wakes_a_sleeper_and_a_menu_does_not() {
    for verb in [Verb::Summon, Verb::Menu] {
        let mut engine = Engine::new(Point { x: 100.0, y: 0.0 });
        let resting = settle(&mut engine, &snapshot(100));
        assert_eq!(resting.state, State::Grounded);
        engine.set_sleep_after_s((1, 1));
        engine.set_sleep_for_s((600, 600));

        assert_eq!(engine.tick(&snapshot(1_000)).state, State::Asleep);

        let addressed = engine.tick(&WorldSnapshot {
            cursor: Point { x: 900.0, y: 700.0 },
            verbs: vec![verb],
            ..snapshot(100)
        });

        let awake = verb == Verb::Summon;
        assert_eq!(addressed.state == State::Grounded, awake, "after {verb:?}");
        assert_eq!(
            addressed.position, resting.position,
            "{verb:?} does not walk the sprite to the cursor"
        );
        assert!(
            addressed.addressed,
            "{verb:?} is the user reaching for the sprite"
        );
    }
}

#[test]
fn idle_behaviors_do_not_start_and_the_buddy_settles_to_sleep() {
    let mut engine = a_resting_sprite().with_sleep_after_s((5, 5));
    engine.set_do_not_disturb(true);

    let quietening: Vec<Frame> = (0..20)
        .map(|_| {
            engine.tick(&WorldSnapshot {
                proposal: Some(BehaviorProposal {
                    behavior: "greet".to_string(),
                    dialogue: None,
                    direction: None,
                    source: AnimationSource::LocalDirector,
                }),
                ..snapshot(100)
            })
        })
        .collect();

    assert!(
        quietening.iter().all(|frame| frame.animation == "idle"),
        "proposals do not start Behaviors while Do Not Disturb is on"
    );

    let asleep = engine.tick(&snapshot(60_000));
    assert_eq!(
        asleep.state,
        State::Asleep,
        "the sprite settles to sleep without Director proposals waking it"
    );
}

#[test]
fn time_spent_in_the_air_is_not_time_spent_idling() {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 });

    // One enormous tick: a minute passes while the sprite is airborne.
    assert_eq!(engine.tick(&snapshot(60_000)).state, State::Grounded);

    assert_eq!(
        engine.tick(&snapshot(100)).state,
        State::Grounded,
        "it has only just landed, so it has not been idle a minute"
    );
}

#[test]
fn a_sprite_left_alone_falls_asleep_and_a_poke_wakes_it() {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 });
    assert_eq!(settle(&mut engine, &snapshot(100)).state, State::Grounded);
    engine.set_sleep_after_s((1, 1));

    let asleep = engine.tick(&snapshot(1_000));
    assert_eq!(asleep.state, State::Asleep);

    let woken = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..snapshot(100)
    });
    assert_eq!(woken.state, State::Grounded, "awake and back on its feet");
}

/// One loop and one gesture, every gap exactly `gap_s`, never asleep.
fn resting_with_gestures(gap_s: u32) -> Engine {
    use crate::character::{IdleMember, IdlePlan};
    let member = |name: &str, frames| IdleMember {
        name: name.into(),
        weight: 1,
        frames,
        fps: 5,
    };
    let mut engine = a_resting_sprite();
    engine.set_idle_plan(IdlePlan {
        loops: vec![member("idle", 1)],
        gestures: vec![member("grooming", 5)],
        digits: Vec::new(),
        react: None,
        possessed: None,
        idle_gesture_every_s: (gap_s, gap_s),
        sleep_after_s: (3600, 3600),
        sleep_for_s: DEFAULT_SLEEP_FOR_S,
    });
    engine
}

/// The frame loop sleeps until `still_for` and hands the Engine the wait in
/// one `coast`, plus the capped tick that follows it.
fn coast_to_deadline(engine: &mut Engine) -> Frame {
    let wait = engine.still_for().expect("a rest has a deadline");
    engine.coast(wait.saturating_sub(100));
    engine.tick(&snapshot(100))
}

#[test]
fn a_rest_coasted_to_its_deadline_starts_the_gesture_on_time() {
    let mut engine = resting_with_gestures(3);
    let resting = engine.tick(&snapshot(100));
    assert_eq!(
        resting.idle_beat,
        Some(IdleBeat::IdleLoop("idle".into())),
        "on the loop"
    );
    assert_eq!(engine.still_for(), Some(2_900), "the 3 s gap, 100 ms in");

    let woke = coast_to_deadline(&mut engine);
    assert_eq!(
        woke.idle_beat,
        Some(IdleBeat::IdleGesture("grooming".into())),
        "the gesture starts on the tick the deadline wakes"
    );
}

#[test]
fn a_gesture_coasted_to_its_deadline_plays_one_pass_and_rests_again() {
    let mut engine = resting_with_gestures(3);
    engine.tick(&snapshot(100));
    coast_to_deadline(&mut engine);
    assert_eq!(
        engine.still_for(),
        Some(1_000),
        "the gesture started at the deadline: its whole 1 s pass is ahead"
    );

    let after = coast_to_deadline(&mut engine);
    assert_eq!(
        after.idle_beat,
        Some(IdleBeat::IdleLoop("idle".into())),
        "back on the loop once the pass ends"
    );
}

#[test]
fn a_gesture_past_the_awake_limit_rests_to_its_pass_end_then_sleeps() {
    let mut engine = resting_with_gestures(3);
    engine.tick(&snapshot(100));
    coast_to_deadline(&mut engine);
    for _ in 0..3 {
        engine.tick(&snapshot(100));
    }
    engine.set_sleep_after_s((0, 0));
    assert_eq!(
        engine.still_for(),
        Some(700),
        "sleep waits for the pass, so the wait runs to the pass end"
    );

    coast_to_deadline(&mut engine);
    assert_eq!(
        engine.still_for(),
        Some(0),
        "the pass is over: sleep is due"
    );
    let asleep = engine.tick(&snapshot(100));
    assert_eq!(asleep.state, State::Asleep, "asleep once the pass ends");
}

#[test]
fn a_sprite_coasted_across_its_rest_falls_asleep_and_wakes_on_time() {
    let mut engine = a_resting_sprite();
    engine.set_sleep_after_s((5, 5));
    engine.set_sleep_for_s((300, 300));
    engine.tick(&snapshot(100));
    assert!(
        engine.still_for().is_some_and(|wait| wait <= 4_900),
        "the sleep deadline bounds the wait"
    );

    let asleep = (0..10).any(|_| coast_to_deadline(&mut engine).state == State::Asleep);
    assert!(asleep, "asleep within a few rests");
    assert_eq!(
        engine.still_for(),
        Some(300_000),
        "the whole sleep is ahead"
    );

    let woke = coast_to_deadline(&mut engine);
    assert_eq!(woke.state, State::Grounded, "awake when the sleep runs out");
}

#[test]
fn a_cursor_near_the_sprite_or_a_walk_needs_every_tick() {
    let mut engine = resting_with_gestures(3);
    let near = engine.tick(&WorldSnapshot {
        cursor: engine.feet(),
        ..snapshot(100)
    });
    assert_eq!(near.state, State::Grounded);
    assert_eq!(engine.still_for(), None, "a dwell counts on ticks");

    let mut walking = a_resting_sprite();
    walking.tick(&proposing("walk"));
    assert_eq!(walking.still_for(), None, "a walk moves every tick");
}
