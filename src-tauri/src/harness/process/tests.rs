//! Probing the launcher, process groups, interrupts and Windows stand-ins.
use super::*;
#[cfg(unix)]
use crate::harness::tests::tmp_attach;
#[cfg(unix)]
use std::time::Instant;

/// Production change that would fail this. The child stays in the app's
/// process group, so Ctrl+C SIGINTs Claude's adapter and it dumps
/// `Query closed before response received` on the way down.
#[cfg(unix)]
#[test]
fn the_harness_child_is_not_in_the_app_process_group() {
    let launch = Launch {
        name: "sleep".into(),
        argv: vec!["/bin/sleep".into(), "8".into()],
    };
    let mut command = launch.command(&tmp_attach(), false, Some(InterruptOwned::for_test()), true);
    command.stdout(std::process::Stdio::null());
    command.stderr(std::process::Stdio::null());
    let mut child = command.spawn().expect("sleep");
    let child_pgid = pgid_of(child.id()).expect("child pgid");
    let app_pgid = pgid_of(std::process::id()).expect("app pgid");
    let _ = child.kill();
    let _ = child.wait();
    assert_ne!(
        child_pgid, app_pgid,
        "Ctrl+C in the terminal would SIGINT the Harness"
    );
}

/// Nothing in this binary catches Ctrl+C, so the production path has to
/// leave the child where a terminal Ctrl+C still reaches it.
#[cfg(unix)]
#[test]
fn an_unowned_interrupt_leaves_the_child_in_the_app_group() {
    let launch = Launch {
        name: "sleep".into(),
        argv: vec!["/bin/sleep".into(), "8".into()],
    };
    let mut command = launch.command(&tmp_attach(), false, None, true);
    command.stdout(std::process::Stdio::null());
    command.stderr(std::process::Stdio::null());
    let mut child = command.spawn().expect("sleep");
    let child_pgid = pgid_of(child.id()).expect("child pgid");
    let app_pgid = pgid_of(std::process::id()).expect("app pgid");
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(
        child_pgid, app_pgid,
        "a failed ctrlc handler must not orphan a tree Ctrl+C can no longer reap"
    );
}

/// A refused handler reaps nothing, so a child spawned after it must stay
/// where Ctrl+C still reaches it.
#[cfg(unix)]
#[test]
fn a_failed_interrupt_install_leaves_the_child_in_the_app_group() {
    FAIL_INTERRUPT_INSTALL.store(true, Ordering::SeqCst);
    forget_interrupt();
    assert!(
        own_interrupt(|| {}).is_none(),
        "a refused handler claimed the interrupt"
    );
    let interrupt = owned_interrupt();
    assert!(
        interrupt.is_none(),
        "a refused handler left a witness Session could mint"
    );
    let launch = Launch {
        name: "sleep".into(),
        argv: vec!["/bin/sleep".into(), "8".into()],
    };
    let mut command = launch.command(&tmp_attach(), false, interrupt, true);
    command.stdout(std::process::Stdio::null());
    command.stderr(std::process::Stdio::null());
    let mut child = command.spawn().expect("sleep");
    let child_pgid = pgid_of(child.id()).expect("child pgid");
    let app_pgid = pgid_of(std::process::id()).expect("app pgid");
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(
        child_pgid, app_pgid,
        "a failed ctrlc handler must not orphan a tree Ctrl+C can no longer reap"
    );
}

/// `kill_harness_tree` SIGKILLs a group without checking whose it is, so a
/// child that never left ours takes this process with it. Asserted through
/// the predicate. Calling it on our group would SIGKILL this test binary.
#[cfg(unix)]
#[test]
fn our_own_group_is_never_killable() {
    let shared = sleep_pgid(false);
    let isolated = sleep_pgid(true);
    assert_eq!(
        Some(shared),
        pgid_of(std::process::id()),
        "the unisolated child under test has to share our group"
    );
    assert!(
        !crate::acp_wire::killable_group(shared as libc::pid_t),
        "SIGKILLing this group would take the probe, cargo test and the shell with it"
    );
    assert!(
        crate::acp_wire::killable_group(isolated as libc::pid_t),
        "an isolated child's group is the one kill_harness_tree exists to reap"
    );
}

