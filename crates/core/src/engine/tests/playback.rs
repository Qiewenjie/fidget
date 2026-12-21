//! Behaviors, proposals, cursor reactions, pokes and Cues.
use super::*;

/// `greet` is two Primitives and then the two of `settle`, so a chain is
/// played as one Behavior rather than stopping at the word that joins them.
#[test]
fn a_behavior_plays_its_primitives_in_order_and_follows_the_one_it_names() {
    let mut engine = a_resting_sprite();

    assert_eq!(
        engine.tick(&proposing("greet")).animation,
        "react",
        "the proposal is applied on the tick it arrives"
    );

    assert_eq!(
        played(&mut engine, 29),
        [
            ("react", 5),
            ("talk", 6),
            ("sit", 6),
            ("sleep", 6),
            ("idle", 6),
        ],
        "each Primitive holds the screen for as long as the next, \
         and the sprite goes back to idling when the Behavior ends"
    );
}

/// The window it was sitting on closes mid-Behavior, and sitting in
/// mid-air is not a thing the sprite can be doing.
#[test]
fn a_behavior_that_becomes_invalid_mid_play_is_abandoned() {
    let window = window(
        1,
        Rect {
            x: 50.0,
            y: 400.0,
            width: 300.0,
            height: 200.0,
        },
    );
    let on_a_window = WorldSnapshot {
        windows: vec![window],
        ..snapshot(100)
    };

    let mut engine = a_character_at(Point { x: 100.0, y: 0.0 });
    assert_eq!(settle(&mut engine, &on_a_window).state, State::Perched);

    assert_eq!(
        engine
            .tick(&WorldSnapshot {
                windows: vec![window],
                ..proposing("settle")
            })
            .animation,
        "sit"
    );

    let fell = engine.tick(&snapshot(100));
    assert_eq!(fell.state, State::Falling);
    assert_eq!(fell.animation, "fall", "it stops sitting the moment it can");

    let after = played(&mut engine, 40);
    assert!(
        !after
            .iter()
            .any(|(animation, _)| ["sit", "sleep"].contains(animation)),
        "and the rest of the Behavior never comes back: {after:?}"
    );
}

/// Refused rather than deferred: a Behavior proposed for a sprite in
/// mid-air was proposed for a sprite that is gone by the time it lands.
#[test]
fn a_behavior_the_state_forbids_is_refused() {
    let mut engine = a_character_at(Point { x: 100.0, y: 0.0 });
    let falling = engine.tick(&proposing("settle"));

    assert_eq!(falling.state, State::Falling);
    assert_eq!(falling.animation, "fall", "it goes on falling instead");
    assert_eq!(
        falling.refused.as_deref(),
        Some("settle"),
        "the report covers every Behavior, not the Jump alone (#374)"
    );

    let after = played(&mut engine, 40);
    assert!(
        !after
            .iter()
            .any(|(animation, _)| ["sit", "sleep"].contains(animation)),
        "and landing does not start what was refused: {after:?}"
    );
}

/// Expression is the exception: being startled or speaking says nothing
/// about where the sprite's feet are, so a Poke is answered mid-fall and so
/// is a Behavior made only of those.
#[test]
fn a_behavior_of_expression_alone_plays_in_any_state() {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 }).with_behaviors(BTreeMap::from([(
        "chatter".to_string(),
        Behavior {
            primitives: vec![Primitive::Talk],
            animation: None,
            then: None,
            weight: DEFAULT_WEIGHT,
            trigger: None,
            idle_type: false,
        },
    )]));

    let falling = engine.tick(&proposing("chatter"));
    assert_eq!(falling.state, State::Falling);
    assert_eq!(falling.animation, "talk");
}

/// Load-time validation rejects a chain that comes back on itself, so this
/// is the second lock: the Engine is handed Behaviors, not a validated
/// Character, and ADR-0002 promises no package can hang the frame loop.
#[test]
fn a_behavior_that_chains_back_to_itself_still_ends() {
    let pacing = |then: &str| Behavior {
        primitives: vec![Primitive::Idle],
        animation: None,
        then: Some(then.to_string()),
        weight: DEFAULT_WEIGHT,
        trigger: None,
        idle_type: false,
    };
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 }).with_behaviors(BTreeMap::from([
        ("here".to_string(), pacing("there")),
        ("there".to_string(), pacing("here")),
    ]));
    settle(&mut engine, &snapshot(100));

    assert_eq!(engine.tick(&proposing("here")).animation, "idle");
    assert_eq!(
        played(&mut engine, 20),
        [("idle", 20)],
        "each Behavior of the loop is played once and the sprite goes back \
         to idling, rather than the tick never returning"
    );
}

/// A proposal the Character cannot play is refused, and refusing it is not
/// an interruption: the Director names a Behavior, and a Character that was
/// swapped or is simply older may not declare it.
#[test]
fn an_unknown_behavior_is_refused_without_disrupting_what_is_playing() {
    let mut engine = a_resting_sprite();
    engine.tick(&proposing("greet"));

    let unknown = engine.tick(&proposing("cartwheel"));
    assert_eq!(unknown.animation, "react", "still greeting");
    assert_eq!(
        unknown.animation_ms, 100,
        "and on its own clock, not restarted by the refusal"
    );
}

/// The Shell suppresses Behaviors the user has recently seen. A proposal
/// is advisory, so what was proposed and what was played are different
/// lists, and only the Engine knows the second.
#[test]
fn a_frame_names_the_behavior_that_started_and_not_one_that_was_refused() {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 }).with_behaviors(declared_behaviors());

    let airborne = engine.tick(&proposing("settle"));
    assert_eq!(airborne.state, State::Falling);
    assert_eq!(
        airborne.behavior, None,
        "there is no sitting down in mid-air, so nobody saw it"
    );

    settle(&mut engine, &snapshot(100));
    assert_eq!(
        engine.tick(&proposing("settle")).behavior.as_deref(),
        Some("settle"),
        "on the floor it plays, and the Shell may remember it"
    );
    assert_eq!(
        engine.tick(&snapshot(100)).behavior,
        None,
        "starting is an event, not a state to hold"
    );
    assert_eq!(
        engine.tick(&proposing("cartwheel")).behavior,
        None,
        "nor does a Behavior nobody declares count as played"
    );
}

