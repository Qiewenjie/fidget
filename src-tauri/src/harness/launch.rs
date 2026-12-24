//! How a Harness is launched: its argv, the config it is given, its working
//! directory, sign-in commands and the MCP server it dials.

use super::process::{apply_isolation, resolved_program, InterruptOwned};
use super::{CWD, VAR};
use crate::acp_wire::{Handshake, McpChoice, McpLaunch, SpawnError};
use serde::Serialize;
use serde_json::{json, Value};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

/// Which Harness, and the command line that starts it in ACP mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub name: String,
    pub argv: Vec<String>,
}

/// The launch table. `None` is the HTTP Completer path. Unknown values are a
/// command line of the user's own. Keep the README Harness Support table in step.
pub fn launch(value: Option<&str>) -> Option<Launch> {
    let value = value?.trim();
    // The Muse adapter is built into this binary (`--muse-acp`, the same
    // shape as `--mcp-stdio`), so the preset re-executes the app itself
    // rather than naming a Harness the user installs. It then talks to the
    // local Muse gadget bridge; see crates/muse-acp.
    if value == "muse" {
        let exe = std::env::current_exe()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "fidget".to_string());
        return Some(Launch {
            name: "muse".to_string(),
            argv: vec![exe, "--muse-acp".to_string()],
        });
    }
    let (name, argv): (&str, Vec<&str>) = match value {
        "" => return None,
        // `@latest` is load-bearing. npx serves the first cache it built, and
        // the adapter bundles the Claude Code it was built against. A pin
        // drifts the same way, slower. `claude update` hits a different install.
        "claude" => (
            value,
            vec!["npx", "-y", "@agentclientprotocol/claude-agent-acp@latest"],
        ),
        "codex" => (
            value,
            vec!["npx", "-y", "@agentclientprotocol/codex-acp@latest"],
        ),
        // `copilot` alone is the interactive TUI. `--acp` is the documented
        // ACP-over-stdio flag. `--stdio` is absent from `--help` and changes
        // nothing: with or without it, `initialize` answers the same.
        "copilot" => (value, vec!["copilot", "--acp"]),
        // `acp` is absent from `cursor-agent --help`, which lists `agent`,
        // `login` and `mcp`. It answers `initialize` all the same.
        "cursor-agent" => (value, vec!["cursor-agent", "acp"]),
        // `grok` alone is the interactive TUI. The ACP agent is the
        // subcommand. Without this arm the escape hatch below launches that
        // TUI on stdio and the attach times out.
        "grok" => (value, vec!["grok", "agent", "stdio"]),
        // `goose` alone is the interactive CLI. ACP over stdio is the `acp`
        // subcommand; the ACP registry publishes the same argv.
        "goose" => (value, vec!["goose", "acp"]),
        "hermes" => (value, vec!["hermes", "acp"]),
        "opencode" => (value, vec!["opencode", "acp"]),
        "pi" => (value, vec!["npx", "-y", "pi-acp@latest"]),
        // Google's own server, not `agy`, which has no ACP mode. The argv is
        // the ACP registry's per platform, and `localharness_external` from
        // the same archive has to sit beside it.
        "antigravity" => (value, antigravity_argv()),
        custom => {
            let argv: Vec<&str> = custom.split_whitespace().collect();
            (argv[0], argv)
        }
    };
    Some(Launch {
        name: name.to_string(),
        argv: argv.into_iter().map(str::to_string).collect(),
    })
}

fn antigravity_argv() -> Vec<&'static str> {
    if cfg!(windows) {
        vec!["agy_acp_server.exe"]
    } else if cfg!(target_os = "linux") {
        vec!["agy_acp_server.par", "--uid="]
    } else {
        vec!["agy_acp_server.par"]
    }
}

/// `cursor-agent` loads MCP servers from its own project config and not from
/// `session/new`. The preset and a custom `cursor-agent …` line both carry
/// that name.
pub(super) fn takes_cursor_config(launch: &Launch) -> bool {
    launch.name == "cursor-agent"
}

/// The exported variable, else the Completer source row Settings saved.
/// Exported-and-empty is not unexported. `FIDGET_HARNESS=` is the kill
/// switch, and falling through would spawn the Harness the export cleared.
pub fn from_settings(saved: Option<&str>) -> Option<Launch> {
    match std::env::var(VAR) {
        Ok(exported) => launch(Some(&exported)),
        Err(_) => launch(saved),
    }
}

