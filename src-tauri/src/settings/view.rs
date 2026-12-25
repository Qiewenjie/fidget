//! What the Settings window shows, read off the Settings and the running
//! Harness.

use super::{caffeinate_flags, form, ChatAppearance, ModifierWords, Settings};
use crate::consent::ConsentRow;
use crate::{consent, dev_flags, model, overlay_window};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fmt;

/// One running character, as settings lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceRow {
    pub id: String,
    pub name: String,
    pub character: String,
    /// This Instance's own layer of the Character Prompt (ADR-0012). Not shown
    /// in the Settings window: these rows are also how `chat_opening` reads the
    /// roster, and the Prompt tab is where the text is read and written.
    pub prompt: String,
}

/// What the settings window shows. Built from the live file and roster so the
/// window holds no copy that could drift.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SettingsView {
    pub director_enabled: bool,
    pub proactive_wakes: bool,
    pub harness_memory: bool,
    pub do_not_disturb: bool,
    pub sound: bool,
    pub hidden: bool,
    pub hide_in_fullscreen: bool,
    pub screen_peek: bool,
    pub launch_at_login: bool,
    pub hide_hotkey: String,
    pub excluded_applications: Vec<String>,
    pub character: String,
    pub last_payload: Option<String>,
    pub installed: Vec<String>,
    pub instances: Vec<InstanceRow>,
    pub director_base_url: String,
    pub director_model: String,
    /// Whether a key is stored — never the raw secret itself.
    pub api_key_set: bool,
    pub api_key_fingerprint: String,
    /// Non-empty when the last store read failed. Distinct from unset.
    pub api_key_error: String,
    /// The Completer source popup's title in force: Off, a preset name, or
    /// Custom. The exported variable outranks the file, as on the endpoint
    /// rows. The command line beside it is a `variable_texts` row.
    pub harness: String,
    /// What the attachment is doing. Not attached, attached but not signed in,
    /// or attached.
    pub harness_state: String,
    /// The registration box's Harness picker, snippet and instructions.
    /// The picker is the file's alone - no variable owns it, because nothing
    /// but this box reads it.
    pub byo_harness: String,
    pub byo_snippet: String,
    pub byo_steps: String,
    /// The raw token for Hermes interactive paste. Empty when snippet already
    /// embeds the token (Claude, Codex, Grok, OpenCode, Pi).
    pub byo_token: String,
    /// The Development switches by form row id: the exported variable's value
    /// where it owns the row, else the file's. Keyed, so a new row needs no new
    /// field or binding.
    pub development_switches: HashMap<String, bool>,
    /// Every text row a variable can own, by form row id: the exported
    /// variable's value where it owns the row, else the file's.
    pub variable_texts: HashMap<String, String>,
    /// Settings intent for each capability, separate from its OS grant.
    pub consent: Vec<ConsentRow>,
    /// Which Chat UI design is selected: minimal, terminal, or glass.
    pub chat_ui: String,
    pub chat_appearance: ChatAppearance,
    pub language: String,
    /// A model or effort the attached Harness did not take.
    pub not_applied: Vec<crate::harness::NotAppliedNotice>,
    pub caffeinate_display: bool,
    pub caffeinate_idle: bool,
    pub caffeinate_disk: bool,
    pub caffeinate_system: bool,
}

/// One row's value, in the three shapes the page draws. Untagged, so a
/// checkbox reads a bare `true` and a text row a bare string, which is what
/// `src/settings.js` indexes out of `values`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RowValue {
    Bool(bool),
    Text(String),
    /// The Instances list. Objects rather than printed lines, because Dismiss
    /// has to name an Instance by its id and a line throws the id away.
    Instances(Vec<InstanceRow>),
}

