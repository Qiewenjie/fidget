//! ACP (Agent Client Protocol) adapter for a local Muse gadget bridge.
//!
//! Fidget spawns Harnesses as child processes and speaks ACP JSON-RPC over
//! stdio. The Muse gadget bridge is not an ACP agent: it is a raw TCP socket
//! on the same machine that takes one JSON line
//! (`{"message": ..., "wait": <seconds>, "session_id": ...}`) and answers
//! one JSON line (`{"ok": true, "reply": "..."}`). This crate is the
//! translation layer between the two, so Fidget can attach Muse as a
//! first-class Harness preset (`muse`) with the adapter built into the app
//! binary (`fidget --muse-acp`), the same way `--mcp-stdio` embeds the MCP
//! shim.
//!
//! Configuration never lives in this code. The bridge address defaults to
//! `127.0.0.1:18766`; the side-chat `session_id` is read from
//! `muse-bridge.json` in `FIDGET_DATA_DIR` (or the path in
//! `MUSE_BRIDGE_CONFIG`), and every field can be overridden by environment:
//! `MUSE_BRIDGE_ADDR`, `MUSE_BRIDGE_SESSION`, `MUSE_BRIDGE_WAIT_SECS`.
//!
//! v1 scope: chat only. The MCP servers Fidget hands to `session/new` are
//! accepted and ignored, so Fidget's action tools (`play_behavior`, `move`,
//! ...) do not reach Muse through this adapter yet. The character still
//! idles, perches and reacts locally; it just cannot be steered by tool
//! calls from the Muse side.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Where the gadget bridge listens when nothing overrides it.
pub const DEFAULT_ADDR: &str = "127.0.0.1:18766";

/// How long one turn may wait on the bridge by default. Long tasks on the
/// Muse side can run for hours and the bridge pushes the reply when it
/// lands, so the default is an hour, not the two minutes a chat reply
/// needs. `muse-bridge.json` (`wait_secs`) or `MUSE_BRIDGE_WAIT_SECS`
/// raises it; Fidget's own turn timeout (`FIDGET_HARNESS_TURN_TIMEOUT`)
/// must be at least this large or Fidget cancels first.
pub const DEFAULT_WAIT_SECS: u64 = 3600;

/// Resolved bridge configuration for one adapter process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub addr: String,
    pub session_id: Option<String>,
    pub wait_secs: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            addr: DEFAULT_ADDR.to_string(),
            session_id: None,
            wait_secs: DEFAULT_WAIT_SECS,
        }
    }
}

impl Config {
    /// Environment wins over the config file, which wins over defaults.
    /// `env` is injected so tests do not touch the process environment.
    pub fn resolve(env: &dyn Fn(&str) -> Option<String>) -> Self {
        let mut config = Self::default();
        if let Some(path) = config_path(env) {
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Ok(file) = serde_json::from_str::<Value>(&text) {
                    config.apply_file(&file);
                } else {
                    eprintln!(
                        "muse-acp: {} is not valid JSON, ignoring it",
                        path.display()
                    );
                }
            }
        }
        if let Some(addr) = env("MUSE_BRIDGE_ADDR").filter(|v| !v.trim().is_empty()) {
            config.addr = addr.trim().to_string();
        }
        if let Some(session) = env("MUSE_BRIDGE_SESSION").filter(|v| !v.trim().is_empty()) {
            config.session_id = Some(session.trim().to_string());
        }
        if let Some(wait) = env("MUSE_BRIDGE_WAIT_SECS")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|v| *v > 0)
        {
            config.wait_secs = wait;
        }
        config
    }

    fn apply_file(&mut self, file: &Value) {
        if let Some(addr) = file.get("addr").and_then(Value::as_str) {
            if !addr.trim().is_empty() {
                self.addr = addr.trim().to_string();
            }
        }
        if let Some(session) = file.get("session_id").and_then(Value::as_str) {
            if !session.trim().is_empty() {
                self.session_id = Some(session.trim().to_string());
            }
        }
        if let Some(wait) = file.get("wait_secs").and_then(Value::as_u64) {
            if wait > 0 {
                self.wait_secs = wait;
            }
        }
    }
}

