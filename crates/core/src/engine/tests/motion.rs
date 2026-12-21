//! Falls, throws, grabs, walls, climbs and walks, read off real Frames.
use super::*;

/// A held walk carries the sprite to the display edge on purpose: that is
/// how it reaches the wall. Correcting a moving sprite teleports it back
/// a step each time it closes the gap, and the wall becomes unreachable.
#[test]
fn a_walk_reaches_the_display_edge_without_being_set_back() {
    let mut engine = a_character_at(Point { x: 300.0, y: 0.0 });
    settle(&mut engine, &snapshot(16));
    engine.tick(&WorldSnapshot {
        cursor: Point { x: 300.0, y: 400.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(16)
    });
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: -200.0, y: 0.0 },
        }],
        ..snapshot(16)
    });
    settle(&mut engine, &snapshot(16));
    engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..snapshot(16)
    });

    let mut previous = engine.tick(&snapshot(16));
    for _ in 0..400 {
        let frame = engine.tick(&snapshot(16));
        if frame.state == State::Climbing {
            return; // the wall was reached, which is what a walk is for
        }
        assert!(
            frame.position.x <= previous.position.x,
            "walking left never moves the sprite back right: {} -> {}",
            previous.position.x,
            frame.position.x
        );
        previous = frame;
    }
    panic!("the walk never reached the display edge: {previous:?}");
}

/// The gate is one rule for every State not standing on something: asleep
/// is woken out of rather than acted from, and a climb has no more floor
/// than a fall. `settle` opens on `sit`, which neither draws.
#[test]
fn a_behavior_that_settles_is_refused_asleep_and_mid_climb() {
    let mut engine = a_resting_sprite().with_sleep_after_s((1, 1));
    assert_eq!(engine.tick(&snapshot(1_000)).state, State::Asleep);

    let asleep = engine.tick(&proposing("settle"));
    assert_eq!(asleep.state, State::Asleep);
    assert_eq!(asleep.animation, "sleep", "it stays asleep instead");

    let mut engine = a_character_at(Point { x: 900.0, y: 400.0 });
    engine.tick(&WorldSnapshot {
        cursor: Point { x: 900.0, y: 400.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    assert_eq!(
        engine
            .tick(&WorldSnapshot {
                verbs: vec![Verb::Throw {
                    velocity: Point { x: 2000.0, y: 0.0 },
                }],
                ..snapshot(100)
            })
            .state,
        State::Climbing
    );

    let climbing = engine.tick(&proposing("settle"));
    assert_eq!(climbing.state, State::Climbing);
    assert_eq!(climbing.animation, "climb", "it goes on climbing");
}

/// Losing its footing abandons the rest of a Behavior, and the name has to
/// go with the Primitives: a Behavior reported as playing after the hand
/// took the sprite away is a trace that lies about the screen.
#[test]
fn a_grab_mid_behavior_drops_the_behavior_with_it() {
    let mut engine = a_resting_sprite();
    assert_eq!(
        engine.tick(&proposing("greet")).playing_behavior.as_deref(),
        Some("greet")
    );

    let grabbed = engine.tick(&WorldSnapshot {
        cursor: Point { x: 400.0, y: 200.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    assert_eq!(grabbed.state, State::Dragged);
    assert_eq!(grabbed.playing_behavior, None);
    assert_eq!(grabbed.playing_primitive, None);
}

/// The Engine learns nothing about menu bars here. It is handed the usable
/// part of the display instead of the whole of it, and the ceiling it
/// already derives moves with it.
#[test]
fn a_climb_ends_at_the_usable_top_rather_than_behind_the_menu_bar() {
    // A display reserving 30 points at the top, as a menu bar does.
    let usable = || WorldSnapshot {
        displays: vec![Rect {
            x: 0.0,
            y: 30.0,
            width: 1000.0,
            height: 770.0,
        }],
        elapsed_ms: 100,
        ..WorldSnapshot::default()
    };

    let mut engine = Engine::new(Point { x: 900.0, y: 400.0 });
    engine.tick(&WorldSnapshot {
        cursor: Point { x: 900.0, y: 400.0 },
        verbs: vec![Verb::Grab],
        ..usable()
    });
    let caught = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: 2000.0, y: 0.0 },
        }],
        ..usable()
    });
    assert_eq!(caught.state, State::Climbing);

    let highest = (0..200)
        .map(|_| engine.tick(&usable()).position.y)
        .fold(f64::INFINITY, f64::min);
    assert_eq!(
        highest, 158.0,
        "it lets go with the art still on the usable frame, not at \
         the display's own top of 0"
    );

    let landed = settle(&mut engine, &usable());
    assert_eq!(
        landed.position.y, 800.0,
        "and falls to the usable floor, which this display does not inset"
    );
}

/// Verbs in the same tick resolve deterministically. A Grab and a Poke
/// together is a press becoming a drag, and the hand wins: a sprite that
/// reacts instead of being picked up ignored you.
#[test]
fn a_grab_and_a_poke_in_one_tick_resolve_the_same_way_every_time() {
    let together = || WorldSnapshot {
        cursor: Point { x: 400.0, y: 200.0 },
        verbs: vec![Verb::Poke, Verb::Grab],
        ..snapshot(100)
    };
    let reversed = || WorldSnapshot {
        verbs: vec![Verb::Grab, Verb::Poke],
        ..together()
    };

    let mut engine = Engine::new(Point { x: 500.0, y: 100.0 });
    let first = engine.tick(&together());

    let mut engine = Engine::new(Point { x: 500.0, y: 100.0 });
    let second = engine.tick(&reversed());

    assert_eq!(
        first.state,
        State::Dragged,
        "the hand wins over the reaction"
    );
    assert_eq!(first.position, Point { x: 500.0, y: 100.0 });
    assert_eq!(
        first, second,
        "and the order the verbs arrive in changes nothing"
    );
}

/// A Grab overrides any State. The hand is the one input that outranks
/// everything else the sprite might be doing, because a companion you
/// cannot pick up whenever you like is furniture.
#[test]
fn a_grab_takes_the_sprite_out_of_whatever_state_it_was_in() {
    let day = a_day_in_the_life();

    for state in [
        State::Grounded,
        State::Falling,
        State::Dragged,
        State::Perched,
        State::Climbing,
        State::Asleep,
    ] {
        // Replay the day only as far as the first tick in this State, so
        // the Grab lands on a sprite that is genuinely in it.
        let mut engine = Engine::new(Point { x: 100.0, y: 0.0 })
            .with_sleep_after_s((1, 1))
            .with_sleep_for_s((600, 600));
        assert!(
            day.iter().any(|s| engine.tick(s).state == state),
            "{state:?} is never reached, so the Grab is untested from it"
        );

        let at = engine.feet();
        let grabbed = engine.tick(&WorldSnapshot {
            cursor: Point { x: 640.0, y: 360.0 },
            verbs: vec![Verb::Grab],
            ..snapshot(100)
        });

        assert_eq!(grabbed.state, State::Dragged, "grabbed while {state:?}");
        // The day pressed at the feet. A new grab stays there; the carry
        // from an existing drag lands on the cursor.
        if state == State::Dragged {
            assert_eq!(grabbed.position, Point { x: 640.0, y: 360.0 });
        } else {
            assert_eq!(grabbed.position, at);
        }
    }
}

/// A possession edge on the tick of a pickup waits for the next free tick
/// rather than take the pickup's place.
#[test]
fn a_possession_edge_yields_the_tick_to_a_hand_cue() {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 });
    let world = snapshot(100);
    settle(&mut engine, &world);

    engine.set_possessed(true);
    let press = WorldSnapshot {
        cursor: engine.feet(),
        verbs: vec![Verb::Grab],
        ..world
    };
    let cues: Vec<Option<Cue>> = (0..3).map(|_| engine.tick(&press).cue).collect();
    assert_eq!(cues, vec![Some(Cue::Pickup), Some(Cue::Possess), None]);
}

/// Pickup is the edge `on_verbs` reports for the grab that takes hold.
/// A Grab that continues is not an edge. Letting go is, and the drop
/// sounds on landing rather than on that edge's own tick.
#[test]
fn the_pickup_and_release_cues_read_the_dragged_edge() {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 });
    let world = snapshot(100);
    settle(&mut engine, &world);

    let press = WorldSnapshot {
        cursor: engine.feet(),
        verbs: vec![Verb::Grab],
        ..world.clone()
    };
    let (_, _, picked_up) = transition::on_verbs(engine.state, &press.verbs, engine.possessed);
    assert_eq!(picked_up, Some(transition::Edge::PickedUp));
    assert_eq!(engine.tick(&press).cue, Some(Cue::Pickup));

    let at = Point { x: 200.0, y: 200.0 };
    let held = WorldSnapshot {
        cursor: at,
        verbs: vec![Verb::Grab],
        ..world.clone()
    };
    let (_, _, held_edge) = transition::on_verbs(engine.state, &held.verbs, engine.possessed);
    assert_eq!(held_edge, None);
    assert_eq!(engine.tick(&held).cue, None);

    let release = WorldSnapshot {
        cursor: at,
        ..world.clone()
    };
    let (_, _, let_go) = transition::on_verbs(engine.state, &release.verbs, engine.possessed);
    assert_eq!(let_go, Some(transition::Edge::LetGo));
    assert_eq!(engine.tick(&release).cue, None, "silent until it lands");

    let landed: Vec<Cue> = (0..60).filter_map(|_| engine.tick(&world).cue).collect();
    assert_eq!(landed, vec![Cue::Drop]);
}

/// Let go with the feet already at the floor: the landing is at once,
/// and still one cue.
#[test]
fn a_drop_that_lands_at_once_cues_once() {
    let mut engine = Engine::new(Point { x: 300.0, y: 0.0 });
    let floor = settle(&mut engine, &snapshot(100)).position;
    let (_, cues) = released_from(engine, floor, Vec::new(), &snapshot(100));
    assert_eq!(cues, vec![(Cue::Drop, State::Grounded)]);
}

/// A straight-up toss (no horizontal velocity) still lands as Throw, not
/// Drop. The cue kind is set at release, not derived from impact velocity.
#[test]
fn a_straight_up_toss_lands_as_throw() {
    let mut engine = Engine::new(Point { x: 300.0, y: 0.0 });
    settle(&mut engine, &snapshot(100));
    let (_, cues) = released_from(
        engine,
        Point { x: 300.0, y: 200.0 },
        vec![Verb::Throw {
            velocity: Point { x: 0.0, y: -200.0 },
        }],
        &snapshot(100),
    );
    assert_eq!(cues, vec![(Cue::Throw, State::Grounded)]);
}

/// The Shell holds a launch fall by giving the Engine no time. That must
/// leave the spawn pose where it is, and the fall must still play its Drop.
#[test]
fn a_tick_with_no_time_holds_a_startup_fall_at_its_spawn_point() {
    let spawn = Point { x: 300.0, y: 200.0 };
    let mut engine = Engine::new(spawn);
    for _ in 0..30 {
        let frame = engine.tick(&snapshot(0));
        assert_eq!(frame.position, spawn, "no time, no motion");
        assert_eq!(frame.state, State::Falling, "still about to drop");
        assert_eq!(frame.cue, None, "nothing plays yet");
        assert_eq!(frame.animation_ms, 0, "the pose does not advance");
    }
    let cues: Vec<Cue> = (0..200)
        .filter_map(|_| engine.tick(&snapshot(100)).cue)
        .collect();
    assert_eq!(cues, vec![Cue::Drop], "the held fall still lands with Drop");
}

#[test]
fn wall_ripple_on_negative_origin_display_left_wall() {
    let display = Rect {
        x: -1000.0,
        y: 100.0,
        width: 1000.0,
        height: 800.0,
    };
    let mut engine = Engine::new(Point {
        x: -900.0,
        y: 200.0,
    });
    let world = WorldSnapshot {
        displays: vec![display],
        elapsed_ms: 100,
        ..WorldSnapshot::default()
    };
    settle(&mut engine, &world);
    let at = Point {
        x: -900.0,
        y: 600.0,
    };
    carry(&mut engine, at, &world);
    let mut frames = vec![engine.tick(&WorldSnapshot {
        cursor: at,
        verbs: vec![Verb::Throw {
            velocity: Point { x: -3000.0, y: 0.0 },
        }],
        ..world.clone()
    })];
    frames.extend((0..400).map(|_| engine.tick(&world)));
    assert_eq!(
        wall_ripples(&frames),
        vec![RippleContact {
            point: Point {
                x: display.x,
                y: display.y + display.height / 2.0,
            },
            normal: Point { x: 1.0, y: 0.0 },
        }],
        "one ripple at the left edge of a negative-origin display, centred, facing right"
    );
}

