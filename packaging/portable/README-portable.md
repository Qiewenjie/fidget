# Fidget + Muse bridge (portable)

Unzip anywhere (for example `D:\Qieziii\Tools\fidget`) and run
`start-fidget-muse.bat`. Nothing is installed; settings, characters and
logs live in `.\data` (`FIDGET_DATA_DIR`).

The `muse` Harness is built into `fidget.exe` (`--muse-acp`). It forwards
each turn to the local Muse gadget bridge over raw TCP
(`127.0.0.1:18766`, one JSON line each way). Before the first run, fill in
`data\muse-bridge.json`:

```json
{"addr": "127.0.0.1:18766", "session_id": "<side-chat id>", "wait_secs": 3600}
```

`session_id` is the Muse side chat the pet should talk in. It is read from
that file (or `MUSE_BRIDGE_SESSION`) and is never compiled into the app.
Leave it empty to use the bridge's own default session.

Notes:

- The gadget bridge must already be running on this machine; Fidget does
  not start it.
- Chat works end to end. Fidget's MCP action tools (`play_behavior`,
  `move`, ...) do not reach Muse in this version, so the character idles
  and reacts locally but cannot be steered by tool calls yet.
- `fidget-muse-acp.exe` is the same adapter as a standalone binary, for
  probing (`--version`, or pipe ACP JSON-RPC at it by hand).