/// `MUSE_BRIDGE_CONFIG`, else `muse-bridge.json` inside `FIDGET_DATA_DIR`.
/// With neither set there is no file to read; the session id then has to
/// come from the environment or the bridge's own default.
fn config_path(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if let Some(path) = env("MUSE_BRIDGE_CONFIG").filter(|v| !v.trim().is_empty()) {
        return Some(PathBuf::from(path.trim()));
    }
    env("FIDGET_DATA_DIR")
        .filter(|v| !v.trim().is_empty())
        .map(|dir| PathBuf::from(dir.trim()).join("muse-bridge.json"))
}

/// One in-flight prompt, so `session/cancel` can reach it. The bridge
/// socket is shut down on cancel: the bridge may keep working server-side,
/// but this turn stops waiting and answers `cancelled`, which is the
/// stopReason Fidget's turn lock waits for after it sends a cancel.
struct Pending {
    cancelled: Arc<AtomicBool>,
    stream: Mutex<Option<TcpStream>>,
}

type Out = Arc<Mutex<Box<dyn Write + Send>>>;

fn say(out: &Out, value: &Value) {
    let mut guard = out.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let _ = writeln!(guard, "{value}");
    let _ = guard.flush();
}

fn result(out: &Out, id: &Value, result: Value) {
    say(out, &json!({"jsonrpc": "2.0", "id": id, "result": result}));
}

fn error(out: &Out, id: &Value, code: i64, message: &str) {
    say(
        out,
        &json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
    );
}

fn chunk(out: &Out, session_id: &str, text: &str) {
    say(
        out,
        &json!({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": session_id,
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": text},
            },
        }}),
    );
}

/// The text of an ACP prompt: every text block, joined. Non-text blocks
/// (images, resources) are named so Muse knows something was attached
/// instead of silently dropping it; forwarding the bytes is future work.
pub fn prompt_text(params: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(blocks) = params.get("prompt").and_then(Value::as_array) {
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(text) = block.get("text").and_then(Value::as_str) {
                        parts.push(text.to_string());
                    }
                }
                Some(other) => parts.push(format!("[attached {other} content]")),
                None => {}
            }
        }
    }
    parts.join("\n")
}

/// The bridge request line for one turn. `session_id` is omitted entirely
/// when unconfigured, so the bridge falls back to its own default session
/// rather than being handed an empty string to reject.
pub fn bridge_request(config: &Config, message: &str) -> Value {
    let mut request = json!({"message": message, "wait": config.wait_secs});
    if let Some(session_id) = &config.session_id {
        request["session_id"] = json!(session_id);
    }
    request
}

/// Read a bridge reply line into the text to speak. The verified shape is
/// `{"ok": bool, "reply": string}` (read from the existing desktop pet's
/// `brain.py`); `error` is honoured when present, and a couple of obvious
/// aliases are accepted so a bridge variant does not read as silence.
pub fn bridge_reply(line: &str) -> Result<String, String> {
    let value: Value =
        serde_json::from_str(line.trim()).map_err(|why| format!("bridge sent non-JSON: {why}"))?;
    let reply = ["reply", "text", "message"]
        .iter()
        .find_map(|key| value.get(key).and_then(Value::as_str))
        .unwrap_or("")
        .trim()
        .to_string();
    let ok = value
        .get("ok")
        .and_then(Value::as_bool)
        .unwrap_or(!reply.is_empty());
    if ok && !reply.is_empty() {
        return Ok(reply);
    }
    let detail = value
        .get("error")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .unwrap_or("empty reply");
    Err(format!("Muse bridge: {detail}"))
}