/// The Development switches, by row id, as the window must draw them. Through
/// `dev_flags`, the one place that decides what an exported variable does to a
/// switch.
fn development_switches(settings: &Settings) -> HashMap<String, bool> {
    HashMap::from([
        (
            form::TRACE_FRAMES_ID.to_string(),
            dev_flags::TRACE_FRAMES.in_force(settings.trace_frames),
        ),
        (
            form::TRACE_HITTEST_ID.to_string(),
            dev_flags::TRACE_HITTEST.in_force(settings.trace_hittest),
        ),
        (
            form::TRACE_DIRECTOR_ID.to_string(),
            dev_flags::TRACE_DIRECTOR.in_force(settings.trace_director),
        ),
        (
            form::TRACE_ENGINE_ID.to_string(),
            dev_flags::TRACE_ENGINE.in_force(settings.trace_engine),
        ),
        (
            form::DIRECTOR_BLANK_ID.to_string(),
            dev_flags::DIRECTOR_BLANK.in_force(settings.director_blank),
        ),
        (form::PI_PROJECT_MCP_ID.to_string(), settings.pi_project_mcp),
        (
            form::CAPTURABLE_ID.to_string(),
            dev_flags::CAPTURABLE.in_force(settings.capturable),
        ),
    ])
}

/// Every text row a variable can own, by row id, with the same precedence. Both
/// windows fill a row from this map by id, whichever tab the row sits on.
fn variable_texts(settings: &Settings) -> HashMap<String, String> {
    HashMap::from([
        (
            form::HARNESS_COMMAND_ID.to_string(),
            harness_in_force(settings).1,
        ),
        (
            form::DIRECTOR_TIMEOUT_SECS_ID.to_string(),
            limit_in_force::<u64>(model::TIMEOUT_SECS, &settings.director_timeout_secs),
        ),
        (
            form::DIRECTOR_MAX_TOKENS_ID.to_string(),
            limit_in_force::<u32>(model::MAX_TOKENS, &settings.director_max_tokens),
        ),
        (
            form::DIRECTOR_WAKE_SECS_ID.to_string(),
            limit_in_force::<u64>(model::WAKE_SECS, &settings.director_wake_secs),
        ),
        (
            form::HARNESS_AUTH_RETRY_SECS_ID.to_string(),
            limit_in_force::<u64>(
                crate::harness::AUTH_RETRY_SECS,
                &settings.harness_auth_retry_secs,
            ),
        ),
        (
            form::HARNESS_TURN_TIMEOUT_SECS_ID.to_string(),
            limit_in_force::<u64>(
                crate::harness::TURN_TIMEOUT_SECS,
                &settings.harness_turn_timeout_secs,
            ),
        ),
        // Not a limit either: the app cannot know which values the user's
        // host takes, so whatever was typed is shown back.
        (
            form::DIRECTOR_REASONING_EFFORT_ID.to_string(),
            model::env_or_file(model::REASONING_EFFORT, &settings.director_reasoning_effort),
        ),
        // Not a limit: any path the user typed is shown back verbatim, because
        // a path this machine has not got yet is still the one to keep.
        (
            form::MCP_BIN_ID.to_string(),
            model::env_or_file(crate::harness::MCP_BIN, &settings.mcp_bin),
        ),
        (
            form::HARNESS_CWD_ID.to_string(),
            model::env_or_file(crate::harness::CWD, &settings.harness_cwd),
        ),
        (
            form::HOVER_DELAY_MS_ID.to_string(),
            limit_in_force::<u64>(overlay_window::HOVER_DELAY_MS_VAR, &settings.hover_delay_ms),
        ),
    ])
}

/// One Completer limit as the window shows it. A value `dev_flags::seed` treats
/// as unset (blank, junk, out of range, zero) shows blank, so the placeholder
/// names the default, and a blur that saves the blank loses nothing.
fn limit_in_force<T>(var: &str, file: &str) -> String
where
    T: std::str::FromStr + fmt::Display + Default + PartialEq,
{
    match model::env_or_file(var, file).trim().parse::<T>() {
        Ok(value) if value != T::default() => value.to_string(),
        _ => String::new(),
    }
}

/// The Completer source rows as drawn: the popup title in force and the command
/// line beside it. `FIDGET_HARNESS` outranks the file, as in
/// `harness::from_settings`.
fn harness_in_force(settings: &Settings) -> (String, String) {
    // `std::env::var` rather than `model::env_override`: exported-and-empty is
    // Off here, not a fall-through, and the window has to print what
    // `harness::from_settings` will act on.
    match std::env::var(crate::harness::VAR) {
        Ok(exported) => form::harness_rows(&exported, ""),
        Err(_) => form::harness_rows(&settings.harness, &settings.harness_command),
    }
}