#[test]
fn wall_ripple_on_negative_origin_display_right_wall() {
    let display = Rect {
        x: -1000.0,
        y: 100.0,
        width: 1000.0,
        height: 800.0,
    };
    let mut engine = Engine::new(Point {
        x: -100.0,
        y: 200.0,
    });
    let world = WorldSnapshot {
        displays: vec![display],
        elapsed_ms: 100,
        ..WorldSnapshot::default()
    };
    settle(&mut engine, &world);
    let at = Point {
        x: -100.0,
        y: 600.0,
    };
    carry(&mut engine, at, &world);
    let mut frames = vec![engine.tick(&WorldSnapshot {
        cursor: at,
        verbs: vec![Verb::Throw {
            velocity: Point { x: 3000.0, y: 0.0 },
        }],
        ..world.clone()
    })];
    frames.extend((0..400).map(|_| engine.tick(&world)));
    assert_eq!(
        wall_ripples(&frames),
        vec![RippleContact {
            point: Point {
                x: display.x + display.width,
                y: display.y + display.height / 2.0,
            },
            normal: Point { x: -1.0, y: 0.0 },
        }],
        "one ripple at the right edge of a negative-origin display, centred, facing left"
    );
}

/// The work area excludes menu bar, Dock and taskbar. With a menu bar at
/// y=30 the full-display center is 400 and the work-area center is 415.
#[test]
fn wall_ripple_centers_in_work_area_not_full_display() {
    let work_area = Rect {
        x: 0.0,
        y: 30.0,
        width: 1000.0,
        height: 770.0,
    };
    let mut engine = Engine::new(Point { x: 100.0, y: 200.0 });
    let world = WorldSnapshot {
        displays: vec![work_area],
        elapsed_ms: 100,
        ..WorldSnapshot::default()
    };
    settle(&mut engine, &world);
    let at = Point { x: 100.0, y: 600.0 };
    carry(&mut engine, at, &world);
    let mut frames = vec![engine.tick(&WorldSnapshot {
        cursor: at,
        verbs: vec![Verb::Throw {
            velocity: Point { x: -3000.0, y: 0.0 },
        }],
        ..world.clone()
    })];
    frames.extend((0..400).map(|_| engine.tick(&world)));
    assert_eq!(
        wall_ripples(&frames),
        vec![RippleContact {
            point: Point { x: 0.0, y: 415.0 },
            normal: Point { x: 1.0, y: 0.0 },
        }],
        "ripple centered in work area (y=30+770/2=415), not full display (y=0+800/2=400)"
    );
}

#[test]
fn display_edge_ripple_at_contact_x() {
    let display = Rect {
        x: 100.0,
        y: 0.0,
        width: 1000.0,
        height: 800.0,
    };
    let mut engine = Engine::new(Point { x: 500.0, y: 0.0 });
    let world = WorldSnapshot {
        displays: vec![display],
        elapsed_ms: 100,
        ..WorldSnapshot::default()
    };
    settle(&mut engine, &world);

    let at = Point { x: 200.0, y: 600.0 };
    carry(&mut engine, at, &world);
    let frame = engine.tick(&WorldSnapshot {
        cursor: at,
        verbs: vec![Verb::Throw {
            velocity: Point { x: -3000.0, y: 0.0 },
        }],
        ..world.clone()
    });

    assert_eq!(
        frame.contact,
        Some(RippleContact {
            point: Point {
                x: display.x,
                y: 400.0,
            },
            normal: Point { x: 1.0, y: 0.0 },
        }),
        "ripple at display left edge contact x"
    );
}

/// A throw into the left screen edge puts the ripple on the wall edge,
/// facing right. The renderer applies the visual inset.
#[test]
fn a_throw_into_the_left_wall_positions_ripple_inside_bounds() {
    let display = Rect {
        x: 0.0,
        y: 0.0,
        width: 1000.0,
        height: 800.0,
    };
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 });
    let world = WorldSnapshot {
        displays: vec![display],
        elapsed_ms: 100,
        ..WorldSnapshot::default()
    };
    settle(&mut engine, &world);
    let at = Point { x: 100.0, y: 600.0 };
    carry(&mut engine, at, &world);
    let mut frames = vec![engine.tick(&WorldSnapshot {
        cursor: at,
        verbs: vec![Verb::Throw {
            velocity: Point { x: -3000.0, y: 0.0 },
        }],
        ..world.clone()
    })];
    frames.extend((0..400).map(|_| engine.tick(&world)));
    assert_eq!(
        wall_ripples(&frames),
        vec![RippleContact {
            point: Point { x: 0.0, y: 400.0 },
            normal: Point { x: 1.0, y: 0.0 },
        }],
        "one ripple at display.x, centred in the display, facing right"
    );
}

/// A throw into the right screen edge puts the ripple on the wall edge,
/// facing left. The renderer applies the visual inset.
#[test]
fn a_throw_into_the_right_wall_positions_ripple_inside_bounds() {
    let display = Rect {
        x: 0.0,
        y: 0.0,
        width: 1000.0,
        height: 800.0,
    };
    let mut engine = Engine::new(Point { x: 900.0, y: 0.0 });
    let world = WorldSnapshot {
        displays: vec![display],
        elapsed_ms: 100,
        ..WorldSnapshot::default()
    };
    settle(&mut engine, &world);
    let at = Point { x: 900.0, y: 600.0 };
    carry(&mut engine, at, &world);
    let mut frames = vec![engine.tick(&WorldSnapshot {
        cursor: at,
        verbs: vec![Verb::Throw {
            velocity: Point { x: 3000.0, y: 0.0 },
        }],
        ..world.clone()
    })];
    frames.extend((0..400).map(|_| engine.tick(&world)));
    assert_eq!(
        wall_ripples(&frames),
        vec![RippleContact {
            point: Point {
                x: 1000.0,
                y: 400.0
            },
            normal: Point { x: -1.0, y: 0.0 },
        }],
        "one ripple at display.x + width, centred in the display, facing left"
    );
}

/// A throw into a wall on a display with non-zero origin positions the
/// ripple within that display's bounds when hitting the leftmost edge.
#[test]
fn a_wall_ripple_respects_display_origin_in_multi_display_layout() {
    let displays = vec![
        Rect {
            x: 500.0,
            y: 0.0,
            width: 1000.0,
            height: 800.0,
        },
        Rect {
            x: 1500.0,
            y: 300.0,
            width: 1000.0,
            height: 500.0,
        },
    ];
    let mut engine = Engine::new(Point { x: 600.0, y: 400.0 });
    let world = WorldSnapshot {
        displays: displays.clone(),
        elapsed_ms: 100,
        ..WorldSnapshot::default()
    };
    settle(&mut engine, &world);
    let at = Point { x: 600.0, y: 600.0 };
    carry(&mut engine, at, &world);
    let mut frames = vec![engine.tick(&WorldSnapshot {
        cursor: at,
        verbs: vec![Verb::Throw {
            velocity: Point { x: -3000.0, y: 0.0 },
        }],
        ..world.clone()
    })];
    frames.extend((0..400).map(|_| engine.tick(&world)));
    assert_eq!(
        wall_ripples(&frames),
        vec![RippleContact {
            point: Point { x: 500.0, y: 400.0 },
            normal: Point { x: 1.0, y: 0.0 },
        }],
        "one ripple on the first display's left edge, centred in that display"
    );
}

/// With two vertically overlapping displays at the same x, the wall ripple
/// centers in the first display that contains the contact y, not the last.
/// Reversing the display search (.iter().rev()) would fail this.
#[test]
fn wall_ripple_uses_first_matching_display_not_last() {
    let displays = vec![
        Rect {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 400.0,
        },
        Rect {
            x: 0.0,
            y: 200.0,
            width: 800.0,
            height: 400.0,
        },
    ];
    let mut engine = Engine::new(Point { x: 400.0, y: 250.0 });
    let world = WorldSnapshot {
        displays: displays.clone(),
        elapsed_ms: 100,
        ..WorldSnapshot::default()
    };
    settle(&mut engine, &world);
    let at = Point { x: 400.0, y: 250.0 };
    carry(&mut engine, at, &world);
    let mut frames = vec![engine.tick(&WorldSnapshot {
        cursor: at,
        verbs: vec![Verb::Throw {
            velocity: Point { x: 3000.0, y: 0.0 },
        }],
        ..world.clone()
    })];
    frames.extend((0..400).map(|_| engine.tick(&world)));
    assert_eq!(
        wall_ripples(&frames),
        vec![RippleContact {
            point: Point { x: 800.0, y: 200.0 },
            normal: Point { x: -1.0, y: 0.0 },
        }],
        "ripple centered in first display (y=0+400/2=200), not second (y=200+400/2=400)"
    );
}

/// A wall hit on the second display centers the ripple in that display,
/// not in the first display. Matching any display (.first() or [0])
/// instead of searching would fail this.
#[test]
fn wall_ripple_centers_on_the_actual_display_not_any_display() {
    let displays = vec![
        Rect {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 400.0,
        },
        Rect {
            x: 0.0,
            y: 400.0,
            width: 800.0,
            height: 400.0,
        },
    ];
    let mut engine = Engine::new(Point { x: 400.0, y: 500.0 });
    let world = WorldSnapshot {
        displays: displays.clone(),
        elapsed_ms: 100,
        ..WorldSnapshot::default()
    };
    settle(&mut engine, &world);
    let at = Point { x: 400.0, y: 500.0 };
    carry(&mut engine, at, &world);
    let mut frames = vec![engine.tick(&WorldSnapshot {
        cursor: at,
        verbs: vec![Verb::Throw {
            velocity: Point { x: 3000.0, y: 0.0 },
        }],
        ..world.clone()
    })];
    frames.extend((0..400).map(|_| engine.tick(&world)));
    assert_eq!(
        wall_ripples(&frames),
        vec![RippleContact {
            point: Point { x: 800.0, y: 600.0 },
            normal: Point { x: -1.0, y: 0.0 },
        }],
        "ripple centered in second display (y=400+400/2=600), not first (y=0+400/2=200)"
    );
}

#[test]
fn a_grab_clears_release_cue() {
    let mut engine = Engine::new(Point { x: 300.0, y: 0.0 });
    settle(&mut engine, &snapshot(100));
    let at = Point { x: 300.0, y: 200.0 };
    carry(&mut engine, at, &snapshot(100));
    engine.tick(&WorldSnapshot {
        cursor: at,
        verbs: vec![],
        ..snapshot(100)
    });
    assert_eq!(
        engine.release_cue,
        Some(Cue::Drop),
        "release sets release_cue"
    );
    engine.tick(&WorldSnapshot {
        cursor: engine.feet(),
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    assert_eq!(engine.release_cue, None, "grab clears release_cue");
}

/// A throw into a screen edge plays the cue once on wall arrival. The
/// climb that follows and the landing after it do not replay the cue.
#[test]
fn a_throw_into_a_wall_plays_its_cue_once_on_arrival() {
    let mut engine = Engine::new(Point { x: 900.0, y: 0.0 });
    settle(&mut engine, &snapshot(100));
    let at = Point { x: 900.0, y: 600.0 };
    carry(&mut engine, at, &snapshot(100));
    let mut frames = vec![engine.tick(&WorldSnapshot {
        cursor: at,
        verbs: vec![Verb::Throw {
            velocity: Point { x: 3000.0, y: 0.0 },
        }],
        ..snapshot(100)
    })];
    frames.extend((0..400).map(|_| engine.tick(&snapshot(100))));
    assert!(
        frames.iter().any(|frame| frame.state == State::Climbing),
        "it reached the wall"
    );
    let cues: Vec<Cue> = frames.iter().filter_map(|frame| frame.cue).collect();
    assert_eq!(cues, vec![Cue::Throw], "plays once on wall arrival");
    let cued = frames.iter().find(|frame| frame.cue.is_some()).unwrap();
    assert_eq!(
        cued.contact.map(|c| c.normal.y),
        Some(0.0),
        "the cue plays on the wall-contact frame itself"
    );
    assert_eq!(
        frames.last().unwrap().state,
        State::Grounded,
        "and came down"
    );
}

/// A throw into the left screen edge plays the cue once on wall arrival,
/// same as the right wall above.
#[test]
fn a_throw_into_the_left_wall_plays_its_cue_once_on_arrival() {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 });
    settle(&mut engine, &snapshot(100));
    let at = Point { x: 100.0, y: 600.0 };
    carry(&mut engine, at, &snapshot(100));
    let mut frames = vec![engine.tick(&WorldSnapshot {
        cursor: at,
        verbs: vec![Verb::Throw {
            velocity: Point { x: -3000.0, y: 0.0 },
        }],
        ..snapshot(100)
    })];
    frames.extend((0..400).map(|_| engine.tick(&snapshot(100))));
    assert!(
        frames.iter().any(|frame| frame.state == State::Climbing),
        "it reached the wall"
    );
    let cues: Vec<Cue> = frames.iter().filter_map(|frame| frame.cue).collect();
    assert_eq!(cues, vec![Cue::Throw], "plays once on wall arrival");
    let cued = frames.iter().find(|frame| frame.cue.is_some()).unwrap();
    assert_eq!(
        cued.contact.map(|c| c.normal.y),
        Some(0.0),
        "the cue plays on the wall-contact frame itself"
    );
}