/// One round trip to the bridge. The socket gets a read timeout a little
/// past `wait`, because the bridge answers at `wait` with whatever it has;
/// a socket that outlives that by minutes is a hung bridge, not a long task.
fn ask_bridge(config: &Config, message: &str, pending: &Pending) -> Result<String, String> {
    let stream = TcpStream::connect(&config.addr)
        .map_err(|why| format!("cannot reach Muse bridge at {}: {why}", config.addr))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(config.wait_secs + 30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    if let Ok(clone) = stream.try_clone() {
        *pending.stream.lock().unwrap_or_else(|p| p.into_inner()) = Some(clone);
    }
    if pending.cancelled.load(Ordering::SeqCst) {
        return Err("cancelled".to_string());
    }
    let mut writer = stream
        .try_clone()
        .map_err(|why| format!("Muse bridge socket: {why}"))?;
    let line = format!("{}\n", bridge_request(config, message));
    writer
        .write_all(line.as_bytes())
        .and_then(|()| writer.flush())
        .map_err(|why| format!("writing to Muse bridge: {why}"))?;
    // One JSON line back. Read to the newline (or EOF) rather than a fixed
    // buffer: replies can be long.
    let mut reader = BufReader::new(stream);
    let mut data = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match reader.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                if byte[0] == b'\n' {
                    break;
                }
                data.push(byte[0]);
            }
            Err(why) => {
                if pending.cancelled.load(Ordering::SeqCst) {
                    return Err("cancelled".to_string());
                }
                return Err(format!("reading from Muse bridge: {why}"));
            }
        }
    }
    if pending.cancelled.load(Ordering::SeqCst) {
        return Err("cancelled".to_string());
    }
    if data.is_empty() {
        return Err("Muse bridge closed without a reply".to_string());
    }
    bridge_reply(&String::from_utf8_lossy(&data))
}

/// Run the adapter on stdio until stdin closes. Prompt turns run on their
/// own threads so `session/cancel` (and a second Instance's session) are
/// read while a long Muse task is still running.
pub fn run(config: Config) {
    let out: Out = Arc::new(Mutex::new(Box::new(std::io::stdout())));
    let config = Arc::new(config);
    let pending: Arc<Mutex<HashMap<String, Arc<Pending>>>> = Arc::new(Mutex::new(HashMap::new()));
    let next_session = AtomicU64::new(1);
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        let has_id = message.get("id").is_some();
        match message.get("method").and_then(Value::as_str) {
            Some("initialize") => {
                result(
                    &out,
                    &id,
                    json!({
                        "protocolVersion": 1,
                        "agentInfo": {"name": "muse", "version": env!("CARGO_PKG_VERSION")},
                        // loadSession: the conversation lives in the Muse
                        // side chat, so any id Fidget saved can be resumed.
                        // No HTTP MCP: v1 ignores the MCP servers it is
                        // handed either way (see the crate docs).
                        "agentCapabilities": {
                            "loadSession": true,
                            "mcpCapabilities": {"http": false, "sse": false},
                        },
                        "authMethods": [],
                    }),
                );
            }
            Some("session/new") => {
                let n = next_session.fetch_add(1, Ordering::SeqCst);
                result(&out, &id, json!({"sessionId": format!("muse-{n}")}));
            }
            // Nothing to replay: history is in the Muse side chat, and
            // replaying it here would make the pet re-speak old turns.
            Some("session/load") | Some("session/close") | Some("authenticate") => {
                result(&out, &id, json!({}));
            }
            Some("session/set_config_option") => {
                // No model/effort options are advertised, so Fidget does
                // not send this; answer with the empty list if it does.
                result(&out, &id, json!({"configOptions": []}));
            }
            Some("session/prompt") => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let session_id = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("muse-1")
                    .to_string();
                let text = prompt_text(&params);
                let turn = Arc::new(Pending {
                    cancelled: Arc::new(AtomicBool::new(false)),
                    stream: Mutex::new(None),
                });
                pending
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(session_id.clone(), turn.clone());
                let (out, config, pending) = (out.clone(), config.clone(), pending.clone());
                std::thread::spawn(move || {
                    let outcome = if text.trim().is_empty() {
                        Err("empty prompt".to_string())
                    } else {
                        ask_bridge(&config, &text, &turn)
                    };
                    pending
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .remove(&session_id);
                    if turn.cancelled.load(Ordering::SeqCst) {
                        result(&out, &id, json!({"stopReason": "cancelled"}));
                        return;
                    }
                    match outcome {
                        Ok(reply) => {
                            chunk(&out, &session_id, &reply);
                            result(&out, &id, json!({"stopReason": "end_turn"}));
                        }
                        Err(why) => {
                            // Not -32000: that is ACP's auth-required code
                            // and would send Fidget down a sign-in flow
                            // that does not exist for this bridge.
                            error(&out, &id, -32603, &why);
                        }
                    }
                });
            }
            Some("session/cancel") => {
                let session_id = message
                    .pointer("/params/sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let turn = pending
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(session_id)
                    .cloned();
                if let Some(turn) = turn {
                    turn.cancelled.store(true, Ordering::SeqCst);
                    if let Some(stream) = turn
                        .stream
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .as_ref()
                    {
                        let _ = stream.shutdown(Shutdown::Both);
                    }
                }
            }
            Some(other) if has_id => {
                error(&out, &id, -32601, &format!("method not supported: {other}"));
            }
            Some(_) => {}
            // A response to a request we never send, or noise. Ignore.
            None => {}
        }
    }
}