/// What the Completer source row says about the attachment. Not signed in names
/// the login command for the user's own terminal: fidget holds no credential
/// (ADR-0018), asks for none, and runs no login.
fn harness_state(harness: Option<&crate::harness::HarnessInspect>) -> String {
    match harness {
        None => "未连接。下面的 HTTP 端点是 AI 大脑。".to_string(),
        Some(attached) => match &attached.login {
            Some(login) => format!(
                "{} 已连接但未认证。在终端运行 `{login}`——Fidget 从不索要它。",
                attached.name
            ),
            // Configured and not answering is not attached: `completer_from`
            // keeps the handle while the Director runs on Static (ADR-0008). A
            // missing CLI waits for an install.
            None if !attached.alive => match &attached.missing {
                Some(command) => format!(
                    "`{command}` 未安装，所以 {} 未运行，小家伙靠静态权重运行。Fidget 不捆绑 `{command}`——请安装它{}，或把 AI 来源切换到 Model API 以使用 HTTP 端点。",
                    attached.name,
                    crate::harness::install_page(command)
                        .map(|(_, url)| format!("（来自 {url}）"))
                        .unwrap_or_default(),
                ),
                // Apply starts the attach itself and the handshake takes a
                // second or two. "Set but not running" over that wait reads as
                // a Harness that never will be.
                None if attached.initializing => format!(
                    "{} 正在启动。聊天会等到它应答，同时 AI 靠静态权重运行。",
                    attached.name
                ),
                None if attached.unhealthy.is_some() => format!(
                    "{} 不健康：{} 在修复之前，小家伙靠静态权重运行。",
                    attached.name,
                    attached
                        .unhealthy
                        .as_ref()
                        .map(crate::harness::LaunchFailure::sentence)
                        .unwrap_or_default()
                ),
                None if attached.failed.is_some() => format!(
                    "{} 启动失败：{} 在它应答之前，小家伙靠静态权重运行。",
                    attached.name,
                    attached
                        .failed
                        .as_ref()
                        .map(crate::harness::LaunchFailure::sentence)
                        .unwrap_or_default()
                ),
                None => format!(
                    "{} 已设置但未运行，所以小家伙靠静态权重运行，直到它应答。只要它处于设置状态，它就是 AI 大脑；你可以随时切换 AI 来源。点「应用」立即生效。",
                    attached.name
                ),
            },
            None => match &attached.session_id {
                Some(id) => format!("{} 已连接，会话 {id}。", attached.name),
                None => format!("{} 已连接；尚未打开会话。", attached.name),
            },
        },
    }
}

/// What to paste to point a user-run Harness at this app's MCP server.
pub struct ByoRegistration {
    pub snippet: String,
    pub steps: String,
    /// The raw token to paste at the Harness's own prompt. Only Hermes asks;
    /// the others carry the token inside the snippet.
    pub paste_token: Option<String>,
}

