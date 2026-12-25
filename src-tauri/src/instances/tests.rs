//! Choosing Characters and starting, naming and switching Instances.
use super::*;
use crate::settings;
use crate::tests::*;

/// A first launch with no AI source opens Chat's landing.
#[test]
fn a_first_launch_with_no_source_opens_chat() {
    let (_, first_launch) = Settings::load_launch(&unwritten_settings("a"));
    assert!(opens_first_run_chat(first_launch, false));
}

/// A Harness (or any source) already set means Chat stays shut.
#[test]
fn a_first_launch_with_a_source_opens_no_chat() {
    let (_, first_launch) = Settings::load_launch(&unwritten_settings("b"));
    assert!(!opens_first_run_chat(first_launch, true));
}

/// Setup saves what it loaded, so the next launch is a later one.
#[test]
fn a_second_launch_opens_no_chat() {
    let file = unwritten_settings("c");
    let (loaded, _) = Settings::load_launch(&file);
    settings::write_settings_file(&loaded, &file).expect("setup's save");
    let (_, first_launch) = Settings::load_launch(&file);
    assert!(!opens_first_run_chat(first_launch, false));
    let _ = std::fs::remove_dir_all(file.parent().expect("data dir"));
}

/// Production change that would fail this: leaving `bmo` on a Timber Wolf
/// spec. That is the leftover settings persist, and the overlay log reads
/// these specs before spawn.
#[test]
fn follow_lone_default_renames_a_foreign_package_id() {
    let wolf = Arc::new(stub_character("Timber Wolf"));
    let bmo = Arc::new(stub_character("BMO"));
    let mut loaded = vec![(InstanceSpec::fresh("Timber Wolf", "bmo"), Arc::clone(&wolf))];
    let mut known = BTreeMap::new();
    known.insert("BMO".to_string(), bmo);
    known.insert("Timber Wolf".to_string(), Arc::clone(&wolf));

    follow_lone_default(&mut loaded, &known);

    assert_eq!(loaded[0].0.name, "Timber Wolf");
}

#[test]
fn follow_lone_default_keeps_a_chosen_name() {
    let wolf = Arc::new(stub_character("Timber Wolf"));
    let mut loaded = vec![(InstanceSpec::fresh("Timber Wolf", "Pip"), Arc::clone(&wolf))];
    let mut known = BTreeMap::new();
    known.insert("BMO".to_string(), Arc::new(stub_character("BMO")));
    known.insert("Timber Wolf".to_string(), wolf);

    follow_lone_default(&mut loaded, &known);

    assert_eq!(loaded[0].0.name, "Pip");
}

/// Settings persist Character.name (`Trump`). The env var and the folder
/// are still the package stem (`trump`). Either has to start the same fidget.
#[test]
fn a_package_answers_to_its_folder_or_its_character_name() {
    let folder = Path::new("/characters/trump");
    assert!(
        names_the_package(folder, "Trump", OsStr::new("trump")),
        "FIDGET_CHARACTER=trump still names the folder"
    );
    assert!(
        names_the_package(folder, "Trump", OsStr::new("Trump")),
        "settings.character after a switch is the Character name"
    );
    assert!(
        !names_the_package(Path::new("/characters/bmo"), "BMO", OsStr::new("Trump")),
        "some other package is not a match just because it loaded"
    );
}

#[test]
fn rubber_duck_instance_resolves_the_shipped_package() {
    let specs = roster::parse_specs("rubber-duck").expect("instance spec parses");
    let (character, _) = load_from(
        &[shipped_characters()],
        Some(OsStr::new(&specs[0].character)),
    )
    .expect("Rubber Duck is shipped");
    assert_eq!(character.name, "Rubber Duck");
}

/// A stale settings.character or a mistyped FIDGET_CHARACTER both reach
/// here as the wanted name. Either should still start a fidget.
#[test]
fn a_character_that_is_not_installed_falls_back_to_buddy_bot() {
    let shipped = shipped_characters();
    let chosen = choose_character(
        std::slice::from_ref(&shipped),
        Some(OsStr::new("uninstalled-test-character")),
    )
    .expect("Buddy Bot is shipped");
    assert_eq!(chosen.character.name, "Buddy Bot");
    assert_eq!(
        chosen.fell_back_from.as_deref(),
        Some(
            format!(
                "没有名为 uninstalled-test-character 的角色包被加载。Fidget 查找了：{}",
                shipped.display()
            )
            .as_str()
        )
    );
}