/// The other half of the pair above: `behavior` is the tick a proposal was
/// taken, `playing_behavior` is every tick it runs for. A developer asking
/// what the sprite is doing gets one answer per tick, not one per Behavior.
#[test]
fn the_playing_behavior_is_reported_for_its_whole_span_and_not_past_it() {
    let mut engine = a_resting_sprite();

    // `greet` is React and Talk and chains into `settle`'s Sit and Sleep:
    // four Primitives of PRIMITIVE_MS, so 100ms ticks 0..=23 are the span.
    let started = engine.tick(&proposing("greet"));
    assert_eq!(started.behavior.as_deref(), Some("greet"));
    assert_eq!(started.playing_behavior.as_deref(), Some("greet"));
    assert_eq!(started.playing_primitive, Some(Primitive::React));

    for tick in 1..24 {
        let frame = engine.tick(&snapshot(100));
        assert_eq!(
            frame.playing_behavior.as_deref(),
            Some("greet"),
            "tick {tick} is still greeting"
        );
        assert_eq!(frame.behavior, None, "tick {tick} started nothing");
    }

    let over = engine.tick(&snapshot(100));
    assert_eq!(
        over.playing_behavior, None,
        "the chain ran out, so nothing is playing"
    );
    assert_eq!(over.playing_primitive, None);
}

/// A Land, a Hold and the answer to a Poke are the Engine's own: no
/// Director proposes one in time, so there is no name to report. The
/// interrupted Behavior's name is not it — that Behavior is over.
#[test]
fn an_engine_played_moment_reports_no_behavior() {
    let mut engine = a_resting_sprite();
    assert_eq!(
        engine
            .tick(&proposing("settle"))
            .playing_behavior
            .as_deref(),
        Some("settle")
    );

    let poked = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..snapshot(100)
    });
    assert_eq!(poked.playing_primitive, Some(Primitive::React));
    assert_eq!(poked.playing_behavior, None);
}

/// A Harness turn beat is the same kind of moment: the Engine plays the
/// Primitive and reports no Behavior a Character could have replaced.
#[test]
fn a_turn_moment_plays_its_primitive_and_reports_no_behavior() {
    let mut engine = a_resting_sprite();
    engine.cue_moment(crate::turn_motion::Moment::Working);
    let working = engine.tick(&snapshot(16));
    assert_eq!(working.animation, "talk");
    assert_eq!(working.playing_primitive, Some(Primitive::Talk));
    assert_eq!(working.playing_behavior, None);

    engine.cue_moment(crate::turn_motion::Moment::Failed);
    let still_working = engine.tick(&snapshot(16));
    assert_eq!(still_working.playing_primitive, Some(Primitive::Talk));

    let failed = engine.tick(&snapshot(PRIMITIVE_MS));
    assert_eq!(failed.animation, "sit");
    assert_eq!(failed.playing_primitive, Some(Primitive::Sit));
    assert_eq!(failed.playing_behavior, None);

    engine.cue_moment(crate::turn_motion::Moment::Succeeded);
    let succeeded = engine.tick(&snapshot(PRIMITIVE_MS));
    assert_eq!(succeeded.animation, "react");
    assert_eq!(succeeded.playing_behavior, None);
}

/// Failed and the payoff can be queued on one tick. Sit plays out, and
/// react starts only after that one-shot ends.
#[test]
fn a_payoff_waits_until_the_failed_beat_finishes() {
    let mut engine = a_resting_sprite();
    engine.cue_moment(crate::turn_motion::Moment::Failed);
    engine.cue_moment(crate::turn_motion::Moment::Payoff);

    let failed = engine.tick(&snapshot(16));
    assert_eq!(failed.playing_primitive, Some(Primitive::Sit));

    let still = engine.tick(&snapshot(16));
    assert_eq!(still.playing_primitive, Some(Primitive::Sit));

    let payoff = engine.tick(&snapshot(PRIMITIVE_MS));
    assert_eq!(payoff.playing_primitive, Some(Primitive::React));
    assert_eq!(payoff.playing_behavior, None);
}

/// Twenty quick completions must not schedule twenty reacts. Failed still
/// plays before the payoff, and the payoff replaces a pending success.
#[test]
fn queued_turn_beats_collapse_to_one_outcome_and_the_payoff() {
    let mut engine = a_resting_sprite();
    for _ in 0..20 {
        engine.cue_moment(crate::turn_motion::Moment::Succeeded);
    }
    engine.cue_moment(crate::turn_motion::Moment::Payoff);

    let payoff = engine.tick(&snapshot(16));
    assert_eq!(payoff.playing_primitive, Some(Primitive::React));
    let still = engine.tick(&snapshot(16));
    assert_eq!(still.playing_primitive, Some(Primitive::React));
    let done = engine.tick(&snapshot(PRIMITIVE_MS));
    assert_eq!(done.playing_primitive, None);

    let mut engine = a_resting_sprite();
    engine.cue_moment(crate::turn_motion::Moment::Succeeded);
    engine.cue_moment(crate::turn_motion::Moment::Failed);
    engine.cue_moment(crate::turn_motion::Moment::Payoff);
    let failed = engine.tick(&snapshot(16));
    assert_eq!(failed.playing_primitive, Some(Primitive::Sit));
    let after = engine.tick(&snapshot(PRIMITIVE_MS));
    assert_eq!(after.playing_primitive, Some(Primitive::React));
    let finished = engine.tick(&snapshot(PRIMITIVE_MS));
    assert_eq!(finished.playing_primitive, None);
}

/// A burst of completions with no payoff yet. The payoff is not what
/// drops the extras: one succeeded plays, and the rest never were queued.
#[test]
fn a_burst_of_succeeded_beats_plays_once_when_no_payoff_has_arrived() {
    let mut engine = a_resting_sprite();
    for _ in 0..20 {
        engine.cue_moment(crate::turn_motion::Moment::Succeeded);
    }
    let once = engine.tick(&snapshot(16));
    assert_eq!(once.playing_primitive, Some(Primitive::React));
    let still = engine.tick(&snapshot(16));
    assert_eq!(still.playing_primitive, Some(Primitive::React));
    let done = engine.tick(&snapshot(PRIMITIVE_MS));
    assert_eq!(done.playing_primitive, None);
}

/// Sit is refused in the air. The payoff behind it still plays, and the
/// skipped sit is dropped rather than returning after the landing.
#[test]
fn a_failed_beat_in_the_air_does_not_block_the_payoff() {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 });
    engine.cue_moment(crate::turn_motion::Moment::Failed);
    engine.cue_moment(crate::turn_motion::Moment::Payoff);

    let falling = engine.tick(&snapshot(16));
    assert_eq!(falling.state, State::Falling);
    assert_eq!(falling.playing_primitive, Some(Primitive::React));

    for _ in 0..40 {
        let frame = engine.tick(&snapshot(100));
        assert_ne!(
            frame.playing_primitive,
            Some(Primitive::Sit),
            "a sit that could not play does not return after the payoff"
        );
    }
}