/// `token` is the raw token. Templates add `Bearer ` themselves.
fn byo_registration(harness: &str, url: &str, token: &str) -> ByoRegistration {
    match harness {
        // Remove first: Claude Code answers a re-add by keeping the old URL and
        // token and exiting 0, and both change every launch. No `-s project`:
        // it writes a checked-in `.mcp.json`, which would commit the token.
        "claude" => ByoRegistration {
            snippet: format!(
                "claude mcp remove fidget 2>/dev/null\n\
                 claude mcp add --transport http fidget \"{url}\" \
                 --header \"Authorization: Bearer {token}\""
            ),
            steps: "在终端运行这两行，然后退出你的 Claude 会话，用 `claude` 开始一个新会话。remove 不是可选项：重新添加 Claude Code 已知的名称会保留旧 URL 和令牌并报告成功。仅当你想在每个项目中使用相同条目时才添加 `-s user`。`claude mcp list` 会显示是否已连接。"
                .to_string(),
            paste_token: None,
        },
        "codex" => ByoRegistration {
            snippet: format!(
                "export FIDGET_MCP_TOKEN='{token}'\n\
                 codex mcp add fidget --url '{url}' --bearer-token-env-var FIDGET_MCP_TOKEN"
            ),
            steps: format!(
                "在 Codex 会继承环境变量的终端运行这两行，然后在 Codex 会话中运行 `mcpServer/refresh` 以获取更改。如果 `mcpServer/refresh` 不可用，退出 Codex 会话并打开新会话。或者，在 `~/.codex/config.toml` 中添加或更新 `[mcp_servers.fidget]`，设置 `url = \"{url}\"` 和 `http_headers = {{ \"Authorization\" = \"Bearer {token}\" }}`。"
            ),
            paste_token: None,
        },
        // Remove first: `copilot mcp add` refuses a name it holds, and the URL
        // and token change every launch. Whether a running session re-reads its
        // config is unmeasured, so the steps ask for a new session.
        "copilot" => ByoRegistration {
            snippet: format!(
                "copilot mcp remove fidget 2>/dev/null\n\
                 copilot mcp add --transport http fidget \"{url}\" \
                 --header \"Authorization: Bearer {token}\""
            ),
            steps: "在终端运行这两行，然后开始新的 `copilot` 会话。remove 不是可选项：`copilot mcp add` 会拒绝它已持有的名称。这会写入 `~/.copilot/mcp-config.json`（用户范围）。`copilot mcp list` 会显示是否已注册。"
                .to_string(),
            paste_token: None,
        },
        "cursor-agent" => ByoRegistration {
            snippet: format!(
                "{{\n\
                 \x20 \"mcpServers\": {{\n\
                 \x20   \"fidget\": {{\n\
                 \x20     \"url\": \"{url}\",\n\
                 \x20     \"headers\": {{\n\
                 \x20       \"Authorization\": \"Bearer {token}\"\n\
                 \x20     }}\n\
                 \x20   }}\n\
                 \x20 }}\n\
                 }}"
            ),
            steps: "这是用于 `.cursor/mcp.json`（项目）或 `~/.cursor/mcp.json` 的片段，不是命令。在 `mcpServers` 下添加或更新 `fidget` 条目，然后在终端运行 `cursor-agent mcp enable fidget` 并开始新会话。`cursor-agent mcp list` 会报告结果。"
                .to_string(),
            paste_token: None,
        },
        "pi" => ByoRegistration {
            snippet: format!(
                "{{\n\
                 \x20 \"mcpServers\": {{\n\
                 \x20   \"fidget\": {{\n\
                 \x20     \"url\": \"{url}\",\n\
                 \x20     \"lifecycle\": \"eager\",\n\
                 \x20     \"headers\": {{\n\
                 \x20       \"Authorization\": \"Bearer {token}\"\n\
                 \x20     }}\n\
                 \x20   }}\n\
                 \x20 }}\n\
                 }}"
            ),
            steps: "这是用于 `.mcp.json`（项目）或 `~/.pi/agent/mcp.json` 的片段，不是命令。在 `mcpServers` 下添加或更新 `fidget` 条目。然后在 Pi 会话中运行 `/reload`，再运行 `/mcp reconnect fidget`。"
                .to_string(),
            paste_token: None,
        },
        "grok" => ByoRegistration {
            snippet: format!(
                "grok mcp add fidget \"{url}\" --transport http \
                 --header \"Authorization: Bearer {token}\""
            ),
            steps: "在终端运行它；`grok mcp add` 会原地覆盖，所以重新启动后再运行一次就够了。它默认为用户范围（`~/.grok/config.toml`）。仅当你想要项目本地配置时才添加 `--scope project`（注意：可共享配置不应提交令牌）。然后在正在运行的 Grok 会话中运行 `/mcps` 并按 `r` 重新加载。`grok mcp doctor fidget` 会报告结果。"
                .to_string(),
            paste_token: None,
        },
        "hermes" => ByoRegistration {
            snippet: format!("hermes mcp add fidget --url '{url}' --auth header"),
            steps: format!(
                "在终端运行它，然后在交互提示处粘贴原始令牌（不要 `Bearer` 前缀）。这会把 `MCP_FIDGET_API_KEY` 存入 `~/.hermes/.env`，并添加标头 `Bearer ${{MCP_FIDGET_API_KEY}}`。然后在 Hermes 会话中运行 `/reload-mcp`。或者，在 `~/.hermes/config.yaml` 的 `mcp_servers:` 下添加或更新 `fidget:`，设置 `url: \"{url}\"` 和 `headers:` → `Authorization: \"Bearer <token>\"`；保持缩进完全一致。`hermes mcp test fidget` 会报告结果。"
            ),
            paste_token: Some(token.to_string()),
        },
        // Restart, not `/reload`: OpenCode reads its config once at start, and
        // `/reload` (sst/opencode#6719) is an open feature request, not a
        // shipped command.
        "opencode" => ByoRegistration {
            snippet: format!(
                "opencode mcp add fidget --url '{url}' --header \"Authorization=Bearer {token}\""
            ),
            steps: format!(
                "在终端运行它，然后重启 OpenCode 会话。OpenCode 不会在会话中途重新读取 MCP。如果 OpenCode 尝试 OAuth，在配置中设置 `\"oauth\": false`。或者，把这段扁平的 `mcp.fidget` 内容合并到 `opencode.jsonc` 中（不是嵌套的 `mcp.servers`）：`{{ \"mcp\": {{ \"fidget\": {{ \"type\": \"remote\", \"url\": \"{url}\", \"oauth\": false, \"headers\": {{ \"Authorization\": \"Bearer {token}\" }} }} }} }}`。`opencode mcp list` 会报告结果。"
            ),
            paste_token: None,
        },
        _ => ByoRegistration {
            snippet: format!("URL:   {url}\nToken: {token}"),
            steps: format!(
                "没有为 {harness:?} 生成片段。让 Harness 通过 Streamable HTTP 指向该 URL，并发送 `Authorization: Bearer <token>`。"
            ),
            paste_token: None,
        },
    }
}