/// Caught again mid-fall, the first release never landed, so it never
/// cues; only the pickup does, and the last release's landing.
#[test]
fn a_release_caught_again_mid_air_never_cues_its_drop() {
    let mut engine = Engine::new(Point { x: 300.0, y: 0.0 });
    settle(&mut engine, &snapshot(100));
    let high = Point { x: 300.0, y: 100.0 };
    carry(&mut engine, high, &snapshot(100));
    let let_go = engine.tick(&WorldSnapshot {
        cursor: high,
        ..snapshot(100)
    });
    assert_eq!(let_go.state, State::Falling);
    let caught = engine.tick(&WorldSnapshot {
        cursor: engine.feet(),
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    assert_eq!(caught.cue, Some(Cue::Pickup));
    let held: Vec<Option<Cue>> = (0..60)
        .map(|_| {
            engine
                .tick(&WorldSnapshot {
                    cursor: high,
                    verbs: vec![Verb::Grab],
                    ..snapshot(100)
                })
                .cue
        })
        .collect();
    assert!(held.iter().all(Option::is_none), "held: {held:?}");
    let (_, cues) = released_from(engine, high, a_throw(), &snapshot(100));
    assert_eq!(cues, vec![(Cue::Throw, State::Grounded)]);
}

/// Menu interrupts what the sprite is doing, not where it is going: the
/// walk it was on carries on. This matches Poke: both acknowledge the
/// user without stopping the sprite's motion.
#[test]
fn a_menu_mid_stroll_does_not_stop_the_walk() {
    let mut engine = a_character_at(Point { x: 200.0, y: 0.0 });
    settle(&mut engine, &a_long_perch());
    engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..a_long_perch()
    });
    let under_way = engine.tick(&a_long_perch());
    assert_eq!(under_way.velocity.x, WALK_SPEED);

    let menu_opened = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Menu],
        ..a_long_perch()
    });
    assert_eq!(
        menu_opened.velocity.x, WALK_SPEED,
        "the walk continues while the menu is open"
    );

    let strolling: Vec<Frame> = (0..12).map(|_| engine.tick(&a_long_perch())).collect();
    assert!(
        strolling.iter().all(|frame| frame.velocity.x == WALK_SPEED),
        "and keeps going after the menu is dismissed: {strolling:?}"
    );
}

/// The caret in a quick message is a hold, not a menu: the walk stops
/// where it is, and a jump is still how the sprite leaves.
#[test]
fn typing_a_quick_message_stops_the_walk_in_place() {
    let mut engine = a_character_at(Point { x: 200.0, y: 0.0 });
    settle(&mut engine, &a_long_perch());
    engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..a_long_perch()
    });
    let under_way = engine.tick(&a_long_perch());
    assert_eq!(under_way.velocity.x, WALK_SPEED);
    let x = under_way.position.x;

    let held = engine.tick(&WorldSnapshot {
        composing: true,
        ..a_long_perch()
    });
    assert_eq!(
        held.velocity.x, 0.0,
        "the first composing tick does not step"
    );
    assert_eq!(held.position.x, x);
    assert_ne!(held.animation, "walk");
    assert_eq!(held.state, State::Perched);

    let refused = engine.tick(&WorldSnapshot {
        composing: true,
        proposal: walk(),
        ..a_long_perch()
    });
    let still = engine.tick(&WorldSnapshot {
        composing: true,
        ..a_long_perch()
    });
    assert_eq!(refused.velocity.x, 0.0);
    assert_eq!(still.velocity.x, 0.0, "a new walk is refused while typing");
    assert_eq!(still.position.x, x);

    let resumed = engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..a_long_perch()
    });
    assert_eq!(
        resumed.velocity.x, 0.0,
        "the proposal's step is the next tick"
    );
    let stepping = engine.tick(&a_long_perch());
    assert_eq!(stepping.velocity.x, WALK_SPEED);
}

#[test]
fn typing_a_quick_message_still_lets_a_jump_leave() {
    let mut engine = a_character_at(Point { x: 200.0, y: 0.0 });
    settle(&mut engine, &a_long_perch());
    engine.tick(&WorldSnapshot {
        composing: true,
        proposal: Some(BehaviorProposal {
            behavior: "jump".to_string(),
            dialogue: None,
            direction: None,
            source: AnimationSource::LocalDirector,
        }),
        ..a_long_perch()
    });
    let jumped = engine.tick(&WorldSnapshot {
        composing: true,
        ..a_long_perch()
    });
    assert!(
        jumped.velocity.y < 0.0,
        "typing does not pin a jump, got {jumped:?}"
    );
}

/// Menu during a drag behaves like Poke: the sprite stays grabbed. The
/// menu blocks, so the drag is paused while it is shown, but releasing the
/// button after dismissing the menu still ends the Grab.
#[test]
fn a_menu_during_a_drag_does_not_drop_the_sprite() {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 });
    settle(&mut engine, &snapshot(100));

    carry(&mut engine, Point { x: 100.0, y: 0.0 }, &snapshot(100));
    let dragging = engine.tick(&WorldSnapshot {
        cursor: Point { x: 200.0, y: 0.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    assert_eq!(dragging.state, State::Dragged);

    let menu_opened = engine.tick(&WorldSnapshot {
        cursor: Point { x: 200.0, y: 0.0 },
        verbs: vec![Verb::Menu, Verb::Grab],
        ..snapshot(100)
    });
    assert_eq!(
        menu_opened.state,
        State::Dragged,
        "the sprite stays grabbed while the menu is open"
    );

    let released = engine.tick(&WorldSnapshot {
        cursor: Point { x: 200.0, y: 0.0 },
        verbs: Vec::new(),
        ..snapshot(100)
    });
    assert_eq!(
        released.state,
        State::Falling,
        "releasing after dismissing the menu drops it as usual"
    );
}

/// A proposal during a Grab is deferred or dropped, never yanking the
/// sprite. `settle` is a Behavior this Character does declare, so what
/// refuses it is the State gate and not the name.
#[test]
fn a_proposal_during_a_grab_never_moves_the_sprite() {
    let mut engine = a_character_at(Point { x: 500.0, y: 100.0 });
    let held = WorldSnapshot {
        cursor: Point { x: 300.0, y: 300.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    };
    carry(&mut engine, held.cursor, &snapshot(100));

    let proposed = engine.tick(&WorldSnapshot {
        proposal: Some(BehaviorProposal {
            behavior: "settle".to_string(),
            dialogue: Some("off we go".to_string()),
            direction: None,
            source: AnimationSource::LocalDirector,
        }),
        ..held.clone()
    });

    assert_eq!(proposed.state, State::Dragged, "still in the hand");
    assert_eq!(
        proposed.position,
        Point { x: 300.0, y: 300.0 },
        "and exactly where the cursor left it"
    );
    assert_eq!(
        proposed.animation, "grab",
        "it hangs from the cursor rather than sitting down in mid-air"
    );
    assert_eq!(
        proposed.dialogue.as_ref().map(|line| line.text.as_str()),
        Some("off we go"),
        "it may still speak, which moves nothing"
    );
}

/// Held and tumbling are different beats, so they name different
/// Animations. The Engine asks for `grab`; a package that declares none
/// draws its `fall` instead, which the loader asserts in `character.rs`.
#[test]
fn a_grab_and_a_fall_ask_for_different_animations() {
    let mut engine = a_character_at(Point { x: 500.0, y: 100.0 });

    let falling = engine.tick(&snapshot(100));
    assert_eq!(falling.state, State::Falling);
    assert_eq!(falling.animation, "fall");

    let grabbed = engine.tick(&WorldSnapshot {
        cursor: Point { x: 300.0, y: 300.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    assert_eq!(grabbed.state, State::Dragged);
    assert_eq!(
        grabbed.animation, "grab",
        "being picked up is neither tumbling nor `hold`, which #98 spent \
         the ninth required slot on and ADR-0007 keeps for a Perch ride"
    );

    let thrown = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: 0.0, y: -100.0 },
        }],
        ..snapshot(100)
    });
    assert_eq!(thrown.state, State::Falling);
    assert_eq!(thrown.animation, "fall", "let go, it is tumbling again");
}

/// A held sprite may be taken below the usable floor, over the Dock,
/// because the cursor may go there. Letting go puts it back somewhere
/// it can stand.
#[test]
fn a_sprite_dropped_below_the_usable_floor_settles_back_onto_it() {
    // A display whose usable part stops short of its bottom edge, as one
    // with a Dock does.
    let usable = || WorldSnapshot {
        displays: vec![Rect {
            x: 0.0,
            y: 0.0,
            width: 1000.0,
            height: 700.0,
        }],
        elapsed_ms: 100,
        ..WorldSnapshot::default()
    };

    let mut engine = Engine::new(Point { x: 500.0, y: 100.0 });
    let held = carry(&mut engine, Point { x: 500.0, y: 900.0 }, &usable());
    assert_eq!(held.position.y, 900.0, "the hand may take it over the Dock");

    let landed = settle(&mut engine, &usable());
    assert_eq!(
        landed.position.y, 700.0,
        "and letting go settles it on the usable floor"
    );
    assert_eq!(landed.state, State::Grounded);
}

#[test]
fn a_poke_while_falling_reacts_without_interrupting_the_fall() {
    let mut engine = Engine::new(Point { x: 500.0, y: 100.0 });
    let falling = engine.tick(&snapshot(100));
    assert_eq!(falling.state, State::Falling);

    let poked = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..snapshot(100)
    });
    assert_eq!(poked.animation, "react");
    assert_eq!(poked.state, State::Falling);
    assert!(
        poked.position.y > falling.position.y,
        "still going down: {poked:?}"
    );
}

#[test]
fn a_sprite_thrown_at_the_screen_edge_climbs_it_and_lets_go_at_the_top() {
    let mut engine = Engine::new(Point { x: 900.0, y: 400.0 });

    engine.tick(&WorldSnapshot {
        cursor: Point { x: 900.0, y: 400.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    let grabbed_wall = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: 2000.0, y: 0.0 },
        }],
        ..snapshot(100)
    });
    assert_eq!(grabbed_wall.state, State::Climbing);
    assert_eq!(
        grabbed_wall.position.x, 1000.0,
        "the display's right edge, not past it"
    );

    let ascending = engine.tick(&snapshot(100));
    assert_eq!(ascending.state, State::Climbing);
    assert!(
        ascending.position.y < grabbed_wall.position.y,
        "it goes up: {ascending:?}"
    );

    let landed = settle(&mut engine, &snapshot(100));
    assert_eq!(landed.state, State::Grounded);
    assert_eq!(landed.position.y, 800.0);
}

/// The wall gets the floor's answer to a Poke: the climb stops for the
/// cooldown, and only then carries on up, since a wall has nowhere to rest.
#[test]
fn a_poke_mid_climb_pauses_on_the_wall_for_a_beat_then_climbs_on() {
    let mut engine = Engine::new(Point { x: 900.0, y: 400.0 });
    engine.tick(&WorldSnapshot {
        cursor: Point { x: 900.0, y: 400.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: 2000.0, y: 0.0 },
        }],
        ..snapshot(100)
    });
    let climbing = engine.tick(&snapshot(100));
    assert_eq!(climbing.state, State::Climbing);

    let poked = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..snapshot(100)
    });
    assert_eq!(poked.animation, "react");
    assert_eq!(poked.state, State::Climbing);

    let paused: Vec<Frame> = (0..24).map(|_| engine.tick(&snapshot(100))).collect();
    assert!(
        paused
            .iter()
            .all(|frame| frame.state == State::Climbing && frame.position == poked.position),
        "it stays put on the wall through the cooldown: {paused:?}"
    );
    let resting: Vec<&Frame> = paused
        .iter()
        .filter(|frame| frame.animation == "climb")
        .collect();
    assert!(
        resting.len() > 1
            && resting
                .iter()
                .all(|frame| frame.animation_ms == resting[0].animation_ms),
        "once the reaction is over it keeps one climb pose, not climbing in place: {paused:?}"
    );

    let resumed = engine.tick(&snapshot(100));
    assert_eq!(resumed.state, State::Climbing);
    assert!(
        resumed.position.y < poked.position.y,
        "and climbs on once it is over: {resumed:?}"
    );
}

/// The pause stops the climb, not the world: a wall that goes away
/// mid-pause still drops the sprite at once.
#[test]
fn a_climb_paused_by_a_poke_still_lets_go_when_its_display_goes() {
    let mut engine = Engine::new(Point { x: 900.0, y: 400.0 });
    engine.tick(&WorldSnapshot {
        cursor: Point { x: 900.0, y: 400.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: 2000.0, y: 0.0 },
        }],
        ..snapshot(100)
    });
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..snapshot(100)
    });

    let unplugged = engine.tick(&WorldSnapshot {
        displays: vec![],
        ..snapshot(100)
    });
    assert_eq!(unplugged.state, State::Falling, "{unplugged:?}");
}