/// `killpg(0)` is our group, and a negative id is not a group.
#[cfg(unix)]
#[test]
fn killable_group_refuses_our_own_group() {
    let ours = unsafe { libc::getpgrp() };
    assert!(!crate::acp_wire::killable_group(ours));
    let other: libc::pid_t = if ours == 1 { 2 } else { 1 };
    assert!(crate::acp_wire::killable_group(other));
    assert!(!crate::acp_wire::killable_group(0));
    assert!(!crate::acp_wire::killable_group(-1));
}

#[cfg(unix)]
#[test]
fn shutdown_kills_the_harness_process_group() {
    let launch = Launch {
        name: "shell".into(),
        argv: vec![
            "/bin/sh".into(),
            "-c".into(),
            // TERM as well as HUP: a SIGTERM kill would leave the grandchild running.
            r#"trap "" HUP TERM; sleep 30 & wait"#.into(),
        ],
    };
    let mut command = launch.command(&tmp_attach(), false, Some(InterruptOwned::for_test()), true);
    command.stdout(std::process::Stdio::null());
    command.stderr(std::process::Stdio::null());
    let mut child = command.spawn().expect("sh");
    let pgid = pgid_of(child.id()).expect("child pgid");
    let members = wait_for_group_members(pgid, 2);
    crate::acp_wire::kill_harness_tree(child.id());
    let _ = child.kill();
    let _ = child.wait();
    let until = Instant::now() + Duration::from_millis(500);
    let lingering = loop {
        let still: Vec<_> = members
            .iter()
            .copied()
            .filter(|&pid| still_running(pid))
            .collect();
        if still.is_empty() || Instant::now() >= until {
            break still;
        }
        thread::sleep(Duration::from_millis(20));
    };
    assert!(
        lingering.is_empty(),
        "grandchildren survived a direct kill: {lingering:?}"
    );
}

#[test]
fn probe_missing_launcher() {
    let launch = Launch {
        name: "nope".into(),
        argv: vec!["/nonexistent/fidget-no-such-harness".into()],
    };
    match probe_launcher(&launch) {
        ProbeOutcome::NotFound => {}
        other => panic!("expected NotFound, got {other:?}"),
    }
}

#[test]
fn probe_launcher_exits_nonzero() {
    // libtest rejects `--version` with a nonzero exit on every OS, and a full
    // path skips PATH, where Git for Windows ships tools that accept it.
    let exe = std::env::current_exe().unwrap();
    let program = exe.to_str().unwrap();
    let launch = Launch {
        name: program.into(),
        argv: vec![program.into()],
    };
    match probe_launcher(&launch) {
        ProbeOutcome::Unhealthy(failure) => {
            let command = format!("{program} --version");
            assert_eq!(failure.command.as_deref(), Some(command.as_str()));
            assert!(failure.reason.starts_with("退出"), "{failure:?}");
        }
        other => panic!("expected Unhealthy, got {other:?}"),
    }
}

#[test]
fn probe_healthy_launcher() {
    // `echo` is a cmd builtin on Windows. `cmd` itself prints its banner and
    // exits 0 once its null stdin ends.
    let program = if cfg!(windows) { "cmd" } else { "echo" };
    let launch = Launch {
        name: program.into(),
        argv: vec![program.into()],
    };
    match probe_launcher(&launch) {
        ProbeOutcome::Healthy => {}
        other => panic!("expected Healthy, got {other:?}"),
    }
}