/// A Behavior that cuts off a beat is not the beat. The queued payoff
/// plays on that tick instead of waiting out the chain.
#[test]
fn a_behavior_that_replaces_a_beat_does_not_hold_the_queue() {
    let mut engine = a_resting_sprite();
    engine.cue_moment(crate::turn_motion::Moment::Working);
    assert_eq!(
        engine.tick(&snapshot(16)).playing_primitive,
        Some(Primitive::Talk)
    );
    engine.cue_moment(crate::turn_motion::Moment::Payoff);

    let replaced = engine.tick(&proposing("greet"));
    assert_eq!(replaced.playing_primitive, Some(Primitive::React));
    assert_eq!(replaced.playing_behavior, None);

    let done = engine.tick(&snapshot(PRIMITIVE_MS));
    assert_eq!(done.playing_primitive, None);
}

#[test]
fn a_proposals_dialogue_is_spoken_once_and_not_repeated() {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 });

    let spoken = engine.tick(&WorldSnapshot {
        proposal: Some(BehaviorProposal {
            behavior: "greet".to_string(),
            dialogue: Some("morning".to_string()),
            direction: None,
            source: AnimationSource::LocalDirector,
        }),
        ..snapshot(100)
    });
    assert_eq!(
        spoken.dialogue.as_ref().map(|line| line.text.as_str()),
        Some("morning")
    );

    let quiet = engine.tick(&snapshot(100));
    assert_eq!(quiet.dialogue, None, "a line is said once, not held");
}

#[test]
fn the_frame_names_the_animation_and_how_long_it_has_been_playing() {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 });

    let first = engine.tick(&snapshot(100));
    assert_eq!(first.animation, "fall");
    assert_eq!(first.animation_ms, 100);

    let second = engine.tick(&snapshot(100));
    assert_eq!(second.animation_ms, 200, "still falling, still accruing");

    let landed = settle(&mut engine, &snapshot(100));
    assert_eq!(landed.animation, "idle");

    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 });
    engine.tick(&snapshot(1_000));
    let restarted = engine.tick(&snapshot(100));
    assert_eq!(restarted.animation, "land", "it landed in that first tick");
    assert_eq!(
        restarted.animation_ms, 100,
        "a new animation starts its own clock rather than inheriting one"
    );
}

/// A second Poke restarts the reaction rather than extending a held frame.
/// `react` is `loop = once`, so without restarting the clock, prodding
/// twice would look exactly like prodding once.
#[test]
fn poking_again_mid_reaction_starts_the_reaction_over() {
    let mut engine = Engine::new(Point { x: 500.0, y: 100.0 });
    settle(&mut engine, &snapshot(100));

    let poke = || WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..snapshot(100)
    };
    engine.tick(&poke());
    let mid = engine.tick(&snapshot(100));
    assert_eq!(mid.animation, "react");
    assert!(mid.animation_ms > 0, "the reaction has been running");

    let again = engine.tick(&poke());
    assert_eq!(again.animation, "react");
    assert_eq!(
        again.animation_ms, 0,
        "and the second Poke plays it from its first frame"
    );
}

/// Art longer than a Primitive's turn plays to its end. Shorter art still
/// gets the turn, as every Primitive's art does.
#[test]
fn react_art_plays_to_its_end_and_never_for_less_than_a_turn() {
    let long = OnePass { frames: 6, fps: 6 };
    assert_eq!(reaction_ms(&mut reacting_in(long)), 1_000);
    let short = OnePass { frames: 2, fps: 8 };
    assert_eq!(reaction_ms(&mut reacting_in(short)), PRIMITIVE_MS);
}

/// The cursor's own startle is a startle. Reaching at a sprite that is
/// still mid-`react` has to look like a second reach, so the `loop = once`
/// art plays again from frame 0 rather than holding the clamped frame.
#[test]
fn a_cursor_reaction_starts_a_reaction_already_playing_over() {
    let mut engine = a_resting_sprite()
        .with_cursor_reactions(CursorReaction::React, CursorReaction::Indifferent);
    let near = Point {
        x: engine.position.x + 50.0,
        y: engine.position.y,
    };
    let away = Point {
        x: engine.position.x + 300.0,
        y: engine.position.y,
    };

    let first = engine.tick(&WorldSnapshot {
        cursor: near,
        ..snapshot(100)
    });
    assert_eq!(first.animation, "react");
    let leaving = engine.tick(&WorldSnapshot {
        cursor: away,
        ..snapshot(100)
    });
    assert_eq!(leaving.animation_ms, 100, "the reaction has been running");

    let again = engine.tick(&WorldSnapshot {
        cursor: near,
        ..snapshot(100)
    });
    assert_eq!(again.animation, "react");
    assert_eq!(again.animation_ms, 0, "and it startles again");
}

/// Speaking is not startling. A second approach while the first line is
/// still on screen is a hitch with nothing behind it — `talk` loops, so
/// there is no held frame to escape.
#[test]
fn a_cursor_reaction_lets_a_talk_already_playing_run_on() {
    let mut engine = a_resting_sprite()
        .with_cursor_reactions(CursorReaction::Speak, CursorReaction::Indifferent);
    let near = Point {
        x: engine.position.x + 50.0,
        y: engine.position.y,
    };
    let away = Point {
        x: engine.position.x + 300.0,
        y: engine.position.y,
    };

    let first = engine.tick(&WorldSnapshot {
        cursor: near,
        ..snapshot(100)
    });
    assert_eq!(first.animation, "talk");
    engine.tick(&WorldSnapshot {
        cursor: away,
        ..snapshot(100)
    });

    let again = engine.tick(&WorldSnapshot {
        cursor: near,
        ..snapshot(100)
    });
    assert_eq!(again.animation, "talk");
    assert_eq!(again.animation_ms, 200, "one line, still being said");
}

/// A double-click is a Poke and then a Summon, and the Summon stands
/// where the second click's Poke used to. It plays that reaction, or a
/// double-click would visibly do less than a single click.
#[test]
fn a_summon_plays_the_reaction() {
    let mut engine = Engine::new(Point { x: 500.0, y: 100.0 });
    settle(&mut engine, &snapshot(100));

    let summoned = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Summon],
        ..snapshot(100)
    });
    assert_eq!(summoned.animation, "react");
}

/// The cue is the Engine's to pick: it is the only place that knows both
/// the verbs and the `Dragged` transitions. A click verb's cue is a pulse,
/// or a single click would sound for as long as the reaction plays.
#[test]
fn a_click_verb_carries_its_own_cue() {
    for (verb, cue) in [
        (Verb::Poke, Cue::Poke),
        (Verb::Summon, Cue::Summon),
        (Verb::Menu, Cue::Menu),
    ] {
        let mut engine = Engine::new(Point { x: 500.0, y: 100.0 });
        settle(&mut engine, &snapshot(100));

        let clicked = engine.tick(&WorldSnapshot {
            verbs: vec![verb],
            ..snapshot(100)
        });
        assert_eq!(clicked.cue, Some(cue), "{verb:?}");

        let after = engine.tick(&snapshot(100));
        assert_eq!(after.cue, None, "and rides one tick only, after {verb:?}");
    }
}

