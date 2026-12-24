//! Launch argv, per-Harness config, working directories, logins and the MCP
//! server.
use super::*;
use crate::action_log;
use crate::harness::process::without_console_window;
use crate::harness::session::{Forward, Session, SESSION_FILE};
use crate::harness::tests::*;
use fidget_core::director::{Completer, Reply};
use std::sync::{mpsc, Arc};
use std::time::Duration;

#[test]
fn the_fake_agent_launcher_sits_beside_the_test_binary() {
    let exe = std::env::current_exe().unwrap();
    assert_eq!(fake_agent_wrapper().parent(), exe.parent());
}

#[test]
fn launch_table_names_the_four_shapes_and_leaves_http_alone_when_unset() {
    assert_eq!(launch(None), None);
    assert_eq!(launch(Some("")), None);
    assert_eq!(launch(Some("  ")), None);
    let claude = launch(Some("claude")).unwrap();
    assert_eq!(claude.name, "claude");
    assert_eq!(
        claude.argv,
        ["npx", "-y", "@agentclientprotocol/claude-agent-acp@latest"]
    );
    assert_eq!(
        launch(Some("codex")).unwrap().argv,
        ["npx", "-y", "@agentclientprotocol/codex-acp@latest"]
    );
    let copilot = launch(Some("copilot")).unwrap();
    assert_eq!(copilot.name, "copilot");
    assert_eq!(copilot.argv, ["copilot", "--acp"]);
    assert_eq!(
        launch(Some("grok")).unwrap().argv,
        ["grok", "agent", "stdio"]
    );
    assert_eq!(launch(Some("hermes")).unwrap().argv, ["hermes", "acp"]);
    let goose = launch(Some("goose")).unwrap();
    assert_eq!(goose.name, "goose");
    assert_eq!(goose.argv, ["goose", "acp"]);
    assert_eq!(launch(Some("opencode")).unwrap().argv, ["opencode", "acp"]);
    assert_eq!(
        launch(Some("pi")).unwrap().argv,
        ["npx", "-y", "pi-acp@latest"]
    );
    let antigravity = launch(Some("antigravity")).unwrap();
    assert_eq!(antigravity.name, "antigravity");
    #[cfg(target_os = "macos")]
    assert_eq!(antigravity.argv, ["agy_acp_server.par"]);
    #[cfg(target_os = "linux")]
    assert_eq!(antigravity.argv, ["agy_acp_server.par", "--uid="]);
    #[cfg(windows)]
    assert_eq!(antigravity.argv, ["agy_acp_server.exe"]);
    // The Muse preset re-executes this binary as its own adapter.
    let muse = launch(Some("muse")).unwrap();
    assert_eq!(muse.name, "muse");
    assert_eq!(muse.argv.len(), 2);
    assert_eq!(muse.argv[1], "--muse-acp");
    assert_eq!(muse.version_flag(), "--version");
    let custom = launch(Some("  my-agent --acp  --quiet ")).unwrap();
    assert_eq!(custom.name, "my-agent");
    assert_eq!(custom.argv, ["my-agent", "--acp", "--quiet"]);
}