#[test]
fn a_character_whose_package_does_not_load_falls_back_to_buddy_bot() {
    let user = tempfile::tempdir().expect("temp dir");
    let broken = user.path().join("broken-test-character");
    std::fs::create_dir(&broken).expect("package dir");
    std::fs::write(broken.join("character.manifest"), "not a manifest").expect("manifest");

    let chosen = choose_character(
        &[user.path().to_path_buf(), shipped_characters()],
        Some(OsStr::new("broken-test-character")),
    )
    .expect("Buddy Bot is shipped");
    assert_eq!(chosen.character.name, "Buddy Bot");
    assert_eq!(
        chosen.fell_back_from,
        Some(format!(
            "没有名为 broken-test-character 的角色包被加载。Fidget 查找了：{}, {}",
            user.path().display(),
            shipped_characters().display()
        ))
    );
}

#[test]
fn an_earlier_directory_shadows_a_later_character_of_the_same_name() {
    let user = tempfile::tempdir().expect("temp dir");
    let copy = user.path().join("bmo");
    let shipped = shipped_characters().join("bmo");
    std::fs::create_dir_all(copy.join("frames")).expect("package dir");
    for entry in std::fs::read_dir(shipped.join("frames")).expect("frames") {
        let frame = entry.expect("frame").path();
        std::fs::copy(
            &frame,
            copy.join("frames").join(frame.file_name().expect("name")),
        )
        .expect("copy frame");
    }
    let manifest: String = std::fs::read_to_string(shipped.join("character.manifest"))
        .expect("manifest")
        .lines()
        .filter(|line| !line.starts_with("render_mode"))
        .map(|line| format!("{line}\n"))
        .collect();
    std::fs::write(copy.join("character.manifest"), manifest).expect("manifest");

    let (art, cache) = characters_in(&[user.path().to_path_buf(), shipped_characters()]);
    assert!(
        !cache["BMO"].smooth,
        "the user's pixel copy, not the shipped smooth one"
    );
    assert!(!art["BMO"].smooth);
}

#[test]
fn a_later_copy_stands_in_for_an_earlier_one_that_fails_to_load() {
    let user = tempfile::tempdir().expect("temp dir");
    let broken = user.path().join("bmo");
    std::fs::create_dir_all(&broken).expect("package dir");
    std::fs::copy(
        shipped_characters().join("bmo").join("character.manifest"),
        broken.join("character.manifest"),
    )
    .expect("manifest without its frames");

    let (art, cache) = characters_in(&[user.path().to_path_buf(), shipped_characters()]);
    assert!(
        cache["BMO"].smooth,
        "the shipped copy, since the user's has no art"
    );
    assert!(art["BMO"].smooth);
    assert!(
        cache.contains_key("Buddy Bot"),
        "every other Character still loads"
    );
}

#[test]
fn an_installed_character_is_the_one_that_starts() {
    let chosen =
        choose_character(&[shipped_characters()], Some(OsStr::new("bmo"))).expect("bmo is shipped");
    assert_eq!(chosen.character.name, "BMO");
    assert_eq!(chosen.fell_back_from, None);
}

#[test]
fn without_buddy_bot_a_missing_character_is_still_an_error() {
    let empty = tempfile::tempdir().expect("temp dir");
    let error = choose_character(
        &[empty.path().to_path_buf()],
        Some(OsStr::new("rubber-duck")),
    )
    .err()
    .expect("nothing to start");
    assert_eq!(
        error,
        format!(
            "没有名为 rubber-duck 的角色包被加载。Fidget 查找了：{}",
            empty.path().display()
        )
    );
}