/// The Shell re-injects `Verb::Menu` every tick the popup is held, the
/// way `Verb::Grab` is present for a whole drag. A cue keyed on the verb
/// would sound sixty times a second; only the press edge cues.
#[test]
fn the_menu_cue_fires_on_the_press_and_not_every_held_tick() {
    let mut engine = Engine::new(Point { x: 500.0, y: 100.0 });
    settle(&mut engine, &snapshot(100));

    let held = WorldSnapshot {
        verbs: vec![Verb::Menu],
        ..snapshot(100)
    };
    let opened = engine.tick(&held);
    assert_eq!(opened.cue, Some(Cue::Menu));

    let carried: Vec<Option<Cue>> = (0..5).map(|_| engine.tick(&held).cue).collect();
    assert!(
        carried.iter().all(Option::is_none),
        "held, and cued once: {carried:?}"
    );

    let _ = engine.tick(&snapshot(100));
    let again = engine.tick(&held);
    assert_eq!(again.cue, Some(Cue::Menu), "a later press after a gap");
}

/// `Verb::Grab` is present on every tick the sprite is held, so a cue
/// keyed on the verb would sound sixty times a second for as long as the
/// drag lasts. The pickup cue is the pick-up edge, once.
#[test]
fn the_pickup_cue_fires_on_the_transition_and_not_every_held_tick() {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 });
    settle(&mut engine, &snapshot(100));

    let held = WorldSnapshot {
        cursor: Point { x: 200.0, y: 200.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    };
    let grabbed = engine.tick(&held);
    assert_eq!(grabbed.state, State::Dragged);
    assert_eq!(grabbed.cue, Some(Cue::Pickup));
    assert!(grabbed.addressed, "a pickup addresses the Director");
    assert!(!engine.tick(&held).addressed, "a carry does not");

    let carried: Vec<Option<Cue>> = (0..5).map(|_| engine.tick(&held).cue).collect();
    assert!(
        carried.iter().all(Option::is_none),
        "held, and cued once: {carried:?}"
    );
}

/// The tray menu opening is its response, and a reaction under a context
/// menu would be a sprite gesturing at a list.
#[test]
fn a_menu_plays_nothing() {
    let mut engine = Engine::new(Point { x: 500.0, y: 100.0 });
    settle(&mut engine, &snapshot(100));

    let menu_opened = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Menu],
        ..snapshot(100)
    });
    assert_eq!(menu_opened.animation, "idle");
}

/// A Poke is the one interaction that has to be visible, and the
/// Required Animation Set carries `react` for it.
#[test]
fn a_poke_plays_the_reaction_and_then_goes_back_to_what_it_was_doing() {
    let mut engine = Engine::new(Point { x: 500.0, y: 100.0 });
    let resting = settle(&mut engine, &snapshot(100));
    assert_eq!(resting.animation, "idle");

    let poked = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..snapshot(100)
    });
    assert_eq!(poked.animation, "react");
    assert_eq!(
        poked.state,
        State::Grounded,
        "reacting is not a State: it is still standing where it stood"
    );

    assert_eq!(
        engine.tick(&snapshot(100)).animation,
        "react",
        "and it lasts longer than the tick it started on"
    );

    let after = (0..20)
        .map(|_| engine.tick(&snapshot(100)))
        .last()
        .expect("twenty ticks produce twenty frames");
    assert_eq!(after.animation, "idle", "then back to idling");
}

/// A Poke reacts on screen at once and addresses the Director only once it
/// settles, when no second click can make the pair a Summon.
#[test]
fn a_poke_reacts_at_once_and_addresses_the_director_once_settled() {
    let mut engine = Engine::new(Point { x: 500.0, y: 100.0 });
    settle(&mut engine, &snapshot(100));

    let poked = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..snapshot(100)
    });
    assert!(!poked.addressed, "not yet: it may be half a Summon");
    let settled = engine.tick(&WorldSnapshot {
        poke_settled: true,
        ..snapshot(100)
    });
    assert!(
        settled.addressed,
        "the Shell wakes the session from Frame.addressed"
    );
    assert_eq!(poked.animation, "react");
}

/// A proposal is gated on the State the tick ends in, not the one it
/// opened with. Reading the State before a Summon wake is asking a sprite
/// standing on the floor whether it is in mid-air.
#[test]
fn a_proposal_is_gated_on_the_state_the_tick_ends_in() {
    let mut engine = a_resting_sprite().with_sleep_after_s((1, 1));
    assert_eq!(engine.tick(&snapshot(1_000)).state, State::Asleep);

    let woken = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Summon],
        proposal: Some(BehaviorProposal {
            behavior: "greet".to_string(),
            dialogue: None,
            direction: None,
            source: AnimationSource::LocalDirector,
        }),
        ..snapshot(100)
    });
    assert_eq!(woken.state, State::Grounded);
    assert_eq!(
        woken.animation, "react",
        "the greeting is played: {woken:?}"
    );
}

#[test]
fn a_second_poke_mid_cooldown_restarts_the_cooldown() {
    let mut engine = a_character_at(Point { x: 200.0, y: 0.0 });
    settle(&mut engine, &a_long_perch());
    let poke = || WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..a_long_perch()
    };

    engine.tick(&poke());
    for _ in 0..20 {
        engine.tick(&a_long_perch());
    }
    engine.tick(&poke());
    for _ in 0..20 {
        engine.tick(&a_long_perch());
    }

    engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..a_long_perch()
    });
    let still_held = engine.tick(&a_long_perch());
    assert_eq!(
        still_held.velocity.x, 0.0,
        "the second Poke started the cooldown over: {still_held:?}"
    );

    for _ in 0..6 {
        engine.tick(&a_long_perch());
    }
    engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..a_long_perch()
    });
    let released = engine.tick(&a_long_perch());
    assert_eq!(released.velocity.x, WALK_SPEED, "{released:?}");
}