impl Launch {
    pub(super) fn codex_mcp_config(&self) -> Option<(String, crate::mcp_http::SecretString)> {
        if self.name != "codex" {
            return None;
        }
        let endpoint = crate::mcp_http::endpoint()?;
        let config = codex_fidget_config(std::env::var("CODEX_CONFIG").ok().as_deref(), &endpoint)?;
        let (_, token) = endpoint.registration();
        Some((config, token))
    }

    /// The version flag for this launcher. npx presets probe npx itself; first-party
    /// CLIs probe their own binary.
    pub(super) fn version_flag(&self) -> &str {
        if self.name == "muse" {
            return "--version";
        }
        match self.argv[0].as_str() {
            "npx" => "--version",
            "copilot" => "--version",
            "cursor-agent" => "--version",
            "grok" => "--version",
            "goose" => "--version",
            "hermes" => "--version",
            "opencode" => "--version",
            _ => {
                if self.argv[0].ends_with("agy_acp_server.par")
                    || self.argv[0].ends_with("agy_acp_server.exe")
                {
                    "--help"
                } else {
                    "--version"
                }
            }
        }
    }

    /// The child inherits our environment without a provider key,
    /// `CLAUDE_CONFIG_DIR`, or `--bare`; each overrides or cuts the login.
    /// `pi` gets the token via `process.env`; `own_interrupt` isolates it.
    pub(super) fn command(
        &self,
        cwd: &AttachCwd,
        mcp_available: bool,
        interrupt: Option<InterruptOwned>,
        memory: bool,
    ) -> Command {
        let mut command = Command::new(resolved_program(&self.argv[0]));
        let endpoint = crate::mcp_http::endpoint();
        let mut args = self.argv[1..].to_vec();
        if endpoint.is_some() && mcp_available {
            match self.name.as_str() {
                "copilot" => args.push("--allow-tool=fidget".into()),
                "grok" => {
                    args.insert(0, "MCPTool(fidget__*)".into());
                    args.insert(0, "--allow".into());
                }
                _ => {}
            }
        }
        if self.name == "pi" {
            if let Some(endpoint) = &endpoint {
                let (url, token) = endpoint.registration();
                command.env(fidget_mcp_server::URL_VAR, url);
                command.env(fidget_mcp_server::TOKEN_VAR, token.expose_to_code());
            }
        }
        if self.name == "opencode" && endpoint.is_some() && mcp_available {
            if let Some(config) = opencode_fidget_permissions(
                std::env::var("OPENCODE_CONFIG_CONTENT").ok().as_deref(),
            ) {
                command.env("OPENCODE_CONFIG_CONTENT", config);
            }
        }
        if let Some((_, token)) = self.codex_mcp_config() {
            command.env(fidget_mcp_server::TOKEN_VAR, token.expose_to_code());
        }
        self.memory_switch(memory, self.codex_config().as_deref())
            .apply(&mut command, &mut args);
        command.args(args).current_dir(cwd.as_path());
        apply_isolation(&mut command, interrupt.is_some());
        command
    }

    /// Sources for each Harness are in docs/harness.md#memory.
    pub(super) fn memory_switch(&self, memory: bool, codex_config: Option<&str>) -> MemorySwitch {
        match self.name.as_str() {
            // `0` forces it on over an inherited `1` or `autoMemoryEnabled: false`.
            "claude" => MemorySwitch::Env(
                "CLAUDE_CODE_DISABLE_AUTO_MEMORY",
                if memory { "0" } else { "1" },
            ),
            // cursor-agent on the grok channel is the Grok Build CLI; the legacy
            // cursor channel has no memory and ignores the variable.
            "grok" | "cursor-agent" => {
                MemorySwitch::Env("GROK_MEMORY", if memory { "1" } else { "0" })
            }
            // Denies only new writes; memories already stored can still be read.
            "copilot" if !memory => MemorySwitch::Args(&["--deny-tool=memory"]),
            // A non-empty list replaces goose's default `developer`, so Fidget
            // names it too. If the launch line already passes the flag, Fidget
            // leaves it alone.
            "goose" if memory => {
                if self
                    .argv
                    .iter()
                    .any(|arg| arg.starts_with("--with-builtin"))
                {
                    MemorySwitch::Nothing("The launch line already sets --with-builtin")
                } else {
                    MemorySwitch::Args(&["--with-builtin", "developer,memory"])
                }
            }
            "codex" => match codex_memory_config(codex_config, memory) {
                Ok(merged) => MemorySwitch::CodexConfig {
                    merged,
                    memories: memory,
                },
                Err(why) => MemorySwitch::Failed(why),
            },
            // copilot with the setting on, goose with it off, Harnesses with no
            // memory. The line names no Harness state, which Fidget cannot see.
            _ => MemorySwitch::Nothing("Fidget has none for this setting on this Harness"),
        }
    }

