//! The Harness as an OS process: the interrupt handler, timed probes of the
//! launcher, program resolution and isolation.

use super::launch::{Launch, LaunchFailure};
use std::ffi::OsString;
#[cfg(windows)]
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};

/// Witness that Ctrl+C is ours. Only a successful handler install makes one,
/// so a child leaves our process group only when Ctrl+C can still reach it.
#[derive(Clone, Copy)]
pub(crate) struct InterruptOwned(());

/// The witness from the successful install. A bare flag could be set by a
/// refused install; only a stored witness can be minted, and `Session` reads
/// this one.
static INTERRUPT: Mutex<Option<InterruptOwned>> = Mutex::new(None);

static INTERRUPT_QUITTING: AtomicBool = AtomicBool::new(false);

/// Forces the refusal arm, so a test can prove a failed install isolates nothing.
#[cfg(test)]
static FAIL_INTERRUPT_INSTALL: AtomicBool = AtomicBool::new(false);

/// Install the Ctrl+C handler, then claim the interrupt. `None` when `ctrlc`
/// refuses: isolation stays off and the child stays where Ctrl+C reaches it.
pub(crate) fn own_interrupt(handler: impl FnMut() + Send + 'static) -> Option<InterruptOwned> {
    #[cfg(test)]
    let installed = if FAIL_INTERRUPT_INSTALL.swap(false, Ordering::SeqCst) {
        Err(ctrlc::Error::MultipleHandlers)
    } else {
        ctrlc::set_handler(handler)
    };
    #[cfg(not(test))]
    let installed = ctrlc::set_handler(handler);
    match installed {
        Ok(()) => {
            *lock_interrupt() = Some(InterruptOwned(()));
            Some(InterruptOwned(()))
        }
        Err(why) => {
            eprintln!(
                "harness: could not catch interrupt: {why}; child stays in this process group"
            );
            None
        }
    }
}

/// True on the second Ctrl+C, which should `exit` rather than nest `shutdown`.
pub fn interrupt_already_quitting() -> bool {
    INTERRUPT_QUITTING.swap(true, Ordering::SeqCst)
}

pub(super) fn owned_interrupt() -> Option<InterruptOwned> {
    *lock_interrupt()
}

fn lock_interrupt() -> MutexGuard<'static, Option<InterruptOwned>> {
    INTERRUPT.lock().unwrap_or_else(|why| why.into_inner())
}

#[cfg(all(test, unix))]
fn forget_interrupt() {
    *lock_interrupt() = None;
}

#[cfg(all(test, unix))]
impl InterruptOwned {
    /// Stands in for a successful install in a test that sends no signal.
    fn for_test() -> Self {
        Self(())
    }
}

/// Version probe timeout. Short enough not to block the UI thread, long
/// enough for a cold npx or a slow network.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// Probe outcome: the three states before attach.
#[derive(Debug)]
pub(super) enum ProbeOutcome {
    NotFound,
    Unhealthy(LaunchFailure),
    Healthy,
}

/// Probe the launcher with a version check before spawning. Returns NotFound
/// if the binary is not on PATH, Unhealthy if it exits nonzero, times out, or
/// produces no output, and Healthy otherwise. Runs on the preflight thread.
pub(super) fn probe_launcher(launch: &Launch) -> ProbeOutcome {
    probe_launcher_within(launch, PROBE_TIMEOUT)
}

/// `probe_launcher` with the timeout as a parameter, so a test need not wait out
/// the production one.
fn probe_launcher_within(launch: &Launch, timeout: Duration) -> ProbeOutcome {
    let flag = launch.version_flag();
    let node_check = (launch.argv[0] == "npx").then(|| "node --version".to_string());
    let refused = |reason: String, output: String| {
        ProbeOutcome::Unhealthy(LaunchFailure {
            command: Some(format!("{} {flag}", launch.argv[0])),
            reason,
            output,
            node_check: node_check.clone(),
        })
    };
    let output = match timed_command(&launch.argv[0], &[flag], timeout) {
        Ok(output) => output,
        Err(TimedCommandError::NotFound) => return ProbeOutcome::NotFound,
        Err(TimedCommandError::Spawn(error)) => {
            return refused(format!("无法运行：{error}"), String::new());
        }
        Err(TimedCommandError::Wait(error)) => {
            return refused(format!("无法监控：{error}"), String::new());
        }
        Err(TimedCommandError::TimedOut) => {
            let secs = timeout.as_secs_f32();
            return refused(format!("在 {secs:.1} 秒后超时"), String::new());
        }
    };

    let printed = [&output.stdout, &output.stderr]
        .map(|bytes| String::from_utf8_lossy(bytes).trim().to_string())
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n");

    if !output.status.success() {
        return refused(format!("退出，状态 {}", output.status), printed);
    }

    if printed.is_empty() {
        return refused("没有产生输出".to_string(), printed);
    }

    ProbeOutcome::Healthy
}