/// The registration box's Harness, resting on the first name the picker
/// offers so the box is never blank on a first visit.
fn byo_harness_in_force(settings: &Settings) -> String {
    match settings.byo_harness.trim() {
        "" => form::HARNESS_PRESETS[0].to_string(),
        picked => picked.to_string(),
    }
}

/// The registration box's rows for `harness`. The snippet is empty when the
/// loopback server did not bind this run, the only way there is nothing to show.
pub fn byo_rows(harness: &str) -> ByoRegistration {
    match crate::mcp_http::endpoint() {
        Some(endpoint) => {
            let (url, token) = endpoint.registration();
            byo_registration(harness, &url, token.expose_to_code())
        }
        None => ByoRegistration {
            snippet: String::new(),
            steps: "本次运行回环 MCP 服务器未启动，所以没有可注册的内容。重启 Fidget 是修复办法；stderr 会说明失败原因。"
                .to_string(),
            paste_token: None,
        },
    }
}

impl SettingsView {
    pub fn from_parts(
        settings: &Settings,
        last_payload: Option<String>,
        installed: Vec<String>,
        instances: Vec<InstanceRow>,
        api_key: (bool, String, String),
        harness: Option<crate::harness::HarnessInspect>,
    ) -> Self {
        let (api_key_set, api_key_fingerprint, api_key_error) = api_key;
        let byo = byo_rows(&byo_harness_in_force(settings));
        Self {
            // The value in force, as the Development rows show theirs: an
            // exported switch reads as it exported, however the file has it.
            director_enabled: model::director_in_force(settings.director_enabled),
            proactive_wakes: settings.proactive_wakes,
            harness_memory: settings.harness_memory,
            do_not_disturb: settings.do_not_disturb,
            sound: settings.sound,
            hidden: settings.hidden,
            hide_in_fullscreen: settings.hide_in_fullscreen,
            screen_peek: settings.screen_peek,
            launch_at_login: settings.launch_at_login,
            hide_hotkey: settings.hide_hotkey.display(ModifierWords::current()),
            excluded_applications: settings.excluded_applications.clone(),
            character: settings.character.clone(),
            last_payload,
            installed,
            instances,
            // The resolved endpoint, not the file's: an exported variable
            // outranks the file in `model::resolve`, and a window that printed
            // the file value would name a host the Director never calls.
            director_base_url: model::env_or_file(model::BASE_URL, &settings.director_base_url),
            director_model: model::env_or_file(model::MODEL, &settings.director_model),
            api_key_set,
            api_key_fingerprint,
            api_key_error,
            harness: harness_in_force(settings).0,
            harness_state: harness_state(harness.as_ref()),
            not_applied: harness
                .as_ref()
                .map(|inspect| inspect.not_applied.clone())
                .unwrap_or_default(),
            byo_harness: byo_harness_in_force(settings),
            byo_snippet: byo.snippet,
            byo_steps: byo.steps,
            byo_token: byo.paste_token.unwrap_or_default(),
            development_switches: development_switches(settings),
            caffeinate_display: settings.caffeinate_display,
            caffeinate_idle: settings.caffeinate_idle,
            caffeinate_disk: settings.caffeinate_disk,
            caffeinate_system: settings.caffeinate_system,
            variable_texts: variable_texts(settings),
            consent: consent::rows(|id| settings.wants_consent(id)),
            chat_ui: settings.chat_ui.clone(),
            chat_appearance: settings.chat_appearance,
            language: crate::i18n::flag()
                .map(|lang| lang.code().to_string())
                .unwrap_or_else(|| settings.language.clone()),
        }
    }