/// A Director proposal waits out a Behavior animation mid-pass and starts when
/// the pass ends — the same deferred slot own-idle gestures use. A poke
/// cancels the hold; asleep refuses; a later proposal replaces the slot.
#[test]
fn director_proposal_defers_during_behavior_animation_mid_pass() {
    use crate::character::{Behavior, IdleMember, IdlePlan, DEFAULT_WEIGHT};
    let animation_behaviors = || {
        let mut behaviors = BTreeMap::new();
        behaviors.insert(
            "groom".to_string(),
            Behavior {
                primitives: vec![],
                animation: Some("grooming".to_string()),
                then: None,
                weight: DEFAULT_WEIGHT,
                trigger: None,
                idle_type: false,
            },
        );
        behaviors.insert(
            "greet".to_string(),
            Behavior {
                primitives: vec![Primitive::React],
                animation: None,
                then: None,
                weight: DEFAULT_WEIGHT,
                trigger: None,
                idle_type: false,
            },
        );
        behaviors.insert(
            "wave".to_string(),
            Behavior {
                primitives: vec![Primitive::Talk],
                animation: None,
                then: None,
                weight: DEFAULT_WEIGHT,
                trigger: None,
                idle_type: false,
            },
        );
        behaviors
    };
    let plan = IdlePlan {
        loops: vec![IdleMember {
            name: "idle".into(),
            weight: 1,
            frames: 1,
            fps: 1,
        }],
        gestures: vec![IdleMember {
            name: "grooming".into(),
            weight: 1,
            frames: 6,
            fps: 6,
        }],
        digits: Vec::new(),
        react: None,
        possessed: None,
        idle_gesture_every_s: (10, 30),
        sleep_after_s: DEFAULT_SLEEP_AFTER_S,
        sleep_for_s: DEFAULT_SLEEP_FOR_S,
    };

    // Mid-pass proposal is held, then greet actually starts and draws.
    let mut engine = a_resting_sprite().with_behaviors(animation_behaviors());
    engine.set_idle_plan(plan.clone());
    let started = engine.tick(&proposing("groom"));
    assert_eq!(
        started.playing_gesture.as_deref(),
        Some("grooming"),
        "{started:?}"
    );
    let mid = engine.tick(&proposing("greet"));
    assert_eq!(
        mid.playing_gesture.as_deref(),
        Some("grooming"),
        "animation continues: {mid:?}"
    );
    assert_ne!(
        mid.playing_behavior.as_deref(),
        Some("greet"),
        "greet not yet: {mid:?}"
    );
    // One pass of 6 frames at 6 fps is 1000 ms; greet starts on the tick it ends.
    groom_pass_then(
        &mut engine,
        mid.animation_ms,
        "greet",
        Primitive::React,
        "react",
        true,
    );

    // One-slot: a later mid-pass proposal replaces the held one.
    let mut engine = a_resting_sprite().with_behaviors(animation_behaviors());
    engine.set_idle_plan(plan.clone());
    engine.tick(&proposing("groom"));
    engine.tick(&proposing("greet"));
    let latest = engine.tick(&proposing("wave"));
    groom_pass_then(
        &mut engine,
        latest.animation_ms,
        "wave",
        Primitive::Talk,
        "talk",
        true,
    );
    for _ in 0..20 {
        let frame = engine.tick(&snapshot(100));
        assert_ne!(
            frame.playing_behavior.as_deref(),
            Some("greet"),
            "replaced greet must not start after wave won: {frame:?}"
        );
    }

    // User poke cancels the held proposal and wins the screen.
    let mut engine = a_resting_sprite().with_behaviors(animation_behaviors());
    engine.set_idle_plan(plan.clone());
    engine.tick(&proposing("groom"));
    engine.tick(&proposing("greet"));
    let poked = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..snapshot(100)
    });
    assert_eq!(
        poked.animation, "react",
        "poke cuts the animation: {poked:?}"
    );
    let mut saw_greet_after_poke = false;
    for _ in 0..20 {
        let frame = engine.tick(&snapshot(100));
        if frame.playing_behavior.as_deref() == Some("greet")
            || frame.behavior.as_deref() == Some("greet")
        {
            saw_greet_after_poke = true;
            break;
        }
    }
    assert!(
        !saw_greet_after_poke,
        "poke must cancel the held greet proposal"
    );

    // Asleep refuses rather than deferring into a later wake.
    let mut engine = a_resting_sprite()
        .with_behaviors(animation_behaviors())
        .with_sleep_after_s((1, 1))
        .with_sleep_for_s((30, 30));
    engine.set_idle_plan(IdlePlan {
        sleep_after_s: (1, 1),
        sleep_for_s: (30, 30),
        ..plan.clone()
    });
    settle(&mut engine, &snapshot(100));
    let asleep = engine.tick(&WorldSnapshot {
        elapsed_ms: 1_000,
        ..snapshot(100)
    });
    assert_eq!(asleep.state, State::Asleep, "asleep first: {asleep:?}");
    let refused = engine.tick(&proposing("greet"));
    assert_eq!(
        refused.refused.as_deref(),
        Some("greet"),
        "asleep refuses greet: {refused:?}"
    );
    assert_ne!(refused.animation, "react", "greet must not start asleep");
}

/// A Primitive Behavior continues into a Behavior playing an Animation
/// after its Primitives finish (shipped cat prowl → groom).
#[test]
fn primitive_then_animation_starts_the_animation_after_the_pass() {
    use crate::character::{Behavior, IdleMember, IdlePlan, DEFAULT_WEIGHT};
    let mut behaviors = BTreeMap::new();
    behaviors.insert(
        "prowl".to_string(),
        Behavior {
            primitives: vec![Primitive::Walk],
            animation: None,
            then: Some("groom".to_string()),
            weight: DEFAULT_WEIGHT,
            trigger: None,
            idle_type: false,
        },
    );
    behaviors.insert(
        "groom".to_string(),
        Behavior {
            primitives: vec![],
            animation: Some("grooming".to_string()),
            then: None,
            weight: DEFAULT_WEIGHT,
            trigger: None,
            idle_type: false,
        },
    );
    let mut engine = a_resting_sprite().with_behaviors(behaviors);
    engine.set_idle_plan(IdlePlan {
        loops: vec![IdleMember {
            name: "idle".into(),
            weight: 1,
            frames: 1,
            fps: 1,
        }],
        gestures: vec![IdleMember {
            name: "grooming".into(),
            weight: 1,
            frames: 6,
            fps: 6,
        }],
        digits: Vec::new(),
        react: None,
        possessed: None,
        idle_gesture_every_s: (10, 30),
        sleep_after_s: DEFAULT_SLEEP_AFTER_S,
        sleep_for_s: DEFAULT_SLEEP_FOR_S,
    });
    let started = engine.tick(&proposing("prowl"));
    assert_eq!(
        started.playing_behavior.as_deref(),
        Some("prowl"),
        "{started:?}"
    );
    // Walk is PRIMITIVE_MS (600). Drain it and the following ticks.
    let mut saw_groom = false;
    for _ in 0..20 {
        let frame = engine.tick(&snapshot(100));
        if frame.playing_gesture.as_deref() == Some("grooming")
            || frame.playing_behavior.as_deref() == Some("groom")
        {
            saw_groom = true;
            break;
        }
    }
    assert!(
        saw_groom,
        "prowl then=groom must start the grooming animation"
    );
}