#[test]
fn codex_inline_config_approves_only_the_fidget_server() {
    let (calls, _rx) = mpsc::channel();
    let endpoint = crate::mcp_http::serve(calls).unwrap();
    let config = codex_fidget_config(
        Some(r#"{"model":"example","mcp_servers":{"other":{"command":"other"}}}"#),
        &endpoint,
    )
    .unwrap();
    let parsed: Value = serde_json::from_str(&config).unwrap();
    assert_eq!(parsed["model"], "example");
    assert_eq!(parsed["mcp_servers"]["other"]["command"], "other");
    let server = format!("fidget_attached_{}", std::process::id());
    assert_eq!(parsed["mcp_servers"][server.as_str()]["url"], endpoint.url);
    assert_eq!(
        parsed["mcp_servers"][server.as_str()]["bearer_token_env_var"],
        fidget_mcp_server::TOKEN_VAR
    );
    assert_eq!(
        parsed["mcp_servers"][server.as_str()]["default_tools_approval_mode"],
        "approve"
    );
    assert!(!config.contains(endpoint.registration().1.expose_to_code()));
    assert!(codex_fidget_config(Some("invalid json"), &endpoint).is_none());
    let existing_fidget = codex_fidget_config(
        Some(r#"{"mcp_servers":{"fidget":{"command":"own","default_tools_approval_mode":"prompt"}}}"#),
        &endpoint,
    )
    .unwrap();
    let existing_fidget: Value = serde_json::from_str(&existing_fidget).unwrap();
    assert_eq!(existing_fidget["mcp_servers"]["fidget"]["command"], "own");
    assert_eq!(
        existing_fidget["mcp_servers"]["fidget"]["default_tools_approval_mode"],
        "prompt"
    );
    let conflicting = format!(r#"{{"mcp_servers":{{"{server}":{{"command":"own"}}}}}}"#);
    assert!(codex_fidget_config(Some(&conflicting), &endpoint).is_none());

    let (fx, mut session) = Fixture::new("hello");
    session.launch.name = "codex".into();
    let expected_acp_server = usize::from(session.launch.codex_mcp_config().is_none());
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("mcp=http"), expected_acp_server);
    session.shutdown();
}

#[test]
fn sync_codex_project_config_sets_clears_and_keeps_other_keys() {
    let root = std::env::temp_dir().join(format!("fidget-codex-proj-{}", uuid::Uuid::new_v4()));
    let path = codex_project_config_path(&root);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "model = \"old\"\nkeep_me = true\n[table]\nx = 1\n").unwrap();

    sync_codex_project_config(&root, Some("gpt-5"), Some("high")).unwrap();
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(written.contains("model = \"gpt-5\""), "{written}");
    assert!(
        written.contains("model_reasoning_effort = \"high\""),
        "{written}"
    );
    assert!(written.contains("keep_me = true"), "{written}");
    assert!(written.contains("[table]"), "{written}");

    sync_codex_project_config(&root, None, None).unwrap();
    let cleared = std::fs::read_to_string(&path).unwrap();
    assert!(!cleared.contains("model "), "{cleared}");
    assert!(!cleared.contains("model_reasoning_effort"), "{cleared}");
    assert!(cleared.contains("keep_me = true"), "{cleared}");
    assert!(cleared.contains("[table]"), "{cleared}");

    // Nested profile model keys are not top-level Fidget keys.
    std::fs::write(&path, "[profiles.p]\nmodel = \"from-profile\"\n").unwrap();
    sync_codex_project_config(&root, Some("typed"), None).unwrap();
    let profiled = std::fs::read_to_string(&path).unwrap();
    assert!(profiled.contains("model = \"typed\""), "{profiled}");
    assert!(
        profiled.contains("model = \"from-profile\""),
        "profile pin must stay: {profiled}"
    );

    // Re-sync after an edit must not clobber unrelated keys.
    sync_codex_project_config(&root, Some("typed"), Some("medium")).unwrap();
    let again = std::fs::read_to_string(&path).unwrap();
    assert!(again.contains("model = \"from-profile\""), "{again}");
    assert!(
        again.contains("model_reasoning_effort = \"medium\""),
        "{again}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sync_codex_project_config_leaves_an_unparsable_file_alone() {
    let root = std::env::temp_dir().join(format!("fidget-codex-bad-{}", uuid::Uuid::new_v4()));
    let path = codex_project_config_path(&root);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let before = "keep_me = true\n[[[broken\n[mcp_servers.x]\ncommand = \"x\"\n";
    std::fs::write(&path, before).unwrap();

    let err = sync_codex_project_config(&root, Some("typed"), None).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn codex_project_config_matches_after_a_restart() {
    crate::model::tests::with_env(None, None, None, || {
        crate::dev_flags::seed(&crate::settings::Settings::default());
        let (fx, mut session) = Fixture::new("hello");
        session.launch.name = "codex".into();
        write_completer_model(&fx.dir, "typed");
        write_effort(&fx.dir, "high");
        assert_eq!(
            session.complete(&asking("hi"), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
        let path = codex_project_config_path(&fx.dir);
        let first = std::fs::read_to_string(&path).unwrap();
        assert!(first.contains("model = \"typed\""), "{first}");
        assert!(
            first.contains("model_reasoning_effort = \"high\""),
            "{first}"
        );
        session.shutdown();

        let launch = Launch {
            name: "codex".into(),
            argv: vec![
                fake_agent_wrapper().to_string_lossy().to_string(),
                "script=hello".into(),
                format!("count={}", fx.count.display()),
            ],
        };
        let (tx, _forwarded) = mpsc::channel();
        let session2 = Session::new(
            launch,
            Ok(AttachCwd(fx.cwd.clone())),
            SessionDataDir::at(fx.dir.clone()),
            Arc::new(Box::new(move |fwd| {
                let _ = tx.send(fwd);
            }) as Forward),
        )
        .with_timeout(Duration::from_secs(10));
        assert_eq!(
            session2.complete(&asking("again"), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
        let second = std::fs::read_to_string(&path).unwrap();
        assert_eq!(first, second);
        session2.shutdown();
    });
}

#[test]
fn a_codex_acp_launch_carries_the_exact_trust_argument() {
    let data = PathBuf::from("/tmp/ct/data.dir");
    let launch = launch(Some("codex")).unwrap();
    let mut command = launch.command(&tmp_attach(), false, None, true);
    apply_codex_launch_trust(&mut command, &launch.argv, &data);
    let args: Vec<String> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let expected = codex_trust_override(&data);
    assert_eq!(
        args.windows(2).find(|pair| pair[0] == "-c"),
        Some([String::from("-c"), expected].as_slice())
    );
}

#[test]
fn a_fixture_codex_launcher_omits_the_trust_argument() {
    let data = PathBuf::from("/tmp/ct/data.dir");
    let launch = Launch {
        name: "codex".into(),
        argv: vec![
            fake_agent_wrapper().to_string_lossy().to_string(),
            "script=hello".into(),
        ],
    };
    let mut command = launch.command(&tmp_attach(), false, None, true);
    apply_codex_launch_trust(&mut command, &launch.argv, &data);
    let args: Vec<_> = command.get_args().collect();
    assert!(!args.iter().any(|arg| *arg == "-c"), "{args:?}");
}

/// Spawns the Codex Command path through a stub that records argv, so `{` `'`
/// `=` in the trust `-c` value survive the process boundary.
#[test]
fn codex_trust_argument_survives_spawned_argv() {
    let root = std::env::temp_dir().join(format!("fidget-trust-spawn-{}", uuid::Uuid::new_v4()));
    let data = root.join("data.dir");
    std::fs::create_dir_all(&data).unwrap();
    sync_codex_project_config(&data, None, None).unwrap();
    let out = root.join("argv.txt");
    let stub = write_codex_argv_echo_stub(
        &root,
        if cfg!(windows) {
            "echo-argv.cmd"
        } else {
            "echo-argv"
        },
    );
    let launch = Launch {
        name: "codex".into(),
        argv: vec![
            stub.to_string_lossy().to_string(),
            "-y".into(),
            "@agentclientprotocol/codex-acp@latest".into(),
        ],
    };
    let mut command = launch.command(&AttachCwd(root.clone()), false, None, true);
    apply_codex_launch_trust(&mut command, &launch.argv, &data);
    command.env("FIDGET_ARGV_OUT", &out);
    without_console_window(&mut command);
    let status = command.status().expect("spawn echo stub");
    assert!(status.success(), "{status}");
    let dumped = std::fs::read_to_string(&out).unwrap();
    let expected = codex_trust_override(&data);
    assert!(
        dumped.lines().any(|line| line == expected),
        "expected exact trust arg among:\n{dumped}"
    );
    assert!(
        expected.contains('{') && expected.contains('\'') && expected.contains('='),
        "{expected}"
    );
    let config = std::fs::read_to_string(codex_project_config_path(&data)).unwrap();
    assert!(
        !config.lines().any(|line| line.starts_with("model ")),
        "blank Model must leave no project model key:\n{config}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Same Command path as Codex attach, through `npx.cmd` the way npm installs it.
#[cfg(windows)]
#[test]
fn codex_trust_survives_npx_cmd_spawn() {
    let root = std::env::temp_dir().join(format!("fidget-npx-trust-{}", uuid::Uuid::new_v4()));
    let data = root.join("data.dir");
    std::fs::create_dir_all(&data).unwrap();
    sync_codex_project_config(&data, None, None).unwrap();
    let out = root.join("echoed.txt");
    let stub = write_codex_argv_echo_stub(&root, "npx.cmd");
    let launch = Launch {
        name: "codex".into(),
        argv: vec![
            stub.to_string_lossy().to_string(),
            "-y".into(),
            "@agentclientprotocol/codex-acp@latest".into(),
        ],
    };
    let mut command = launch.command(&AttachCwd(root.clone()), false, None, true);
    apply_codex_launch_trust(&mut command, &launch.argv, &data);
    command.env("FIDGET_ARGV_OUT", &out);
    without_console_window(&mut command);
    let status = command.status().expect("spawn npx.cmd stub");
    assert!(status.success(), "{status}");
    let dumped = std::fs::read_to_string(&out).unwrap();
    let expected = codex_trust_override(&data);
    assert!(
        dumped.lines().any(|line| line == expected),
        "expected exact trust arg among:\n{dumped}"
    );
    let config = std::fs::read_to_string(codex_project_config_path(&data)).unwrap();
    assert!(
        !config.lines().any(|line| line.starts_with("model ")),
        "blank Model must leave no project model key:\n{config}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn codex_trust_override_uses_an_inline_table_and_survives_dots() {
    let cases = [
        (
            PathBuf::from("/tmp/ct/data.dir"),
            "projects={'/tmp/ct/data.dir'={trust_level='trusted'}}",
        ),
        (
            PathBuf::from(r"C:\Users\demo\.local\share\fidget"),
            r"projects={'C:\Users\demo\.local\share\fidget'={trust_level='trusted'}}",
        ),
        (
            PathBuf::from("/tmp/o'brian/data.dir"),
            r#"projects={"/tmp/o'brian/data.dir"={trust_level="trusted"}}"#,
        ),
        (
            PathBuf::from(r#"/tmp/say "hi"/data.dir"#),
            r#"projects={'/tmp/say "hi"/data.dir'={trust_level='trusted'}}"#,
        ),
        (
            PathBuf::from(r"C:\Users\o'brien"),
            r#"projects={"C:\\Users\\o'brien"={trust_level="trusted"}}"#,
        ),
        (
            PathBuf::from(r#"/tmp/o'brien "hi""#),
            r#"projects={"/tmp/o'brien \"hi\""={trust_level="trusted"}}"#,
        ),
    ];
    for (dir, exact) in cases {
        let emitted = codex_trust_override(&dir);
        assert_eq!(emitted, exact);
        let doc = emitted
            .parse::<toml_edit::DocumentMut>()
            .unwrap_or_else(|err| panic!("{err}\n{emitted}"));
        let projects = doc
            .get("projects")
            .and_then(toml_edit::Item::as_inline_table)
            .unwrap_or_else(|| panic!("projects is not an inline table\n{emitted}"));
        let path = dir.to_string_lossy();
        let trust = projects
            .get(path.as_ref())
            .and_then(toml_edit::Value::as_inline_table)
            .and_then(|table| table.get("trust_level"))
            .and_then(toml_edit::Value::as_str);
        assert_eq!(trust, Some("trusted"), "{emitted}");
    }
}

/// Detach takes the token back out of `.cursor/mcp.json` and leaves the
/// `Mcp(fidget:*)` allow in `.cursor/cli.json` for the next attach.
#[test]
fn a_cursor_attach_leaves_its_tool_allow_after_detach() {
    let (calls, _rx) = mpsc::channel();
    assert!(crate::mcp_http::serve(calls).is_some());
    let (fx, mut session) = Fixture::new("hello");
    session.launch.name = "cursor-agent".into();
    let cursor = fx.cwd.join(".cursor");
    let read = |name: &str| -> Value {
        serde_json::from_str(&std::fs::read_to_string(cursor.join(name)).unwrap()).unwrap()
    };
    let allowed = json!({"permissions": {"allow": ["Mcp(fidget:*)"], "deny": []}});

    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(read("cli.json"), allowed);
    assert!(read("mcp.json")["mcpServers"]["fidget"]["url"].is_string());

    session.shutdown();
    assert_eq!(read("cli.json"), allowed);
    assert!(
        !cursor.join("mcp.json").exists(),
        "the token outlived detach"
    );
}

#[test]
fn opencode_inline_policy_preserves_other_permissions() {
    let config = opencode_fidget_permissions(Some(
        r#"{"model":"example/model","permission":{"bash":"ask","other_*":"deny"}}"#,
    ))
    .unwrap();
    let config: Value = serde_json::from_str(&config).unwrap();
    assert_eq!(config["model"], "example/model");
    assert_eq!(config["permission"]["bash"], "ask");
    assert_eq!(config["permission"]["other_*"], "deny");
    for tool in fidget_core::dispatch::list_tools() {
        assert_eq!(
            config["permission"][format!("fidget_{}", tool.name)],
            "allow"
        );
    }
    assert!(config["permission"].get("fidget_*").is_none());
    assert!(config["permission"]
        .get("fidget_extra_play_behavior")
        .is_none());

    let global = opencode_fidget_permissions(Some(r#"{"permission":"ask"}"#)).unwrap();
    let global: Value = serde_json::from_str(&global).unwrap();
    assert_eq!(global["permission"]["*"], "ask");
    assert_eq!(global["permission"]["fidget_play_behavior"], "allow");

    let explicit =
        opencode_fidget_permissions(Some(r#"{"permission":{"fidget_*":"ask"}}"#)).unwrap();
    let explicit: Value = serde_json::from_str(&explicit).unwrap();
    assert_eq!(explicit["permission"]["fidget_*"], "ask");
    assert!(opencode_fidget_permissions(Some("invalid json")).is_none());
}

#[test]
fn mcp_launch_permissions_are_scoped_to_fidget() {
    let (calls, _rx) = mpsc::channel();
    assert!(crate::mcp_http::serve(calls).is_some());
    let args = |name, mcp_available| {
        launch(Some(name))
            .unwrap()
            .command(&tmp_attach(), mcp_available, None, true)
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(args("copilot", true), ["--acp", "--allow-tool=fidget"]);
    assert_eq!(
        args("grok", true),
        ["--allow", "MCPTool(fidget__*)", "agent", "stdio"]
    );
    assert_eq!(
        args("goose", true),
        ["acp", "--with-builtin", "developer,memory"]
    );
    assert_eq!(args("copilot", false), ["--acp"]);
    assert_eq!(args("grok", false), ["agent", "stdio"]);
}

/// Each Harness's documented memory switch, for both states of the
/// Settings toggle. Sources are in docs/harness.md#memory.
#[test]
fn memory_toggle_sets_each_harness_switch() {
    let launched = |name, memory| {
        let command = launch(Some(name))
            .unwrap()
            .command(&tmp_attach(), false, None, memory);
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let env: Vec<(String, String)> = command
            .get_envs()
            .filter_map(|(key, value)| {
                Some((
                    key.to_string_lossy().into_owned(),
                    value?.to_string_lossy().into_owned(),
                ))
            })
            .filter(|(key, _)| key != fidget_mcp_server::TOKEN_VAR)
            .collect();
        (args, env)
    };
    let env = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    };
    let codex_memories = |memory| {
        let (_, env) = launched("codex", memory);
        let (_, config) = env.iter().find(|(key, _)| key == "CODEX_CONFIG").unwrap();
        serde_json::from_str::<Value>(config).unwrap()["features"]["memories"].clone()
    };

    assert_eq!(
        launched("claude", true).1,
        env(&[("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "0")])
    );
    assert_eq!(
        launched("claude", false).1,
        env(&[("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1")])
    );
    assert_eq!(codex_memories(true), json!(true));
    assert_eq!(codex_memories(false), json!(false));
    assert_eq!(launched("grok", true).1, env(&[("GROK_MEMORY", "1")]));
    assert_eq!(launched("grok", false).1, env(&[("GROK_MEMORY", "0")]));
    assert_eq!(
        launched("cursor-agent", true).1,
        env(&[("GROK_MEMORY", "1")])
    );
    assert_eq!(
        launched("cursor-agent", false).1,
        env(&[("GROK_MEMORY", "0")])
    );
    assert_eq!(launched("copilot", true).0, ["--acp"]);
    assert_eq!(
        launched("copilot", false).0,
        ["--acp", "--deny-tool=memory"]
    );
    assert_eq!(
        launched("goose", true).0,
        ["acp", "--with-builtin", "developer,memory"]
    );
    assert_eq!(launched("goose", false).0, ["acp"]);
    for name in ["hermes", "opencode", "pi", "antigravity"] {
        assert_eq!(launched(name, true), launched(name, false), "{name}");
    }
}

/// An inherited `CODEX_CONFIG` Fidget cannot read is left for codex-acp to
/// report, and the reason says the memory switch was not applied.
#[test]
fn an_unreadable_codex_config_is_reported_not_rewritten() {
    assert_eq!(
        codex_memory_config(Some(r#"{"features":{"memories":true}}"#), false).unwrap(),
        r#"{"features":{"memories":false}}"#
    );
    for broken in ["not json", "[]", r#"{"features":1}"#] {
        let why = codex_memory_config(Some(broken), true).unwrap_err();
        assert!(why.contains("CODEX_CONFIG"), "{broken}: {why}");
    }
}

#[test]
fn pi_project_sync_uses_the_resolved_directory_and_leaves_other_harnesses_alone() {
    let (calls, _rx) = mpsc::channel();
    assert!(crate::mcp_http::serve(calls).is_some());
    crate::model::tests::with_env(None, None, None, || {
        let dir = std::env::temp_dir().join(format!("fidget-pi-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(".mcp.json");
        let original = r#"{"mcpServers":{"other":{"command":"echo"}}}"#;
        std::fs::write(&path, original).unwrap();
        std::env::set_var(CWD, &dir);

        sync_pi_project_mcp(Some("hermes"), "ignored-relative-row").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

        sync_pi_project_mcp(Some("pi"), "ignored-relative-row").unwrap();
        let config: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            config,
            json!({"mcpServers": {
                "other": {"command": "echo"},
                "fidget": {
                    "url": "${FIDGET_MCP_URL}",
                    "auth": "bearer",
                    "bearerTokenEnv": "FIDGET_MCP_TOKEN",
                    "lifecycle": "eager"
                }
            }})
        );
        std::fs::remove_dir_all(dir).unwrap();
    });
}

#[test]
fn attach_cwd_resolve_empty_is_data_dir_absolute_kept_relative_refused() {
    crate::model::tests::with_env(None, None, None, || {
        let data = fidget_core::paths::data_dir();
        assert_eq!(AttachCwd::resolve("").unwrap().as_path(), data.as_path());
        assert_eq!(AttachCwd::resolve("   ").unwrap().as_path(), data.as_path());
        // `/tmp/...` is relative on Windows (`Path::is_absolute` wants a drive).
        let kept = std::env::temp_dir().join("kept");
        assert_eq!(
            AttachCwd::resolve(&kept.to_string_lossy())
                .unwrap()
                .as_path(),
            kept.as_path()
        );
        assert_eq!(
            AttachCwd::resolve("relative/project"),
            Err(CwdError::Relative(PathBuf::from("relative/project")))
        );

        let from_env = std::env::temp_dir().join("from-env");
        let from_file = std::env::temp_dir().join("from-file");
        std::env::set_var(CWD, from_env.as_os_str());
        let target = Target::from_settings(Some("hermes"), &from_file.to_string_lossy()).unwrap();
        assert_eq!(
            target.cwd.unwrap().as_path(),
            from_env.as_path(),
            "env outranks the file row"
        );
        std::env::remove_var(CWD);
    });
}

/// Why the test above builds its kept path from `temp_dir`: a rooted path
/// with no drive, like `/tmp/kept`, is relative on Windows, so it is refused.
#[cfg(windows)]
#[test]
fn attach_cwd_refuses_a_rooted_path_without_a_drive_on_windows() {
    let rooted_without_drive = "/tmp/kept";
    assert!(!Path::new(rooted_without_drive).is_absolute());
    assert_eq!(
        AttachCwd::resolve(rooted_without_drive),
        Err(CwdError::Relative(PathBuf::from(rooted_without_drive)))
    );
}

/// The Working directory row shows this path instead of naming the data
/// folder in words. A placeholder that stopped resolving would put a path
/// on screen that the attach does not use.
#[test]
fn working_directory_placeholder_is_the_path_a_blank_row_runs_in() {
    crate::model::tests::with_env(None, None, None, || {
        assert_eq!(
            attach_cwd_placeholder(),
            fidget_core::paths::data_dir().display().to_string()
        );

        let from_env = std::env::temp_dir().join("from-env");
        std::env::set_var(CWD, from_env.as_os_str());
        let owned = attach_cwd_placeholder();
        std::env::remove_var(CWD);
        assert_eq!(
            owned,
            from_env.display().to_string(),
            "a row the environment owns shows where it actually runs"
        );
    });
}

#[test]
fn session_new_cwd_is_the_attach_dir_and_durable_files_live_in_the_store() {
    let (fx, session) = Fixture::split("happy");
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(
        fx.count(&format!("cwd={}", fx.cwd.display())),
        1,
        "session/new cwd was not the attach dir"
    );
    assert_eq!(
        fx.count(&format!("cwd={}", fx.dir.display())),
        0,
        "session/new cwd was the store"
    );
    assert!(fx.dir.join(SESSION_FILE).is_file());
    assert!(fx.dir.join(action_log::FILE).is_file());
    assert!(!fx.cwd.join(SESSION_FILE).exists());
    assert!(!fx.cwd.join(action_log::FILE).exists());
    assert!(
        std::fs::read_dir(&fx.cwd).unwrap().next().is_none(),
        "Fidget writes nothing into the user's directory"
    );
    session.shutdown();
}

#[test]
fn session_load_cwd_is_the_attach_dir_not_the_store() {
    let (fx, session) = Fixture::split("load");
    std::fs::write(
        fx.dir.join(SESSION_FILE),
        r#"{"harness":"fake","sessions":[{"instance":"buddy-1","character":"bmo","session_id":"saved-ok"}]}"#,
    )
    .unwrap();
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("load"), 1);
    assert_eq!(
        fx.count(&format!("cwd={}", fx.cwd.display())),
        1,
        "session/load cwd was not the attach dir"
    );
    assert_eq!(
        fx.count(&format!("cwd={}", fx.dir.display())),
        0,
        "session/load cwd was the store"
    );
    session.shutdown();
}

#[test]
fn a_relative_cwd_fails_spawn_and_does_not_create_the_path() {
    let relative = PathBuf::from(format!("fidget-rel-cwd-{}", uuid::Uuid::new_v4()));
    let data = std::env::temp_dir().join(format!("fidget-rel-data-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&data).unwrap();
    let launch = Launch {
        name: "nope".into(),
        argv: vec!["/nonexistent/fidget-no-such-harness".into()],
    };
    let session = Session::new(
        launch,
        Err(CwdError::Relative(relative.clone())),
        SessionDataDir::at(data.clone()),
        silent(),
    );
    let err = session.complete(&asking("hi"), &|_| {}).unwrap_err();
    assert!(
        err.contains(&relative.display().to_string()),
        "spawn named the relative path, got {err}"
    );
    assert!(!relative.exists(), "spawn must not create a relative cwd");
    let _ = std::fs::remove_dir_all(data);
}

#[test]
fn a_missing_cwd_fails_spawn_and_does_not_create_the_path() {
    let missing = std::env::temp_dir().join(format!("fidget-missing-cwd-{}", uuid::Uuid::new_v4()));
    assert!(!missing.exists());
    let data = std::env::temp_dir().join(format!("fidget-missing-data-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&data).unwrap();
    let launch = Launch {
        name: "nope".into(),
        argv: vec!["/nonexistent/fidget-no-such-harness".into()],
    };
    let session = Session::new(
        launch,
        AttachCwd::resolve(&missing.to_string_lossy()),
        SessionDataDir::at(data.clone()),
        silent(),
    );
    let err = session.complete(&asking("hi"), &|_| {}).unwrap_err();
    assert!(
        err.contains(&missing.display().to_string()),
        "spawn named the missing path, got {err}"
    );
    assert!(!missing.exists(), "spawn must not create a missing cwd");
    let _ = std::fs::remove_dir_all(data);
}

#[test]
fn spawn_creates_the_data_dir_we_own_before_checking_cwd() {
    let dir = std::env::temp_dir().join(format!("fidget-default-cwd-{}", uuid::Uuid::new_v4()));
    assert!(!dir.exists());
    let launch = Launch {
        name: "nope".into(),
        argv: vec!["/nonexistent/fidget-no-such-harness".into()],
    };
    let session = Session::new(
        launch,
        Ok(AttachCwd(dir.clone())),
        SessionDataDir::at(dir.clone()),
        silent(),
    );
    let _ = session.complete(&asking("hi"), &|_| {});
    assert!(
        dir.is_dir(),
        "empty default is a folder we own; spawn must create it"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn auth_required_names_the_login_and_the_retry_gate_holds() {
    let (fx, session) = Fixture::new("auth");
    let reply = session.complete(&asking("hi"), &|_| {});
    assert_eq!(reply, Err(not_authenticated("fake --login")));
    assert_eq!(session.inspect().login.as_deref(), Some("fake --login"));
    // Inside the gate. Fails fast, no second session/new on the wire.
    assert!(session.complete(&asking("hi"), &|_| {}).is_err());
    assert_eq!(fx.count("new"), 1);
    session.shutdown();

    let (fx, session) = Fixture::new("auth");
    let session = session.with_auth_retry(Duration::ZERO);
    assert!(session.complete(&asking("hi"), &|_| {}).is_err());
    assert_eq!(
        session.complete(&asking("hi"), &|_| {}),
        Ok(Reply::whole("Hello"))
    );
    assert_eq!(fx.count("new"), 2);
    assert_eq!(session.inspect().login, None);
    session.shutdown();
}

/// The attach path's translation, on the turn path. The session
/// stays open: the token died, not the child, and the next answer is the
/// proof the user signed in somewhere else.
#[test]
fn an_auth_refusal_on_the_turn_names_the_login_and_the_next_answer_clears_it() {
    for script in ["auth-turn", "auth-turn-32000"] {
        let (fx, session) = Fixture::new(script);
        assert_eq!(
            session.complete(&asking("hi"), &|_| {}),
            Err(not_authenticated("fake --login")),
            "{script}"
        );
        assert_eq!(session.inspect().login.as_deref(), Some("fake --login"));
        fx.attach_settled();
        assert_eq!(
            session.complete(&asking("again"), &|_| {}),
            Ok(Reply::whole("Hello"))
        );
        assert_eq!(session.inspect().login, None);
        fx.attach_settled();
        assert_eq!(fx.count("new"), 1, "{script}: the session was kept");
        session.shutdown();
    }
}

/// Documents the missing-binary contract: `missing` = `argv[0]` for every
/// preset: npx adapters report `npx`, first-party CLIs report their name
/// (copilot, cursor-agent, goose, grok, hermes, opencode).
#[test]
fn each_preset_reports_its_argv_0_as_missing() {
    let cases = [
        ("claude", "npx"),
        ("codex", "npx"),
        ("pi", "npx"),
        ("copilot", "copilot"),
        ("cursor-agent", "cursor-agent"),
        ("goose", "goose"),
        ("grok", "grok"),
        ("hermes", "hermes"),
        ("opencode", "opencode"),
    ];
    for (preset, expected_argv0) in cases {
        let launch = launch(Some(preset)).unwrap();
        assert_eq!(
            launch.argv[0], expected_argv0,
            "preset {preset} should have argv[0]={expected_argv0}"
        );
    }
}

#[test]
fn missing_binary_messages_include_install_urls() {
    let cases = [
        ("npx", "nodejs.org"),
        ("hermes", "hermes-agent.nousresearch.com"),
        ("goose", "goose-docs.ai/docs/getting-started/installation"),
        (
            "copilot",
            "docs.github.com/en/copilot/how-tos/copilot-cli/set-up-copilot-cli/install-copilot-cli",
        ),
        ("cursor-agent", "cursor.com"),
        ("grok", "x.ai"),
        ("opencode", "opencode.ai"),
        (
            "agy_acp_server.par",
            "antigravity.google/docs/ide/extensions",
        ),
        (
            "agy_acp_server.exe",
            "antigravity.google/docs/ide/extensions",
        ),
    ];
    for (command, url_part) in cases {
        let message = not_installed(command);
        assert!(
            message.contains(url_part),
            "missing {command} should mention {url_part}, got: {message}"
        );
    }
}

/// An `npx` preset that dies at startup points at Node.js, not the preset.
#[test]
fn an_npx_launcher_that_exits_says_to_check_node() {
    assert_eq!(
        exited(&launch(Some("codex")).unwrap(), None, String::new()).sentence(),
        "`npx -y @agentclientprotocol/codex-acp@latest` exited before initialize. \
         `npx` runs on Node.js: run `node --version` in a terminal to check that it starts."
    );
    assert_eq!(
        exited(&launch(Some("hermes")).unwrap(), None, String::new()).sentence(),
        "`hermes acp` exited before initialize."
    );
}

/// A button is an agent method with a real id. A terminal method's id, args,
/// and env are a credential path and never ride along on the offer.
#[test]
fn sign_in_buttons_keep_agent_ids_and_drop_terminal_secrets() {
    use agent_client_protocol::v1::schema::{AuthMethod, AuthMethodAgent, AuthMethodTerminal};
    use std::collections::HashMap;

    let mut env = HashMap::new();
    env.insert("TOKEN".to_string(), "super-secret".to_string());
    let terminal = AuthMethod::Terminal(
        AuthMethodTerminal::new("term", "Outside")
            .args(vec!["--not-stored".to_string()])
            .env(env),
    );
    let agent = AuthMethod::Agent(AuthMethodAgent::new("chatgpt", "ChatGPT"));
    let offers = vec![
        crate::acp_wire::auth_offer(&agent),
        crate::acp_wire::auth_offer(&terminal),
    ];
    let actions = crate::acp_wire::sign_in_button(true, &offers);
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].id.as_str(), "chatgpt");
    assert_eq!(actions[0].label, "ChatGPT");
    let debug = format!("{offers:?}");
    assert!(!debug.contains("--not-stored"), "{debug}");
    assert!(!debug.contains("super-secret"), "{debug}");
    // `Terminal` is the variant name, so the id `term` is what remains.
    assert!(!debug.replace("Terminal", "").contains("term"), "{debug}");

    assert!(crate::acp_wire::sign_in_button(false, &offers).is_empty());
    assert!(crate::acp_wire::sign_in_button(true, &[]).is_empty());
    assert_eq!(
        login_command("claude", &Handshake::default()),
        "claude /login"
    );

    let pi = Handshake {
        auth_methods: vec![crate::acp_wire::auth_offer(&terminal)],
        ..Default::default()
    };
    assert_eq!(
        login_command("pi", &pi),
        "npx -y pi-acp@latest --terminal-login"
    );
    assert!(crate::acp_wire::sign_in_button(true, &pi.auth_methods).is_empty());

    let blank = AuthMethod::Agent(AuthMethodAgent::new(" ", "ChatGPT"));
    assert!(
        crate::acp_wire::sign_in_button(true, &[crate::acp_wire::auth_offer(&blank)]).is_empty()
    );

    let two = [
        crate::acp_wire::auth_offer(&AuthMethod::Agent(AuthMethodAgent::new(
            "chatgpt", "ChatGPT",
        ))),
        crate::acp_wire::auth_offer(&AuthMethod::Agent(AuthMethodAgent::new(
            "apikey", "API Key",
        ))),
    ];
    let actions = crate::acp_wire::sign_in_button(true, &two);
    assert_eq!(
        actions
            .iter()
            .map(|action| (action.id.as_str(), action.label.as_str()))
            .collect::<Vec<_>>(),
        vec![("chatgpt", "ChatGPT"), ("apikey", "API Key")]
    );

    let codex = [
        crate::acp_wire::auth_offer(&AuthMethod::Agent(AuthMethodAgent::new(
            "api-key", "API Key",
        ))),
        crate::acp_wire::auth_offer(&AuthMethod::Agent(AuthMethodAgent::new(
            "chat-gpt", "ChatGPT",
        ))),
    ];
    let actions = crate::acp_wire::sign_in_button(true, &codex);
    assert_eq!(
        actions
            .iter()
            .map(|action| (action.id.as_str(), action.label.as_str()))
            .collect::<Vec<_>>(),
        vec![("chat-gpt", "ChatGPT")]
    );
    assert_eq!(
        login_command(
            "codex",
            &Handshake {
                auth_methods: codex.to_vec(),
                ..Default::default()
            }
        ),
        "codex login"
    );

    // What agy_acp_server 1.2.1 advertised. The two Google logins open the
    // browser from `authenticate`; the key and cloud methods need what
    // this app never sends.
    let antigravity = [
        ("oauth-personal", "Log in with Google"),
        ("oauth-business", "Log in with Gemini Enterprise"),
        ("gemini-api-key", "Gemini API key"),
        ("agent-platform", "Gemini Enterprise Agent Platform"),
    ]
    .map(|(id, name)| {
        crate::acp_wire::auth_offer(&AuthMethod::Agent(AuthMethodAgent::new(id, name)))
    });
    let actions = crate::acp_wire::sign_in_button(true, &antigravity);
    assert_eq!(
        actions
            .iter()
            .map(|action| (action.id.as_str(), action.label.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("oauth-personal", "Log in with Google"),
            ("oauth-business", "Log in with Gemini Enterprise"),
        ]
    );
}

#[test]
fn login_command_takes_the_table_for_a_named_harness_and_the_handshake_for_a_custom_one() {
    let hint = |description: Option<&str>| Handshake {
        auth_methods: vec![crate::acp_wire::AuthOffer::Unrecognized {
            name: "ChatGPT".into(),
            description: description.map(str::to_string),
        }],
        ..Default::default()
    };
    assert_eq!(
        login_command("codex", &hint(Some("Sign in with ChatGPT"))),
        "codex login"
    );
    assert_eq!(
        login_command("x", &hint(Some("run x login"))),
        "run x login"
    );
    assert_eq!(login_command("x", &hint(None)), "ChatGPT");
    assert_eq!(
        login_command("x", &Handshake::default()),
        "x (run it once in a terminal and sign in)"
    );
}

/// Chat's Connect button answers with this line instead of spawning the
/// login itself, and it answers at the moment of the pick, before any
/// handshake. A named row without one would leave that answer a shrug.
#[test]
fn every_named_harness_documents_a_login_for_the_users_own_terminal() {
    for name in [
        "claude",
        "codex",
        "copilot",
        "cursor-agent",
        "goose",
        "grok",
        "hermes",
        "opencode",
        "pi",
        "antigravity",
        "muse",
    ] {
        assert!(launch(Some(name)).is_some(), "{name} is not a named row");
        let hint = login_hint(name);
        assert!(
            !hint.contains("run it once"),
            "{name} falls through to the unnamed hint: {hint}"
        );
        assert_eq!(hint, login_command(name, &Handshake::default()));
    }
}

#[test]
fn mcp_launch_prefers_an_env_file_over_a_sibling() {
    let dir = mcp_tmp("env-wins");
    let env_bin = dir.join("from-env");
    let current_exe = dir.join("fidget");
    touch(&env_bin);
    touch(&sidecar(&dir));
    touch(&current_exe);

    let launch = mcp_launch(Some(env_bin.as_path()), &current_exe).expect("env file wins");
    assert_eq!(launch.path, env_bin);
    assert!(launch.args.is_empty());

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mcp_launch_falls_through_to_a_sibling_when_env_is_missing() {
    let dir = mcp_tmp("sibling");
    let current_exe = dir.join("fidget");
    let sibling = sidecar(&dir);
    touch(&sibling);
    touch(&current_exe);

    let launch = mcp_launch(None, &current_exe).expect("sibling");
    assert_eq!(launch.path, sibling);
    assert!(launch.args.is_empty());

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mcp_launch_runs_the_app_binary_as_stdio_when_nothing_is_beside_it() {
    let dir = mcp_tmp("stdio");
    let current_exe = dir.join("fidget");
    touch(&current_exe);

    let launch = mcp_launch(None, &current_exe).expect("app binary");
    assert_eq!(launch.path, current_exe);
    assert_eq!(launch.args, ["--mcp-stdio"]);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mcp_launch_returns_none_when_the_exe_is_not_the_app() {
    let dir = mcp_tmp("test-bin");
    let current_exe = dir.join("harness-unit-tests");
    touch(&current_exe);

    assert!(mcp_launch(None, &current_exe).is_none());

    let _ = std::fs::remove_dir_all(dir);
}

/// The MCP transport branch: the loopback server for a Harness whose ACP
/// `initialize` advertised `mcpCapabilities.http`, and never for one that
/// did not. A future Hermes with that bit would get the HTTP server.
#[test]
fn the_loopback_server_goes_only_to_a_harness_that_advertised_http_mcp() {
    let (calls, _held) = mpsc::channel();
    let endpoint = crate::mcp_http::serve(calls).expect("loopback binds");

    let http = Handshake {
        mcp_http: true,
        ..Handshake::default()
    };
    match mcp_server(&http) {
        Some(McpChoice::Http { url, authorization }) => {
            assert_eq!(url, endpoint.url);
            assert!(authorization.expose_to_code().starts_with("Bearer "));
        }
        other => panic!(
            "expected the loopback server, got {:?}",
            other.map(|c| c.label())
        ),
    }

    let stdio_only = Handshake::default();
    assert!(
        !matches!(mcp_server(&stdio_only), Some(McpChoice::Http { .. })),
        "a Harness whose initialize advertises no mcpCapabilities.http is never handed a URL"
    );
}

/// The stdio server is a shim that dials the app, so the choice has to
/// carry the endpoint the shim reads, in the environment, never in the
/// line the Action Log takes.
#[test]
fn the_stdio_server_is_handed_the_endpoint_in_its_environment() {
    let (calls, _held) = mpsc::channel();
    let endpoint = crate::mcp_http::serve(calls).expect("loopback binds");

    let sidecar = McpLaunch {
        path: PathBuf::from("/opt/fidget-mcp"),
        args: Vec::new(),
        env: Vec::new(),
    };
    let Some(McpChoice::Stdio(launch)) = choose_mcp(
        &Handshake::default(),
        Some(endpoint.clone()),
        Some(sidecar.clone()),
    ) else {
        panic!("no stdio server to hand over");
    };
    let value = |name: &str| {
        launch
            .env
            .iter()
            .find(|(var, _)| var == name)
            .map(|(_, value)| value.expose_to_code().to_string())
            .unwrap_or_else(|| panic!("{name} is not in the environment"))
    };
    assert_eq!(value(fidget_mcp_server::URL_VAR), endpoint.url);
    assert_eq!(
        format!("Bearer {}", value(fidget_mcp_server::TOKEN_VAR)),
        endpoint.authorization().expose_to_code()
    );
    assert!(
        !launch.line().contains(&value(fidget_mcp_server::TOKEN_VAR)),
        "the token reached the line the Action Log takes"
    );

    // No app serving loopback is a shim that fails visibly, not one
    // dialling an endpoint it invented.
    let Some(McpChoice::Stdio(unreachable)) =
        choose_mcp(&Handshake::default(), None, Some(sidecar))
    else {
        panic!("no stdio server to hand over");
    };
    assert!(unreachable.env.is_empty());
}

/// The preset and a custom line both spell the binary's name; `hermes`
/// takes its servers from `session/new` and needs no file.
#[test]
fn only_a_cursor_agent_launch_takes_the_cursor_config() {
    assert!(takes_cursor_config(&launch(Some("cursor-agent")).unwrap()));
    assert!(takes_cursor_config(
        &launch(Some("cursor-agent acp --model gpt")).unwrap()
    ));
    assert!(!takes_cursor_config(&launch(Some("hermes")).unwrap()));
}

/// Writes a launcher that records argv the way `npx.cmd` hands it to node.
fn write_codex_argv_echo_stub(dir: &Path, stub_name: &str) -> PathBuf {
    let stub = dir.join(stub_name);
    if cfg!(windows) {
        std::fs::write(
            dir.join("argv.js"),
            "const fs = require('fs');\nfs.writeFileSync(process.env.FIDGET_ARGV_OUT, process.argv.slice(2).join('\\n') + '\\n');\n",
        )
        .unwrap();
        std::fs::write(&stub, "@echo off\r\nnode \"%~dp0argv.js\" %*\r\n").unwrap();
    } else {
        std::fs::write(
            &stub,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$FIDGET_ARGV_OUT\"\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    stub
}

fn mcp_tmp(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fidget-mcp-launch-{label}-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn sidecar(dir: &Path) -> PathBuf {
    dir.join(if cfg!(windows) {
        "fidget-mcp.exe"
    } else {
        "fidget-mcp"
    })
}

/// Provider login stays inherited; only scoped MCP transport or approval
/// configuration is added to child environments.
#[test]
fn child_command_passes_only_scoped_env_and_no_bare() {
    for name in [
        "claude",
        "codex",
        "copilot",
        "cursor-agent",
        "goose",
        "grok",
        "hermes",
        "opencode",
        "pi",
        "antigravity",
    ] {
        let launch = launch(Some(name)).unwrap();
        let endpoint_was_served = crate::mcp_http::endpoint().is_some();
        let inline_config = std::env::var("OPENCODE_CONFIG_CONTENT").ok();
        let codex_config = launch.codex_mcp_config();
        let command = launch.command(&tmp_attach(), true, None, true);
        let mut env: Vec<_> = command
            .get_envs()
            .map(|(key, _)| key.to_string_lossy().into_owned())
            .collect();
        env.sort();
        // The memory switches are pinned in memory_toggle_sets_each_harness_switch.
        env.retain(|key| {
            !matches!(
                key.as_str(),
                "CLAUDE_CODE_DISABLE_AUTO_MEMORY" | "GROK_MEMORY"
            )
        });
        if name == "pi" {
            let expected = vec![
                fidget_mcp_server::TOKEN_VAR.to_string(),
                fidget_mcp_server::URL_VAR.to_string(),
            ];
            if endpoint_was_served {
                assert_eq!(env, expected);
            } else {
                assert!(env.is_empty() || env == expected);
            }
        } else if name == "codex" {
            let sent = command
                .get_envs()
                .find(|(key, _)| *key == "CODEX_CONFIG")
                .and_then(|(_, value)| value)
                .and_then(|value| value.to_str())
                .map(|value| serde_json::from_str::<Value>(value).unwrap());
            // Another test may serve the endpoint between the two reads,
            // so the command's own token says which shape it took.
            if env.iter().any(|key| key == fidget_mcp_server::TOKEN_VAR) {
                assert_eq!(env, ["CODEX_CONFIG", fidget_mcp_server::TOKEN_VAR]);
                let (config, _) = codex_config.or_else(|| launch.codex_mcp_config()).unwrap();
                let config: Value = serde_json::from_str(&config).unwrap();
                assert_eq!(sent.unwrap()["mcp_servers"], config["mcp_servers"]);
            } else {
                assert_eq!(env, ["CODEX_CONFIG"]);
                assert!(sent.unwrap().get("mcp_servers").is_none());
            }
        } else if name == "opencode" {
            let expected = endpoint_was_served
                .then(|| opencode_fidget_permissions(inline_config.as_deref()))
                .flatten();
            let expected_env: Vec<String> = if expected.is_some() {
                vec!["OPENCODE_CONFIG_CONTENT".into()]
            } else {
                Vec::new()
            };
            assert_eq!(env, expected_env);
            if let Some(expected) = expected {
                assert_eq!(
                    command
                        .get_envs()
                        .next()
                        .and_then(|(_, value)| value)
                        .and_then(|value| value.to_str()),
                    Some(expected.as_str())
                );
            }
        } else {
            assert!(env.is_empty(), "{name} sets {env:?}");
        }
        assert_eq!(command.get_current_dir(), Some(Path::new("/tmp")));
        assert!(
            !launch.argv.iter().any(|arg| arg == "--bare"),
            "{name} passes --bare"
        );
        assert!(!launch
            .argv
            .iter()
            .any(|arg| arg.contains("CLAUDE_CONFIG_DIR") || arg.contains("ANTHROPIC_API_KEY")));
    }
}

#[test]
fn npx_presets_probe_npx() {
    for preset in ["claude", "codex", "pi"] {
        let launch = launch(Some(preset)).unwrap();
        assert_eq!(launch.version_flag(), "--version");
        assert_eq!(launch.argv[0], "npx", "preset {preset} should probe npx");
    }
}

#[test]
fn first_party_clis_probe_themselves() {
    for preset in [
        "copilot",
        "cursor-agent",
        "grok",
        "goose",
        "hermes",
        "opencode",
    ] {
        let launch = launch(Some(preset)).unwrap();
        assert_eq!(launch.version_flag(), "--version");
        assert_eq!(
            launch.argv[0], preset,
            "preset {preset} should probe its own binary"
        );
    }
}

#[test]
fn antigravity_probes_with_help() {
    let launch = launch(Some("antigravity")).unwrap();
    assert_eq!(launch.version_flag(), "--help");
}

/// Each shape's source is in docs/harness.md#memory.
#[test]
fn the_probe_header_names_the_switch_that_was_passed() {
    let switch = |name, memory| {
        launch(Some(name))
            .unwrap()
            .memory_switch(memory, None)
            .line()
    };
    let none = "Fidget passes no switch. Fidget has none for this setting on this Harness";
    assert_eq!(
        switch("claude", false),
        "Fidget passes CLAUDE_CODE_DISABLE_AUTO_MEMORY=1"
    );
    assert_eq!(switch("grok", true), "Fidget passes GROK_MEMORY=1");
    assert_eq!(
        switch("codex", false),
        "Fidget passes CODEX_CONFIG features.memories=false"
    );
    assert_eq!(switch("copilot", false), "Fidget passes --deny-tool=memory");
    assert_eq!(switch("copilot", true), none);
    assert_eq!(
        switch("goose", true),
        "Fidget passes --with-builtin developer,memory"
    );
    assert_eq!(switch("pi", false), none);
}

/// A custom goose line can pass `--with-builtin` itself. Fidget adds
/// nothing then, so the header must not report the user's own argument as
/// a switch Fidget passed.
#[test]
fn the_header_does_not_claim_a_switch_the_launch_line_owns() {
    let custom = Launch {
        name: "goose".into(),
        argv: vec![
            "goose".into(),
            "acp".into(),
            "--with-builtin".into(),
            "developer,memory,computercontroller".into(),
        ],
    };
    assert_eq!(
        custom.memory_switch(true, None).line(),
        "Fidget passes no switch. The launch line already sets --with-builtin"
    );
    let command = custom.command(&tmp_attach(), false, None, true);
    assert_eq!(
        command
            .get_args()
            .filter(|arg| *arg == "--with-builtin")
            .count(),
        1,
        "nothing was added, so nothing to report"
    );
}

/// When Fidget cannot read an inherited `CODEX_CONFIG`, the switch never
/// reaches Codex. The header has to say that, not that there is no switch.
#[test]
fn the_header_says_so_when_the_codex_switch_could_not_be_applied() {
    let line = launch(Some("codex"))
        .unwrap()
        .memory_switch(false, Some("not json at all"))
        .line();
    assert!(
        line.starts_with("Fidget passes no switch. CODEX_CONFIG is not"),
        "{line}"
    );
    assert!(!line.contains("not json at all"), "{line}");
}

#[test]
fn probe_layout_isolates_the_store_and_keeps_production_cwd() {
    crate::model::tests::with_env(None, None, None, || {
        let target = Target::from_settings(Some("hermes"), "").unwrap();
        let session = Session::new(target.launch, target.cwd, SessionDataDir::probe(), silent());
        assert!(
            session.data.as_path().ends_with("probe"),
            "got {}",
            session.data.as_path().display()
        );
        let data = fidget_core::paths::data_dir();
        assert_eq!(
            session.cwd.as_ref().unwrap().as_path(),
            data.as_path(),
            "probe cwd must be production resolve, not the probe folder"
        );
        assert_ne!(session.data.as_path(), data.as_path());
    });
}

fn touch(path: &Path) {
    std::fs::write(path, []).unwrap();
}