    /// Every value the page draws, by the form row id it asks for. The one
    /// place row ids and file field names meet; `form.rs`'s fixture test pins
    /// the key set to `describe()`.
    pub fn row_values(&self) -> BTreeMap<String, RowValue> {
        let text = |value: &str| RowValue::Text(value.to_string());
        let popup = |id: &str| RowValue::Text(self.popup_value(id).unwrap_or_default());
        let mut values = BTreeMap::from([
            (
                form::DND_ID.to_string(),
                RowValue::Bool(self.do_not_disturb),
            ),
            (form::SOUND_ID.to_string(), RowValue::Bool(self.sound)),
            (form::HIDDEN_ID.to_string(), RowValue::Bool(self.hidden)),
            (
                form::FULLSCREEN_ID.to_string(),
                RowValue::Bool(self.hide_in_fullscreen),
            ),
            (
                form::LAUNCH_ID.to_string(),
                RowValue::Bool(self.launch_at_login),
            ),
            (
                form::SCREEN_PEEK_ID.to_string(),
                RowValue::Bool(self.screen_peek),
            ),
            (form::HOTKEY_ID.to_string(), text(&self.hide_hotkey)),
            (form::CHARACTER_ID.to_string(), text(&self.character)),
            (
                form::INSTANCES_ID.to_string(),
                RowValue::Instances(self.instances.clone()),
            ),
            (form::NEW_NAME_ID.to_string(), text("")),
            // New starts on the Character in force.
            (form::NEW_CHARACTER_ID.to_string(), text(&self.character)),
            (
                form::DIRECTOR_ID.to_string(),
                RowValue::Bool(self.director_enabled),
            ),
            (
                form::PROACTIVE_ID.to_string(),
                RowValue::Bool(self.proactive_wakes),
            ),
            (
                form::HARNESS_MEMORY_ID.to_string(),
                RowValue::Bool(self.harness_memory),
            ),
            (form::HARNESS_ID.to_string(), text(&self.harness)),
            (
                form::HARNESS_STATE_ID.to_string(),
                text(&self.harness_state),
            ),
            (form::BYO_HARNESS_ID.to_string(), text(&self.byo_harness)),
            (form::BYO_SNIPPET_ID.to_string(), text(&self.byo_snippet)),
            (form::BYO_TOKEN_ID.to_string(), text(&self.byo_token)),
            (form::BYO_STEPS_ID.to_string(), text(&self.byo_steps)),
            (
                form::DIRECTOR_BASE_URL_PICK_ID.to_string(),
                popup(form::DIRECTOR_BASE_URL_PICK_ID),
            ),
            (
                form::DIRECTOR_BASE_URL_ID.to_string(),
                text(&self.director_base_url),
            ),
            (
                form::DIRECTOR_MODEL_ID.to_string(),
                text(&self.director_model),
            ),
            (
                form::HARNESS_MODEL_ID.to_string(),
                text(&self.director_model),
            ),
            (
                form::PAYLOAD_ID.to_string(),
                text(self.last_payload.as_deref().unwrap_or_default()),
            ),
            (
                form::DIRECTOR_REASONING_EFFORT_PICK_ID.to_string(),
                popup(form::DIRECTOR_REASONING_EFFORT_PICK_ID),
            ),
            (
                form::EXCLUDED_ID.to_string(),
                RowValue::Text(self.excluded_text()),
            ),
        ]);
        // These three are keyed by row id already.
        values.extend(
            self.development_switches
                .iter()
                .map(|(id, on)| (id.clone(), RowValue::Bool(*on))),
        );
        values.extend(
            self.variable_texts
                .iter()
                .map(|(id, value)| (id.clone(), RowValue::Text(value.clone()))),
        );
        values.extend(
            self.consent
                .iter()
                .map(|row| (row.row_id(), RowValue::Bool(row.wanted))),
        );
        // Only a field the Harness did not take has a notice. A row with none has no key.
        for notice in &self.not_applied {
            let rows: &[&str] = match notice.field {
                "model" => &[form::DIRECTOR_MODEL_ID, form::HARNESS_MODEL_ID],
                _ => &[form::DIRECTOR_REASONING_EFFORT_ID],
            };
            values.extend(rows.iter().map(|row| {
                (
                    format!("{row}{}", form::NOTICE_SUFFIX),
                    RowValue::Text(notice.text.clone()),
                )
            }));
        }
        values.insert(
            form::CAFFEINATE_DISPLAY_ID.to_string(),
            RowValue::Bool(self.caffeinate_display),
        );
        values.insert(
            form::CAFFEINATE_IDLE_ID.to_string(),
            RowValue::Bool(self.caffeinate_idle),
        );
        #[cfg(target_os = "macos")]
        values.insert(
            form::CAFFEINATE_DISK_ID.to_string(),
            RowValue::Bool(self.caffeinate_disk),
        );
        values.insert(
            form::CAFFEINATE_SYSTEM_ID.to_string(),
            RowValue::Bool(self.caffeinate_system),
        );
        values.insert(
            form::CAFFEINATE_COMMAND_ID.to_string(),
            text(&match caffeinate_flags(
                self.caffeinate_display,
                self.caffeinate_idle,
                self.caffeinate_disk,
                self.caffeinate_system,
            ) {
                Ok(flags) => flags.command_label(),
                Err(_) => fidget_core::caffeinate::Empty::REASON.to_string(),
            }),
        );
        values.insert(
            "chat_ui".to_string(),
            text(&form::chat_ui_title(&self.chat_ui)),
        );
        values.insert(
            "chat_appearance".to_string(),
            text(self.chat_appearance.title()),
        );
        values.insert(
            form::LANGUAGE_ID.to_string(),
            text(&form::language_title(&self.language)),
        );
        values
    }