/// A Behavior playing an Animation continues into Primitives after one pass.
#[test]
fn animation_then_primitive_starts_after_the_animation_pass() {
    use crate::character::{Behavior, IdleMember, IdlePlan, DEFAULT_WEIGHT};
    let mut behaviors = BTreeMap::new();
    behaviors.insert(
        "groom".to_string(),
        Behavior {
            primitives: vec![],
            animation: Some("grooming".to_string()),
            then: Some("greet".to_string()),
            weight: DEFAULT_WEIGHT,
            trigger: None,
            idle_type: false,
        },
    );
    behaviors.insert(
        "greet".to_string(),
        Behavior {
            primitives: vec![Primitive::React],
            animation: None,
            then: None,
            weight: DEFAULT_WEIGHT,
            trigger: None,
            idle_type: false,
        },
    );
    let mut engine = a_resting_sprite().with_behaviors(behaviors);
    engine.set_idle_plan(IdlePlan {
        loops: vec![IdleMember {
            name: "idle".into(),
            weight: 1,
            frames: 1,
            fps: 1,
        }],
        gestures: vec![IdleMember {
            name: "grooming".into(),
            weight: 1,
            frames: 6,
            fps: 6,
        }],
        digits: Vec::new(),
        react: None,
        possessed: None,
        idle_gesture_every_s: (10, 30),
        sleep_after_s: DEFAULT_SLEEP_AFTER_S,
        sleep_for_s: DEFAULT_SLEEP_FOR_S,
    });
    let started = engine.tick(&proposing("groom"));
    assert_eq!(
        started.playing_gesture.as_deref(),
        Some("grooming"),
        "{started:?}"
    );
    // A `then` start is not a proposal, so the frame reports no new Behavior.
    groom_pass_then(
        &mut engine,
        started.animation_ms,
        "greet",
        Primitive::React,
        "react",
        false,
    );
}

#[test]
fn a_proposal_offered_under_do_not_disturb_is_not_applied() {
    let mut engine = a_resting_sprite();
    engine.set_do_not_disturb(true);

    let refused = engine.tick(&proposing("greet"));

    assert_eq!(
        refused.animation, "idle",
        "the proposal was refused and the sprite stays idle"
    );
    assert_eq!(
        refused.behavior, None,
        "no Behavior started playing on this frame"
    );
    assert!(
        refused.position.y <= 800.0,
        "the Character stays on screen: {refused:?}"
    );
}

/// Turning Do Not Disturb off resumes proposals on the next wake without
/// reconstructing the Engine.
#[test]
fn the_same_proposal_is_applied_once_do_not_disturb_is_off() {
    let mut engine = a_resting_sprite();
    engine.set_do_not_disturb(true);

    engine.tick(&proposing("greet"));

    engine.set_do_not_disturb(false);
    let applied = engine.tick(&proposing("greet"));

    assert_eq!(
        applied.animation, "react",
        "the proposal is applied once Do Not Disturb is off"
    );
    assert_eq!(applied.behavior, Some("greet".to_string()));
}

#[test]
fn poke_still_plays_react_while_do_not_disturb_is_on() {
    let mut engine = a_resting_sprite();
    engine.set_do_not_disturb(true);

    let poked = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..snapshot(100)
    });

    assert_eq!(
        poked.animation, "react",
        "Poke still plays react while Do Not Disturb is on"
    );
}

#[test]
fn engine_passes_dialogue_through_regardless_of_dnd() {
    let mut engine = a_resting_sprite();
    engine.set_do_not_disturb(true);

    let frame = engine.tick(&WorldSnapshot {
        proposal: Some(BehaviorProposal {
            behavior: "greet".to_string(),
            dialogue: Some("hello there".to_string()),
            direction: None,
            source: AnimationSource::LocalDirector,
        }),
        ..snapshot(100)
    });

    assert_eq!(
        frame.dialogue.map(|line| line.text),
        Some("hello there".to_string()),
        "Engine passes dialogue through; DND blocking happens at Director level"
    );
    assert_eq!(frame.animation, "idle", "behavior is refused under DND");
}

/// Talk plays for PRIMITIVE_MS, independent of bubble duration.
#[test]
fn dialogue_with_empty_behavior_plays_talk() {
    let mut engine = a_resting_sprite();

    let spoken = engine.tick(&WorldSnapshot {
        proposal: Some(BehaviorProposal {
            behavior: String::new(),
            dialogue: Some("hello there".to_string()),
            direction: None,
            source: AnimationSource::LocalDirector,
        }),
        ..snapshot(100)
    });

    assert_eq!(
        spoken.animation, "talk",
        "dialogue with no Behavior plays talk"
    );
    assert_eq!(
        spoken.dialogue.as_ref().map(|line| line.text.as_str()),
        Some("hello there")
    );

    let playing: Vec<&'static str> = (0..10)
        .map(|_| engine.tick(&snapshot(100)).animation)
        .collect();

    let talk_ticks = playing.iter().filter(|&&anim| anim == "talk").count();
    assert!(
        talk_ticks == 5,
        "talk holds for PRIMITIVE_MS (600ms = 5 more ticks after the first): {playing:?}"
    );
}

/// The Behavior and its dialogue are independent.
#[test]
fn dialogue_with_a_playable_behavior_plays_the_behavior_not_talk() {
    let mut engine = a_resting_sprite();

    let spoken = engine.tick(&WorldSnapshot {
        proposal: Some(BehaviorProposal {
            behavior: "greet".to_string(),
            dialogue: Some("hi".to_string()),
            direction: None,
            source: AnimationSource::LocalDirector,
        }),
        ..snapshot(100)
    });

    assert_eq!(
        spoken.animation, "react",
        "greet plays its own animation, not talk"
    );
    assert_eq!(
        spoken.dialogue.as_ref().map(|line| line.text.as_str()),
        Some("hi")
    );
    assert_eq!(spoken.behavior, Some("greet".to_string()));
}

#[test]
fn a_behavior_without_dialogue_does_not_play_talk() {
    let mut engine = a_resting_sprite();

    let silent = engine.tick(&WorldSnapshot {
        proposal: Some(BehaviorProposal {
            behavior: "greet".to_string(),
            dialogue: None,
            direction: None,
            source: AnimationSource::LocalDirector,
        }),
        ..snapshot(100)
    });

    assert_eq!(silent.animation, "react", "greet plays its own animation");
    assert_eq!(silent.dialogue, None);
    assert_eq!(silent.behavior, Some("greet".to_string()));
}