/// Entry point shared by the standalone binary and `fidget --muse-acp`.
/// `--version` is what Fidget's launcher probe runs before attaching.
pub fn main_from_args(args: &[String]) {
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("fidget-muse-acp {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let config = Config::resolve(&|key| std::env::var(key).ok());
    eprintln!(
        "muse-acp: bridge {} session {} wait {}s",
        config.addr,
        if config.session_id.is_some() {
            "configured"
        } else {
            "bridge default"
        },
        config.wait_secs
    );
    run(config);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn defaults_point_at_the_local_bridge() {
        let config = Config::resolve(&env_of(&[]));
        assert_eq!(config.addr, "127.0.0.1:18766");
        assert_eq!(config.session_id, None);
        assert_eq!(config.wait_secs, DEFAULT_WAIT_SECS);
    }

    #[test]
    fn environment_overrides_every_field() {
        let config = Config::resolve(&env_of(&[
            ("MUSE_BRIDGE_ADDR", "127.0.0.1:9999"),
            ("MUSE_BRIDGE_SESSION", "side-chat-id"),
            ("MUSE_BRIDGE_WAIT_SECS", "86400"),
        ]));
        assert_eq!(config.addr, "127.0.0.1:9999");
        assert_eq!(config.session_id.as_deref(), Some("side-chat-id"));
        assert_eq!(config.wait_secs, 86400);
    }

    #[test]
    fn config_file_supplies_the_session() {
        let dir = std::env::temp_dir().join(format!("muse-acp-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("muse-bridge.json");
        std::fs::write(
            &path,
            r#"{"addr":"127.0.0.1:18766","session_id":"from-file","wait_secs":7200}"#,
        )
        .unwrap();
        let config = Config::resolve(&env_of(&[("MUSE_BRIDGE_CONFIG", path.to_str().unwrap())]));
        assert_eq!(config.session_id.as_deref(), Some("from-file"));
        assert_eq!(config.wait_secs, 7200);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn request_omits_an_unconfigured_session() {
        let bare = bridge_request(&Config::default(), "hi");
        assert_eq!(bare["message"], json!("hi"));
        assert!(bare.get("session_id").is_none());
        let configured = bridge_request(
            &Config {
                session_id: Some("abc".into()),
                ..Config::default()
            },
            "hi",
        );
        assert_eq!(configured["session_id"], json!("abc"));
    }

    #[test]
    fn reply_reads_the_verified_shape() {
        assert_eq!(
            bridge_reply(r#"{"ok":true,"reply":"  hello  "}"#).unwrap(),
            "hello"
        );
        assert!(bridge_reply(r#"{"ok":false,"error":"bridge down"}"#)
            .unwrap_err()
            .contains("bridge down"));
        assert!(bridge_reply(r#"{"ok":true,"reply":""}"#).is_err());
        assert!(bridge_reply("not json").is_err());
    }

    #[test]
    fn prompt_text_joins_text_and_names_attachments() {
        let params = json!({"sessionId": "muse-1", "prompt": [
            {"type": "text", "text": "first"},
            {"type": "image", "data": "...", "mimeType": "image/png"},
            {"type": "text", "text": "second"},
        ]});
        assert_eq!(
            prompt_text(&params),
            "first\n[attached image content]\nsecond"
        );
    }
}