    /// One name per line, the same text the excluded-applications field edits.
    pub fn excluded_text(&self) -> String {
        self.excluded_applications.join("\n")
    }

    /// What the key field shows when it is empty. The placeholder, not the
    /// value: a fingerprint sitting in the field would be committed as a key
    /// on the next blur.
    pub fn api_key_placeholder(&self) -> String {
        if model::env_override(model::API_KEY).is_some() {
            // The variable's key is the one `resolve` hands the Completer, so
            // the stored fingerprint would name a key nothing uses.
            "已被环境变量覆盖".to_string()
        } else if !self.api_key_error.is_empty() {
            format!("不可用：{}", self.api_key_error)
        } else if self.api_key_set {
            format!("已设置：{}", self.api_key_fingerprint)
        } else {
            "未设置".into()
        }
    }

    /// What the popup with this id shows now, or `None` for an id the form
    /// lacks. A pick already showing is a no-op, so a restated Custom command
    /// line stays as typed.
    pub fn popup_value(&self, id: &str) -> Option<String> {
        match id {
            form::CHARACTER_ID => Some(self.character.clone()),
            form::HARNESS_ID => Some(self.harness.clone()),
            form::BYO_HARNESS_ID => Some(self.byo_harness.clone()),
            form::DIRECTOR_BASE_URL_PICK_ID => Some(form::endpoint_title(&self.director_base_url)),
            form::DIRECTOR_REASONING_EFFORT_PICK_ID => Some(form::effort_title(
                self.variable_texts
                    .get(form::DIRECTOR_REASONING_EFFORT_ID)
                    .map(String::as_str)
                    .unwrap_or_default(),
            )),
            "chat_appearance" => Some(self.chat_appearance.title().to_string()),
            form::LANGUAGE_ID => Some(form::language_title(&self.language)),
            _ => None,
        }
    }

    /// The Instance a Dismiss press names, or `None` once the roster no longer
    /// carries it: the page draws from a snapshot, and a fidget can go while
    /// that list is on screen.
    pub fn instance(&self, id: &str) -> Option<&InstanceRow> {
        self.instances.iter().find(|row| row.id == id)
    }

    /// Whether Clear key has anything to clear. A key the store would not
    /// hand over counts: an unreadable one can still be wiped.
    pub fn clear_key_enabled(&self) -> bool {
        self.api_key_set || !self.api_key_error.is_empty()
    }
}

#[cfg(test)]
mod tests;