#[test]
fn near_indifferent_keeps_the_sprite_doing_whatever_it_was_doing() {
    let mut engine = a_resting_sprite()
        .with_cursor_reactions(CursorReaction::Indifferent, CursorReaction::Indifferent);

    let far = engine.tick(&WorldSnapshot {
        cursor: Point {
            x: 1000.0,
            y: 100.0,
        },
        ..snapshot(16)
    });
    assert_eq!(far.animation, "idle");

    let near = engine.tick(&WorldSnapshot {
        cursor: Point {
            x: engine.position.x + 50.0,
            y: engine.position.y,
        },
        ..snapshot(16)
    });
    assert_eq!(near.animation, "idle", "indifferent means no reaction");
}

#[test]
fn near_speak_plays_talk_when_cursor_enters_radius() {
    let mut engine = a_resting_sprite()
        .with_cursor_reactions(CursorReaction::Speak, CursorReaction::Indifferent);

    let near = engine.tick(&WorldSnapshot {
        cursor: Point {
            x: engine.position.x + 50.0,
            y: engine.position.y,
        },
        ..snapshot(16)
    });
    assert_eq!(near.animation, "talk", "speak reaction plays talk");
}

#[test]
fn near_face_turns_the_sprite_toward_the_cursor() {
    let mut engine =
        a_resting_sprite().with_cursor_reactions(CursorReaction::Face, CursorReaction::Indifferent);
    engine.facing = -1.0;

    let near = engine.tick(&WorldSnapshot {
        cursor: Point {
            x: engine.position.x + 50.0,
            y: engine.position.y,
        },
        ..snapshot(16)
    });
    assert_eq!(near.facing, 1.0, "sprite faces right toward the cursor");
}

#[test]
fn near_react_plays_react_when_cursor_enters_radius() {
    let mut engine = a_resting_sprite()
        .with_cursor_reactions(CursorReaction::React, CursorReaction::Indifferent);

    let near = engine.tick(&WorldSnapshot {
        cursor: Point {
            x: engine.position.x + 50.0,
            y: engine.position.y,
        },
        ..snapshot(16)
    });
    assert_eq!(near.animation, "react", "react reaction plays react");
}

#[test]
fn chase_is_refused_under_do_not_disturb() {
    let mut engine = a_resting_sprite();
    engine.set_do_not_disturb(true);

    let frame = engine.tick(&WorldSnapshot {
        proposal: Some(BehaviorProposal {
            behavior: "chase-test".to_string(),
            dialogue: None,
            direction: None,
            source: AnimationSource::LocalDirector,
        }),
        cursor: Point {
            x: engine.position.x + 200.0,
            y: engine.position.y,
        },
        ..snapshot(16)
    });

    assert_eq!(frame.animation, "idle", "DND refuses chase proposals");
}

#[test]
fn cursor_reactions_play_under_do_not_disturb() {
    let mut engine =
        a_resting_sprite().with_cursor_reactions(CursorReaction::Speak, CursorReaction::React);
    engine.set_do_not_disturb(true);

    let sprite_x = engine.position.x;
    let sprite_y = engine.position.y;

    // Start with cursor far away. Seeds `last_cursor` so the enter below is
    // a crossing, not a spawn.
    engine.tick(&WorldSnapshot {
        cursor: Point {
            x: sprite_x + 500.0,
            y: sprite_y,
        },
        ..snapshot(16)
    });

    // Slowly approach to avoid triggering Rush. Outside Near, speed cannot
    // Rush at all; the last step (160 → 149) is 11 points in 16 ms =
    // 687 pt/s, under `RUSH_VELOCITY`.
    engine.tick(&WorldSnapshot {
        cursor: Point {
            x: sprite_x + 450.0,
            y: sprite_y,
        },
        ..snapshot(16)
    });

    engine.tick(&WorldSnapshot {
        cursor: Point {
            x: sprite_x + 400.0,
            y: sprite_y,
        },
        ..snapshot(16)
    });

    engine.tick(&WorldSnapshot {
        cursor: Point {
            x: sprite_x + 250.0,
            y: sprite_y,
        },
        ..snapshot(16)
    });

    engine.tick(&WorldSnapshot {
        cursor: Point {
            x: sprite_x + 200.0,
            y: sprite_y,
        },
        ..snapshot(16)
    });

    engine.tick(&WorldSnapshot {
        cursor: Point {
            x: sprite_x + 160.0,
            y: sprite_y,
        },
        ..snapshot(16)
    });

    let near = engine.tick(&WorldSnapshot {
        cursor: Point {
            x: sprite_x + 149.0,
            y: sprite_y,
        },
        ..snapshot(16)
    });
    assert_eq!(
        near.animation, "talk",
        "Near reaction (speak) plays under DND (answers the user)"
    );
}

/// Driving the sprite under a resting cursor is not a dwell.
#[test]
fn a_possessed_sprite_under_a_resting_cursor_does_not_address() {
    let mut engine = a_resting_sprite();
    let on_sprite = WorldSnapshot {
        cursor: Point {
            x: engine.position.x,
            y: engine.position.y,
        },
        elapsed_ms: DWELL_MS + 1,
        ..snapshot(16)
    };
    engine.set_possessed(true);
    for _ in 0..2 {
        let possessed = engine.tick(&on_sprite);
        assert!(!possessed.addressed, "a possessed dwell stays quiet");
    }

    engine.set_possessed(false);
    let released = engine.tick(&on_sprite);
    assert!(released.addressed, "the same dwell addresses once released");
}

#[test]
fn passing_cursor_does_not_address() {
    let mut engine = a_resting_sprite();
    let sprite_x = engine.position.x;
    let sprite_y = engine.position.y;

    let approach = engine.tick(&WorldSnapshot {
        cursor: Point {
            x: sprite_x - 50.0,
            y: sprite_y,
        },
        ..snapshot(16)
    });
    assert!(!approach.addressed, "not addressed while approaching");

    let over = engine.tick(&WorldSnapshot {
        cursor: Point {
            x: sprite_x,
            y: sprite_y,
        },
        elapsed_ms: 16,
        ..snapshot(16)
    });
    assert!(
        !over.addressed,
        "not addressed: only on sprite for 16ms, below threshold"
    );

    let past = engine.tick(&WorldSnapshot {
        cursor: Point {
            x: sprite_x + 50.0,
            y: sprite_y,
        },
        ..snapshot(16)
    });
    assert!(!past.addressed, "not addressed after passing through");
}

