# Development Guide

Toolchains, hooks, trace variables, verification, Character Packages, and platform dependencies. Completers, Harnesses, and the MCP server are in [harness.md](./harness.md).

## Quick Start

```sh
# Clone and run
git clone https://github.com/omesser/fidget.git fidget
cd fidget
cargo run -p fidget
```

## Local Data

The data folder:

- macOS: `~/Library/Application Support/fidget`
- Linux: `~/.local/share/fidget`
- Windows: `%APPDATA%\fidget` (e.g. `C:\Users\<user>\AppData\Roaming\fidget`)

Among other files, it holds:

- **`action-log.jsonl`**: one JSON line per Harness action (prompts, tool calls, usage). Append-only, rotated.

Earlier versions kept what the characters knew about you in a Markdown file here. Fidget no longer reads or writes it, and never deletes it: it is yours.

### Action Log rotation

[`file-rotate`](https://crates.io/crates/file-rotate) 0.8.x rotates the log.

- A write that pushes the current file past 2 MB rotates it (`ContentLimit::BytesSurpassed`). `ContentLimit::Bytes` would split a write mid-line and break JSONL.
- Files are `action-log.jsonl`, then `.1` through `.10`. The oldest drops off. Disk ceiling is about 22 MB.
- One writer only. Concurrent writes from several processes are not supported.
- Rotation and write failures are dropped, with at most one stderr line per 60s. The log must never block a Director turn.
- JSON is serialized with `serde_json::to_string` before the write.

To inspect it:

- macOS: `tail -f ~/Library/Application\ Support/fidget/action-log.jsonl`
- Linux: `tail -f ~/.local/share/fidget/action-log.jsonl`
- Windows (PowerShell): `Get-Content -Wait -Tail 50 $env:APPDATA\fidget\action-log.jsonl`
- Settings → Development → Action Log → Open in editor opens the current file in the system editor.

## Toolchains

| Toolchain | Needed for | Needed to build? |
|---|---|---|
| **Rust** | Core crate and Tauri shell | yes |
| **Python** | pre-commit, frame generators, pet importer | no |
| **Node** | Renderer unit tests | no |

Any Node with `node --test` works. No package manager, no `node_modules`; `package.json` only declares ESM.

## Pre-commit Hooks

```sh
pre-commit install
```

Covers whitespace, YAML/JSON/TOML, spelling, shell (shfmt + shellcheck), `cargo fmt`, and `cargo clippy --workspace --all-targets -- -D warnings`, as CI runs it. The toolchain is pinned in `rust-toolchain.toml`. The shfmt hook installs its own shfmt, pinned by its `rev`, so the one on your PATH doesn't matter. shellcheck still comes from your PATH. The webview modules in `src/*.js` also lint under oxlint's official pre-commit hook for undeclared globals (`no-undef`, `no-global-assign`, set in `.oxlintrc.json`). pre-commit installs the pinned oxlint into its own cache, with the Node pinned under `default_language_version` in `.pre-commit-config.yaml`, so nothing enters `node_modules` and the Node on your PATH doesn't matter.

## Dependency Audits

The Security workflow (`.github/workflows/security.yml`) runs `cargo audit` and `npm audit` on every pull request, on `main`, and nightly. The nightly run catches a new advisory against a dependency nobody touched.

## Workflow Lockfile

`.github/workflows/actions.lock` pins every action the workflows use, direct and transitive, to a commit, so `uses:` lines carry a readable tag such as `actions/checkout@v7.0.1`. [gh-actions-lock](https://github.com/github/gh-actions-lock) writes it; never edit it by hand. Install it once:

```sh
gh extension install github/gh-actions-lock
```

- **After adding a workflow or changing a `uses:`:** run `gh actions-lock` and commit the lockfile with the workflow. A `uses:` the lockfile does not cover keeps that workflow from starting at all. The Actions Lockfile workflow (`.github/workflows/actions-lock.yml`) runs `gh actions-lock --verify` on every pull request and on `main`, and a pre-commit hook runs the offline `--verify-local` when the extension is installed. The check is its own workflow because it has to report when another workflow cannot start; the hook is skippable and checks coverage only, so it is not the gate.
- **Review a lockfile diff like a dependency bump:** each changed `commit:` is new code that runs in CI, so read what changed upstream between the two commits. Dependabot updates the lockfile in its own github-actions pull requests.
- **On a `ref-moved` warning, or a `tag-commit-mismatch` error:** the tag now points at a different commit than the one locked. Find out why upstream before you move. To take the new commit, run `gh actions-lock --relock` and review the diff.
- **Never pass `--accept-moved` in a script or workflow:** it accepts a pin whose commit is gone upstream, which is the case the lockfile exists to stop. Run it only by hand, after you know why the commit moved.

## Secret Scanning

The Secret Scanning workflow (`.github/workflows/secret-scanning.yml`) runs two scanners on every pull request and on `main`. detect-secrets 1.5.0 scans every tracked file, Markdown included. A false positive goes on its line as a `pragma: allowlist secret` comment. Where a comment can't go, as in JSON, the hit is recorded in [`.secrets.baseline`](../.secrets.baseline) instead. Line filters there skip, in any file, a line of the form `"commit": "<40 lowercase hex>",`, which the weekly skill syncs write into `.agents/*/UPSTREAM.json`, and one of the form `sha256: "<64 lowercase hex>",`, which the vendored statechart skill uses to pin its Lean downloads. Neither needs a baseline edit when a sync moves the hash. Vendored files take no pragma, since the next sync overwrites them, so any other hit in one goes in the baseline. A hit inside a YAML block such as a workflow's `run: |` covers the whole block, whether a pragma or the baseline allows it, so move the value into the step's `env:` until the block has none. Quoting it doesn't help: the scanner keeps only a block's first match and then drops the quoted value, which hides every hit below it. A baselined hit that moves lines only warns, since the baseline matches by hash; `detect-secrets scan --baseline .secrets.baseline` refreshes it. TruffleHog scans the new commits and fails only on secrets it verifies against their issuer.

## Glance Scanner

The Glance Scanner workflow (`.github/workflows/glance-scanner.yml`) is dispatch-only and runs [`glance-labs/glance-scanner-action`](https://github.com/glance-labs/glance-scanner-action). Pick the fidget branch or tag in the Run workflow dialog, then set three inputs:

- `scan_type`: `surfaces` (default), `analyze`, or `both`. `surfaces` reads the agent surfaces: hooks, rules, skills and configs that an agent loads or runs. `analyze` reads the code with semgrep, `npm audit` and the scanner's malicious-package denylist. `both` runs the two as parallel jobs.
- `upload_sarif`: off by default, so the readable report goes to the job log. When it's on, the action uploads a complete scan to GitHub code scanning under the scanner's own category, `glance-scanner/surfaces/` or `glance-scanner/analyze/`.
- `scanner_version`: the glance-scanner npm version or dist-tag, `latest` by default.

The job fails on high findings or an incomplete scan, under the scanner's default `balanced` policy. The workflow always holds `security-events: write`, because a permission cannot depend on an input. `.glance/allow.yml` lists the auto-run items we want; they show as `allowed:` lines in the readable report. `.glance/baseline.yml` lists reviewed surfaces findings we accept; they print as `baselined:` lines. `analyze` reads neither file.

## Trace Variables

All off by default. Switches take `1`/`on`/`true`/`yes` or `0`/`off`/`false`/`no`, in any case.

| Variable | Effect |
|---|---|
| `FIDGET_TRACE_HITTEST` | Click-through decisions |
| `FIDGET_TRACE_FRAMES` | Engine frames per tick: `Grounded pos(x,y)`, `Dragged`, `Perched`, animation |
| `FIDGET_TRACE_DIRECTOR` | Session wakes: prompt, reply, Behavior played or refused |
| `FIDGET_TRACE_ENGINE` | Behavior, Primitive, Animation, and State changes |
| `FIDGET_TRACE_CADENCE` | Bench-only, with no Settings row. The overlay's display frames as `cadence:` lines and the loop's tick count as `cadence-ticks:` once a second, for `scripts/bench-frame-cadence-macos.sh`. Read at launch only |
| `FIDGET_TRACE_WINDOWS` | Windows only, set to any value: window count and the first 3 bounds on first read |
| `FIDGET_DEBUG_REINFORCE` | Windows only, with no Settings row: debug logging for overlay `reinforce_overlay` calls (DWM frame extension and style restoration) |
| `FIDGET_DEBUG_IPC` | Enable file-based debug commands (`~/.fidget-debug-cmd` / `~/.fidget-debug-result`) for `fidget-verify place` and `snapshot`. Off by default, with no Settings row. While on, any same-user process can move the sprite via the command file. |
| `FIDGET_CLICK_TRACE` | With no Settings row. `click-trace:` lines on stderr with Unix-ms `t=` stamps: every overlay pointer edge (`witness ... edge=down\|up`, plus `edge=forget` on X11 and Windows when click-through drops a held witness), on X11 every XI2 raw button edge (`xi2 ... edge=down\|up`, once per device that reports it), the edges X11 reads its presses from, and on macOS one `tick` line per button whenever its level or its down/up event counters changed, with what the frame loop was told (`out_primary`, `out_secondary`), plus a bare `tick` line for any tick 50 ms or more after the last. An `idle` or `active` line marks each switch of the frame loop's schedule; a visible Character whose idle Animation loops stays Active. For `scripts/analyze-click-trace.py` (#1858). |
| `FIDGET_CAPTURABLE` | `1` forces the overlay into screen captures, `0` excludes it. Overrides Settings → Presence → "Appear in screenshots and screen shares". For verify scripts and CI. |
| `FIDGET_HOVER_DELAY_MS` | How long the cursor rests on the Character before the quick message pill opens, in ms. Overrides Settings → Development → "Hover delay, in milliseconds". A positive number; anything else leaves the default 2500. |

## Verifying the Overlay

### Unit Tests

```sh
cargo test -p fidget-core     # Pure core, builds anywhere
cargo test                    # Everything including the platform shell
node --test tests/*.test.js   # Renderer and design pages
```

### Automated Scripts

```sh
scripts/verify-overlay.sh       # macOS: overlay, physics, hit-testing
scripts/verify-overlay-x11.sh   # Linux X11: EWMH states, click-through
scripts/verify-overlay-win.ps1  # Windows: WS_EX_NOACTIVATE, Perch on dual display
node scripts/chat-ask-order.mjs # Chat surface in headless Chromium: a typed turn, an ask, the answer under it
```

The overlay scripts need a real desktop. `chat-ask-order.mjs` loads `src/chat.html` with `window.__TAURI__` stubbed, so it needs no app and activates no window. It needs a headless Chromium; `FIDGET_CHROME` names one other than Playwright's shell.

```sh
scripts/verify-settings-webview-select-macos.sh     # macOS: AI-source <select> opens above the overlay (#849)
scripts/verify-settings-keyboard-webview.sh         # macOS: keyboard-only Settings (#848)
scripts/verify-settings-webview-clipboard-macos.sh  # macOS: Copy on the BYO row writes the pasteboard (#855)
scripts/verify-settings-webview-phase2-win.ps1      # Windows: window, tabs, Sound round-trip, z-order
scripts/verify-settings-zorder-x11.sh               # Linux: Settings above the overlay
scripts/verify-chat-perch-x11.sh                    # Linux: focused Chat has no ABOVE and is a Perch
scripts/verify-anchor-taskbar-win.ps1               # Windows: no auto-open Settings, taskbar click opens Settings
scripts/bench-rss-macos.sh                          # macOS: resident set over a run, per process
scripts/bench-rss-linux.sh                          # Linux: RSS baseline (needs a working display)
scripts/bench-rss-windows.ps1                       # Windows: RSS baseline
scripts/measure-mask-rebuild-x11.sh                 # Linux: mask updates per second and ms per update, per scenario (#428)
scripts/flame-mask-rebuild-x11.sh                   # Linux: mask update timings and perf flamegraph (#428)
scripts/bench-mask-rebuild-windows-flame.ps1        # Windows: WPR CPU trace of the region rebuild, Nim or BMO (#428); -Check steers without WPR, -Scenario runs one #428 scenario
scripts/bench-mask-rebuild-windows-scenarios.ps1    # Windows: every #428 scenario back to back with -Check, no admin; rebuilds/s and ms per rebuild table
scripts/export-mask-flame-windows.ps1               # Windows: trace.etl to folded stacks and flamegraph, no admin (#428)
scripts/bench-frame-cadence-macos.sh                # macOS and Linux: display-frame cadence and Engine tick rate
scripts/bench-wakeups-linux.sh                      # Linux: CPU% and wakeups per process, X11 or Wayland
```

CI does not run the Settings sittings. `verify-settings-keyboard-webview.sh` drives Tab, Space, Enter, and Escape, compares each tab's focus sequence with the AX dump, requires a focused still per tab and a committed `<select>` value, and writes a pass/fail table and stills under `.verify/`. Its pure checks run on fixtures in `scripts/test_verify_settings_keyboard.sh`. The AX / UIA / AT-SPI helpers are `scripts/ax-settings.swift`, `scripts/ax-settings-win.ps1`, and `scripts/ax-settings-linux.py`.

Build the debug binary, then run from the repo root:

```sh
cargo build -p fidget
./scripts/verify-settings-keyboard-webview.sh
.\scripts\verify-settings-webview-phase2-win.ps1
```

The scripts use `target/debug/fidget`. `FIDGET_VERIFY_BIN` names another binary.

On macOS, grant Accessibility to the terminal or IDE that runs a sitting (System Settings > Privacy & Security > Accessibility). Without it the helper exits before it dumps the window. UI Automation on Windows needs no grant.

The bench-rss scripts measure rather than check. They sample the app and its webview helpers and print RSS and peak memory. The default is brief (settle ~3s, sample ~10s). `--research` (bash) or `-Research` (PowerShell) runs the long soak (settle 300s, sample 300s). Results are in [docs/research/memory-rss-and-multi-monitor.md](research/memory-rss-and-multi-monitor.md).

The frame-cadence bench needs `FIDGET_BENCH_GREEN_LIGHT=1` because every scenario launches fidget. On macOS the still-tick rate of one binary drifts by several Hz over a few minutes, so two separate runs do not compare. Pass `--bin` twice to A/B two builds in one run. Each round runs every scenario on both, alternating which goes first, and the report gives each side's mean over `--rounds` (default 3), each round, and B minus A:

```sh
FIDGET_BENCH_GREEN_LIGHT=1 scripts/bench-frame-cadence-macos.sh idle --bin /tmp/fidget-main --bin /tmp/fidget-branch --rounds 3
```

### Manual Verification Checklist

Only the window server can answer these. Run the app, then confirm:

1. **Clicks pass through empty space:** Click anywhere the sprite is not. The click lands underneath.
2. **Clicks on the sprite do not pass through:** Click the sprite's body. The window underneath gets nothing.
3. **Typing is never interrupted:** Type in another application and click the sprite mid-sentence. Every keystroke reaches that application and focus never moves.
4. **Follows you across Spaces:** Switch Spaces. The sprite is on the new one, in the same place.
5. **Motion is continuous:** Watch it fall. It slides rather than jumps, and does not judder at a window's edge.
6. **The art is crisp:** On a Retina display the pixels are hard squares, all the same size. Blur means the integer scale or nearest-neighbour filtering was lost.
7. **It rests on the Dock, not behind it:** Its feet stand on the Dock's top edge. Turn on Dock auto-hiding: within a poll it falls to the bottom of the screen. Turn it off and it is lifted again.
8. **Declared cadence is honoured:** Give a copy of Black Mage a faster idle `fps`. The idle is visibly faster than at the declared 2.
9. **A click makes it react:** Click once without moving. It plays `react` through once, at least half a second, then resumes.
10. **Press and drag picks it up:** The pressed point stays under the pointer. Release over a window and it lands on that window's top edge.
11. **A flick throws it:** Release while moving and it leaves on an arc. Hold still before releasing and it drops straight down.
12. **It can be put down over the Dock, and does not stay there:** Drop it over the Dock. It settles back onto the Dock's top edge, fully visible.
13. **A window you drag slowly carries it:** With the sprite on a window's top edge, drag the window slowly. The sprite rides the edge and keeps its place.
14. **A window you fling leaves it behind:** Throw the same window by its title bar. The sprite stays where it stood, in the air, and falls.
15. **Two Characters are two companions:** Run BMO, then Nim. BMO hums through a four-frame singing loop; Nim eases through six, blinks, and carries a translucent shadow.
16. **Fullscreen takes the screen and the fidget leaves it:** Enter fullscreen in any app. Within about a tenth of a second the sprite fades out, and fades back when you leave.
17. **Ordinary window switching changes nothing:** Command-Tab, open, close, and drag windows, switch Spaces. The sprite never blinks.
18. **The hotkey puts it away and brings it back at once:** Control-Option-Command-B hides it with no fade. Press again and it is back.
19. **The hotkey outranks the rules:** Hide it with the hotkey, then enter and leave fullscreen. It stays away.
20. **It can leave a real screen share:** Turn off Settings → Presence → "Appear in screenshots and screen shares", then share your whole screen in Zoom, Meet, or Teams. The sprite is on your screen and not in theirs.

With a second display:

21. **A fidget on a seam is whole:** Hold the sprite across the boundary, half on each display. Both halves are drawn and meet.
22. **Either half can be clicked:** Click the half on each display in turn. Both pick it up.
23. **A display can come and go:** Unplug a display while running. The sprite carries on. Plug it back in and it can be dragged onto it within a second or so.

For multiple instances, start with `FIDGET_INSTANCES="bmo:One,bmo:Two,nim:Nim"` and confirm each fidget acts independently.

## Character Packages

Search paths, in order. An earlier directory wins when two packages share a name.

`FIDGET_CHARACTERS`, when set, is searched first. It adds directories and does not replace the rest. Separate entries with `:` on macOS and Linux, and with `;` on Windows.

| Platform | User directory | System directories | Shipped |
|---|---|---|---|
| macOS | `~/Library/Application Support/fidget/characters` | none | bundled `characters/` |
| Linux | `$XDG_DATA_HOME/fidget/characters`, or `~/.local/share/fidget/characters` when that variable is unset | each `$XDG_DATA_DIRS` entry plus `/fidget/characters`. Unset or empty is `/usr/local/share/fidget/characters`, then `/usr/share/fidget/characters` | bundled `characters/` |
| Windows | `%APPDATA%\fidget\characters` | none | bundled `characters/` |

The user directory is the same per-platform data directory as `settings.json`, with `characters` under it. The Settings window's Character picker shows that path. Right after it comes `imported-characters` in the same data directory, where Settings keeps the Characters it imported. A package you place in the user directory by hand wins over an imported copy of the same name.

For ordinary use, open **Settings > Character > Character Imports** and select **Import from zip** or **Import from folder**. The native picker accepts a Character Package ZIP or a folder laid out the same way; either may wrap the package in one folder. Fidget reads it with the same loader it uses for the Character folders, so symlinks are skipped, never followed, and the same size limits apply. Fidget validates it, then keeps a clean ZIP of its own in `imported-characters` beside the user directory, and never writes to, moves, or deletes the source. Restart Fidget to select the new Character. Remove, allowed when no running or selected Instance uses it, deletes only Fidget's copy; packages you place in the user directory by hand are not listed there. No environment variables are required. A notice under the buttons warns that a Character's `personality.txt` becomes AI prompt content: only install packages from trusted authors. An import with an invalid manifest or missing art reports the validation error; archive name collisions with installed or built-in Characters are refused. Character package manifests are still evolving, so older packages may need updating before they can be imported. Only local ZIPs and folders are supported here, not URLs or a gallery.

Eleven characters ship: **Buddy Bot** (default), BMO, Nim, Black Mage, Cat, Jotaro Kujo, Rubber Duck, Timber Wolf, Trump, Tux, Tuxedo Bean.

### Writing a Character

A Character Package is a directory or `.zip` holding a `character.manifest`, an optional `personality.txt`, and the PNG frames its Character Manifest names. The Character Manifest is documented below, but it is not frozen: a key can still change before v2, and `character::load` in `crates/core/src/character.rs` is the authority when this page and the loader disagree.

#### Create a character

1. Copy a shipped package into a directory of your own, under the folder name you want to start it by, and point `FIDGET_CHARACTERS` at that directory. A `.zip` of the same files works too:

   ```sh
   mkdir -p ~/fidget-characters
   cp -R characters/buddy-bot ~/fidget-characters/blip
   export FIDGET_CHARACTERS=~/fidget-characters
   ```

   `FIDGET_CHARACTERS` is searched first and the other directories stay, so this copy wins when names collide and the shipped characters remain available. Drop a package in the user directory from the table above and leave the variable unset to have it read from there.

2. Replace the PNGs in `frames/` with your own 8-bit RGBA art. Keep one size per Animation. If your art faces left, say so with `facing`, as [Which way the art faces](#which-way-the-art-faces) describes.
3. Edit `character.manifest`: set `name`, point each Animation's `frames` at your files, and delete `[source]` or rewrite it for your art.
4. Rewrite `personality.txt`, as [Writing a personality](#writing-a-personality) describes.
5. Start it by folder name:

   ```sh
   cd src-tauri && FIDGET_CHARACTER=blip cargo run
   ```

   A package the loader rejects prints `character: <path> is not a valid Character Package:` on stderr, followed by every mistake at once.

#### The Character Manifest

`character.manifest` is TOML. The loader rejects any key it does not know, so a typo is an error, not a silent default. Top-level keys come before the first table, as TOML requires. In the tables below, "Required" means the loader rejects the package without it.

| Key | Required | Value | Default |
|---|---|---|---|
| `name` | Yes | The Character's name, as the UI shows it. Not empty. | |
| `render_mode` | No | `"pixelated"` keeps hard pixels when scaling; `"smooth"` filters drawn art. | `"pixelated"` |
| `scale` | No | Whole number from 1 to 4: the factor the art is drawn at. | 4 |
| `gravity` | No | Number from 0.25 to 2: how hard the Character falls, as a multiple of the default. Below 1, falls are slower and Jumps and Throws go higher. | 1 |
| `facing` | No | `"left"` or `"right"`: the way the Character's frames face as drawn. See [Which way the art faces](#which-way-the-art-faces). | `"right"` |
| `idle_gesture_every_s` | No | `[min, max]` in seconds, inclusive, each end from 5 to 60. How long the Engine plays an idle loop before one idle-gesture. | `[10, 30]` |
| `sleep_after_s` | No | `[min, max]` in seconds, inclusive. Untouched Grounded or Perched time before sleep, plus awake Behavior time off its feet. Unscripted air and being held pause it. A Behavior does not reset it. | `[120, 600]` |
| `sleep_for_s` | No | `[min, max]` in seconds, inclusive. How long sleep lasts before the sprite wakes into an idle loop. | `[300, 600]` |
| `[frame_facing]` | No | Frame files that face the other way from `facing`. | |
| `[source]` | No | Where the art came from. See [Declaring where the art came from](#declaring-where-the-art-came-from). | |
| `[director]` | No | How proactive model calls space themselves. | |
| `[cursor]` | No | How the Character reacts to the cursor. | |
| `[animations.<name>]` | Nine required | One table per Animation. | |
| `[behaviors.<name>]` | No | One table per Behavior. | |

A Character Manifest is at most 1 MiB. A package is at most 64 MiB, 4096 files, and 8 directories deep.

#### Animations

Every Character supplies these nine: `idle`, `walk`, `fall`, `land`, `sit`, `sleep`, `react`, `talk`, and `hold`. The Engine also asks for four optional ones, and draws a stand-in when a package omits them:

| Animation | Plays when | Without it |
|---|---|---|
| `grab` | The user drags the sprite | `fall` |
| `climb` | The sprite climbs | `walk` |
| `jump` | A Behavior plays the `jump` Primitive | `fall` |
| `possessed` | The user possesses the fidget | `react` |

Any other name draws only as a Variant, an idle-gesture, or a Left Strip of one of these.

| Key | Required | Value | Default |
|---|---|---|---|
| `frames` | Yes, unless `same_as` | Frame file paths relative to the package root, in play order. 1 to 256 entries. | |
| `fps` | No | Whole number from 1 to 60. | 8 |
| `loop` | No | `"forever"` repeats; `"once"` holds the last frame. | `"forever"` |
| `variant_of` | No | Another Animation's name, or the category `"idle-gesture"`. `variant_of = "idle"` is a calm loop of the declared `idle` Animation. `variant_of = "idle-gesture"` marks this Animation as an idle-gesture. That is a category, not a Behavior type, and the Animation keeps its own name. Every other ring draws one member until the Animation changes. | |
| `weight` | No | Whole number: this Animation's share of its ring, loop or gesture. Read only there. | 10 |
| `left_of` | No | Another Animation's name. This strip draws in place of the base when the sprite travels left. | |
| `same_as` | No | Another Animation's name. This one plays that Animation's frames, fps and loop, and declares no other key. It joins no ring and is not an idle-gesture. Use it when a required slot's clip is another Animation's, played the same way. | |

The loader checks each frame against the art:

- Every frame is an 8-bit RGBA PNG in the package, at most 1024 pixels on either side, and every frame of one Animation is the same size.
- All of a package's distinct frames add up to at most 256 megapixels (256 × 1024 × 1024 pixels). A frame two Animations share counts once.
- A `variant_of` base is declared, is not itself a Variant, and both it and the variant loop `"forever"`.
- Idle loops and idle-gestures share the base `idle` frame size. They swap in the middle of a stretch. A walk or talk ring is drawn once and may differ.
- The Engine's own idle starts on a weighted idle loop at frame 0, waits a seeded gap inside `idle_gesture_every_s`, plays one weighted idle-gesture for a single pass (`frames / fps`), then picks a loop again. Every idle stretch starts on a loop, including after a landing, a talk, a poke, or a perched idle. A Behavior's `idle` Primitive still draws one loop-ring member and loops it, unless the Behavior sets `type = "idle"`.
- A `same_as` names a declared Animation with frames of its own, never another `same_as`. No `variant_of` or `left_of` names a `same_as`. The same frame files under two Animations at different fps or loop stay allowed.
- A `left_of` base is declared and is not itself a Left Strip. The strip has as many frames as its base, at the same size, and only one strip faces each base.

Pixels with alpha below 128 do not catch clicks.

#### Which way the art faces

Each frame faces left or right, declared in two layers:

1. `facing` at the top of the manifest is the Character's default, `"right"` when unset.
2. `[frame_facing]` overrides it for single frames, keyed by the frame's path as `frames` lists it.

```toml
facing = "left"

[frame_facing]
"frames/walk-0.png" = "right"
"frames/walk-1.png" = "right"
```

The renderer mirrors a frame exactly when its facing is not the way the sprite travels. One Animation may mix left- and right-facing frames. A frame belongs to the file, not the Animation, so a frame two Animations share faces one way in both. A Left Strip draws in place of its base for leftward travel and mirrors by the same rule, so declare its frames `"left"` unless the default already is. A frame facing the viewer needs no declaration: mirroring it changes nothing anyone sees.

The loader rejects any other value, and a `[frame_facing]` entry naming a frame no Animation plays.

#### Behaviors

A Behavior is a named play list that the Static Director picks by weight, or that a model proposes. `play` is either an ordinary sequence of Primitives, or one named idle-gesture Animation that plays one pass — not a mixed list and not more than one Animation. A Character composes Behaviors from those and cannot define new Primitives. Every Character gets a weight-0 Behavior named after each askable Primitive (`jump`, `sit`, `sleep`, `react`, `chase`, `walk`) unless the package already declares that name or already plays that Primitive. `land` and `hold` stay Engine-owned; `talk` and `idle` are not injected (Engine plays talk while Dialogue shows; idle is ambient).

| Key | Required | Value | Default |
|---|---|---|---|
| `play` | No | Either a list of Primitives in order, or one idle-gesture Animation name that plays one pass. Mixed lists and multi-Animation lists are refused. A Behavior with none plays nothing. | `[]` |
| `then` | No | The name of the Behavior that follows this one. A Behavior playing an Animation continues its `then` after one pass. When a Primitive chain reaches a Behavior playing an Animation, or one with a different `type`, that Behavior starts after the Primitives finish. | |
| `weight` | No | Whole number: how likely the Static Director is to pick this Behavior against its siblings. 0 leaves it reachable only through `then` or a model proposal. | 10 |
| `when` | No | The condition that must hold before the Behavior is picked. | Any time |
| `type` | No | `"idle"` makes this Behavior's `idle` Primitives use the Engine's idle loops and idle-gestures. | |

The Primitives, and the Animation each plays:

| Primitive | Animation |
|---|---|
| `idle`, `walk`, `land`, `sit`, `sleep`, `react`, `talk`, `hold` | The Animation of the same name |
| `chase` | `walk`, steered toward the cursor's x along the ground |
| `jump` | `jump`, or `fall` without it |

`react` and `possessed` play their art through once, even art that loops forever, and never for less than the 600 ms turn every other Primitive gets. A second Poke plays `react` again from its first frame.

`when` takes one of three forms. A duration is a whole number followed by `s` or `m`.

| Condition | Holds while |
|---|---|
| `"idle over 2m"` | The user has been away for longer than the duration |
| `"idle under 30s"` | The user has been away for less than the duration |
| `"app Google Chrome"` | That application is frontmost, by the name the platform reports |

Every `then` names a declared Behavior, and every chain ends. A chain that returns to a Behavior it already ran is an error.

#### Director and cursor tuning

| Key | Value | Default |
|---|---|---|
| `director.model_base` | Whole number from 1. | 2 |
| `director.model_power` | Whole number from 0. | 1 |
| `cursor.near_reaction` | What the Character does when the cursor comes near. | `"indifferent"` |
| `cursor.rush_reaction` | What the Character does when the cursor rushes at it. | `"indifferent"` |

After each proactive model call, the wait before the next one is multiplied by `model_base` raised to `model_power`, up to two hours. Addressing the Character resets the wait. The defaults double it; a `model_base` of 1 keeps it constant.

A cursor reaction is one of `"indifferent"` (carry on), `"speak"` (play `talk`), `"face"` (turn toward the cursor), `"toward"` (walk toward it), `"away"` (walk away from it), or `"react"` (play `react`).

#### A worked example

`characters/buddy-bot/character.manifest` ships with the default Character. These tables are quoted from it, with comments and most frames left out:

```toml
name = "Buddy Bot"
render_mode = "smooth"
scale = 1

[director]
model_base = 1
model_power = 1

[cursor]
near_reaction = "speak"
rush_reaction = "react"

[animations.idle]
frames = [
  "frames/idle-0.png",
  # ... frames/idle-1.png to frames/idle-15.png
]
fps = 5
weight = 20

[animations.idle-listen]
frames = ["frames/idle-listen-0.png"]
fps = 8
variant_of = "idle-gesture"

[animations.idle-blink]
frames = [
  "frames/idle-blink-0.png",
  # ... frames/idle-blink-1.png to frames/idle-blink-5.png
]
fps = 8
variant_of = "idle-gesture"

[animations.land]
frames = [
  "frames/land-0.png",
  "frames/land-1.png",
  "frames/land-2.png",
  "frames/land-3.png",
]
fps = 8
loop = "once"

[behaviors.greet]
play = ["talk"]
then = "stroll"
weight = 40
when = "idle under 10s"

[behaviors.stroll]
play = ["walk"]
weight = 30
when = "idle over 30s"

[behaviors.settle]
play = ["sit"]
then = "nap"
weight = 30
when = "idle over 1m"

[behaviors.nap]
play = ["sit", "sleep"]
weight = 40
when = "idle over 2m"
```

Buddy Bot is drawn art at its own size, so it renders `smooth` at scale 1. Its proactive calls keep their first wait, two minutes by default, instead of backing off. `idle-blink`, `idle-breathe`, and `idle-listen` are one idle-gesture family, one pass between calm loops. `land` plays once and holds its last frame into idle. `greet` hands over to `stroll`, and `settle` hands over to `nap`, which ends the chain. Buddy Bot declares no `grab`, so a drag plays its `fall`.

#### Declaring where the art came from

`[source]` says what the art is, where it came from, and what license covers it. The loader does not need it, and a local package can leave it out.

```toml
[source]
art     = "What the Character is, and where its frames came from."
url     = "https://example.com/the-pack"   # optional, http or https only
license = "The license the art carries, or that none is declared."
```

When `[source]` is present, the loader rejects it without both `art` and `license`. "None is declared" is a valid `license`; a missing key is not, because it reads as an unfinished declaration.

A Character shipped from `characters/` in this repository is expected to declare `[source]`, and `cargo test -p fidget-core --test character_packages` checks it. The [Character Gallery](https://omesser.github.io/fidget/characters.html) publishes it as the attribution panel. `art` names the Character and the pack or process its frames came from. `url` links that pack. `license` names the license the art carries, or says that none is declared.

#### Writing a personality

`personality.txt` is plain prose the loader never interprets, up to 2000 characters. Temperament alone is not enough: a model given only that converges on the same few assistant-flavored lines. Include three things, unlabeled (#156):

1. **Who the character is and how it carries itself:** Skip what the sprite already shows; spend the words on how it speaks and what it notices.
2. **Fixations:** three to five strong, specific opinions - things it loves, resents, takes personally, or takes credit for.
3. **Sample lines**, verbatim, introduced in prose ("It has been heard to say:") and listed one per line as `- "…"`, with no blank line inside the list. They carry the character's recurring bits and catchphrases. Be generous; `characters/black-mage/` shows how far that goes.

#### Universal rules

Leave these out of a personality file. `character_prompt` in `crates/core/src/director.rs` injects them for every Character:

- Stay in character, and never mention being a model or an assistant.
- Fit the bubble - five short sentences at the most.
- Vary, preferring an unused line, while a signature phrase may recur.
- Lean away from the Behaviors that just played.
- React to the moment - what just happened, and what the sprite stands on - when there is something worth remarking on.
- Dialogue is demeanour, never capability: no promising actions on the machine, no claiming abilities.

### Running Multiple Instances

```sh
cd src-tauri && FIDGET_INSTANCES="buddy-bot:One,buddy-bot:Two,nim:Nim" cargo run
```

A single instance can use its package folder name without a colon:

```sh
FIDGET_INSTANCES=rubber-duck cargo run -p fidget
```

## Importing Pets

Translate [Pets Codex](https://petscodex.com/), [petdex](https://petdex.dev/), or [Shimeji Shop](https://shimejishop.com/) packs to Character Packages. `scripts/import-pet.py` needs Python 3.11 or newer, Pillow and defusedxml. Set it up once, from the repository root:

```sh
uv venv --python 3.11 && uv pip install -r scripts/requirements-import.txt
```

The importer writes the frames and a `character.manifest` to the `-o` directory, and `--force` replaces one that exists. It then runs `character::load` on the output and fails if the loader rejects it. It prints the pack's license and warns when none is declared. Two Animations cut to byte-identical frames are written once: when their fps and loop match too, the later one is `same_as` the earlier (an elective owns the frames over a required slot, `idle` over `hold`); otherwise it keeps its own table on the owner's frame files.

The result is a naive but valid Character Package. It loads and plays, but it is not yet the character. Tune it by hand:

- The `[behaviors]` weights and triggers, which start as a copy of BMO's.
- The animation and action names, so each reads as what the art shows.
- `personality.txt`, the character prompt. The importer writes none; see [Writing a personality](#writing-a-personality).

A coding agent can make these edits in a few prompts. See [Character Packages](#character-packages) for the manifest.

### Pets Codex

A petdex pack shares the Pets Codex sheet layout and imports the same way, with `--format petscodex`.

```sh
npx petscodex install labubu
uv run scripts/import-pet.py ~/.codex/pets/labubu --format petscodex -o characters/labubu
```

`[source]` is filled from the pet's `pet.json`, with `url` pointing at its page. Also check every animation reads as its name, and that every frame faces the way the manifest declares. The importer keeps the art as drawn: it declares the walk facing the way its row is drawn (row 2 right, row 1 left) and leaves the rest at the default `"right"`, and prints what it declared. Correct `facing` or `[frame_facing]` where the art says otherwise; see [Which way the art faces](#which-way-the-art-faces). A pet whose art strays from petdex's row semantics is recut with `--walk-row` or `--map`.

Inspect the sheet row by row before choosing mappings. A person or coding agent
can construct an import command for the art instead of adding a character-specific
importer. Repeat `--map ANIMATION=ROW[:FRAME,FRAME,...]` to replace a default or
add a named strip. Rows and frame indices start at **zero**. All eleven v2 rows
are available; explicit indices can include extra drawn cells or repeat poses.

```sh
uv run scripts/import-pet.py ~/.codex/pets/my-pet --format petscodex -o characters/my-pet \
  --map idle=0:0,1,2,3,4,5,6 --map thinking=7 --map look-left=10:0,1,2,3,4,5,6,7,6,5,4,3,2,1
```

Omit frame indices to use the row's standard frame count (eight on the two
extra v2 rows). The importer supplies initial timing; review the result visually
and edit animation timing, idle variants, behaviors, and the prompt in the package.
Names on a source sheet are hints; the rendered motion determines its role.

To recut frames after those edits, use `--frames-only`. It requires an existing
manifest, keeps the manifest, personality, and other files, and validates the
package in a temporary copy before replacing the selected frames. It retains
the existing canvas and rejects strips that would exceed it. Existing strips must
produce the exact frame files referenced by the manifest; edit the manifest first
to change a strip's frame count. Repeated references for timing do not add source
frames. Add `--only-mapped` to skip the
default mappings and write exactly the named strips. Include an `idle` mapping
to establish standing scale, and keep `--stand`, the manifest's `scale`, and its
render mode consistent with the existing package. Unselected frames stay intact.
New strips are written with a warning until the manifest references them.
Do not use `--force` for this pass: it replaces the whole package.

### Tux row map

Tux uses all nine rows of the `cozy-tux` sheet. The manifest tunes timing and
behaviors after import. Row numbers below start at zero.

| Row | Animation | Motion |
| --- | --- | --- |
| 0 | `idle` | Seated foot taps and salute |
| 1 | `walk` | Waddle right |
| 2 | `walk-left` | Waddle left |
| 3 | `talk` | Present a terminal card |
| 4 | `jump` | Crouch, hop, and land |
| 5 | `recover-card` | Drop and recover the card |
| 6 | `look-around` | Seated glances, blink, and wink |
| 7 | `waddle-in-place` | Waddle toward the viewer |
| 8 | `checking-work` | One loop of balance steps and checking the card |

To recut Tux's 57 source frames while keeping its authored manifest and prompt:

```sh
uv run scripts/import-pet.py ~/.codex/pets/cozy-tux --format petscodex -o characters/tux \
  --frames-only --only-mapped --stand 91 \
  --map idle=0 --map walk=1 --map walk-left=2 --map talk=3 --map jump=4 \
  --map recover-card=5 --map look-around=6 --map waddle-in-place=7 --map checking-work=8
```

The `fall`, `land`, and `hold` animations reuse hop poses. `react` reuses the
salute. `sit` and `sleep` reuse the seated and closed-eye poses from row 6;
the source has no dedicated sleep loop.

### Tuxedo Bean row map

Tuxedo Bean uses all nine rows of the `tuxedo-bean` sheet. The manifest tunes
timing and behaviors after import. Row numbers below start at zero.

| Row | Animation | Motion |
| --- | --- | --- |
| 0 | `look-around` | Standing glances |
| 1 | `walk` | Trot right |
| 2 | `walk-left` | Trot left |
| 3 | `wave` | Seated paw wave |
| 4 | `jump` | Crouch, pounce, and land |
| 5 | `nod-off` | Head droops, then lifts again |
| 6 | `idle` | Seated glances, ear flick, and blink |
| 7 | `talk` | Paw to chin, then a raised paw to speak |
| 8 | `review` | Looks at a page, then paws at it |

To recut Tuxedo Bean's 57 source frames while keeping its authored manifest and prompt:

```sh
uv run scripts/import-pet.py ~/.codex/pets/tuxedo-bean --format petscodex -o characters/tuxedo-bean \
  --frames-only --only-mapped --stand 91 \
  --map idle=6 --map walk=1 --map walk-left=2 --map wave=3 --map jump=4 \
  --map nod-off=5 --map look-around=0 --map talk=7 --map review=8
```

The `jump` Behavior lets the Static Director pick the pounce after 30 seconds
idle, so row 4 plays without a model. The `fall` and `land` animations reuse
pounce poses. `hold` is `same_as` the idle loop, so a perched or held Bean just
sits. `react` is `same_as` the wave. `sit` reuses the first seated pose. The source has no
dedicated sleep loop, so `sleep` holds the lowest nod-off pose.

### Shimeji Shop

Download the pack's `.zip` from its gallery page. The importer wants per-pose PNGs named `shime1.png`, `shime2.png`, and so on, together in one folder at the pack's root or under it. Without an `actions.xml` it assumes Shimeji-ee's standard conf, which reads `shime1`-`shime14` and `shime18`-`shime21`. Pass the zip as is:

```sh
uv run scripts/import-pet.py ~/Downloads/my-pet.zip --format shimeji -o characters/my-pet
```

Frames are kept as drawn. Shimeji art faces left, so the manifest declares `facing = "left"` and the renderer mirrors it for rightward travel. The manifest's leading comment records which Shimeji action fed each animation. Also edit:

- `name` is the zip's file name. Set the display name.
- `[source]` has no `url` and a generic `art` line. Add the gallery page's URL and say what the art is.
- `talk` falls back to the stand pose when the pack has no Wave, Greet, or Hello action. A bare pack has none of them.

## Linux Dependencies

```sh
# Debian/Ubuntu (build from source)
sudo apt install libayatana-appindicator3-dev
```

### Install packages (tray, cue audio, AppImage)

**Tray.** The tray icon is how you reach Settings, Character, and Quit, so the `.deb` depends on `libayatana-appindicator3-1` (the older `libappindicator3-1` is not accepted). The AppImage carries its own copy. Showing the icon also needs a StatusNotifier host, which the desktop provides and no package can declare: GNOME Shell, KDE Plasma, and XFCE's Status Tray plugin are hosts; Plank and a Wayland compositor with no tray protocol are not. Without a host, the sprite's right-click menu is that menu without Bring to this display.

**Cue audio** is Web Audio in WebKitGTK, played through GStreamer. `libwebkit2gtk-4.1-0` already depends on `gstreamer1.0-plugins-base` and `gstreamer1.0-plugins-good` (which ships `pulsesink`), enough under PipeWire-pulse or PulseAudio. An ALSA-only machine also needs `gstreamer1.0-alsa`. With no sound device the fidget stays silent and still draws the visual cue.

The AppImage bundles `libgstreamer` but not the plugin pack (`bundleMediaFramework` stays off; it would add tens of megabytes). Cue audio then needs the host's `gstreamer1.0-plugins-good` (plus `gstreamer1.0-alsa` without Pulse/PipeWire) and a running sink. If those are installed and the AppImage is still mute, GStreamer is looking for plugins inside the image.

**AppImage FUSE.** The AppImage uses the static type-2 runtime, so it needs no `libfuse2`, only a `fusermount` or `fusermount3` binary on `PATH` (the `fuse3` package on Debian and Ubuntu). Without FUSE, `--appimage-extract-and-run` unpacks it to a temp dir and runs it there.

### Linux X11/Wayland

One build, lane chosen at runtime. When an X server answers (real X11 or XWayland under GNOME/KDE), full spatial support: window Perches, edges, Grab, Throw, and fullscreen fade. Rare pure Wayland sessions with no X server degrade to screen-edge physics only — no window Perches.

### Windows

The NSIS installer ships. The README platform table lists the degraded cells.

#### Harness Process Termination

The ACP Harness child and its descendants (e.g. `npx` spawning Node) go in a Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. The child is spawned suspended, assigned to the job, then resumed, so no grandchild outlives a quit or detach. It also gets its own process group (`CREATE_NEW_PROCESS_GROUP`), so Ctrl+C into `cargo run` does not reach it.

## Homebrew

Apple Silicon macOS, without a Rust toolchain:

```sh
brew install --cask omesser/fidget/fidget
```

That command taps `omesser/homebrew-fidget`. Homebrew only reads a top-level `Casks/` directory, so the tap holds a copy of [`packaging/homebrew/Casks/fidget.rb`](../packaging/homebrew/Casks/fidget.rb) at `Casks/fidget.rb`. The copy in the tap is what `brew update` tracks.

Publishing a GitHub Release builds the packages, then bumps this cask and pushes `Casks/fidget.rb` to the tap. The Release workflow checks out the default branch, runs `scripts/bump-homebrew-cask.sh` with the Release tag, runs `.github/scripts/verify-homebrew-cask.sh`, and copies the cask into `omesser/homebrew-fidget`. A prerelease does not move the cask. `livecheck` uses `:github_latest`, which follows the marked Latest release and skips drafts and prereleases.

The default branch requires a pull request. The job pushes the cask commit when it can, and otherwise opens or updates the `homebrew-cask-bump` pull request. The tap push does not wait for that pull request.

A `workflow_dispatch` package build leaves the tap alone. To reconcile a tag that is already published, dispatch the Release workflow and set the sync tap tag input to that tag, for example `v0.1.0`. That run skips the package build. The tag has to be the latest stable Release, because verify refuses any other pin. Re-running the homebrew job on a Release run reconciles the same way.

`scripts/bump-homebrew-cask.sh` and a hand copy into the tap are for when that job cannot run. The bump reads that tag's Apple Silicon `.dmg`. The cask depends on arm64 because that is the only macOS disk image the Release ships.

## itch.io

A stable Release also goes to [itch.io](https://omesser.itch.io/fidget). After the packages attach, the Release workflow calls `.github/workflows/itch.yml`, which downloads that tag's four Release assets and pushes each one with [butler](https://itch.io/docs/butler/) to its own channel: `mac`, `windows`, `linux-appimage` and `linux-deb`. The channel name sets itch's platform tag, and `--userversion` is the tag without its `v`. A prerelease is not pushed.

The push needs the `BUTLER_API_KEY` repo secret, an API key from [itch.io's API keys page](https://itch.io/user/settings/api-keys). Without it the job skips with a notice. An itch failure never touches the GitHub Release: no job waits on the push, and a Release run stays green with the failed job marked.

To push a tag that is already published, dispatch the itch.io workflow with that tag, for example `v0.6.3`. A failure there shows red.

## Crate Versions

After a stable Release builds, the Release workflow runs `.github/scripts/bump-crate-versions.sh` with its tag and opens or updates a `crate-version-bump/<branch>` pull request against the branch the Release targets, which sets `[workspace.package] version` and `Cargo.lock` to that tag. A tag the crates already carry opens nothing. The job fails if the tag isn't on the branch the Release targets, so set the target when you publish from another branch. A prerelease doesn't run the job. The package job stamps the shipping version into the workspace before it builds, so the binaries report that version over ACP and MCP. The pull request only keeps the checked-in version current.

## Release Notes

Start a Release body with a `## Highlights` bullet list, each bullet opening with
a bold title: `- **Chat can be a perch now:** the failed turn shows its error`.
The landing page's "What's new" strip reads the Latest Release at deploy and shows
its tag, then the title of the first three bullets, so a title is the page's copy
— the short line a visitor should read. Everything after the colon stays on the
Release page. A bullet with no bold title shows as written. A release with no
list shows no strip — GitHub's own entries for it are commit subjects and
`by @author in <pull request>` — and neither does a deploy with no release file.

## Further Reading

- [README](../README.md): what it does, how to run, platform support
- [GLOSSARY.md](../GLOSSARY.md): vocabulary
- [DESIGN.md](../DESIGN.md): design decisions
- [docs/SPEC.md](./SPEC.md): v1 scope and requirements
- [docs/harness.md](./harness.md): Completers, Director environment, local model servers, and the MCP server
- [docs/adr/](./adr/): Architecture Decision Records
- [docs/OPTIMIZATIONS.md](./OPTIMIZATIONS.md): every non-trivial optimization and the invariant a change must keep