/// The wall gets the floor's answer to a reply bubble: the climb holds in
/// one `climb` pose while the bubble is up, and carries on once it goes.
#[test]
fn a_reply_bubble_mid_climb_holds_the_sprite_on_the_wall_until_it_goes() {
    let (mut engine, climbing) = climbing_engine();
    assert_eq!(climbing.state, State::Climbing);
    assert_eq!(
        climbing.position,
        Point {
            x: 1000.0,
            y: 380.0
        }
    );

    let bubble = WorldSnapshot {
        speaking_for: Some(AnimationSource::AiRequested),
        ..snapshot(100)
    };
    let held: Vec<Frame> = (0..10).map(|_| engine.tick(&bubble)).collect();
    assert!(
        held.iter().all(|frame| frame.state == State::Climbing
            && frame.position
                == Point {
                    x: 1000.0,
                    y: 380.0
                }
            && frame.animation == "climb"
            && frame.animation_ms == held[0].animation_ms),
        "it stays put on the wall in one climb pose while the bubble is up: {held:?}"
    );

    let resumed = engine.tick(&snapshot(100));
    assert_eq!(resumed.state, State::Climbing);
    assert_eq!(
        resumed.position,
        Point {
            x: 1000.0,
            y: 360.0
        },
        "and climbs on once it goes"
    );
}

/// The hold keeps the sprite from letting go at the top under its own
/// bubble, the caret of a quick message included.
#[test]
fn a_climber_held_one_step_below_the_top_does_not_let_go_until_the_hold_ends() {
    let (mut engine, _) = climbing_engine();
    let near_top = (0..12).map(|_| engine.tick(&snapshot(100))).last().unwrap();
    assert_eq!(
        near_top.position,
        Point {
            x: 1000.0,
            y: 140.0
        }
    );

    for held in [
        WorldSnapshot {
            speaking_for: Some(AnimationSource::AiRequested),
            ..snapshot(100)
        },
        WorldSnapshot {
            composing: true,
            ..snapshot(100)
        },
    ] {
        let frames: Vec<Frame> = (0..30).map(|_| engine.tick(&held)).collect();
        assert!(
            frames.iter().all(|frame| frame.state == State::Climbing
                && frame.position
                    == Point {
                        x: 1000.0,
                        y: 140.0
                    }),
            "{frames:?}"
        );
    }

    let released = engine.tick(&snapshot(100));
    assert_eq!(released.position.y, 128.0, "{released:?}");
    assert_ne!(released.state, State::Climbing, "{released:?}");
}

/// A walk the caller aims. The heading is set before the first step, so
/// the ask wins over whichever way the sprite last faced.
#[test]
fn a_proposed_walk_goes_the_way_it_was_asked_not_the_way_it_faced() {
    let mut engine = a_resting_sprite();
    engine.facing = 1.0;
    engine.tick(&WorldSnapshot {
        proposal: Some(BehaviorProposal {
            behavior: "walk".to_string(),
            dialogue: None,
            direction: Some(Direction::Left),
            source: AnimationSource::LocalDirector,
        }),
        ..snapshot(100)
    });
    let left = engine.tick(&snapshot(100));
    assert!(left.position.x < 100.0, "asked to walk left: {left:?}");
    assert_eq!(left.velocity.x, -WALK_SPEED);

    let mut engine = a_resting_sprite();
    engine.facing = -1.0;
    engine.tick(&WorldSnapshot {
        proposal: Some(BehaviorProposal {
            behavior: "walk".to_string(),
            dialogue: None,
            direction: Some(Direction::Right),
            source: AnimationSource::LocalDirector,
        }),
        ..snapshot(100)
    });
    let right = engine.tick(&snapshot(100));
    assert!(right.position.x > 100.0, "asked to walk right: {right:?}");
    assert_eq!(right.velocity.x, WALK_SPEED);
}

/// The art has one heading, so the renderer mirrors it by `facing`. Only
/// travel may turn the sprite: a stop, a doze, a straight fall all keep
/// the last heading, or it would spin on the spot at rest.
#[test]
fn the_sprite_faces_the_way_it_travels_and_keeps_it_at_rest() {
    let mut engine = a_character_at(Point { x: 400.0, y: 0.0 });
    let perched = settle(&mut engine, &a_long_perch());
    assert_eq!(perched.facing, 1.0, "untraveled, it points right");

    // Thrown leftwards onto the Perch.
    carry(&mut engine, Point { x: 800.0, y: 100.0 }, &a_long_perch());
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: -300.0, y: 0.0 },
        }],
        ..a_long_perch()
    });
    let flying = engine.tick(&a_long_perch());
    assert_eq!(flying.facing, -1.0, "it flies the way it was thrown");

    let at_rest = settle(&mut engine, &a_long_perch());
    assert_eq!(at_rest.velocity.x, 0.0);
    assert_eq!(
        at_rest.facing, -1.0,
        "and coming to rest keeps the heading: {at_rest:?}"
    );

    engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..a_long_perch()
    });
    let strolling = engine.tick(&a_long_perch());
    assert_eq!(
        strolling.velocity.x, -WALK_SPEED,
        "it walks the way it faces"
    );
    assert_eq!(strolling.facing, -1.0);
}

/// The Primitive is what walks, not the name over it. A Character is free
/// to call a stroll anything, and a Director that proposes one gets a
/// sprite that moves.
#[test]
fn a_walk_is_the_primitive_that_reaches_the_screen_and_not_the_behaviors_name() {
    let mut engine = Engine::new(Point { x: 200.0, y: 0.0 }).with_behaviors(BTreeMap::from([
        (
            // Opens on a Primitive that stands still, so a sprite that
            // moves before the walk comes up is one moved by the name.
            "amble".to_string(),
            Behavior {
                primitives: vec![Primitive::React, Primitive::Walk],
                animation: None,
                then: None,
                weight: DEFAULT_WEIGHT,
                trigger: None,
                idle_type: false,
            },
        ),
        (
            // Named for the walk it is not: a Character that declares this
            // has declared sitting down, whatever the Director reads into
            // the name.
            "walk".to_string(),
            Behavior {
                primitives: vec![Primitive::Sit],
                animation: None,
                then: None,
                weight: DEFAULT_WEIGHT,
                trigger: None,
                idle_type: false,
            },
        ),
    ]));
    settle(&mut engine, &a_long_perch());

    let reacting = engine.tick(&WorldSnapshot {
        proposal: Some(BehaviorProposal {
            behavior: "amble".to_string(),
            dialogue: None,
            direction: None,
            source: AnimationSource::LocalDirector,
        }),
        ..a_long_perch()
    });
    assert_eq!(reacting.animation, "react");
    assert_eq!(
        reacting.position.x, 200.0,
        "the Behavior opens on a Primitive that does not move it"
    );

    // `react` holds the screen for six of these ticks, so the eighth is
    // inside the walk's own turn rather than the hold-over after it.
    let strolling = (0..8).map(|_| engine.tick(&a_long_perch())).last().unwrap();
    assert_eq!(strolling.animation, "walk");
    assert!(
        strolling.position.x > 200.0,
        "and sets off once the walk comes up: {strolling:?}"
    );

    engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..a_long_perch()
    });
    let sitting = engine.tick(&a_long_perch());
    assert_eq!(sitting.animation, "sit");
    assert_eq!(
        sitting.velocity.x, 0.0,
        "a Behavior called walk that does not walk stops the one under way"
    );
}

/// The Summon that replaced the second click's Poke keeps its stop
/// and its cooldown too, so a double-click on a strolling sprite holds it
/// exactly as it did before. Menu is the verb that lets the walk carry on.
#[test]
fn a_summon_mid_stroll_stops_the_walk_like_a_poke() {
    let mut engine = a_character_at(Point { x: 200.0, y: 0.0 });
    settle(&mut engine, &a_long_perch());
    engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..a_long_perch()
    });
    assert_eq!(engine.tick(&a_long_perch()).velocity.x, WALK_SPEED);

    let summoned = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Summon],
        ..a_long_perch()
    });
    assert_eq!(summoned.velocity.x, 0.0, "the summon stops the feet");

    let held: Vec<Frame> = (0..24).map(|_| engine.tick(&a_long_perch())).collect();
    assert!(
        held.iter()
            .all(|frame| frame.position.x == summoned.position.x),
        "it stays put through the cooldown: {held:?}"
    );
}

/// The hold is a pause the Director cannot walk through: a proposal that
/// moves the sprite is refused until it is over, while one that only
/// speaks is not: the character was just addressed, and answering is fine.
#[test]
fn a_walk_proposed_mid_cooldown_waits_and_one_after_it_does_not() {
    let mut engine = a_character_at(Point { x: 200.0, y: 0.0 });
    settle(&mut engine, &a_long_perch());
    let poked = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..a_long_perch()
    });
    for _ in 0..10 {
        engine.tick(&a_long_perch());
    }

    engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..a_long_perch()
    });
    let refused = engine.tick(&a_long_perch());
    assert_eq!(
        refused.velocity.x, 0.0,
        "a walk mid-cooldown waits: {refused:?}"
    );
    assert_eq!(refused.position.x, poked.position.x);

    let greeted = engine.tick(&WorldSnapshot {
        proposal: Some(BehaviorProposal {
            behavior: "greet".to_string(),
            dialogue: None,
            direction: None,
            source: AnimationSource::LocalDirector,
        }),
        ..a_long_perch()
    });
    assert_eq!(greeted.animation, "react", "speaking mid-cooldown is fine");

    for _ in 0..30 {
        engine.tick(&a_long_perch());
    }
    engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..a_long_perch()
    });
    let resumed = engine.tick(&a_long_perch());
    assert_eq!(
        resumed.velocity.x, WALK_SPEED,
        "after the cooldown a walk is taken up: {resumed:?}"
    );
}

/// The hand outranks standing still: a Grab mid-cooldown picks the sprite
/// up at once, and once it is thrown and lands, nothing of the cooldown is
/// left to refuse the next walk.
#[test]
fn a_grab_mid_cooldown_takes_over_at_once_and_clears_the_cooldown() {
    let mut engine = a_character_at(Point { x: 200.0, y: 0.0 });
    settle(&mut engine, &a_long_perch());
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..a_long_perch()
    });

    let grabbed = carry(&mut engine, Point { x: 300.0, y: 200.0 }, &a_long_perch());
    assert_eq!(grabbed.state, State::Dragged);
    assert_eq!(grabbed.position, Point { x: 300.0, y: 200.0 });

    let thrown = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: 0.0, y: 0.0 },
        }],
        ..a_long_perch()
    });
    assert_eq!(thrown.state, State::Falling);
    settle(&mut engine, &a_long_perch());

    engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..a_long_perch()
    });
    let walking = engine.tick(&a_long_perch());
    assert_eq!(
        walking.velocity.x, WALK_SPEED,
        "the hand ended the cooldown, not the clock: {walking:?}"
    );
}

/// Losing the ground mid-cooldown is a fall like any other, and the fall
/// ends the cooldown: the first walk after the landing is not refused.
#[test]
fn losing_the_ground_mid_cooldown_falls_at_once_and_clears_the_cooldown() {
    let mut engine = a_character_at(Point { x: 200.0, y: 0.0 });
    settle(&mut engine, &a_long_perch());
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..a_long_perch()
    });

    let dropped = engine.tick(&snapshot(100));
    assert_eq!(dropped.state, State::Falling, "{dropped:?}");

    settle(&mut engine, &snapshot(100));
    engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..snapshot(100)
    });
    let walking = engine.tick(&snapshot(100));
    assert_eq!(
        walking.velocity.x, WALK_SPEED,
        "nothing of the cooldown survives the fall: {walking:?}"
    );
}

/// The cooldown is one gate for every path that starts motion, not a check
/// at the proposal alone: a cursor reaction that would walk the sprite
/// toward the pointer is refused mid-cooldown, and walks once it is over.
#[test]
fn a_cursor_reaction_cannot_walk_the_sprite_mid_cooldown() {
    let mut engine = a_resting_sprite()
        .with_cursor_reactions(CursorReaction::Toward, CursorReaction::Indifferent);
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..snapshot(100)
    });

    let beside = Point {
        x: engine.position.x + 100.0,
        y: engine.position.y,
    };
    let near = || WorldSnapshot {
        cursor: beside,
        ..snapshot(100)
    };
    let approached = engine.tick(&near());
    assert_ne!(approached.animation, "walk", "{approached:?}");
    assert_eq!(
        approached.velocity.x, 0.0,
        "the cursor does not move settling feet"
    );

    for _ in 0..26 {
        engine.tick(&snapshot(100));
    }
    let again = engine.tick(&near());
    assert_eq!(
        again.animation, "walk",
        "once the cooldown is over it walks: {again:?}"
    );
}