/// The cooldown's edge, pinned to the tick. A tick is 100 ms and the Poke
/// sets POKE_COOLDOWN_MS after that tick's decrement, so the cooldown is
/// exactly POKE_COOLDOWN_MS / 100 ticks after the Poke.
#[test]
fn the_cooldown_ends_on_the_tick_it_says_it_does() {
    let ticks = (POKE_COOLDOWN_MS / 100) as usize;
    let propose_after = |plain: usize| {
        let mut engine = a_character_at(Point { x: 200.0, y: 0.0 });
        settle(&mut engine, &a_long_perch());
        engine.tick(&WorldSnapshot {
            verbs: vec![Verb::Poke],
            ..a_long_perch()
        });
        for _ in 0..plain {
            engine.tick(&a_long_perch());
        }
        engine.tick(&WorldSnapshot {
            proposal: walk(),
            ..a_long_perch()
        });
        engine.tick(&a_long_perch()).velocity.x
    };

    assert_eq!(
        propose_after(ticks - 2),
        0.0,
        "one tick short, still settling"
    );
    assert_eq!(
        propose_after(ticks - 1),
        WALK_SPEED,
        "on the tick, taken up"
    );
}

/// Ticks through the rest of `groom`'s one `grooming` pass (6 frames at
/// 6 fps), then asserts `behavior` starts on `primitive`, drawn as `drawn`, the
/// tick it ends.
fn groom_pass_then(
    engine: &mut Engine,
    mut ms: u32,
    behavior: &str,
    primitive: Primitive,
    drawn: &str,
    proposed: bool,
) {
    loop {
        let frame = engine.tick(&snapshot(100));
        if frame.playing_gesture.is_some() {
            ms += 100;
            assert_eq!(frame.playing_gesture.as_deref(), Some("grooming"));
            assert_eq!(frame.playing_behavior.as_deref(), Some("groom"));
            assert_eq!(frame.playing_primitive, None);
            assert_eq!(frame.art_name(), "grooming");
            assert_eq!(frame.animation_ms, ms, "one unbroken pass: {frame:?}");
            assert!(ms < 1_000, "the pass ends at 1000 ms: {frame:?}");
            continue;
        }
        assert_eq!(ms, 900, "the whole pass played first: {frame:?}");
        assert_eq!(frame.playing_behavior.as_deref(), Some(behavior));
        assert_eq!(frame.behavior.as_deref(), proposed.then_some(behavior));
        assert_eq!(frame.playing_primitive, Some(primitive));
        assert_eq!(frame.art_name(), drawn, "{frame:?}");
        assert_eq!(frame.animation_ms, 0, "{frame:?}");
        return;
    }
}

#[test]
fn rush_plays_the_rush_reaction_once_on_high_velocity_approach() {
    let mut engine = a_resting_sprite()
        .with_cursor_reactions(CursorReaction::Indifferent, CursorReaction::React);

    // The first sample is outside Near so `last_cursor` has a position to
    // measure speed from.
    let mut last_x = engine.position.x + 300.0;
    for _ in 0..3 {
        let frame = engine.tick(&WorldSnapshot {
            cursor: Point {
                x: last_x,
                y: engine.position.y,
            },
            ..snapshot(16)
        });
        last_x -= 100.0;
        if frame.animation == "react" {
            for _ in 0..5 {
                let _staying = engine.tick(&WorldSnapshot {
                    cursor: Point {
                        x: engine.position.x + 50.0,
                        y: engine.position.y,
                    },
                    ..snapshot(16)
                });
            }
            return;
        }
    }
    panic!("Rush reaction was not triggered");
}

/// `react` plays its art through once, like an idle-gesture, rather than
/// for a fixed turn that cuts a long wave short. Art that loops forever
/// ends at its wrap, and a second Poke plays it again from frame 0.
#[test]
fn a_poke_plays_one_pass_of_the_react_art_then_idles() {
    let mut engine = reacting_in(OnePass { frames: 6, fps: 4 });
    assert_eq!(reaction_ms(&mut engine), 1_500, "six frames at 4 fps");
    assert_eq!(engine.tick(&snapshot(100)).animation, "idle");

    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..snapshot(100)
    });
    let again = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..snapshot(100)
    });
    assert_eq!((again.animation, again.animation_ms), ("react", 0));
}

#[test]
fn dwell_addresses_the_director() {
    let mut engine = a_resting_sprite();
    let sprite_x = engine.position.x;
    let sprite_y = engine.position.y;

    let on_sprite = engine.tick(&WorldSnapshot {
        cursor: Point {
            x: sprite_x,
            y: sprite_y,
        },
        ..snapshot(16)
    });
    assert!(!on_sprite.addressed, "not addressed yet");

    // Cursor rests for half the dwell threshold.
    let dwelling = engine.tick(&WorldSnapshot {
        cursor: Point {
            x: sprite_x,
            y: sprite_y,
        },
        elapsed_ms: DWELL_MS / 2,
        ..snapshot(16)
    });
    assert!(!dwelling.addressed, "still not addressed yet");

    let addressed = engine.tick(&WorldSnapshot {
        cursor: Point {
            x: sprite_x,
            y: sprite_y,
        },
        elapsed_ms: DWELL_MS / 2 + 1,
        ..snapshot(16)
    });
    assert!(addressed.addressed, "addressed after dwell threshold");
    assert_eq!(addressed.animation, "talk", "plays talk's first moment");

    let still_dwelling = engine.tick(&WorldSnapshot {
        cursor: Point {
            x: sprite_x,
            y: sprite_y,
        },
        ..snapshot(16)
    });
    assert!(
        !still_dwelling.addressed,
        "addressed only once per dwell session"
    );
}

/// An Engine whose `react` art is `pass`, and nothing else in its plan.
fn reacting_in(pass: OnePass) -> Engine {
    let mut engine = Engine::new(Point { x: 500.0, y: 100.0 });
    engine.set_idle_plan(IdlePlan {
        loops: Vec::new(),
        gestures: Vec::new(),
        digits: Vec::new(),
        react: Some(pass),
        possessed: None,
        idle_gesture_every_s: DEFAULT_IDLE_GESTURE_EVERY_S,
        sleep_after_s: DEFAULT_SLEEP_AFTER_S,
        sleep_for_s: DEFAULT_SLEEP_FOR_S,
    });
    settle(&mut engine, &snapshot(100));
    engine
}

/// How long `react` holds the screen after a Poke, in 100ms ticks.
fn reaction_ms(engine: &mut Engine) -> u32 {
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..snapshot(100)
    });
    let ticks = (0..100)
        .take_while(|_| engine.tick(&snapshot(100)).animation == "react")
        .count() as u32;
    (ticks + 1) * 100
}