    /// The `CODEX_CONFIG` Codex's memory key is merged into: Fidget's MCP
    /// wiring when it has some, else the inherited variable.
    pub(super) fn codex_config(&self) -> Option<String> {
        self.codex_mcp_config()
            .map(|(config, _)| config)
            .or_else(|| std::env::var("CODEX_CONFIG").ok())
    }

    pub(super) fn line(&self) -> String {
        self.argv.join(" ")
    }
}

fn codex_fidget_config(
    existing: Option<&str>,
    endpoint: &crate::mcp_http::Endpoint,
) -> Option<String> {
    let server = format!("fidget_attached_{}", std::process::id());
    let mut config: Value =
        existing.map_or_else(|| Some(json!({})), |text| serde_json::from_str(text).ok())?;
    let servers = config
        .as_object_mut()?
        .entry("mcp_servers")
        .or_insert_with(|| json!({}))
        .as_object_mut()?;
    if servers.contains_key(&server) {
        return None;
    }
    servers.insert(
        server,
        json!({
            "url": endpoint.url,
            "bearer_token_env_var": fidget_mcp_server::TOKEN_VAR,
            "default_tools_approval_mode": "approve"
        }),
    );
    Some(config.to_string())
}

/// Sets `features.memories`, which Codex ships off. An inherited `CODEX_CONFIG`
/// that is not a JSON object is the user's to fix, so it stays as it is for
/// codex-acp to report rather than being replaced by one that drops it.
fn codex_memory_config(existing: Option<&str>, memory: bool) -> Result<String, String> {
    let unreadable = || {
        "CODEX_CONFIG is not a JSON object with a `features` table; \
         passed on as it is, so \"Use harness memory\" does not reach Codex"
            .to_string()
    };
    let mut config: Value = match existing {
        None => json!({}),
        Some(text) => serde_json::from_str(text).map_err(|_| unreadable())?,
    };
    config
        .as_object_mut()
        .ok_or_else(unreadable)?
        .entry("features")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(unreadable)?
        .insert("memories".into(), json!(memory));
    Ok(config.to_string())
}

/// What Fidget passes a Harness to put memory in the state Settings asks for.
/// One arm sets both what the child gets and what the probe header says, so
/// the header cannot name a switch the child never got.
pub(super) enum MemorySwitch {
    /// A variable Fidget sets, and its whole value.
    Env(&'static str, &'static str),
    /// Arguments Fidget appends to the launch line.
    Args(&'static [&'static str]),
    /// `CODEX_CONFIG` with `features.memories` merged in. The header prints
    /// that one key, because the rest of the value is the MCP wiring.
    CodexConfig { merged: String, memories: bool },
    /// Fidget passes no switch, and the reason the header gives.
    Nothing(&'static str),
    /// Fidget could not build the switch, and the reason to report.
    Failed(String),
}

impl MemorySwitch {
    /// Puts the switch on the command Fidget is about to spawn. Only
    /// `Launch::command` calls this, so `Failed` reaches the log once no
    /// matter how often the header asks what the switch is.
    fn apply(&self, command: &mut Command, args: &mut Vec<String>) {
        match self {
            Self::Env(key, value) => {
                command.env(key, value);
            }
            Self::Args(extra) => args.extend(extra.iter().map(|arg| (*arg).to_string())),
            Self::CodexConfig { merged, .. } => {
                command.env("CODEX_CONFIG", merged);
            }
            Self::Nothing(_) => {}
            Self::Failed(why) => eprintln!("harness: {why}"),
        }
    }