/// The same cooldown on the display floor: the mechanism is the sprite's,
/// not the Perch's, and at rest on the floor it shows `idle`.
#[test]
fn a_poke_mid_stroll_on_the_floor_stops_the_walk_too() {
    let mut engine = a_character_at(Point { x: 300.0, y: 0.0 });
    settle(&mut engine, &snapshot(100));
    engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..snapshot(100)
    });
    assert_eq!(engine.tick(&snapshot(100)).velocity.x, WALK_SPEED);

    let poked = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..snapshot(100)
    });
    let held: Vec<Frame> = (0..24).map(|_| engine.tick(&snapshot(100))).collect();
    assert!(
        held.iter()
            .all(|frame| frame.position.x == poked.position.x),
        "{held:?}"
    );
    assert_eq!(held.last().unwrap().animation, "idle");
}

#[test]
fn the_sprite_walks_along_a_window_top_edge() {
    let mut engine = a_character_at(Point { x: 200.0, y: 0.0 });
    let perched = settle(&mut engine, &a_long_perch());
    assert_eq!(perched.state, State::Perched);
    assert_eq!(perched.position.x, 200.0, "it landed where it fell");

    let told = engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..a_long_perch()
    });
    assert_eq!(told.animation, "walk");

    // The tick after, because the Behavior is played once this tick's State
    // is settled and the sprite has already been moved by then. SPEC.md
    // asks only that a valid proposal be applied on the next tick.
    let setting_off = engine.tick(&a_long_perch());
    assert!(
        setting_off.position.x > 200.0,
        "it sets off: {setting_off:?}"
    );

    let carrying_on = engine.tick(&a_long_perch());
    assert_eq!(carrying_on.state, State::Perched, "still on the edge");
    assert_eq!(carrying_on.position.y, 400.0, "and at its height");
    assert!(
        carrying_on.position.x > setting_off.position.x,
        "and keeps going without being told again: {carrying_on:?}"
    );
}

#[test]
fn a_walk_is_preempted_while_a_speech_bubble_is_up() {
    let mut engine = a_character_at(Point { x: 200.0, y: 0.0 });
    settle(&mut engine, &a_long_perch());

    engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..a_long_perch()
    });
    let started = engine.tick(&a_long_perch());
    assert!(
        started.position.x > 200.0,
        "the stroll has started: {started:?}"
    );
    assert_eq!(started.animation, "walk");

    let held_x = started.position.x;
    let tick_ms = 100u32;
    let halt_ms = PRIMITIVE_MS + tick_ms;
    let halt_ticks = halt_ms / tick_ms;
    let mut halted = started;
    for _ in 0..halt_ticks {
        halted = engine.tick(&WorldSnapshot {
            speaking_for: Some(AnimationSource::AiRequested),
            ..a_long_perch()
        });
    }

    assert_eq!(halted.position.x, held_x, "position held under the bubble");
    assert_eq!(halted.velocity.x, 0.0, "the walk is dropped, not paused");
    assert_eq!(
        halted.animation, "talk",
        "under the bubble the sprite speaks instead of striding in place"
    );
    assert_eq!(
        halted.animation_ms,
        halt_ms - tick_ms,
        "talk started on the first held tick and has run since"
    );

    let refused = engine.tick(&WorldSnapshot {
        speaking_for: Some(AnimationSource::AiRequested),
        proposal: walk(),
        ..a_long_perch()
    });
    assert_eq!(
        refused.position.x, held_x,
        "no walk starts under the bubble"
    );
    assert_eq!(refused.animation, "talk");

    let thawed = engine.tick(&a_long_perch());
    assert_eq!(thawed.position.x, held_x, "the thaw restores nothing");
    assert_eq!(thawed.velocity.x, 0.0);
    assert_eq!(thawed.animation, "sit", "Perched and unasked, it rests");

    engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..a_long_perch()
    });
    let next_pick = engine.tick(&a_long_perch());
    assert_eq!(next_pick.animation, "walk");
    assert_eq!(next_pick.position.x, held_x + 12.0, "the next pick walks");
}

/// A walk under way keeps the sprite awake. Nodding off is for a sprite
/// that has been left alone, and a Director prodding an idle sprite into a
/// walk is exactly when the sleep timer is about to come due.
#[test]
fn a_walking_sprite_does_not_nod_off_mid_stride() {
    let mut engine = a_character_at(Point { x: 200.0, y: 0.0 });
    settle(&mut engine, &a_long_perch());
    engine.set_sleep_after_s((3, 3));

    // Poked, then left alone until it is one tick short of nodding off.
    // The wait also outlasts the post-poke cooldown, so the walk may start.
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Poke],
        ..a_long_perch()
    });
    let nearly_asleep = engine.tick(&WorldSnapshot {
        elapsed_ms: 2_900,
        ..a_long_perch()
    });
    assert_eq!(nearly_asleep.state, State::Perched, "not asleep yet");

    // The tick the timer comes due is the tick it sets off walking.
    let setting_off = engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..a_long_perch()
    });
    let strolling: Vec<Frame> = (0..20).map(|_| engine.tick(&a_long_perch())).collect();

    assert_eq!(setting_off.animation, "walk", "{setting_off:?}");
    assert!(
        strolling
            .iter()
            .all(|frame| frame.state == State::Perched && frame.animation == "walk"),
        "it walks the edge awake rather than sleeping its way along it: {strolling:?}"
    );
}