#[test]
fn probe_timeout() {
    let dir = std::env::temp_dir().join(format!("fidget-probe-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    #[cfg(unix)]
    let script = {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("slow-launcher.sh");
        std::fs::write(&path, "#!/bin/sh\nsleep 2\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    };

    #[cfg(windows)]
    let script = {
        let path = dir.join("slow-launcher.bat");
        // Not `timeout`: CI's PATH finds GNU coreutils' first, and Windows'
        // own exits at once when stdin is redirected, as the probe's is.
        std::fs::write(&path, "@echo off\nping -n 3 127.0.0.1 >nul\n").unwrap();
        path
    };

    let launch = Launch {
        name: "timeout-fixture".into(),
        argv: vec![script.to_string_lossy().to_string()],
    };
    match probe_launcher_within(&launch, Duration::from_millis(100)) {
        ProbeOutcome::Unhealthy(failure) => {
            assert_eq!(failure.reason, "在 0.1 秒后超时");
        }
        other => panic!("expected Unhealthy from timeout, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_timed_out_probe_kills_the_launcher_and_what_it_started() {
    let dir = std::env::temp_dir().join(format!("fidget-probe-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let marker = dir.join("survived");

    // A grandchild writes the marker after a pause. It can only write it
    // if the timeout left it running.
    #[cfg(unix)]
    let script = {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("hung-launcher.sh");
        let body = format!(
            "#!/bin/sh\n(sleep 2; touch '{}') &\nwait\n",
            marker.display()
        );
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    };

    #[cfg(windows)]
    let script = {
        let path = dir.join("hung-launcher.bat");
        let body = format!(
            "@echo off\r\ncmd /c \"ping -n 3 127.0.0.1 >nul & echo x > \"{}\"\"\r\n",
            marker.display()
        );
        std::fs::write(&path, body).unwrap();
        path
    };

    let launch = Launch {
        name: "hung-fixture".into(),
        argv: vec![script.to_string_lossy().to_string()],
    };
    assert!(matches!(
        probe_launcher_within(&launch, Duration::from_millis(300)),
        ProbeOutcome::Unhealthy(_)
    ));
    thread::sleep(Duration::from_secs(4));
    assert!(
        !marker.exists(),
        "the launcher's child outlived the probe's timeout"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn probe_no_output() {
    let dir = std::env::temp_dir().join(format!("fidget-probe-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    #[cfg(unix)]
    let script = {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("no-output.sh");
        std::fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    };

    #[cfg(windows)]
    let script = {
        let path = dir.join("no-output.bat");
        std::fs::write(&path, "@echo off\nexit /b 0\n").unwrap();
        path
    };

    let launch = Launch {
        name: "no-output".into(),
        argv: vec![script.to_string_lossy().to_string()],
    };
    // Its own new script queues at the same first-exec gate, so the budget
    // is generous. A timeout here is not what this test asserts.
    match probe_launcher_within(&launch, Duration::from_secs(30)) {
        ProbeOutcome::Unhealthy(failure) => {
            assert_eq!(failure.reason, "没有产生输出");
            assert_eq!(failure.output, "");
        }
        other => panic!("expected Unhealthy from no output, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `Command` looks for `npx.exe`. npm installs `npx.cmd`, so the launcher
/// has to name that file or every Windows run is `NotFound`.
#[cfg(windows)]
#[test]
fn a_cmd_stand_in_is_the_program_when_path_is_only_the_fixture() {
    let dir = std::env::temp_dir().join(format!("fidget-cmd-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("npx.cmd"), "@echo off\r\n").unwrap();
    std::fs::write(dir.join("npx.exe"), "").unwrap();
    assert_eq!(
        windows_program("npx", Some(&dir)).as_deref(),
        Some(dir.join("npx.exe").as_os_str())
    );
    std::fs::remove_file(dir.join("npx.exe")).unwrap();
    assert_eq!(
        windows_program("npx", Some(&dir)).as_deref(),
        Some(dir.join("npx.cmd").as_os_str())
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Some installs ship only `npx.bat`. The launcher has to name that file
/// or the Windows run is `NotFound`.
#[cfg(windows)]
#[test]
fn a_bat_stand_in_is_the_program_when_the_fixture_has_only_that_file() {
    let dir = std::env::temp_dir().join(format!("fidget-bat-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("npx.bat"), "@echo off\r\n").unwrap();
    assert_eq!(
        windows_program("npx", Some(&dir)).as_deref(),
        Some(dir.join("npx.bat").as_os_str())
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The process group a `/bin/sleep` spawned under
/// `apply_isolation(isolate)` landed in. The child is reaped before this
/// returns; only its group is of interest.
#[cfg(unix)]
fn sleep_pgid(isolate: bool) -> i32 {
    let mut command = std::process::Command::new("/bin/sleep");
    command.arg("8");
    command.stdout(std::process::Stdio::null());
    command.stderr(std::process::Stdio::null());
    apply_isolation(&mut command, isolate);
    let mut child = command.spawn().expect("sleep");
    let pgid = pgid_of(child.id()).expect("child pgid");
    let _ = child.kill();
    let _ = child.wait();
    pgid
}

/// `kill(pid, 0)` is true for a zombie. SIGKILL'd grandchildren show up
/// that way until init reaps them; they are not still running.
#[cfg(unix)]
fn still_running(pid: u32) -> bool {
    let output = std::process::Command::new("ps")
        .args(["-o", "state=", "-p", &pid.to_string()])
        .output()
        .ok();
    let Some(output) = output else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    matches!(
        String::from_utf8_lossy(&output.stdout)
            .chars()
            .find(|c| !c.is_whitespace()),
        Some(c) if c != 'Z'
    )
}

#[cfg(unix)]
fn wait_for_group_members(pgid: i32, n: usize) -> Vec<u32> {
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        let pids = live_pids_in_group(pgid);
        if pids.len() >= n {
            return pids;
        }
        if Instant::now() >= until {
            panic!("group {pgid} never grew to {n}: {pids:?}");
        }
        thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(windows)]
mod console_window_tests {
    use std::os::windows::process::CommandExt;
    use std::time::Duration;

    const PROBE: &str = "FIDGET_CONSOLE_WINDOW_PROBE";

    fn rerun(name: &str) -> [String; 3] {
        let module = module_path!();
        let rest = module.split_once("::").map_or(module, |(_, rest)| rest);
        [
            format!("{rest}::{name}"),
            "--exact".into(),
            "--test-threads=1".into(),
        ]
    }

    /// Runs only when re-executed. Exits 0 when this process shows no console window.
    #[test]
    fn console_window_child() {
        if std::env::var_os(PROBE).is_none() {
            return;
        }
        use windows_sys::Win32::System::Console::GetConsoleWindow;
        use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;
        // SAFETY: both take no pointer this process owns, and accept null.
        let shown = unsafe { IsWindowVisible(GetConsoleWindow()) != 0 };
        std::process::exit(if shown { 9 } else { 0 });
    }

    /// Runs only when re-executed with no console, as a release exe has none, and
    /// spawns the child the way a version probe does.
    #[test]
    fn console_window_parent() {
        if std::env::var_os(PROBE).is_none() {
            return;
        }
        let exe = std::env::current_exe().expect("test binary");
        let args = rerun("console_window_child");
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let code = match super::timed_command(
            exe.to_str().expect("utf-8 path"),
            &args,
            Duration::from_secs(60),
        ) {
            Ok(output) => output.status.code().unwrap_or(8),
            Err(_) => 7,
        };
        std::process::exit(code);
    }

    #[test]
    fn a_console_child_of_a_process_with_no_console_opens_no_window() {
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .env(PROBE, "1")
            .args(rerun("console_window_parent"))
            .creation_flags(DETACHED_PROCESS)
            .output()
            .expect("parent probe");
        assert_eq!(
            output.status.code(),
            Some(0),
            "9 is a visible console window on the child\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[cfg(unix)]
fn pgid_of(pid: u32) -> Option<i32> {
    let n = unsafe { libc::getpgid(pid as libc::pid_t) };
    (n >= 0).then_some(n)
}

#[cfg(unix)]
fn live_pids_in_group(pgid: i32) -> Vec<u32> {
    let output = std::process::Command::new("ps")
        .args(["-axo", "pid=,pgid="])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut cols = line.split_whitespace();
            let pid: u32 = cols.next()?.parse().ok()?;
            let group: i32 = cols.next()?.parse().ok()?;
            (group == pgid && alive(pid)).then_some(pid)
        })
        .collect()
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}