    /// What the probe header says after the state. It never prints a token or
    /// a config body, because `CODEX_CONFIG` also carries the loopback wiring.
    pub(super) fn line(&self) -> String {
        match self {
            Self::Env(key, value) => format!("Fidget passes {key}={value}"),
            Self::Args(extra) => format!("Fidget passes {}", extra.join(" ")),
            Self::CodexConfig { memories, .. } => {
                format!("Fidget passes CODEX_CONFIG features.memories={memories}")
            }
            Self::Nothing(why) => format!("Fidget passes no switch. {why}"),
            Self::Failed(why) => format!("Fidget passes no switch. {why}"),
        }
    }
}

/// `<data_dir>/.codex/config.toml` — Codex project layer when attach cwd is the data dir.
fn codex_project_config_path(data_dir: &Path) -> PathBuf {
    data_dir.join(".codex").join("config.toml")
}

fn codex_project_config_lock() -> &'static Mutex<()> {
    static LOCK: Mutex<()> = Mutex::new(());
    &LOCK
}

/// Write or clear Fidget-owned top-level keys; leave every other key alone.
/// An unparsable file is left untouched so a typo cannot wipe user keys.
fn sync_codex_project_config(
    data_dir: &Path,
    model: Option<&str>,
    effort: Option<&str>,
) -> std::io::Result<()> {
    let _guard = codex_project_config_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let path = codex_project_config_path(data_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = if path.is_file() {
        std::fs::read_to_string(&path)?
    } else {
        String::new()
    };
    let mut doc = text.parse::<toml_edit::DocumentMut>().map_err(|why| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{}: {why}", path.display()),
        )
    })?;
    match model.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => doc["model"] = toml_edit::value(value),
        None => {
            doc.as_table_mut().remove("model");
        }
    }
    match effort.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => doc["model_reasoning_effort"] = toml_edit::value(value),
        None => {
            doc.as_table_mut().remove("model_reasoning_effort");
        }
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, doc.to_string())?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// Persist Codex project-layer keys; log and keep going when the file is bad.
pub(super) fn apply_codex_project_config(
    data_dir: &Path,
    model: Option<&str>,
    effort: Option<&str>,
) {
    if let Err(why) = sync_codex_project_config(data_dir, model, effort) {
        eprintln!("harness: codex project config: {why}");
    }
}

/// Launch `-c` so Codex trusts the data dir and loads its project layer.
/// Inline table only: dotted `projects."<path>"` splits on dots in the path.
/// Prefer TOML literal strings so Windows `.cmd` spawn does not double `"`.
fn codex_trust_override(data_dir: &Path) -> String {
    let path = data_dir.to_string_lossy();
    if path.contains('\'') {
        let escaped = path.replace('\\', "\\\\").replace('"', "\\\"");
        format!("projects={{\"{escaped}\"={{trust_level=\"trusted\"}}}}")
    } else {
        format!("projects={{'{path}'={{trust_level='trusted'}}}}")
    }
}

/// Trust so the data-dir project layer loads; never write `~/.codex`.
/// Only real `codex-acp` argv takes `-c`; fixture launchers do not.
pub(super) fn apply_codex_launch_trust(command: &mut Command, argv: &[String], data_dir: &Path) {
    if argv.iter().any(|arg| arg.contains("codex-acp")) {
        command.arg("-c").arg(codex_trust_override(data_dir));
    }
}

fn opencode_fidget_permissions(existing: Option<&str>) -> Option<String> {
    let mut config: Value =
        existing.map_or_else(|| Some(json!({})), |text| serde_json::from_str(text).ok())?;
    let permissions = config
        .as_object_mut()?
        .entry("permission")
        .or_insert_with(|| json!({}));
    if permissions.is_string() {
        let default = permissions.take();
        *permissions = json!({"*": default});
    }
    let permissions = permissions.as_object_mut()?;
    if permissions.contains_key("fidget_*") {
        return Some(config.to_string());
    }
    for tool in fidget_core::dispatch::list_tools() {
        permissions
            .entry(format!("fidget_{}", tool.name))
            .or_insert_with(|| json!("allow"));
    }
    Some(config.to_string())
}

/// Spawn `current_dir` and ACP session cwd. User-owned. Never `create_dir_all`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AttachCwd(pub(super) PathBuf);