enum TimedCommandError {
    NotFound,
    Spawn(std::io::Error),
    Wait(std::io::Error),
    TimedOut,
}

fn timed_command(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<std::process::Output, TimedCommandError> {
    let mut command = Command::new(resolved_program(program));
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Isolated: in the app's group, `kill_harness_tree` refuses the group, kills
    // nothing, and a hung launcher outlives its timeout.
    apply_isolation(&mut command, true);
    let child = match command.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(TimedCommandError::NotFound);
        }
        Err(error) => return Err(TimedCommandError::Spawn(error)),
    };
    let pid = child.id();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(timeout) {
        Ok(Ok(output)) => Ok(output),
        Ok(Err(error)) => Err(TimedCommandError::Wait(error)),
        Err(_) => {
            kill_timed_out_tree(pid);
            Err(TimedCommandError::TimedOut)
        }
    }
}

/// `timed_command`'s child runs outside a Job Object, which is all
/// `kill_harness_tree` can end on Windows, so there `taskkill /T` walks the tree.
fn kill_timed_out_tree(pid: u32) {
    #[cfg(windows)]
    {
        // By absolute path only: a PATH lookup could find another `taskkill`.
        let Some(root) = std::env::var_os("SystemRoot") else {
            return;
        };
        let mut command = Command::new(PathBuf::from(root).join("System32").join("taskkill.exe"));
        command
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        without_console_window(&mut command);
        let _ = command.status();
    }
    #[cfg(not(windows))]
    crate::acp_wire::kill_harness_tree(pid);
}

/// On Windows, asks `windows_program` for an absolute stand-in.
pub(super) fn resolved_program(program: &str) -> OsString {
    #[cfg(windows)]
    {
        windows_program(program, None).unwrap_or_else(|| OsString::from(program))
    }
    #[cfg(not(windows))]
    {
        OsString::from(program)
    }
}

/// CreateProcess with a bare name does not find `.cmd`, `.bat`, or `.exe`
/// the way the shell does. Rust wraps `.cmd` and `.bat` when given an
/// absolute path.
#[cfg(windows)]
fn windows_program(program: &str, path_override: Option<&Path>) -> Option<OsString> {
    if program.contains(['/', '\\']) {
        return None;
    }
    let dirs: Vec<PathBuf> = match path_override {
        Some(dir) => vec![dir.to_path_buf()],
        None => std::env::var_os("PATH")
            .map(|path| std::env::split_paths(&path).collect())
            .unwrap_or_default(),
    };
    for dir in dirs {
        for candidate in windows_candidates(&dir, program) {
            if candidate.is_file() {
                return Some(candidate.into_os_string());
            }
        }
    }
    None
}

#[cfg(windows)]
fn windows_candidates(dir: &Path, program: &str) -> Vec<PathBuf> {
    let base = dir.join(program);
    if Path::new(program).extension().is_some() {
        return vec![base];
    }
    ["exe", "cmd", "bat"]
        .into_iter()
        .map(|extension| base.with_extension(extension))
        .collect()
}

/// Spawns the child with no console window. A release build has no console to
/// share, so on Windows a console child would otherwise open a window of its own.
pub(crate) fn without_console_window(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

pub(super) fn apply_isolation(command: &mut Command, isolate: bool) {
    #[cfg(unix)]
    if isolate {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // The Job Object is created and assigned at spawn time in
        // `acp_wire::windows_job::spawn_in_job`, so descendants die on
        // shutdown. Isolated, it is also a new process group, so Ctrl+C misses it.
        let group = if isolate { CREATE_NEW_PROCESS_GROUP } else { 0 };
        command.creation_flags(group | CREATE_NO_WINDOW);
    }
}

#[cfg(test)]
mod tests;