/// Pressed at (210, 440) with the feet at (180, 500). After the cursor
/// moves to (460, 180) the feet are at (430, 240): the grabbed point stays
/// under the pointer instead of the feet jumping to it.
#[test]
fn a_drag_keeps_the_grabbed_point_under_the_cursor() {
    let mut engine = Engine::new(Point { x: 180.0, y: 500.0 });

    let grabbed = engine.tick(&WorldSnapshot {
        cursor: Point { x: 210.0, y: 440.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(16)
    });
    assert_eq!(grabbed.state, State::Dragged);
    assert_eq!(grabbed.position, Point { x: 180.0, y: 500.0 });

    let dragged = engine.tick(&WorldSnapshot {
        cursor: Point { x: 460.0, y: 180.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(16)
    });
    assert_eq!(dragged.position, Point { x: 430.0, y: 240.0 });
}

/// Grabbed at (210, 440), released, then grabbed at (400, 200). The second
/// press stays at (430, 240) and the carry lands at (130, 140). An offset
/// kept from the first grab jumps that press to (370, 260).
#[test]
fn a_second_grab_keeps_its_own_pressed_point() {
    let mut engine = Engine::new(Point { x: 180.0, y: 500.0 });

    let first = engine.tick(&WorldSnapshot {
        cursor: Point { x: 210.0, y: 440.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(0)
    });
    assert_eq!(first.position, Point { x: 180.0, y: 500.0 });

    let carried = engine.tick(&WorldSnapshot {
        cursor: Point { x: 460.0, y: 180.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(0)
    });
    assert_eq!(carried.position, Point { x: 430.0, y: 240.0 });

    let released = engine.tick(&snapshot(0));
    assert_eq!(released.state, State::Falling);
    assert_eq!(released.position, Point { x: 430.0, y: 240.0 });

    let second = engine.tick(&WorldSnapshot {
        cursor: Point { x: 400.0, y: 200.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(0)
    });
    assert_eq!(second.state, State::Dragged);
    assert_eq!(second.position, Point { x: 430.0, y: 240.0 });

    let carried_again = engine.tick(&WorldSnapshot {
        cursor: Point { x: 100.0, y: 100.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(0)
    });
    assert_eq!(carried_again.position, Point { x: 130.0, y: 140.0 });
}

/// Pressed at (200, 450) while falling through (180, 500). Carried to
/// (300, 300), the feet are at (280, 350).
#[test]
fn a_press_while_falling_keeps_the_point_off_the_feet() {
    let mut engine = Engine::new(Point { x: 180.0, y: 500.0 });
    let falling = engine.tick(&snapshot(0));
    assert_eq!(falling.state, State::Falling);
    assert_eq!(falling.position, Point { x: 180.0, y: 500.0 });

    let grabbed = engine.tick(&WorldSnapshot {
        cursor: Point { x: 200.0, y: 450.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(16)
    });
    assert_eq!(grabbed.state, State::Dragged);
    assert_eq!(grabbed.position, Point { x: 180.0, y: 500.0 });

    let carried = engine.tick(&WorldSnapshot {
        cursor: Point { x: 300.0, y: 300.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(16)
    });
    assert_eq!(carried.position, Point { x: 280.0, y: 350.0 });
}

#[test]
fn a_grab_takes_the_sprite_over_and_letting_go_drops_it() {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 });

    let held = engine.tick(&WorldSnapshot {
        cursor: Point { x: 400.0, y: 250.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    assert_eq!(held.state, State::Dragged);
    assert_eq!(
        held.position,
        Point { x: 100.0, y: 0.0 },
        "the press keeps the feet where they were"
    );

    let dragged_on = engine.tick(&WorldSnapshot {
        cursor: Point { x: 420.0, y: 240.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    assert_eq!(dragged_on.position, Point { x: 120.0, y: -10.0 });

    // The Grab is gone from the snapshot: the user let go.
    let released = engine.tick(&snapshot(100));
    assert_eq!(released.state, State::Falling);
    assert!(released.position.y > -10.0, "it drops: {released:?}");
}

#[test]
fn letting_go_with_velocity_throws_the_sprite_instead_of_dropping_it() {
    let mut engine = Engine::new(Point { x: 100.0, y: 400.0 });
    engine.tick(&WorldSnapshot {
        cursor: Point { x: 200.0, y: 400.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });

    // A production tick, not the 100 ms the other tests use to settle. On a
    // long tick gravity wins a 200-point throw in one step. Started below
    // the ceiling so the rise is not stopped in the same tick.
    let thrown = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point {
                x: 300.0,
                y: -200.0,
            },
        }],
        ..snapshot(16)
    });

    assert_eq!(thrown.state, State::Falling);
    assert_eq!(thrown.velocity.x, 300.0, "gravity does not slow the arc");
    assert!(thrown.position.x > 100.0, "it travels across: {thrown:?}");
    assert!(
        thrown.position.y < 400.0,
        "an upward throw rises before it falls: {thrown:?}"
    );
}

/// The usable top is a ceiling, and the sprite is heavy enough to come
/// back down onto a Surface.
#[test]
fn a_hard_upward_throw_stays_on_the_display_and_lands() {
    let mut engine = Engine::new(Point { x: 500.0, y: 400.0 });
    engine.tick(&WorldSnapshot {
        cursor: Point { x: 500.0, y: 400.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(16)
    });
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point {
                x: 400.0,
                y: -2500.0,
            },
        }],
        ..snapshot(16)
    });

    let flight: Vec<Frame> = (0..180).map(|_| engine.tick(&snapshot(16))).collect();
    let highest = flight
        .iter()
        .map(|frame| frame.position.y)
        .min_by(|a, b| a.total_cmp(b))
        .expect("the flight produces frames");
    assert!(
        highest >= 0.0,
        "left the display at y={highest}, {flight:?}"
    );
    assert!(
        flight.iter().all(|frame| frame.position.y <= 800.0),
        "fell past the floor: {flight:?}"
    );
    let landed = flight.last().expect("the flight produces frames");
    assert_eq!(landed.state, State::Grounded, "it came to rest: {landed:?}");
    assert_eq!(landed.position.y, 800.0, "on the floor: {landed:?}");
}

/// A desktop panel reaches the Engine only through each display's usable
/// area: bottom is the floor, a side a wall, top the ceiling. Displays sit
/// at offset and negative origins so no edge is assumed to be at 0.
#[test]
fn a_desktop_panel_is_floor_wall_or_ceiling_wherever_its_display_sits() {
    use crate::window_source::{in_points, usable_frame};

    #[derive(Clone, Copy, Debug)]
    enum Edge {
        Top,
        Left,
        Right,
        Bottom,
    }

    let rect = |x: f64, y: f64, width: f64, height: f64| Rect {
        x,
        y,
        width,
        height,
    };
    // The work area a window manager reports for a display with a desktop
    // panel `thickness` deep along one edge.
    let reserve = |frame: Rect, edge: Edge, thickness: f64| match edge {
        Edge::Top => rect(
            frame.x,
            frame.y + thickness,
            frame.width,
            frame.height - thickness,
        ),
        Edge::Left => rect(
            frame.x + thickness,
            frame.y,
            frame.width - thickness,
            frame.height,
        ),
        Edge::Right => rect(frame.x, frame.y, frame.width - thickness, frame.height),
        Edge::Bottom => rect(frame.x, frame.y, frame.width, frame.height - thickness),
    };

    // (name, display frames, panel's display, edge, thickness, scale)
    type Case = (&'static str, Vec<Rect>, usize, Edge, f64, f64);
    let cases: Vec<Case> = vec![
        (
            "one display",
            vec![rect(0.0, 0.0, 2560.0, 1440.0)],
            0,
            Edge::Bottom,
            48.0,
            1.0,
        ),
        (
            "secondary left of and below the primary",
            vec![
                rect(0.0, 0.0, 1920.0, 1080.0),
                rect(-1366.0, 312.0, 1366.0, 768.0),
            ],
            1,
            Edge::Top,
            28.0,
            1.0,
        ),
        (
            "secondary right of and above the primary",
            vec![
                rect(0.0, 0.0, 1280.0, 1024.0),
                rect(1280.0, -300.0, 1920.0, 1200.0),
            ],
            1,
            Edge::Left,
            64.0,
            1.0,
        ),
        (
            "primary listed second, secondary above it",
            vec![
                rect(-200.0, -1050.0, 1680.0, 1050.0),
                rect(0.0, 0.0, 1440.0, 900.0),
            ],
            0,
            Edge::Right,
            40.0,
            1.0,
        ),
        (
            "a 2x display wholly at negative coordinates",
            vec![
                rect(-3840.0, -2160.0, 3840.0, 2160.0),
                rect(0.0, 0.0, 1920.0, 1080.0),
            ],
            0,
            Edge::Bottom,
            96.0,
            2.0,
        ),
        (
            "a portrait display beside the primary",
            vec![
                rect(0.0, 0.0, 1920.0, 1080.0),
                rect(1920.0, -420.0, 1080.0, 1920.0),
            ],
            1,
            Edge::Right,
            36.0,
            1.0,
        ),
    ];

    for (name, frames, panelled, edge, thickness, scale) in cases {
        // Every display goes through the same conversion; only one has a
        // desktop panel.
        let displays: Vec<Rect> = frames
            .iter()
            .enumerate()
            .map(|(i, frame)| {
                let work = if i == panelled {
                    reserve(*frame, edge, thickness)
                } else {
                    *frame
                };
                usable_frame(*frame, work, if i == panelled { scale } else { 1.0 })
            })
            .collect();
        let frame = in_points(frames[panelled], scale);
        let usable = displays[panelled];
        let world = WorldSnapshot {
            displays: displays.clone(),
            elapsed_ms: 100,
            ..WorldSnapshot::default()
        };
        // Art short enough that its ceiling clearance is thinner than any
        // desktop panel here, so the panel alone sets the ceiling.
        let rest = |start: Point, world: &WorldSnapshot| {
            let mut engine = Engine::new(start).with_sprite_height(2.0);
            (0..200).map(|_| engine.tick(world)).last().unwrap()
        };
        let middle = Point {
            x: usable.x + usable.width / 2.0,
            y: usable.y + usable.height / 2.0,
        };

        match edge {
            Edge::Bottom => {
                let landed = rest(middle, &world);
                assert_eq!(landed.state, State::Grounded, "{name}: {landed:?}");
                assert_eq!(
                    landed.position.y,
                    usable.bottom(),
                    "{name}: the bottom desktop panel's top edge is the floor"
                );
                assert!(usable.bottom() < frame.bottom(), "{name}: raised");
            }
            Edge::Left | Edge::Right => {
                // Dropped over the desktop panel itself.
                let over_panel = Point {
                    x: match edge {
                        Edge::Left => frame.x + thickness / scale / 2.0,
                        _ => (frame.x + frame.width) - thickness / scale / 2.0,
                    },
                    y: middle.y,
                };
                let landed = rest(over_panel, &world);
                assert_eq!(landed.state, State::Grounded, "{name}: {landed:?}");
                let strip = match edge {
                    Edge::Left => (frame.x, usable.x),
                    _ => (usable.x + usable.width, frame.x + frame.width),
                };
                assert!(
                    landed.position.x <= strip.0 || landed.position.x >= strip.1,
                    "{name}: the side desktop panel is a wall, not floor: {landed:?}"
                );
                assert!(
                    displays
                        .iter()
                        .any(|display| display.spans_x(landed.position.x)
                            && landed.position.y == display.bottom()),
                    "{name}: on some display's floor: {landed:?}"
                );
            }
            Edge::Top => {
                // A window top hidden under the top desktop panel, with the
                // sprite dropped from above it.
                let hidden = WorldSnapshot {
                    windows: vec![window(
                        1,
                        rect(
                            usable.x,
                            frame.y + thickness / scale / 2.0,
                            usable.width,
                            usable.height / 2.0,
                        ),
                    )],
                    ..world.clone()
                };
                let start = Point {
                    x: middle.x,
                    y: frame.y + 1.0,
                };
                let landed = rest(start, &hidden);
                assert_eq!(landed.state, State::Grounded, "{name}: {landed:?}");
                assert_eq!(
                    landed.position.y,
                    usable.bottom(),
                    "{name}: the top desktop panel is the ceiling, so nothing under it is a Perch"
                );

                // Control: count the strip as usable and the same window
                // top catches the sprite, so the ceiling is what decided.
                let mut whole = hidden.clone();
                whole.displays[panelled] = frame;
                let caught = rest(start, &whole);
                assert_eq!(caught.state, State::Perched, "{name}: control {caught:?}");
            }
        }
    }
}

#[test]
fn a_sprite_in_mid_air_falls_and_comes_to_rest_on_the_floor() {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 });

    let first = engine.tick(&snapshot(100));
    assert_eq!(first.state, State::Falling);
    assert!(first.position.y > 0.0, "it descends: {first:?}");

    let landed = (0..40).map(|_| engine.tick(&snapshot(100))).last().unwrap();

    assert_eq!(landed.state, State::Grounded);
    assert_eq!(landed.position.y, 800.0, "the display's bottom edge");
    assert_eq!(landed.velocity, Point::default(), "at rest");
}

#[test]
fn a_lighter_character_reaches_the_floor_later_and_a_heavier_one_sooner() {
    let scale = |value| GravityScale::new(value).unwrap();
    let light = ticks_to_land(scale(GravityScale::MIN));
    let default = ticks_to_land(GravityScale::DEFAULT);
    let heavy = ticks_to_land(scale(GravityScale::MAX));

    assert!(
        heavy < default && default < light,
        "heavy {heavy}, default {default}, light {light} ticks"
    );
    assert!(
        light <= default * 2 + 1,
        "a quarter of the gravity at most doubles the fall: {light} vs {default}"
    );
}

#[test]
fn the_same_throw_goes_higher_under_lighter_gravity() {
    let light = peak_of_a_throw(GravityScale::new(0.5).unwrap());
    let default = peak_of_a_throw(GravityScale::DEFAULT);

    assert!(
        light < default,
        "light peaks at y={light}, default at y={default}"
    );
    assert!(
        default > 128.0,
        "the default arc stays under the ceiling, so the comparison is free flight"
    );
}

/// A manifest that says nothing about gravity runs today's physics, frame
/// for frame.
#[test]
fn the_default_gravity_scale_falls_as_it_always_has() {
    // Pinned on main 4da8174b: from rest, 16 ms ticks, Grounded on tick 42.
    for mut engine in [
        Engine::new(Point { x: 100.0, y: 0.0 }),
        Engine::new(Point { x: 100.0, y: 0.0 }).with_gravity_scale(GravityScale::DEFAULT),
    ] {
        let first = engine.tick(&snapshot(16));
        assert_eq!(first.state, State::Falling);
        assert_eq!(first.velocity.y, 57.6);

        let grounded_on = (2..=100)
            .find(|_| engine.tick(&snapshot(16)).state == State::Grounded)
            .unwrap();
        assert_eq!(grounded_on, 42);
    }
}

#[test]
fn a_window_is_passed_through_from_below_and_landed_on_from_above() {
    let window = WorldSnapshot {
        windows: vec![window(
            1,
            Rect {
                x: 50.0,
                y: 400.0,
                width: 300.0,
                height: 200.0,
            },
        )],
        ..snapshot(100)
    };
    let mut engine = Engine::new(Point { x: 100.0, y: 550.0 });

    // Held inside the window, below its top edge, and flung straight up.
    engine.tick(&WorldSnapshot {
        cursor: Point { x: 100.0, y: 550.0 },
        verbs: vec![Verb::Grab],
        ..window.clone()
    });
    let thrown = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: 0.0, y: -2500.0 },
        }],
        ..window.clone()
    });
    assert_eq!(
        thrown.state,
        State::Falling,
        "the edge above it is not a surface from underneath: {thrown:?}"
    );
    assert!(
        thrown.position.y < 400.0,
        "it rises through the top edge: {thrown:?}"
    );

    // The same edge, approached from above, catches it.
    let perched = settle(&mut engine, &window);
    assert_eq!(perched.state, State::Perched);
    assert_eq!(perched.position.y, 400.0, "the window's top edge");
}

#[test]
fn a_throw_is_the_release_of_a_grab_so_a_resting_sprite_ignores_one() {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 });
    let resting = settle(&mut engine, &snapshot(100));
    assert_eq!(resting.state, State::Grounded);

    let unmoved = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point {
                x: 2000.0,
                y: -400.0,
            },
        }],
        ..snapshot(100)
    });
    assert_eq!(unmoved.state, State::Grounded, "not flung: {unmoved:?}");
    assert_eq!(unmoved.position, resting.position);
    assert_eq!(unmoved.velocity, Point::default());
}

/// Dropped rather than thrown: a throw carries enough sideways speed to
/// clear the gap before gravity matters. Letting go leaves no horizontal
/// velocity, so it stays over nothing with no edge to catch.
#[test]
fn a_sprite_dropped_into_the_gap_between_displays_is_caught_rather_than_lost() {
    let mut engine = Engine::new(Point { x: 900.0, y: 100.0 });

    // Carried by hand into the gap, then let go still.
    engine.tick(&WorldSnapshot {
        cursor: Point {
            x: 1200.0,
            y: 100.0,
        },
        verbs: vec![Verb::Grab],
        ..displays_with_a_gap()
    });
    // Let go. The gap is caught on that same tick rather than after a
    // fall, because the sprite is already over nothing when the hand opens.
    engine.tick(&displays_with_a_gap());

    let landed = settle(&mut engine, &displays_with_a_gap());
    assert!(
        landed.position.y <= 800.0,
        "it came to rest rather than falling for ever: {landed:?}"
    );
    assert!(
        landed.position.x <= 1000.0 || landed.position.x >= 1500.0,
        "and over a display rather than in the gap: {landed:?}"
    );
}

/// The same gap from the other side, so a one-sided clamp fails.
#[test]
fn the_gap_catches_a_sprite_dropped_nearer_its_far_edge() {
    let mut engine = Engine::new(Point {
        x: 1600.0,
        y: 100.0,
    });

    engine.tick(&WorldSnapshot {
        cursor: Point {
            x: 1400.0,
            y: 100.0,
        },
        verbs: vec![Verb::Grab],
        ..displays_with_a_gap()
    });
    engine.tick(&displays_with_a_gap());

    let landed = settle(&mut engine, &displays_with_a_gap());
    assert!(landed.position.y <= 800.0, "it rests: {landed:?}");
    assert!(
        landed.position.x >= 1500.0,
        "recovered to the nearer display, which is the right-hand one: {landed:?}"
    );
}

/// L-shaped: the bounding rectangle and the union differ in y. It does not
/// strand the sprite: every x in the bounding rectangle is spanned by some
/// display, so there is always a floor somewhere below.
#[test]
fn an_l_shaped_arrangement_leaves_the_sprite_a_floor_everywhere() {
    let l_shaped = || WorldSnapshot {
        displays: vec![
            Rect {
                x: 0.0,
                y: 0.0,
                width: 1000.0,
                height: 800.0,
            },
            Rect {
                x: 1000.0,
                y: 400.0,
                width: 1000.0,
                height: 800.0,
            },
        ],
        elapsed_ms: 100,
        ..WorldSnapshot::default()
    };

    // Over the second display but above where it begins: inside the
    // bounding rectangle, outside the union.
    let mut engine = Engine::new(Point {
        x: 1500.0,
        y: 100.0,
    });
    let landed = settle(&mut engine, &l_shaped());

    assert_eq!(landed.state, State::Grounded);
    assert_eq!(
        landed.position.y, 1200.0,
        "it falls past the empty space onto the lower display"
    );
    assert_eq!(landed.position.x, 1500.0, "and does not drift sideways");
}

/// Two displays meeting at a corner. The x ranges still touch, so there
/// is no gap to fall into.
#[test]
fn a_diagonal_arrangement_leaves_the_sprite_a_floor_everywhere() {
    let diagonal = || WorldSnapshot {
        displays: vec![
            Rect {
                x: 0.0,
                y: 0.0,
                width: 1000.0,
                height: 800.0,
            },
            Rect {
                x: 1000.0,
                y: 800.0,
                width: 1000.0,
                height: 800.0,
            },
        ],
        elapsed_ms: 100,
        ..WorldSnapshot::default()
    };

    let mut engine = Engine::new(Point {
        x: 1500.0,
        y: 100.0,
    });
    let landed = settle(&mut engine, &diagonal());

    assert_eq!(landed.state, State::Grounded);
    assert_eq!(landed.position.y, 1600.0);
    assert!(
        landed.position.x >= 1000.0 && landed.position.x <= 2000.0,
        "over the display it landed on: {landed:?}"
    );
}