/// Directory we own. `create_dir_all` OK. Session file and Action Log.
pub(super) struct SessionDataDir(PathBuf);

/// Retarget identity. Launch alone would Stand on a cwd-only edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(super) launch: Launch,
    pub(super) cwd: Result<AttachCwd, CwdError>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CwdError {
    Relative(PathBuf),
}

impl fmt::Display for CwdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CwdError::Relative(path) => {
                write!(f, "relative path {} is not a project", path.display())
            }
        }
    }
}

pub(super) fn attach_cwd_display(cwd: &Result<AttachCwd, CwdError>) -> String {
    match cwd {
        Ok(cwd) => cwd.as_path().display().to_string(),
        Err(error) => error.to_string(),
    }
}

/// Where the Harness runs when the Working directory row is blank, for that
/// row's placeholder. Resolved so the row shows the path, and reads
/// `FIDGET_HARNESS_CWD` first because the environment may own the row.
pub(crate) fn attach_cwd_placeholder() -> String {
    project_dir_label("")
}

/// The path a project `.mcp.json` would be written under, or the reason that
/// path is not a directory spawn would accept. Does not create anything.
pub(crate) fn project_dir_label(raw: &str) -> String {
    attach_cwd_display(&AttachCwd::resolve(&crate::model::env_or_file(CWD, raw)))
}

/// Keep Pi's project MCP file in step with the attachment being selected.
pub(crate) fn sync_pi_project_mcp(source: Option<&str>, cwd_row: &str) -> Result<(), String> {
    let Some(target) = Target::from_settings(source, cwd_row) else {
        return Ok(());
    };
    if target.launch.name != "pi" {
        return Ok(());
    }
    if crate::mcp_http::endpoint().is_none() {
        return Err(
            "Pi's project file was left alone: this launch has no MCP endpoint".to_string(),
        );
    }
    let cwd = target.cwd.map_err(|error| error.to_string())?;
    if cwd.as_path() == fidget_core::paths::data_dir() {
        std::fs::create_dir_all(cwd.as_path())
            .map_err(|error| format!("{}: {error}", cwd.as_path().display()))?;
    }
    cwd.checked().map_err(|error| match error {
        SpawnError::Failed(why) => why,
        _ => "missing".to_string(),
    })?;
    crate::pi_mcp::sync_project_file(cwd.as_path())
}

impl AttachCwd {
    pub(super) fn resolve(raw: &str) -> Result<Self, CwdError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(Self(fidget_core::paths::data_dir()));
        }
        let path = PathBuf::from(trimmed);
        if !path.is_absolute() {
            return Err(CwdError::Relative(path));
        }
        Ok(Self(path))
    }

    pub(super) fn as_path(&self) -> &Path {
        &self.0
    }

    /// Existing directory, else spawn names this path. Do not create it.
    pub(super) fn checked(&self) -> Result<(), SpawnError> {
        if self.0.is_dir() {
            Ok(())
        } else {
            Err(SpawnError::Failed(self.0.display().to_string()))
        }
    }
}

impl SessionDataDir {
    pub(super) fn app() -> Self {
        Self(fidget_core::paths::data_dir())
    }

    pub(super) fn probe() -> Self {
        Self(fidget_core::paths::data_dir().join("probe"))
    }

    #[cfg(test)]
    pub(super) fn at(path: PathBuf) -> Self {
        Self(path)
    }

    pub(super) fn ensure(&self) -> Result<(), SpawnError> {
        std::fs::create_dir_all(&self.0)
            .map_err(|why| SpawnError::Failed(format!("{}: {why}", self.0.display())))
    }

    pub(super) fn as_path(&self) -> &Path {
        &self.0
    }

    pub(super) fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Target {
    pub(crate) fn from_settings(source: Option<&str>, cwd_row: &str) -> Option<Self> {
        from_settings(source).map(|launch| Self {
            launch,
            cwd: AttachCwd::resolve(&crate::model::env_or_file(CWD, cwd_row)),
        })
    }
}

/// Why a launcher that was there gave no wire. Chat draws the parts apart:
/// the command and what it printed are raw text to read or paste, and the
/// reason is prose. Settings and the wake take `sentence`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct LaunchFailure {
    /// The launch line as run, when the launch itself failed. `None` for a
    /// failure before it, such as a working folder that is not there.
    pub command: Option<String>,
    /// What went wrong, as a clause after the command: "exited before
    /// initialize, signal: 6 (SIGABRT)".
    pub reason: String,
    /// The tail of what the launcher printed before it died: stderr, and its
    /// stdout before `initialize`. Empty when it printed nothing.
    pub output: String,
    /// For an `npx` launcher, the command that checks Node.js starts.
    pub node_check: Option<String>,
}

