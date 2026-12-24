//! End to end over a fake bridge: ACP in on stdio, one JSON line to the
//! TCP bridge, the reply back as an `agent_message_chunk` and `end_turn`.
//! The real bridge talks to a person's Muse account, so tests never dial
//! it; the fake speaks the verified wire shape (`{message, wait,
//! session_id}` in, `{ok, reply}` out).

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// A bridge that answers every request with `reply`, and reports the
/// request it received. `delay` holds the answer back, for the cancel test.
fn fake_bridge(reply: &'static str, delay: Duration) -> (String, mpsc::Receiver<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_ok() {
                    let request: Value = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
                    let _ = tx.send(request);
                }
                std::thread::sleep(delay);
                let mut writer = stream;
                let _ = writeln!(writer, "{}", json!({"ok": true, "reply": reply}));
            });
        }
    });
    (addr, rx)
}

struct Adapter {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Adapter {
    fn spawn(bridge_addr: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_fidget-muse-acp"))
            .env("MUSE_BRIDGE_ADDR", bridge_addr)
            .env("MUSE_BRIDGE_SESSION", "test-side-chat")
            .env("MUSE_BRIDGE_WAIT_SECS", "60")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
        }
    }

    fn send(&mut self, value: &Value) {
        writeln!(self.stdin, "{value}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(line.trim())
            .unwrap_or_else(|why| panic!("adapter sent non-JSON {line:?}: {why}"))
    }

    fn handshake(&mut self) -> String {
        self.send(
            &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": 1,
                "clientInfo": {"name": "fidget", "version": "0"},
                "clientCapabilities": {},
            }}),
        );
        let init = self.read();
        assert_eq!(init["result"]["protocolVersion"], json!(1));
        assert_eq!(init["result"]["agentInfo"]["name"], json!("muse"));
        assert_eq!(
            init["result"]["agentCapabilities"]["loadSession"],
            json!(true)
        );

        // Fidget hands the session its MCP server here; v1 accepts and
        // ignores it, which must not break the open.
        self.send(&json!({"jsonrpc": "2.0", "id": 2, "method": "session/new", "params": {
            "cwd": "/tmp",
            "mcpServers": [{"name": "fidget", "command": "/opt/fidget", "args": ["--mcp-stdio"]}],
        }}));
        let opened = self.read();
        opened["result"]["sessionId"]
            .as_str()
            .expect("session/new answers a sessionId")
            .to_string()
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_prompt_round_trips_through_the_bridge() {
    let (addr, requests) = fake_bridge("wave\nHello from Muse", Duration::ZERO);
    let mut adapter = Adapter::spawn(&addr);
    let session = adapter.handshake();

    adapter.send(
        &json!({"jsonrpc": "2.0", "id": 3, "method": "session/prompt", "params": {
            "sessionId": session,
            "prompt": [{"type": "text", "text": "say hello"}],
        }}),
    );

    let update = adapter.read();
    assert_eq!(update["method"], json!("session/update"));
    assert_eq!(update["params"]["sessionId"], json!(session));
    assert_eq!(
        update["params"]["update"]["sessionUpdate"],
        json!("agent_message_chunk")
    );
    assert_eq!(
        update["params"]["update"]["content"]["text"],
        json!("wave\nHello from Muse")
    );

    let done = adapter.read();
    assert_eq!(done["id"], json!(3));
    assert_eq!(done["result"]["stopReason"], json!("end_turn"));

    let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(request["message"], json!("say hello"));
    assert_eq!(request["wait"], json!(60));
    assert_eq!(request["session_id"], json!("test-side-chat"));
}

#[test]
fn cancel_answers_cancelled_while_the_bridge_is_still_working() {
    let (addr, _requests) = fake_bridge("too late", Duration::from_secs(30));
    let mut adapter = Adapter::spawn(&addr);
    let session = adapter.handshake();

    adapter.send(
        &json!({"jsonrpc": "2.0", "id": 3, "method": "session/prompt", "params": {
            "sessionId": session,
            "prompt": [{"type": "text", "text": "long task"}],
        }}),
    );
    std::thread::sleep(Duration::from_millis(300));
    adapter.send(
        &json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {
            "sessionId": session,
        }}),
    );

    let done = adapter.read();
    assert_eq!(done["id"], json!(3));
    assert_eq!(done["result"]["stopReason"], json!("cancelled"));
}

#[test]
fn an_unreachable_bridge_is_an_error_not_a_login_flow() {
    // Bind then drop, so the port is almost certainly closed.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    drop(listener);

    let mut adapter = Adapter::spawn(&addr);
    let session = adapter.handshake();
    adapter.send(
        &json!({"jsonrpc": "2.0", "id": 3, "method": "session/prompt", "params": {
            "sessionId": session,
            "prompt": [{"type": "text", "text": "hello"}],
        }}),
    );
    let done = adapter.read();
    assert_eq!(done["id"], json!(3));
    assert_eq!(done["error"]["code"], json!(-32603));
    assert!(
        done["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cannot reach Muse bridge"),
        "got {done}"
    );
}

#[test]
fn version_flag_answers_the_launcher_probe() {
    let output = Command::new(env!("CARGO_BIN_EXE_fidget-muse-acp"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("fidget-muse-acp"));
}