/// Every pre-Instances start path asks for no Instances, which
/// `load_instances` turns into the one fidget it has always run. One test
/// rather than three: they share an environment variable and would race.
#[test]
fn naming_no_instances_asks_for_none_and_a_list_is_read_in_full() {
    std::env::remove_var(INSTANCES_VAR);
    assert_eq!(
        requested_instances(&Settings::default()),
        Ok(Vec::new()),
        "the default single fidget is not a spec"
    );

    std::env::set_var(INSTANCES_VAR, "bmo:One,bmo:Two");
    let specs = requested_instances(&Settings::default()).expect("the list parses");
    assert_eq!(specs.len(), 2, "both Instances are asked for");
    assert!(specs.iter().all(|spec| spec.character == "bmo"));

    // A list that cannot be read stops startup rather than guessing.
    std::env::set_var(INSTANCES_VAR, "bmo:");
    assert!(requested_instances(&Settings::default()).is_err());

    std::env::remove_var(INSTANCES_VAR);

    let remembered = Settings {
        instances: vec![InstanceSpec::fresh("nim", "Nim")],
        ..Settings::default()
    };
    assert_eq!(
        requested_instances(&remembered).expect("settings list"),
        remembered.instances,
        "settings own the roster when the env is unset"
    );
}

/// The arithmetic that keeps fidgets from landing in a stack, and the reason
/// it accumulates: stepping by each Character's own width puts a narrow
/// sprite on top of the wide one it follows.
#[test]
fn each_instance_starts_a_sprites_width_past_the_one_before_it() {
    let start = Point { x: 100.0, y: 50.0 };

    assert_eq!(
        starting_positions(start, &[32.0, 32.0, 32.0]),
        vec![
            Point { x: 100.0, y: 50.0 },
            Point { x: 132.0, y: 50.0 },
            Point { x: 164.0, y: 50.0 },
        ]
    );

    // A wide Character followed by a narrow one: the gap is the width of the
    // sprite standing there, not the width of the one arriving.
    assert_eq!(
        starting_positions(start, &[128.0, 16.0, 16.0]),
        vec![
            Point { x: 100.0, y: 50.0 },
            Point { x: 228.0, y: 50.0 },
            Point { x: 244.0, y: 50.0 },
        ],
        "the narrow sprite clears the wide one"
    );

    assert_eq!(
        starting_positions(start, &[]),
        Vec::new(),
        "no Instances, no positions"
    );
    assert_eq!(
        starting_positions(start, &[64.0]),
        vec![start],
        "one fidget still comes into the world where it always did"
    );
}

/// A wake clock starts somewhere inside the interval, never past it.
#[test]
fn a_wake_clock_starts_somewhere_inside_the_interval() {
    let interval = Duration::from_secs(60);

    assert_eq!(phase_of(interval, 0), Duration::ZERO);
    assert_eq!(phase_of(interval, 1_500), Duration::from_millis(1_500));

    // A draw is a whole u64, so most of them are past the interval and wrap.
    assert_eq!(
        phase_of(interval, 60_000),
        Duration::ZERO,
        "a draw of exactly the interval wraps to the start of it"
    );
    assert_eq!(phase_of(interval, 61_234), Duration::from_millis(1_234));

    // Never already due: a phase equal to the interval would wake every
    // character on the first tick, which is the thing being avoided.
    for draw in [0, 1, u64::MAX / 2, u64::MAX] {
        assert!(
            phase_of(interval, draw) < interval,
            "draw {draw} lands inside the interval"
        );
    }

    // An interval of nothing cannot happen, and must not divide by zero.
    assert_eq!(phase_of(Duration::ZERO, u64::MAX), Duration::ZERO);
}

/// The property the randomness is for: fidgets from one launch start their
/// clocks at different, unevenly spaced points.
#[test]
fn buddies_from_one_launch_start_their_clocks_apart() {
    let interval = Duration::from_secs(60);
    let mut draws = Seeded::new(0x5EED);

    let phases: Vec<Duration> = (0..4).map(|_| phase_of(interval, draws.draw())).collect();

    let mut distinct = phases.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(
        distinct.len(),
        4,
        "no two fidgets wake together: {phases:?}"
    );

    // Uneven, which is what a draw buys over a share apiece: an even spread
    // would make every gap identical.
    let gaps: Vec<Duration> = distinct.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert!(
        gaps.windows(2).any(|pair| pair[0] != pair[1]),
        "the spacing is not a fixed step: {gaps:?}"
    );
}

/// A settings file under a data dir this test owns, not yet written.
fn unwritten_settings(case: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fidget-1730-{}-{case}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    settings::settings_path(&dir)
}

fn shipped_characters() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../characters")
}