impl LaunchFailure {
    /// A failure with no launch line and nothing printed.
    pub(super) fn before_launch(reason: String) -> Self {
        Self {
            reason,
            ..Self::default()
        }
    }

    /// The one sentence for surfaces that show a line of text.
    pub fn sentence(&self) -> String {
        let reason = self.reason.trim_end_matches('.');
        let mut sentence = match &self.command {
            Some(command) => format!("`{command}` {reason}."),
            None => format!("{reason}."),
        };
        if let Some(check) = &self.node_check {
            sentence.push_str(&format!(
                " `npx` runs on Node.js: run `{check}` in a terminal to check that it starts."
            ));
        }
        sentence
    }
}

/// The product a launcher belongs to and the page that installs it. The one
/// table Chat, Settings and the wake all name it from.
pub(crate) fn install_page(command: &str) -> Option<(&'static str, &'static str)> {
    Some(match command {
        "npx" => ("Node.js", "https://nodejs.org/"),
        "hermes" => ("Hermes", "https://hermes-agent.nousresearch.com/"),
        // The ACP registry still names https://block.github.io/goose/, which
        // now redirects to goose-docs.ai. The install page is the CLI instructions.
        "goose" => ("Goose", "https://goose-docs.ai/docs/getting-started/installation/"),
        "copilot" => ("GitHub Copilot CLI", "https://docs.github.com/en/copilot/how-tos/copilot-cli/set-up-copilot-cli/install-copilot-cli"),
        "cursor-agent" => ("Cursor", "https://www.cursor.com/"),
        "grok" => ("Grok", "https://x.ai/"),
        "opencode" => ("OpenCode", "https://opencode.ai/"),
        // Google publishes the archive through the ACP registry only. This
        // page is where it names the registry and the sign-in.
        "agy_acp_server.par" | "agy_acp_server.exe" => (
            "the Antigravity ACP server",
            "https://antigravity.google/docs/ide/extensions",
        ),
        _ => return None,
    })
}

/// The command that logs the user in. The table outranks the handshake,
/// because ACP describes `authMethods` in prose and Fidget hosts no terminal
/// to run a `terminal` method. A custom command keeps the adapter's text.
pub(super) fn login_command(name: &str, handshake: &Handshake) -> String {
    named_login(name).map(str::to_string).unwrap_or_else(|| {
        handshake
            .auth_methods
            .first()
            .map(|method| {
                method
                    .description()
                    .map(str::to_string)
                    .unwrap_or_else(|| method.name().to_string())
            })
            .unwrap_or_else(|| login_hint(name))
    })
}

/// The documented sign-in line for a named Harness, before any handshake.
/// Chat's Connect reads it at the pick, Settings after `-32000`.
/// fidget never runs it.
pub(crate) fn login_hint(name: &str) -> String {
    named_login(name)
        .map(str::to_string)
        .unwrap_or_else(|| format!("{name} (run it once in a terminal and sign in)"))
}

fn named_login(name: &str) -> Option<&'static str> {
    Some(match name {
        "claude" => "claude /login",
        "codex" => "codex login",
        // The one `authMethods` entry, `copilot-login`, describes this line.
        "copilot" => "copilot login",
        // Not the line the handshake offers. Cursor describes "agent login",
        // and `agent` is what the binary calls itself, not the `cursor-agent`
        // the installer puts on `PATH`. Following it verbatim is a command not found.
        "cursor-agent" => "cursor-agent login",
        "grok" => "grok login",
        // No `goose login`. Provider setup is `goose configure`.
        "goose" => "goose configure",
        "hermes" => "hermes login",
        "opencode" => "opencode login",
        "pi" => "npx -y pi-acp@latest --terminal-login",
        // The server has no login command. Its Google methods open the
        // browser themselves on `authenticate`, so Chat's buttons are the way in.
        "antigravity" => "Log in with Google from Chat",
        // No login: the adapter dials the local Muse gadget bridge. The
        // line names the two things that can actually be missing.
        "muse" => "Start the Muse gadget bridge (127.0.0.1:18766), then check muse-bridge.json in the data folder",
        _ => return None,
    })
}