/// The same throw with the second display left out of the world (e.g.,
/// unplugged): the remaining display's edge is the outer wall now, and
/// the sprite stops there.
#[test]
fn a_sprite_stops_at_the_seam_of_a_display_left_out() {
    let alone = || WorldSnapshot {
        displays: vec![Rect {
            x: 0.0,
            y: 0.0,
            width: 1000.0,
            height: 800.0,
        }],
        elapsed_ms: 100,
        ..WorldSnapshot::default()
    };

    let mut engine = Engine::new(Point { x: 900.0, y: 100.0 });
    engine.tick(&WorldSnapshot {
        cursor: Point { x: 900.0, y: 100.0 },
        verbs: vec![Verb::Grab],
        ..alone()
    });
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: 400.0, y: 0.0 },
        }],
        ..alone()
    });

    let landed = settle(&mut engine, &alone());
    // Half a default sprite in from the seam at 1000, on the first floor.
    assert_eq!(landed.position, Point { x: 936.0, y: 800.0 });
    assert_eq!(landed.state, State::Grounded);
}

#[test]
fn grab_and_throw_still_move_the_sprite_under_do_not_disturb() {
    let mut engine = a_resting_sprite();
    let start = engine.tick(&snapshot(100)).position;
    engine.set_do_not_disturb(true);

    let grabbed = carry(&mut engine, Point { x: 600.0, y: 100.0 }, &snapshot(100));

    assert_eq!(grabbed.state, State::Dragged);
    assert!(
        (grabbed.position.x - 600.0).abs() < 0.1,
        "Grab moved the sprite: {grabbed:?}"
    );

    let thrown = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point {
                x: 500.0,
                y: -200.0,
            },
        }],
        ..snapshot(100)
    });

    assert_eq!(thrown.state, State::Falling);
    assert!(
        thrown.position.x > start.x,
        "Throw moved the sprite: start={start:?}, thrown={thrown:?}"
    );
}

/// Walk velocity outlives the Primitive that started it, so refusing the
/// next proposal is not enough. Sit is what stops the feet.
#[test]
fn toggling_do_not_disturb_stops_a_walk_and_sits_the_sprite_down() {
    let mut engine = a_character_at(Point { x: 200.0, y: 0.0 });
    settle(&mut engine, &a_long_perch());

    engine.tick(&WorldSnapshot {
        proposal: walk(),
        ..a_long_perch()
    });
    let strolling = engine.tick(&a_long_perch());
    assert_eq!(
        strolling.animation, "walk",
        "precondition: the sprite is walking"
    );
    assert_ne!(
        strolling.velocity.x, 0.0,
        "precondition: the walk has a heading"
    );

    engine.set_do_not_disturb(true);
    let settled = engine.tick(&a_long_perch());

    assert_eq!(settled.animation, "sit");
    assert_eq!(settled.velocity.x, 0.0, "sit is what stops the walk");
    assert_eq!(
        settled.state,
        State::Perched,
        "quiet is sit, not gone and not asleep"
    );

    let rest: Vec<Frame> = (0..20).map(|_| engine.tick(&a_long_perch())).collect();
    assert!(
        rest.iter()
            .all(|frame| frame.velocity.x == 0.0 && frame.animation == "sit"),
        "the walk does not resume: {rest:?}"
    );
}

#[test]
fn a_sprite_standing_at_the_left_edge_faces_right() {
    let mut engine = Engine::new(Point { x: 0.0, y: 400.0 });

    engine.tick(&WorldSnapshot {
        cursor: Point { x: 0.0, y: 400.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    let _thrown_left = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: -500.0, y: 0.0 },
        }],
        ..snapshot(100)
    });

    let at_left_edge = settle(&mut engine, &snapshot(100));
    assert_eq!(
        at_left_edge.state,
        State::Grounded,
        "sprite lands on the floor after hitting left edge"
    );
    assert_eq!(
        at_left_edge.facing, 1.0,
        "sprite at left edge must face right (away from edge)"
    );
}

#[test]
fn a_sprite_standing_at_the_right_edge_faces_left() {
    let mut engine = Engine::new(Point { x: 500.0, y: 400.0 });

    engine.tick(&WorldSnapshot {
        cursor: Point { x: 500.0, y: 400.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    let _thrown_right = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: 2000.0, y: 0.0 },
        }],
        ..snapshot(100)
    });

    let at_right_edge = settle(&mut engine, &snapshot(100));
    assert_eq!(
        at_right_edge.state,
        State::Grounded,
        "sprite lands on the floor after hitting right edge"
    );
    assert_eq!(
        at_right_edge.facing, -1.0,
        "sprite at right edge must face left (away from edge)"
    );
}

#[test]
fn a_sprite_at_left_edge_is_fully_on_screen() {
    let mut engine = Engine::new(Point { x: 50.0, y: 400.0 });

    engine.tick(&WorldSnapshot {
        cursor: Point { x: 50.0, y: 400.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: -500.0, y: 0.0 },
        }],
        ..snapshot(100)
    });

    let at_left_edge = settle(&mut engine, &snapshot(100));
    assert_eq!(
        at_left_edge.position.x, EDGE_CLEARANCE,
        "sprite position must be inset by EDGE_CLEARANCE from left edge"
    );
}

#[test]
fn a_sprite_at_right_edge_is_fully_on_screen() {
    let mut engine = Engine::new(Point { x: 950.0, y: 400.0 });

    engine.tick(&WorldSnapshot {
        cursor: Point { x: 950.0, y: 400.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: 500.0, y: 0.0 },
        }],
        ..snapshot(100)
    });

    let at_right_edge = settle(&mut engine, &snapshot(100));
    let right_edge = one_display().x + one_display().width;
    assert_eq!(
        at_right_edge.position.x,
        right_edge - EDGE_CLEARANCE,
        "sprite position must be inset by EDGE_CLEARANCE from right edge"
    );
}

#[test]
fn climbing_preserves_wall_centered_frames_and_may_clip() {
    let mut engine = Engine::new(Point { x: 900.0, y: 400.0 });

    engine.tick(&WorldSnapshot {
        cursor: Point { x: 900.0, y: 400.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    let climbing = engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: 2000.0, y: 0.0 },
        }],
        ..snapshot(100)
    });

    assert_eq!(climbing.state, State::Climbing);
    assert_eq!(
        climbing.position.x, 1000.0,
        "during climb, position stays at the wall edge for wall-centered frames"
    );
}

#[test]
fn dragging_to_the_edge_does_not_snap_position_or_facing() {
    let mut engine = Engine::new(Point { x: 900.0, y: 400.0 });

    // Establish facing -1.0 by throwing left and settling at the right edge
    engine.tick(&WorldSnapshot {
        cursor: Point { x: 900.0, y: 400.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: 500.0, y: 0.0 },
        }],
        ..snapshot(100)
    });
    let at_right = settle(&mut engine, &snapshot(100));
    assert_eq!(
        at_right.facing, -1.0,
        "facing left after settling at right edge"
    );

    let dragged = carry(&mut engine, Point { x: 10.0, y: 400.0 }, &snapshot(100));

    assert_eq!(dragged.state, State::Dragged);
    assert_eq!(
        dragged.position.x, 10.0,
        "dragged sprite follows cursor exactly, even near edge"
    );
    assert_eq!(
        dragged.facing, -1.0,
        "facing unchanged while dragged; no snap to face away"
    );
}

#[test]
fn after_climb_ends_at_edge_standing_is_inset_and_faces_away() {
    let mut engine = Engine::new(Point { x: 900.0, y: 400.0 });

    engine.tick(&WorldSnapshot {
        cursor: Point { x: 900.0, y: 400.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: 2000.0, y: 0.0 },
        }],
        ..snapshot(100)
    });

    let landed = settle(&mut engine, &snapshot(100));
    assert_eq!(landed.state, State::Grounded);

    let right_edge = one_display().x + one_display().width;
    assert_eq!(
        landed.position.x,
        right_edge - EDGE_CLEARANCE,
        "after climb ends, standing position is inset from edge"
    );
    assert_eq!(
        landed.facing, -1.0,
        "after climb ends, sprite faces away from right edge"
    );
}

#[test]
fn near_toward_walks_the_sprite_toward_the_cursor() {
    let mut engine = a_resting_sprite()
        .with_cursor_reactions(CursorReaction::Toward, CursorReaction::Indifferent);

    let near = engine.tick(&WorldSnapshot {
        cursor: Point {
            x: engine.position.x + 100.0,
            y: engine.position.y,
        },
        ..snapshot(16)
    });
    assert_eq!(near.animation, "walk", "toward reaction starts a walk");
    assert_eq!(near.facing, 1.0, "walks toward the cursor");
    assert_eq!(
        near.velocity.x, WALK_SPEED,
        "toward must move right when the cursor is to the right, not merely face it"
    );
}

#[test]
fn near_away_walks_the_sprite_away_from_the_cursor() {
    let mut engine =
        a_resting_sprite().with_cursor_reactions(CursorReaction::Away, CursorReaction::Indifferent);

    let near = engine.tick(&WorldSnapshot {
        cursor: Point {
            x: engine.position.x + 100.0,
            y: engine.position.y,
        },
        ..snapshot(16)
    });
    assert_eq!(near.animation, "walk", "away reaction starts a walk");
    assert_eq!(near.facing, -1.0, "walks away from the cursor");
    assert_eq!(
        near.velocity.x, -WALK_SPEED,
        "away must move left when the cursor is to the right"
    );
}

/// Facing alone is not enough — the art can face one way and the feet
/// the other.
#[test]
fn rush_toward_walks_at_the_cursor_not_away() {
    let mut engine = a_resting_sprite()
        .with_cursor_reactions(CursorReaction::Indifferent, CursorReaction::Toward);

    let start_x = engine.position.x;
    // High-velocity approach from the right, ending still to the right.
    engine.tick(&WorldSnapshot {
        cursor: Point {
            x: start_x + 300.0,
            y: engine.position.y,
        },
        ..snapshot(16)
    });
    let rushed = engine.tick(&WorldSnapshot {
        cursor: Point {
            x: start_x + 80.0,
            y: engine.position.y,
        },
        ..snapshot(16)
    });

    assert_eq!(rushed.animation, "walk", "rush toward starts a walk");
    assert_eq!(rushed.facing, 1.0, "faces the cursor on the right");
    assert_eq!(
        rushed.velocity.x, WALK_SPEED,
        "feet travel toward the cursor, not away from it"
    );
}

/// The Engine names the optional Animation and the renderer resolves it,
/// as it already does for `climb` and `grab`.
#[test]
fn a_jump_asks_for_optional_jump_art() {
    assert_eq!(animation_of(Primitive::Jump), "jump");
}

/// The Frame reports the refusal instead of dropping it.
#[test]
fn a_jump_is_refused_while_asleep_and_says_it_was() {
    let mut engine = a_resting_sprite().with_sleep_after_s((1, 1));
    let asleep = engine.tick(&snapshot(1_000));
    assert_eq!(asleep.state, State::Asleep, "asleep to begin with");
    let resting_at = engine.position;

    let refused = engine.tick(&proposing("jump"));

    assert_eq!(
        refused.refused.as_deref(),
        Some("jump"),
        "the refusal names the Behavior: {refused:?}"
    );
    assert_eq!(refused.behavior, None, "nothing was played");
    assert_eq!(refused.playing_primitive, None, "nothing is on screen");
    assert_eq!(refused.state, State::Asleep, "still asleep");
    assert_eq!(refused.position, resting_at, "and has not moved");
}

fn wall_ripples(frames: &[Frame]) -> Vec<RippleContact> {
    frames
        .iter()
        .filter_map(|f| f.contact)
        .filter(|c| c.normal.y == 0.0)
        .collect()
}

/// A Throw at the right edge of `one_display`, then one tick up the wall
/// from y 400.
fn climbing_engine() -> (Engine, Frame) {
    let mut engine = Engine::new(Point { x: 900.0, y: 400.0 });
    engine.tick(&WorldSnapshot {
        cursor: Point { x: 900.0, y: 400.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(100)
    });
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: 2000.0, y: 0.0 },
        }],
        ..snapshot(100)
    });
    let climbing = engine.tick(&snapshot(100));
    (engine, climbing)
}

fn ticks_to_land(scale: GravityScale) -> usize {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 }).with_gravity_scale(scale);
    (1..=600)
        .find(|_| engine.tick(&snapshot(16)).state == State::Grounded)
        .expect("lands within ten seconds")
}

fn peak_of_a_throw(scale: GravityScale) -> f64 {
    let mut engine = Engine::new(Point { x: 500.0, y: 700.0 }).with_gravity_scale(scale);
    engine.tick(&WorldSnapshot {
        cursor: Point { x: 500.0, y: 700.0 },
        verbs: vec![Verb::Grab],
        ..snapshot(16)
    });
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: 0.0, y: -1000.0 },
        }],
        ..snapshot(16)
    });
    (0..300)
        .map(|_| engine.tick(&snapshot(16)).position.y)
        .min_by(f64::total_cmp)
        .unwrap()
}

