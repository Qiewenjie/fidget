# Optimizations

This list names every non-trivial optimization in Fidget and the rule each one
sets for later changes. It tracks `main`. If your change adds, removes, or
reshapes one of these, update its entry in the same pull request.

Each entry says what the optimization does and why. **Keep** names what breaks,
or quietly costs again, if your change ignores it. Each pointer is a file and a
symbol. The numbers in parentheses are the pull requests that added or shaped
the optimization.

## Frame loop and scheduling

- **Two clocks (#562):** The loop runs a 16 ms tick only while a Character moves
  or plays a Behavior. Otherwise it waits. A hidden overlay sleeps through
  input. **Keep:** if a new State or Animation changes on every tick, make
  `mode` return `Active` for it, or it freezes.
  `crates/core/src/scheduler.rs` `mode`.
- **A rest sleeps to its next change (#2339, #2349):** A resting Character
  reports how long it can stay untouched and when its art next changes. The
  loop sleeps until the sooner of the two. **Keep:** if you add something that
  changes a resting sprite, count it in `still_for` or make `still_for` return
  `None`. `crates/core/src/engine/idle.rs` `still_for`,
  `crates/core/src/character.rs` `art_changes_in`.
- **The Engine coasts through a rest (#2339):** One tick hands the Engine at
  most 100 ms (`MAX_ELAPSED_MS`). `coast` runs the rest clocks over the
  remainder of the wait. **Keep:** advance any new rest clock in `coast`, or it
  runs slow. `crates/core/src/engine/idle.rs` `coast`.
- **Doorbell (#2339):** The idle wait blocks on one condvar. Input listeners,
  Harness replies, the Chat surface, MCP, the menu, and Settings all ring it.
  The loop still turns at most once per 16 ms tick, however often it rings.
  **Keep:** route a new channel into the loop through `relay`, or ring the
  doorbell yourself. Otherwise its message waits out the rest, up to 1 s.
  `src-tauri/src/doorbell.rs` `relay`.
- **Idle back-off without a motion listener (#718, #1347, #2339):** Windows,
  Wayland, and macOS without Input Monitoring poll the cursor. The poll runs
  every 1 s (#718), or every 100 ms within 48 px of a sprite (#1347) or during
  a rest (#2339). **Keep:** if something must react to the cursor at rest,
  wake the loop for it, or accept up to 100 ms of lag. Don't make a press
  depend on that read: on Windows the mouse hook decides each press (#2365).
  `src-tauri/src/frame_loop.rs` `cursor_near_sprite`.
- **Active ticks keep their deadline (#1133, #1165):** A moving tick counts
  from the last deadline, so a late wake shortens the next sleep. A still tick
  counts from the wake, which keeps it slower. **Keep:** never count a moving
  tick from the wake, or a walk drifts slow. If a wake is a whole tick late,
  count from the wake, so the loop doesn't burst to catch up.
  `crates/core/src/scheduler.rs` `next_tick`.
- **Precise and coalesced sleep (#1284):** On macOS, `thread::sleep` lands up
  to 4 ms late. A moving tick sleeps on a `NOTE_CRITICAL` kqueue timer instead.
  **Keep:** leave still ticks on the coalesced `thread::sleep`. Don't use
  `THREAD_TIME_CONSTRAINT_POLICY`: the thread never gets its timer slack back.
  `src-tauri/src/platform/macos/precise_sleep.rs` `sleep_precisely`.
- **Window list cadence (#99, #2339):** The loop reads the window list every
  100 ms. It reads every 16 ms only while a Character rides a window. **Keep:**
  cap a Perched rest at 100 ms (#2339), because a Perch can start moving at any
  read. `crates/core/src/snapshot.rs` `poll_fast`,
  `crates/core/src/engine/idle.rs` `still_for`.
- **Window list poll thread (#1209):** On macOS, reading the window list takes
  milliseconds. The read runs on its own thread, and each tick copies the last
  finished sample. **Keep:** never make a tick wait on a read. Expect geometry
  to be one read old. `crates/core/src/snapshot.rs` `detach_poll`.
- **Display cache (#56):** The main thread refreshes a display cache, and the
  loop reads from it. Fidget re-reads reserved strips every 500 ms. **Keep:**
  never query a monitor from the loop. On macOS that query is `NSScreen`, which
  runs on the main thread only.
  `src-tauri/src/platform.rs` `DisplayCache`.

## Rendering and overlays

- **Frame resend dedupe (#760, #1166):** Each emit to the overlay is a
  JavaScript eval. The Shell skips an emit when the serialized Placement
  repeats. It still resends the Placement every 250 ms. **Keep:** put
  everything the overlay draws from in the Placement, or a change to it never
  reaches the screen.
  Keep `FRAME_RESEND` shorter than a hide-rule fade.
  `src-tauri/src/frame_loop.rs` `FRAME_RESEND`.
- **Armed draw, not a draw loop (#760, #790):** The overlay calls
  `requestAnimationFrame` only while a sprite moves between two placements. On
  macOS, a page that loops on it keeps a `CVDisplayLink` thread running.
  **Keep:** if you add an overlay animation, have it arm its own next frame, or
  it stops after one. `src/main.js` `arm`, `needsFrame`.
- **Sprite art written on change (#163):** A display frame moves the sprite
  with a transform. It rewrites `src` and size only when the art changed.
  **Keep:** add any new input that decides which art draws to the `placement`
  key. `src/main.js` `drawView`.
- **Art encoded once (#1847, #2007, #2039):** Fidget encodes every Character's
  art to JSON once, in parallel, and serves it from a `OnceLock`. A shadowed
  Character is skipped before its art is decoded (#2007). **Keep:** if art can
  change after setup, give it a new `ArtJson`. `src-tauri/src/main.rs`
  `ArtJson`, `src-tauri/src/instances.rs` `characters_in`.
- **Pixel budget before decode (#203):** Fidget sums a Character Package's frame
  headers before it decodes any mask. An over-budget package costs no decode.
  **Keep:** run the budget check before every decode.
  `crates/core/src/character/resolve.rs` `MAX_CHARACTER_PIXELS`.

## Platform specifics

- **One main-thread post per overlay (#191, #1333):** The loop keeps at most one
  region apply, one click-through toggle, and one configure in flight per
  overlay. **Keep:** check the in-flight flag before any new per-overlay post.
  A late region apply takes the newest queued region (#2354).
  `src-tauri/src/frame_loop.rs` `decide_overlay_action`, `apply_newest_region`.
- **Region set only when it changed (#1333, #1378):** On Windows, the loop
  compares the new swept region with the last one it applied. If only
  click-through changed, it toggles click-through alone. **Keep:** compare the
  swept region, not the sprite position, so a trail that settles still updates.
  `src-tauri/src/frame_loop.rs` `wanted_region`.
- **Windows region reuse (#2161):** Each Character keeps its 32 latest region
  shapes. Art that only moved reuses one with `OffsetRgn`. **Keep:**
  `SetWindowRgn` takes ownership of the region it gets, so union a kept region
  into a fresh one. Post the region before the frame that needs it (#2353).
  `src-tauri/src/platform/windows/overlay.rs` `add_art`.
- **X11 mask and pixmap caches (#1519, #1705):** The loop skips an input mask
  whose parameters repeat. A move reuses the sprite's mask pixmap at a new
  offset. **Keep:** key the cache on everything that changes the pixels: opaque
  bits, size, mirroring, and scale. Leave position out.
  `src-tauri/src/platform/x11/overlay.rs` `should_rebuild_mask`.
- **X11 atoms interned once (#271):** Fidget interns every EWMH atom on first
  use and keeps it. **Keep:** add a new atom to `Atoms`. Don't call `intern` on
  a hot path. `src-tauri/src/platform/x11/atoms.rs` `atoms`.
- **Native taskbar anchor (#1212, #1308):** The taskbar button that opens
  Settings is a GTK window on Linux and a Win32 window on Windows. A webview
  cost a second web process on Linux. **Keep:** put no web content in the anchor.
  `src-tauri/src/anchor_window.rs` `build_anchor_window`.

## Input

- **Who routes a press (#2355, #2365):** Windows, macOS, and X11 with XI2
  hear every press in the session. So one press can reach both the window
  below and a Character, whenever the overlay's input disagrees with the art at
  the instant of the press.
  - **Windows:** the mouse hook decides each press against this turn's art.
  - **macOS (#2366):** the loop toggles the whole window's click-through from
    its last cursor read, which lags up to one tick with the event tap and up
    to 1 s without it. A press the session hears counts only once AppKit hands
    its mouse-down to an overlay, so a press the window below took never also
    grabs. In the lag, a press on art the cursor just reached goes only to the
    window below, and one where it just left reaches neither.
  - **X11:** the X server checks the XShape input region at press time. The
    region can trail moving art by a tick, so a press at the art's edge can
    reach both.
  - **Wayland:** nothing sets an input region, so the overlay likely takes
    every press on its display (untested). Fidget prefers XWayland when an X
    server answers.

  **Keep:** decide a press where the OS routes it, at the instant of the
  press. Don't derive it from a polled cursor read.
  `src-tauri/src/frame_loop.rs` `set_overlay_click_through`,
  `src-tauri/src/platform/macos/pointer.rs` `OverlayPresses`,
  `src-tauri/src/platform/x11/overlay.rs` `update_input_region`.
- **XI2 on X11 (#562, #1967):** Raw XI2 events on the root window wake the idle
  loop (#562). They're also the only button source (#1967). **Keep:** let
  motion only wake the loop. The loop reads the cursor position itself.
  `src-tauri/src/platform/x11/input_events.rs` `InputEvent`.
- **macOS event tap (#856):** A listen-only mouse tap wakes the idle loop on
  button edges and motion. The loop starts the tap only while idle, because a
  TCC check every tick costs more than the tap saves. **Keep:** with no tap,
  idle back-off applies. `src-tauri/src/platform/macos/input_events.rs`
  `MOUSE_EVENTS`.
- **Windows mouse hook decides presses (#2107, #2365):** A low-level hook wakes
  the loop on button edges only. A move returns at once, before any lock. If a
  press lands on a Character's art and no Fidget window above would take it,
  the hook swallows the press and its release. **Keep:** in the hook, only look
  things up and allocate nothing. Windows silently removes a hook that misses
  its timeout, and then every press goes through. Hit-test a press where the
  button went down.
  `src-tauri/src/platform/windows/input_events.rs` `Hook::hear`.
- **One cursor read per turn (#271):** The loop reads and scales the cursor
  once per turn. Hover and every hit-test share that read. **Keep:** use the
  same read in any new hit-test, so hover and press agree within a turn.
  `src-tauri/src/frame_loop.rs` `cursor_points`.

## Harness and IO

- **Model connection reuse (#303):** Each model endpoint holds one
  `ureq::Agent`, which keeps its pooled connection across Director wakes.
  **Keep:** don't call `ureq::get` or `ureq::post`. Each creates a use-once
  Agent. `src-tauri/src/model.rs` `agent`.
- **Chat surface kept after close (#2113):** Closing a Chat surface hides it,
  because rebuilding the webview holds the main thread. **Keep:** a reopened
  Chat surface is the same page. Don't make anything that must reset on open
  wait for a page load. `src-tauri/src/chat.rs` `prevent_close`.