/// The MCP server to hand this session. Loopback first. No
/// `mcpCapabilities.http` on handshake means the stdio shim.
/// Branch on that bit only. Token in the Authorization header, never URL or argv.
pub(super) fn mcp_server(handshake: &Handshake) -> Option<McpChoice> {
    choose_mcp(handshake, crate::mcp_http::endpoint(), mcp_stdio())
}

/// The choice itself, with both candidates handed in. A test binary is not
/// named `fidget` and has no sidecar beside it, so `mcp_stdio` finds nothing
/// there and the stdio branch would never be exercised.
fn choose_mcp(
    handshake: &Handshake,
    endpoint: Option<crate::mcp_http::Endpoint>,
    stdio: Option<McpLaunch>,
) -> Option<McpChoice> {
    if handshake.mcp_http {
        if let Some(endpoint) = &endpoint {
            return Some(McpChoice::Http {
                url: endpoint.url.clone(),
                authorization: endpoint.authorization(),
            });
        }
    }
    let mut launch = stdio?;
    launch.env = endpoint
        .map(|endpoint| endpoint.stdio_env())
        .unwrap_or_default();
    Some(McpChoice::Stdio(launch))
}

/// The stdio MCP server to hand the session, when one can be launched.
/// Read here rather than at construction, so a path typed in the window is
/// the one the next attach hands over. `FIDGET_MCP_BIN` still outranks the file.
pub(super) fn mcp_stdio() -> Option<McpLaunch> {
    let configured = crate::dev_flags::mcp_bin();
    mcp_launch(
        configured.as_deref(),
        std::env::current_exe().ok()?.as_path(),
    )
}

fn mcp_launch(configured: Option<&Path>, current_exe: &Path) -> Option<McpLaunch> {
    if let Some(path) = configured.filter(|path| path.is_file()) {
        return Some(McpLaunch {
            path: path.to_path_buf(),
            args: Vec::new(),
            env: Vec::new(),
        });
    }
    let beside = current_exe.parent()?.join("fidget-mcp");
    let sibling = if cfg!(windows) {
        beside.with_extension("exe")
    } else {
        beside
    };
    if sibling.is_file() {
        return Some(McpLaunch {
            path: sibling,
            args: Vec::new(),
            env: Vec::new(),
        });
    }
    // Sibling / configured path still win; this is how `cargo run` and a bundle
    // with no sidecar still hand the Harness a server. The loopback server
    // above is what a Harness that can take it gets instead.
    (current_exe.file_stem()? == "fidget").then(|| McpLaunch {
        path: current_exe.to_path_buf(),
        args: vec!["--mcp-stdio".into()],
        env: Vec::new(),
    })
}

/// A launcher that ran and was gone before `initialize`. `npx` is Node.js, and
/// a Node.js that cannot start (a broken Homebrew link) dies exactly here.
pub(super) fn exited(
    launch: &Launch,
    status: Option<std::process::ExitStatus>,
    output: String,
) -> LaunchFailure {
    let status = status
        .map(|status| format!(", {status}"))
        .unwrap_or_default();
    LaunchFailure {
        command: Some(launch.line()),
        reason: format!("exited before initialize{status}"),
        output,
        node_check: (launch.argv[0] == "npx").then(|| "node --version".to_string()),
    }
}

pub(super) fn not_authenticated(command: &str) -> String {
    format!("harness not authenticated: run `{command}`")
}

/// A Harness is the user's to install and never ours to ship, so
/// the only fix is one the user makes outside the app, the same shape as
/// `not_authenticated` and for the same reason.
pub(super) fn not_installed(command: &str) -> String {
    let install_hint = install_page(command)
        .map(|(product, url)| format!(" Install {product} from {url}."))
        .unwrap_or_default();
    format!("`{command}` is not installed; Fidget does not bundle a Harness.{install_hint}")
}

#[cfg(test)]
mod tests;