/// Two displays with a gap between them: the union of visible display
/// frames, not their bounding rectangle. A sprite in the gap is over no
/// display: nothing holds it up, nothing draws it, nothing brings it back.
fn displays_with_a_gap() -> WorldSnapshot {
    WorldSnapshot {
        displays: vec![
            Rect {
                x: 0.0,
                y: 0.0,
                width: 1000.0,
                height: 800.0,
            },
            Rect {
                x: 1500.0,
                y: 0.0,
                width: 1000.0,
                height: 800.0,
            },
        ],
        elapsed_ms: 100,
        ..WorldSnapshot::default()
    }
}

/// Landing is not a State: the sprite is standing the moment it arrives,
/// so the end of a fall is played as a Primitive over the standing.
#[test]
fn a_fall_ends_in_the_landing_animation_before_the_sprite_idles() {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 });

    let landed = (0..40)
        .map(|_| engine.tick(&snapshot(100)))
        .find(|frame| frame.state == State::Grounded)
        .expect("a sprite dropped over a display lands on it");
    assert_eq!(landed.animation, "land");

    assert_eq!(
        played(&mut engine, 10),
        [("land", 5), ("idle", 5)],
        "and the landing gives way to idling rather than holding"
    );
}

/// There is no drop verb, so letting go is the edge out of `Dragged`;
/// but the cue is the arrival. It sounds once, on the tick the sprite
/// lands, and a throw is the harder of the two.
#[test]
fn a_release_cues_on_landing_on_the_floor_not_on_letting_go() {
    for (release, cue) in [(Vec::new(), Cue::Drop), (a_throw(), Cue::Throw)] {
        let mut engine = Engine::new(Point { x: 300.0, y: 0.0 });
        settle(&mut engine, &snapshot(100));
        let (released, cues) = released_from(
            engine,
            Point { x: 300.0, y: 200.0 },
            release.clone(),
            &snapshot(100),
        );
        assert_eq!(released.state, State::Falling);
        assert_eq!(released.cue, None, "nothing on letting go with {release:?}");
        assert_eq!(
            released.addressed,
            cue == Cue::Throw,
            "only a Throw addresses"
        );
        assert_eq!(
            cues,
            vec![(cue, State::Grounded)],
            "once, on landing, with {release:?}"
        );
    }
}

#[test]
fn a_drop_onto_a_perch_cues_on_landing_there() {
    let mut engine = a_character_at(Point { x: 500.0, y: 0.0 });
    settle(&mut engine, &a_long_perch());
    let (_, cues) = released_from(
        engine,
        Point { x: 500.0, y: 200.0 },
        Vec::new(),
        &a_long_perch(),
    );
    assert_eq!(cues, vec![(Cue::Drop, State::Perched)]);
}

/// A floor and a Perch both face up, so the ripple lies under the feet.
#[test]
fn a_landing_on_the_floor_or_a_perch_touches_under_the_feet_facing_up() {
    for (world, feet, landed) in [
        (snapshot(100), Point { x: 300.0, y: 800.0 }, State::Grounded),
        (a_long_perch(), Point { x: 500.0, y: 400.0 }, State::Perched),
    ] {
        let mut engine = Engine::new(Point { x: feet.x, y: 0.0 });
        settle(&mut engine, &world);
        let at = Point {
            x: feet.x,
            y: 200.0,
        };
        carry(&mut engine, at, &world);
        let mut frames = vec![engine.tick(&WorldSnapshot {
            cursor: at,
            ..world.clone()
        })];
        frames.extend((0..60).map(|_| engine.tick(&world)));
        let touched: Vec<_> = frames
            .iter()
            .filter_map(|f| f.contact.map(|c| (c, f.state)))
            .collect();
        assert_eq!(
            touched,
            vec![(
                RippleContact {
                    point: feet,
                    normal: Point { x: 0.0, y: -1.0 },
                },
                landed
            )],
            "once, on landing"
        );
    }
}

/// A fall with no prior release, such as the startup fall or any fall
/// before the first grab, plays Drop on landing.
#[test]
fn a_startup_fall_plays_drop_on_landing() {
    let mut engine = Engine::new(Point { x: 300.0, y: 200.0 });
    let frames = (0..200)
        .map(|_| engine.tick(&snapshot(100)))
        .collect::<Vec<_>>();
    assert!(
        frames.iter().any(|f| f.state == State::Grounded),
        "it landed"
    );
    let cues: Vec<Cue> = frames.iter().filter_map(|f| f.cue).collect();
    assert_eq!(cues, vec![Cue::Drop], "startup fall plays Drop");
}

/// A second fall after landing (with no new release) plays no cue.
#[test]
fn a_second_fall_after_landing_plays_no_cue() {
    let mut engine = Engine::new(Point { x: 300.0, y: 0.0 });
    let perch_world = WorldSnapshot {
        displays: vec![one_display()],
        windows: vec![window(
            1,
            Rect {
                x: 200.0,
                y: 400.0,
                width: 200.0,
                height: 100.0,
            },
        )],
        elapsed_ms: 100,
        ..WorldSnapshot::default()
    };
    settle(&mut engine, &perch_world);
    let at = Point { x: 300.0, y: 200.0 };
    carry(&mut engine, at, &perch_world);
    let mut first_fall = vec![engine.tick(&WorldSnapshot {
        cursor: at,
        verbs: vec![],
        ..perch_world.clone()
    })];
    first_fall.extend((0..200).map(|_| engine.tick(&perch_world)));
    let first_cues: Vec<Cue> = first_fall.iter().filter_map(|f| f.cue).collect();
    assert_eq!(first_cues.len(), 1, "first fall plays one cue");
    let no_perch_world = snapshot(100);
    let mut second_fall = vec![engine.tick(&no_perch_world)];
    second_fall.extend((0..200).map(|_| engine.tick(&no_perch_world)));
    assert!(
        second_fall.iter().any(|f| f.state == State::Grounded),
        "second fall landed"
    );
    let second_cues: Vec<Cue> = second_fall.iter().filter_map(|f| f.cue).collect();
    assert_eq!(second_cues, Vec::<Cue>::new(), "second fall plays no cue");
}

/// A jump arrives through the existing landing. No second physics and no
/// State of its own.
#[test]
fn a_jump_arcs_off_the_floor_and_lands_through_the_landing_path() {
    let mut engine = a_resting_sprite();
    let floor = engine.position.y;
    let launched_from = engine.position.x;

    let launch = engine.tick(&proposing("jump"));
    assert_eq!(launch.playing_primitive, Some(Primitive::Jump));

    // The tick after the proposal is the launch: a proposal is read after
    // the sprite has been moved. The launch sets a velocity and loses the
    // footing; the rise starts on the tick after that.
    let launched = engine.tick(&snapshot(100));
    assert_eq!(
        launched.state,
        State::Falling,
        "off the floor: {launched:?}"
    );
    assert!(launched.velocity.y < 0.0, "going up: {launched:?}");
    assert_eq!(
        launched.playing_primitive,
        Some(Primitive::Jump),
        "the Jump holds the screen for its turn, so its art can draw"
    );
    assert_eq!(launched.animation, "jump", "optional jump art, if drawn");

    let rising = engine.tick(&snapshot(100));
    assert!(rising.position.y < floor, "rising: {rising:?}");

    let mut peak = rising.position.y;
    let mut landed = None;
    for _ in 0..40 {
        let frame = engine.tick(&snapshot(100));
        peak = peak.min(frame.position.y);
        if frame.state == State::Grounded {
            landed = Some(frame);
            break;
        }
    }

    let landed = landed.expect("the arc comes down");
    assert!(
        floor - peak > 50.0,
        "clears more than 50 points: peak {peak}, floor {floor}"
    );
    assert_eq!(landed.position.y, floor, "back on the same floor");
    assert_ne!(landed.position.x, launched_from, "the flight travels in x");
    assert_eq!(
        landed.animation, "land",
        "arrives through the existing landing: {landed:?}"
    );
}

/// Release from `at` with `verbs`, then tick until the sprite rests.
/// Returns every cue in order, each with the State its tick ended in.
fn released_from(
    mut engine: Engine,
    at: Point,
    verbs: Vec<Verb>,
    world: &WorldSnapshot,
) -> (Frame, Vec<(Cue, State)>) {
    carry(&mut engine, at, world);
    let released = engine.tick(&WorldSnapshot {
        cursor: at,
        verbs,
        ..world.clone()
    });
    let mut cues: Vec<(Cue, State)> = released
        .cue
        .map(|c| (c, released.state))
        .into_iter()
        .collect();
    for _ in 0..60 {
        let frame = engine.tick(world);
        cues.extend(frame.cue.map(|c| (c, frame.state)));
    }
    (released, cues)
}

fn a_throw() -> Vec<Verb> {
    vec![Verb::Throw {
        velocity: Point {
            x: 100.0,
            y: -200.0,
        },
    }]
}

/// A flick: pressed at (210, 440) with the feet at (180, 500), and the
/// first Grab tick already sees the cursor at (240, 440). The pressed point
/// stays under the pointer, so (460, 180) still puts the feet at (430, 240).
#[test]
fn a_flick_keeps_the_pressed_point_under_the_cursor() {
    let mut engine = Engine::new(Point { x: 180.0, y: 500.0 });
    let pressed_at = Some(Point { x: 210.0, y: 440.0 });

    let grabbed = engine.tick(&WorldSnapshot {
        cursor: Point { x: 240.0, y: 440.0 },
        pressed_at,
        verbs: vec![Verb::Grab],
        ..snapshot(16)
    });
    assert_eq!(grabbed.position, Point { x: 210.0, y: 500.0 });

    let dragged = engine.tick(&WorldSnapshot {
        cursor: Point { x: 460.0, y: 180.0 },
        pressed_at,
        verbs: vec![Verb::Grab],
        ..snapshot(16)
    });
    assert_eq!(dragged.position, Point { x: 430.0, y: 240.0 });
}

#[test]
fn a_sprite_over_no_display_is_recovered_onto_the_nearest_one() {
    // A display was unplugged out from under it: nothing spans its x, so
    // there is no floor beneath it and nothing to fall towards.
    let mut engine = Engine::new(Point { x: 2000.0, y: 0.0 });

    let caught = engine.tick(&snapshot(100));
    assert_eq!(caught.position.x, 1000.0, "hauled back to the nearest edge");

    let landed = settle(&mut engine, &snapshot(100));
    assert_eq!(
        landed.state,
        State::Grounded,
        "it stops falling: {landed:?}"
    );
    assert_eq!(landed.position.y, 800.0, "the display's bottom edge");
}

/// Displays that touch have no gap, and the sprite must cross freely. A
/// clamp that treats every display edge as a wall would trap it on one
/// screen.
#[test]
fn a_sprite_crosses_freely_between_displays_that_touch() {
    let touching = || WorldSnapshot {
        displays: vec![
            Rect {
                x: 0.0,
                y: 0.0,
                width: 1000.0,
                height: 800.0,
            },
            Rect {
                x: 1000.0,
                y: 0.0,
                width: 1000.0,
                height: 800.0,
            },
        ],
        elapsed_ms: 100,
        ..WorldSnapshot::default()
    };

    let mut engine = Engine::new(Point { x: 900.0, y: 100.0 });
    engine.tick(&WorldSnapshot {
        cursor: Point { x: 900.0, y: 100.0 },
        verbs: vec![Verb::Grab],
        ..touching()
    });
    // Gently, so it lands on the second display rather than sailing past
    // it to the outer edge — which is a catch, and a different test.
    engine.tick(&WorldSnapshot {
        verbs: vec![Verb::Throw {
            velocity: Point { x: 400.0, y: 0.0 },
        }],
        ..touching()
    });

    let landed = settle(&mut engine, &touching());
    assert!(
        landed.position.x > 1000.0,
        "it crossed onto the second display: {landed:?}"
    );
    assert_eq!(landed.position.y, 800.0, "and stands on its floor");
    assert_eq!(
        landed.state,
        State::Grounded,
        "rather than climbing an edge"
    );
}

/// A fall in progress is dropped. The next ticks stay on the point,
/// including when a window on that display could be mistaken for a perch.
#[test]
fn standing_on_a_display_survives_the_next_tick() {
    let mut engine = Engine::new(Point { x: 100.0, y: 0.0 });
    let there = Point {
        x: 2500.0,
        y: 800.0,
    };
    engine.stand_at(there);
    let world = WorldSnapshot {
        displays: vec![
            one_display(),
            Rect {
                x: 2000.0,
                y: 0.0,
                width: 1000.0,
                height: 800.0,
            },
        ],
        windows: vec![window(
            1,
            Rect {
                x: 2200.0,
                y: 400.0,
                width: 400.0,
                height: 300.0,
            },
        )],
        elapsed_ms: 16,
        ..WorldSnapshot::default()
    };

    let frame = engine.tick(&world);
    assert_eq!(frame.position, there);
    assert_eq!(frame.state, State::Grounded);
    assert_eq!(frame.velocity, Point::default());
    let again = engine.tick(&world);
    assert_eq!(again.position, there, "the next tick does not hop");
}
