<div align="center">

<!-- Shields split on a single hyphen, so cursor-agent is cursor--agent in the URL. Each color is that harness's own hue, darkened until the white shield text stays readable. -->

[![CI](https://github.com/omesser/fidget/actions/workflows/tests.yml/badge.svg)](https://github.com/omesser/fidget/actions/workflows/tests.yml) [![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)

[![harness](https://img.shields.io/badge/harness-claude-C25B3A)](#harness-support) [![harness](https://img.shields.io/badge/harness-codex-0E8A6A)](#harness-support) [![harness](https://img.shields.io/badge/harness-cursor--agent-D04200)](#harness-support) [![harness](https://img.shields.io/badge/harness-hermes-5C5AD6)](#harness-support) [![harness](https://img.shields.io/badge/harness-opencode-005BBB)](#harness-support) [![harness](https://img.shields.io/badge/harness-pi-0C7EA8)](#harness-support) [![harness](https://img.shields.io/badge/harness-grok-2B2B2B)](#harness-support) [![harness](https://img.shields.io/badge/harness-copilot-57606A)](#harness-support) [![harness](https://img.shields.io/badge/harness-goose-B83800)](#harness-support) [![harness](https://img.shields.io/badge/harness-antigravity-C5221F)](#harness-support)

<img src="./branding/banner.jpg" width="100%" alt="Fidget, a desktop pet" />

[omesser.github.io/fidget](https://omesser.github.io/fidget/)

</div>

# Fidget is a desktop pet that keeps you company, and pitches in when you ask

A little character that lives on your screen. It walks around, naps, and chats with you, and it can help with whatever you're working on. Pick it up, throw it, poke it, or talk to it. Connect the AI agent you already use, like Claude Code or Codex, and your pet can do anything that an AI agent can!

Every character has its own personality and habits, and a life of its own.

The AI part is optional. Without it, your pet still walks, naps, and plays. With it, your pet comes to life: it talks with you, gets to know you, notices what you're working on, and does real work on your machine through your agent. It never reads window titles or app names without your permission, and it [never takes screenshots](#computer-use).

https://github.com/user-attachments/assets/da8ab992-de5e-4d1e-89ab-95b5a6ec9fc5

Try the gestures in your browser: [Fidget Cues](https://omesser.github.io/fidget/cues.html)

## What it does

<p align="center">
<img src="./docs/readme/buddy-bot-perch-poke.gif" width="480" alt="Buddy Bot walks off a terminal window, drops onto another window, and reacts when poked" /><br>
<b>Perch and poke</b><br>
<sub>Buddy Bot hops off a terminal, lands on the next window, and flinches when you poke it.</sub>
</p>

- **Keeps you company:** It walks, naps, and reacts to your open windows. It works offline, with no AI account or subscription. Connect an AI and it comes to life, with real conversation and tool use.
- **Pick a character, or make your own:** Each character has its own sprites, animations, and personality. The personality is a plain-text file and the rest is a short [manifest](./docs/DEVELOPMENT.md#character-packages), so you can edit any character. Make a new one, or [import one](./docs/DEVELOPMENT.md#importing-pets) from the [Pets Codex](https://petscodex.com/) and [Shimeji Shop](https://shimejishop.com/) galleries.
- **Make it yours:** Give any fidget an Instance Prompt: your own instructions, added on top of its character's personality, that change how it reacts. [Give it an Instance Prompt](#give-it-an-instance-prompt) has examples.
- **Helps out:** Double-click it to chat, and connect it with the agent you already use (Claude Code, Codex, Cursor, or any ACP [harness](#harness-support)). The agent can do real work on your machine, and your fidget answers with words and moves.
- **Take the controls:** Possess your fidget and drive it with the keyboard, like a platform game. See [Possess it](#possess-it).
- **Gets to know you:** It uses your agent's own memory, so it knows who you are from one session to the next. [Harness support](#harness-support) lists which agents have memory.
- **Knows what you're up to:** With [your permission](#computer-use), it reads window titles and app names so its chatter fits what you're doing. **It never takes screenshots or reads screen pixels** ([privacy details](#does-it-read-my-screen)).
- **Stays out of your way:** It fades out when an app goes fullscreen, when you ask it to, or with a hotkey that hides it until you call it back.
- **Keeps your computer awake:** Click the coffee cup in the chat header, and your computer won't sleep until you turn it off. [Keep your computer awake](#keep-your-computer-awake) has the details.
- **Small, fast and native:** Fidget is written in Rust on [Tauri](https://tauri.app/) and uses the webview your OS already has instead of bundling Chromium. The Windows installer is under 10 MB, and the macOS disk image and the `.deb` are each under 15 MB. The AppImage bundles its own WebKitGTK, so it's bigger.

## Characters

Fidget comes with eleven characters, and Buddy Bot is the default. Each one moves and talks its own way. Click a name to read its full prompt.

<table>
<tr>
<td align="center" width="25%"><img src="./docs/readme/buddy-bot-walk.gif" height="96" alt="Buddy Bot" /><br><b><a href="./characters/buddy-bot/personality.txt">Buddy Bot</a></b><br><sub>Friendly and curious; he's your helpful assistant.</sub></td>
<td align="center" width="25%"><img src="./docs/readme/black-mage-talk.gif" height="96" alt="Black Mage" /><br><b><a href="./characters/black-mage/personality.txt">Black Mage</a></b><br><sub>Cynical spellcaster, cryptic and theatrical.</sub></td>
<td align="center" width="25%"><img src="./docs/readme/bmo-sing.gif" height="96" alt="BMO" /><br><b><a href="./characters/bmo/personality.txt">BMO</a></b><br><sub>Earnest, childlike, delighted to be here.</sub></td>
<td align="center" width="25%"><img src="./docs/readme/cat-walk.gif" height="96" alt="Cat" /><br><b><a href="./characters/cat/personality.txt">Cat</a></b><br><sub>Every window is furniture. Never helpful.</sub></td>
</tr>
<tr>
<td align="center" width="25%"><img src="./docs/readme/jotaro-kujo-react.gif" height="96" alt="Jotaro Kujo" /><br><b><a href="./characters/jotaro-kujo/personality.txt">Jotaro Kujo</a></b><br><sub>Terse, perpetually bored, tougher than he lets on.</sub></td>
<td align="center" width="25%"><img src="./docs/readme/nim-sleep.gif" height="96" alt="Nim" /><br><b><a href="./characters/nim/personality.txt">Nim</a></b><br><sub>Sleeps eleven hours a day. Soft-spoken.</sub></td>
<td align="center" width="25%"><img src="./docs/readme/timber-wolf-walk.gif" height="96" alt="Timber Wolf" /><br><b><a href="./characters/timber-wolf/personality.txt">Timber Wolf</a></b><br><sub>Patrol mech. Clan warriors don't waste words.</sub></td>
<td align="center" width="25%"><img src="./docs/readme/trump-wave.gif" height="96" alt="Trump" /><br><b><a href="./characters/trump/personality.txt">Trump</a></b><br><sub>The desktop is his rally. Bombastic.</sub></td>
</tr>
<tr>
<td align="center" colspan="2"><img src="./docs/readme/rubber-duck-talk.gif" height="96" alt="Rubber Duck" /><br><b><a href="./characters/rubber-duck/personality.txt">Rubber Duck</a></b><br><sub>Patient listener. One small question at a time.</sub></td>
<td align="center" colspan="2"><img src="./docs/readme/tux-recover-card.gif" height="96" alt="Tux" /><br><b><a href="./characters/tux/personality.txt">Tux</a></b><br><sub>Cozy penguin. Small commands and a flipper salute.</sub></td>
</tr>
<tr>
<td align="center" colspan="4"><img src="./docs/readme/tuxedo-bean-review.gif" height="96" alt="Tuxedo Bean" /><br><b><a href="./characters/tuxedo-bean/personality.txt">Tuxedo Bean</a></b><br><sub>Aloof tuxedo cat. Chases the cursor, then naps.</sub></td>
</tr>
</table>

See them all in the [Character Gallery](https://omesser.github.io/fidget/characters.html).

<p align="center">
<img src="./docs/readme/rubber-duck-import.gif" width="480" alt="Settings imports a Rubber Duck character ZIP, and Rubber Duck replaces Buddy Bot on the desktop" /><br>
<b>Bring your own character</b><br>
<sub>Import a character ZIP in Settings, and Rubber Duck takes Buddy Bot's place.</sub>
</p>

### Trump takes the stage

https://github.com/user-attachments/assets/31bf24c7-7fe7-43d0-92d7-a4a3bd6d4c11

A character is a package of art, a personality, and settings. [DEVELOPMENT.md](./docs/DEVELOPMENT.md#character-packages) describes the format, which is still changing.

## Get it

Fidget runs on macOS (Apple Silicon), Linux (x86_64) and Windows (x86_64). Download it from the [latest Release](https://github.com/omesser/fidget/releases/latest). The builds aren't signed yet, so your OS warns you the first time you open Fidget.

### macOS

On Apple Silicon with [Homebrew](https://brew.sh):

```sh
brew install --cask omesser/fidget/fidget
```

This adds the [omesser/homebrew-fidget](https://github.com/omesser/homebrew-fidget) tap and installs Fidget.app. To update, run `brew update` and `brew upgrade --cask fidget`.

Or download `Fidget_<version>_aarch64.dmg` from the [latest Release](https://github.com/omesser/fidget/releases/latest), drag Fidget.app from the disk image into Applications, and open it. Close the Gatekeeper warning, then go to System Settings → Privacy & Security and click Open Anyway.

macOS may block `/Applications/Fidget.app` after you install it with Homebrew or a download. Removing its quarantine attribute skips a macOS security check. Run the command at your own risk, and never on an app you don't trust. Fidget is open source, so you can read its code, but that alone doesn't verify the app you downloaded. To remove the quarantine attribute, run:

```sh
xattr -d com.apple.quarantine /Applications/Fidget.app
```

### Linux

Download `Fidget_<version>_amd64.AppImage` or `Fidget_<version>_amd64.deb` from the [latest Release](https://github.com/omesser/fidget/releases/latest), then run the commands from the folder you saved it in.

The AppImage runs without installing and bundles its own WebKitGTK. It needs FUSE, which most desktop installs have (`fuse3` on Debian and Ubuntu):

```sh
chmod +x Fidget_*_amd64.AppImage
./Fidget_*_amd64.AppImage
```

Without FUSE, run it as `./Fidget_*_amd64.AppImage --appimage-extract-and-run`.

The `.deb` is for Debian and Ubuntu, and needs no FUSE. apt installs the WebKitGTK and tray libraries it depends on:

```sh
sudo apt install ./Fidget_*_amd64.deb
fidget
```

After that, Fidget is in your app menu. To uninstall it, run `sudo apt remove fidget`.

On X11 or XWayland, which most Linux desktops use, your fidget can perch on windows and screen edges. On a pure Wayland session without an X server, it can only use screen edges. [DEVELOPMENT.md](./docs/DEVELOPMENT.md#linux-dependencies) lists the Linux packages and the AppImage's FUSE dependency.

### Windows

Download `Fidget_<version>_x64-setup.exe` from the [latest Release](https://github.com/omesser/fidget/releases/latest) and run it. SmartScreen warns about the unsigned installer, so choose More info, then Run anyway. The installer doesn't need admin rights. It installs Fidget for your user in `%LOCALAPPDATA%\Fidget`, adds it to the Start menu, and downloads WebView2 if Windows doesn't have it. To uninstall, go to Settings → Apps.

### From source

Clone and run from the repo root (macOS, Linux, Windows):

```sh
git clone https://github.com/omesser/fidget.git fidget
cd fidget
cargo run -p fidget
```

To override Settings during development or in CI, set these optional environment variables:

```sh
# Optional. Overrides Settings → AI → AI source.
FIDGET_HARNESS=claude cargo run -p fidget

# Optional. Overrides Settings → Character.
# Any of: buddy-bot (default), black-mage, bmo, cat, jotaro-kujo, nim, rubber-duck, timber-wolf, trump, tux, tuxedo-bean
FIDGET_CHARACTER=nim cargo run -p fidget
```

[harness.md](./docs/harness.md#director-environment) lists every variable, including `FIDGET_DIRECTOR_*`.

### First run

<p align="center">
<img src="./docs/readme/settings-switch-character.gif" width="480" alt="Right-click menu opens Settings, and the Character tab switches Buddy Bot to Cat" /><br>
<b>Switch between characters</b><br>
<sub>Right-click, open Settings, and trade Buddy Bot for Cat in the Character tab.</sub>
</p>

Fidget works offline, with no API key. Until you connect an AI, it picks idle Behaviors from the character's built-in weights.

Right-click the fidget, or click the tray icon, and choose Settings….

In Settings → Character, pick a character. Buddy Bot is the default, and the rest are in [Characters](#characters).

In Settings → AI, choose who answers. Under AI source, pick `Harness · claude` or another name from [Harness support](#harness-support). The Harness uses its own sign-in. To choose its model, fill in Model under Harness, or leave it blank to keep the Harness's default. To use a Model API instead, pick Model API in AI source, then fill in Base URL, Model, and API key under Model / API. Presets fill in the Base URL for OpenAI, Anthropic, xAI, and Ollama, and you can type any other OpenAI-compatible endpoint into Base URL. Click Apply to save.

[DEVELOPMENT.md](./docs/DEVELOPMENT.md#character-packages) covers character packages. Unsigned builds can trigger extra keychain prompts, and [harness.md](./docs/harness.md#settings-and-keyring) explains them.

## Interact

<table>
<tr>
<td align="center" valign="bottom" width="50%"><img src="./docs/readme/buddy-bot-react.gif" width="144" alt="Buddy Bot react" /><br><b>Poke</b><br><sub>Click once and Buddy Bot jumps, then goes back to what it was doing.</sub></td>
<td align="center" valign="bottom" width="50%"><img src="./docs/readme/buddy-bot-throw.gif" width="400" alt="Buddy Bot is picked up, thrown in an arc, and lands on an editor window" /><br><b>Throw</b><br><sub>Grab it, throw it, and it flies across the screen and lands on your editor.</sub></td>
</tr>
</table>

- **Poke:** Click once. It reacts, then goes back to what it was doing.
- **Summon:** Double-click to open a chat window for that fidget.
- **Pick up:** Click and drag. The spot you grabbed stays under your pointer.
- **Throw:** Let go while you're still moving. It flies in an arc and lands.
- **Perch:** Let it settle on the top edge of a window. Drag slowly to ride along, or fling to drop it.
- **Possess:** Take over the keyboard and drive it yourself ([Possess it](#possess-it)).
- **Hide:** Press Control-Option-Command-B to hide or show it right away. You can change the hotkey in Settings.
- **Fullscreen:** It fades out when an app goes fullscreen, and comes back when you leave fullscreen.

### Possess it

Drive your fidget with the keyboard, like a platform game on your desktop. Choose **Possess** from the menu. Space charges a jump. If you click somewhere else, it pauses until you click Focus. Press Escape to let go. The Director only learns that it was possessed and released, not about what happened during possession, so it comes to, dazed.

<table>
<tr>
<td align="center" valign="bottom" width="50%"><img src="./docs/readme/buddy-bot-possess.gif" width="400" alt="A ghost swoops into Buddy Bot; he walks along a window, charges a jump, and lands on the next; the ghost leaves" /><br><b>Drive it</b><br><sub>A ghost takes over Buddy Bot. He walks along a window, charges a jump, and lands on the next one.</sub></td>
<td align="center" valign="bottom" width="50%"><a href="./docs/readme/possession-bindings.png"><img src="./docs/readme/possession-bindings.png" width="240" alt="The Possession bindings card, headed Manually drive the fidget on your screen, listing walk, climb, drop, jump, and Buddy Bot's animation digits, with Release and Focused buttons" /></a><br><b>The bindings</b><br><sub>The keys, plus Focus for when another window has the keyboard. Click to enlarge.</sub></td>
</tr>
</table>

### Talk to it

For a quick word, rest your pointer on a fidget. A small "talk to me" field
opens above it. Type a line and press Enter, and the answer shows up in a speech
bubble over its head.

<table>
<tr>
<td align="center" valign="bottom" width="50%"><img src="./docs/readme/quick-message.png" width="320" alt="Tux with the quick-message field open above him, reading talk to me" /><br><b>The quick message</b><br><sub>Rest your pointer on a fidget and a "talk to me" field opens above it.</sub></td>
<td align="center" valign="bottom" width="50%"><img src="./docs/readme/black-mage-forecast.gif" width="400" alt="Told about three meetings and a dentist, Black Mage answers in a speech bubble that types out: Overcast. Three meetings. Dentist later. Chance of fireball: high." /><br><b>The speech bubble</b><br><sub>Black Mage, with the Forecast Instance Prompt, hears about your day and answers in a speech bubble.</sub></td>
</tr>
</table>

For a longer talk, double-click a fidget to open its chat window. Your messages
go into the same conversation that decides what it does on your desktop, so it
answers with words and a Behavior, not only text. Its replies show in the chat
and in the speech bubble. Things it says on its own show up here too, labeled
with what it was reacting to.

<table>
<tr>
<td align="center" valign="bottom" width="50%"><img src="./docs/readme/buddy-bot-chat.gif" width="400" alt="Double-clicking Buddy Bot opens its chat; asked for its best dance move, it answers in the chat and a speech bubble" /><br><b>Ask it anything</b><br><sub>Double-click to chat. Ask for its best dance move, and it answers in the chat and in a speech bubble.</sub></td>
<td align="center" valign="bottom" width="50%"><a href="./docs/readme/chat-surface.png"><img src="./docs/readme/chat-surface.png" width="240" alt="The chat surface: a line labelled WHEN SUMMONED, a typed question, and BMO's answer, over a status bar naming the Behavior, State and next wake" /></a><br><b>Inside the chat</b><br><sub>A line it said on its own, your question, BMO's answer, and a status bar showing what it's up to. Click to enlarge.</sub></td>
</tr>
</table>

The bar at the bottom shows what the fidget is doing and when it will next
think. Click Advanced to see more: Behavior, Primitive, Animation, State,
Facing, and the Director's countdown. To get answers, connect an AI as
described in [Get it](#get-it).

### Give it an Instance Prompt

An Instance Prompt is your own instructions for one fidget, added on top of its character's personality. To write one, double-click the fidget, open the **Prompt** tab, and type in the **Your own layer** box. Paste one of the examples below and change it however you like. Saving starts a new conversation. If you switch the fidget to another character, its Instance Prompt stays.

The examples below need:

- **An AI:** Connect a [Harness](#harness-support) or a Model API. Three of the four examples need nothing else.
- **Permission to read window names:** Only the theatre critic example needs it. Turn on **Window and application names** in Settings → Privacy. Fidget then reads app names and window titles only, never pixels, and it [never takes screenshots](#computer-use).

| Paste and edit | What happens |
|---|---|
| `When I throw you, react like you just pulled off your own movie stunt.` | Throw it across the screen and it brags about the landing like it's a movie stunt. |
| `When I tell you what I'm eating, review it like a food critic, in one dramatic line.` | Tell it what you're eating in the chat and it reviews the dish in one line. |
| `You're a theatre critic. When you're perched on a window, review that app in one dramatic line.` | Perch it on a window and it reviews the app it's standing on. |
| `When I tell you how my day's going, give it as a weather report.` | Tell it how your day is going and it answers with a forecast. |

<p align="center">
<img src="./docs/readme/buddy-bot-instance-prompt.gif" width="480" alt="The movie-stunt Instance Prompt is saved in the Prompt tab, then Buddy Bot is thrown and calls out its mid-air stunt" /><br>
<b>Give it a stunt to brag about</b><br>
<sub>Save the movie-stunt Instance Prompt, throw Buddy Bot, and it calls out its own mid-air stunt.</sub>
</p>

### Keep your computer awake

Click the coffee cup in the chat header, or choose **Caffeinate** from the menu.
Your computer stays awake until you turn it off or quit Fidget. Your agent can
turn it on too, with Fidget's `caffeinate` tool. Chat says when it's on and what
it keeps awake.

<p align="center">
<img src="./docs/readme/caffeinate-chat.png" width="280" alt="Buddy Bot's chat with the coffee cup lit and labelled caffeinated in the header, and a line reading Caffeinate on: keeping your Mac awake" /><br>
<b>Caffeinated</b><br>
<sub>The cup lights up in the chat header, and Chat says what it keeps awake.</sub>
</p>

Settings → Caffeinate picks what to keep awake: the display, idle sleep, and the
system. macOS adds the disk. Every option is on by default.

- **macOS:** Fidget runs Apple's `caffeinate` command, `caffeinate -dims` with every option on.
- **Linux:** Fidget takes a systemd-logind or elogind inhibitor, and asks the desktop's screen saver to stay off. If none of systemd-logind, elogind, or a desktop screen saver service answers, the cup is disabled and says why.
- **Windows:** Fidget sets display and system power requests, the same way a video player keeps the screen on. `powercfg /requests` lists them under `fidget.exe`.

If Fidget crashes or you force it to quit, your computer goes back to sleeping
normally. Nothing is left holding it awake.

## How it works

Fidget is a pet first. Everything it does on screen runs on your machine, with no AI. Connect an AI, and it can talk and steer what it does next.

```mermaid
flowchart LR
  subgraph always["Always on. No AI needed."]
    F["Frame loop"] --> Y(("Your fidget"))
    P["You"] --> Y
  end
  subgraph mind["Optional: the Director"]
    C["Personality"] --> D{"Director"}
    I["Instance Prompt"] --> D
    W["Window titles"] --> D
  end
  D -- "A Behavior" --> Y
  D -- "A line" --> Y
  H["Your agent"] -.->|"Fidget attaches to your agent over ACP on stdio"| D
  D -.->|"Your agent calls back into Fidget over MCP"| H
```

### Always on. No AI needed.

- **Frame loop:** Walking, falling, landing, and perching, every frame, on your machine.
- **You:** Poke, throw, drag, and summon.

### Optional: the Director

- **Personality:** Who the character is, in a plain-text file.
- **Instance Prompt:** Your own instructions, added on top.
- **Window titles:** Only if you allow it. Never pixels.
- **Director:** Wakes up every so often and decides what to do next.
- **A Behavior:** Nap, prowl, patrol, and so on.
- **A line:** Something it says, in character.
- **Your agent:** The AI agent you already use. Attach it, and your fidget can talk and use tools.
- **ACP:** Fidget attaches to your agent over ACP on stdio.
- **MCP:** Your agent calls back into Fidget over MCP.

Here's a made-up example of what the Director sees on its first wake and on a later one:

```text
Opening wake
  Personality Prompt: Cat claimed the desktop and treats every window as furniture.
  Instance Prompt: You're a theatre critic. When you're perched on a window, review that app in one dramatic line.
  Behaviors it may propose: nap, prowl, patrol
  This moment: perched on the editor

A later wake
  What just happened: you poked it
  Recent Behaviors: patrol, nap
  Time of day: afternoon
  State: Perched
  Window titles (allowed): README.md - VS Code
```

## Harness support

A Harness is the AI agent you attach, like Claude Code or Codex. What Fidget can do depends on which one you attach.

<table>
<thead>
<tr>
<th align="left" nowrap width="170">Harness</th>
<th align="left">Command</th>
<th align="left">Standing</th>
<th align="left">Memory</th>
</tr>
</thead>
<tbody>
<tr>
<td nowrap width="170"><img src="https://cdn.simpleicons.org/claude" width="14" alt="" />&nbsp;<code>claude</code></td>
<td><code>npx -y @agentclientprotocol/claude-agent-acp@latest</code></td>
<td>Zed's adapter over the Claude Agent SDK. No first-party ACP mode. Fresh and resumed sessions both work.</td>
<td>Yes. Fidget turns it on and off.</td>
</tr>
<tr>
<td nowrap width="170"><picture><source media="(prefers-color-scheme: dark)" srcset="./docs/readme/openai-on-dark.svg" /><img src="./docs/readme/openai-on-light.svg" width="14" alt="" /></picture>&nbsp;<code>codex</code></td>
<td><code>npx -y @agentclientprotocol/codex-acp@latest</code></td>
<td>Zed's adapter (<code>codex-acp</code>). No first-party ACP mode. Fresh and resumed sessions both work.</td>
<td>Yes. Fidget turns it on and off.</td>
</tr>
<tr>
<td nowrap width="170"><img src="https://cdn.simpleicons.org/githubcopilot" width="14" alt="" />&nbsp;<code>copilot</code></td>
<td><code>copilot --acp</code></td>
<td>First-party, GitHub. <code>copilot</code> alone is the interactive TUI. Fresh and resumed sessions both work, tested on copilot 1.0.88 (<a href="https://github.com/omesser/fidget/issues/1016">#1016</a>).</td>
<td>Yes. Your GitHub account setting turns it on. Turning it off in Fidget only stops new memories (the Harness's limit).</td>
</tr>
<tr>
<td nowrap width="170"><img src="https://cdn.simpleicons.org/cursor" width="14" alt="" />&nbsp;<code>cursor-agent</code></td>
<td><code>cursor-agent acp</code></td>
<td>First-party. <code>cursor-agent</code> alone is the interactive TUI. Every attach opens a fresh session, because it advertises no <code>loadSession</code>.</td>
<td>Yes on the grok channel, and Fidget turns it on and off. None on the legacy cursor channel (the Harness's limit).</td>
</tr>
<tr>
<td nowrap width="170"><picture><source media="(prefers-color-scheme: dark)" srcset="./docs/readme/grok-on-dark.svg" /><img src="./docs/readme/grok-on-light.svg" width="14" alt="" /></picture>&nbsp;<code>grok</code></td>
<td><code>grok agent stdio</code></td>
<td>First-party, Grok Build. <code>grok</code> alone is the interactive TUI. Fresh and resumed sessions both work.</td>
<td>Yes. Fidget turns it on and off.</td>
</tr>
<tr>
<td nowrap width="170"><picture><source media="(prefers-color-scheme: dark)" srcset="./docs/readme/goose-on-dark.svg" /><img src="./docs/readme/goose-on-light.svg" width="14" alt="" /></picture>&nbsp;<code>goose</code></td>
<td><code>goose acp</code></td>
<td>First-party, Block. <code>goose</code> alone is the interactive CLI. Fresh and resumed sessions both work, tested on goose 1.51.0.</td>
<td>Yes. Fidget turns it on, but can't override your goose config to turn it off (the Harness's limit).</td>
</tr>
<tr>
<td nowrap width="170"><img src="https://cdn.simpleicons.org/opencode" width="14" alt="" />&nbsp;<code>opencode</code></td>
<td><code>opencode acp</code></td>
<td>First-party. Fresh and resumed sessions both work.</td>
<td>No (the Harness's limit).</td>
</tr>
<tr>
<td nowrap width="170"><img src="./docs/readme/nous.svg" width="14" alt="" />&nbsp;<code>hermes</code></td>
<td><code>hermes acp</code></td>
<td>First-party. Fresh sessions work. If a resume can't restore the session, it opens a new one (<a href="https://github.com/omesser/fidget/issues/448">#448</a>).</td>
<td>Yes, always on. Only your hermes config turns it off (the Harness's limit).</td>
</tr>
<tr>
<td nowrap width="170"><img src="https://cdn.simpleicons.org/pi" width="14" alt="" />&nbsp;<code>pi</code></td>
<td><code>npx -y pi-acp@latest</code></td>
<td>Zed-registry adapter (<code>pi-acp</code>). No first-party ACP. Fresh and resumed sessions both work.</td>
<td>No (the Harness's limit).</td>
</tr>
<tr>
<td nowrap width="170"><img src="https://cdn.simpleicons.org/google" width="14" alt="" />&nbsp;<code>antigravity</code></td>
<td><code>agy_acp_server.par</code> (<code>agy_acp_server.exe</code> on Windows)</td>
<td>First-party, Google's ACP server. <code>agy</code> itself has no ACP mode. Fresh and resumed sessions both work, tested on agy_acp_server 1.2.1 (<a href="https://github.com/omesser/fidget/issues/604">#604</a>).</td>
<td>No (the Harness's limit).</td>
</tr>
<tr>
<td nowrap width="170"><code>muse</code></td>
<td><code>fidget --muse-acp</code> (built in)</td>
<td>Built-in adapter to a local Muse gadget bridge on <code>127.0.0.1:18766</code>. The side-chat <code>session_id</code> is read from <code>muse-bridge.json</code> in the data folder, never compiled in. Chat only for now: the MCP servers handed to the session are ignored, so Fidget's action tools do not reach Muse yet.</td>
<td>Yes, on the Muse side. The conversation lives in the Muse side chat the bridge points at.</td>
</tr>
<tr>
<td nowrap width="170">anything else</td>
<td>as typed, split on whitespace</td>
<td>Any command that speaks ACP on stdio attaches.</td>
<td>Depends on the command.</td>
</tr>
</tbody>
</table>

[docs/harness.md](./docs/harness.md#harness-support) covers which tools each Harness keeps under ACP, how sessions and sign-in work, and setup notes for each Harness.

**Memory** belongs to the Harness, not to Fidget. **Use harness memory** in Settings → AI → Harness is on by default, and Fidget applies it to each Harness the next time it attaches. If a Harness has a memory switch, this setting overrides your own Harness config, whether you turn it on or off. [docs/harness.md](./docs/harness.md#memory) lists the flags and where they come from.

### Harness ↔ MCP

Fidget attaches to a Harness over ACP on stdio. The Harness calls back over MCP, using the transport in the [MCP transport column](./docs/harness.md#harness-support). [harness.md](./docs/harness.md#mcp-server) has the details.

Fidget serves **ten tools**, defined in `crates/core/src/dispatch.rs`. The opening turn of the Character Prompt tells the model to use its tools without naming them, so this table is the only list (#917). There is no tool for speaking. A Character speaks only in its reply (ADR-0040).

| Tool | Category | What it does |
|---|---|---|
| `play_behavior` | Expression | Play a named Behavior. Pass `direction` (`left` or `right`) to aim a walk, instead of keeping its last heading |
| `move` | Expression | Walk a Character Instance left or right, by a distance or for a time, or to a spot from `whereabouts`. Returns right away with whether the walk started, or why not |
| `list_windows` | Sensing | List visible windows with their bounds, and their names if you consented |
| `describe_screen` | Sensing | Describe the screen. In v1, this is window metadata only |
| `list_instances` | Identity | List Character Instances: id, name, and the three Character Prompt layers |
| `whereabouts` | Placement | Which display each Instance is on, the other displays, and where its feet are on that display. Each display includes its name when the platform has one, its origin, and its size, in logical points |
| `caffeinate` | Power | Keep the computer awake until turned off or Fidget quits, and say what keeps it awake |
| `next_wake` | Availability | Read or set when the Instance next wakes on its own, as an ISO 8601 date and time, 1 minute to 24 hours ahead. Answers in local time with its UTC offset. Talking to the Character resets the wait to its starting value |
| `do_not_disturb` | Availability | Read or set the Instance's Do Not Disturb, like its context menu does |
| `away` | Availability | Read or set Go away and Come back for every Instance, like the context menu does |

Every tool takes an optional `instance_id`. Each Character Instance has its own Harness session, and that session's opening turn names its id, so `play_behavior` lands on the Instance whose session called it. Fidget refuses an id that no running Instance has.

Fidget also serves **two read-only resources** (`resources/list`, `resources/read`; no write, no subscribe):

| URI | What it is |
|---|---|
| `fidget://windows` | Visible windows, frontmost first, with the owning application and the title. Empty without the window-names consent, which covers both (ADR-0032). Excludes the same applications as `list_windows`. |
| `fidget://action-log` | The current Action Log file only, not the rotated older files. If the file is large, Fidget returns its tail, cut at whole JSONL lines. |

Fidget serves no mouse, keyboard, or Executor tools (ADR-0003). It can't click, type, or send input events, by design.

### Computer use

Fidget never reads screen pixels. It only reads window metadata from the OS. Window bounds and idle time need no permission. The owning application, the title, and the frontmost app need one consent ([ADR-0032](./docs/adr/0032-one-consent-for-titles-and-application-names.md)). So `describe_screen` describes the window layout, not what's on screen. If you decline, your fidget still knows where the windows are, but not what they are. Fidget takes no screenshots, runs no OCR, and has no vision model for your desktop. The "Appear in screenshots and screen shares" setting is about something else: whether the *sprite* shows up in screenshots you take.

These limits apply to Fidget's own code, not to the agent you attach. Your agent can still see and control your desktop if the Harness has computer use built in, or if you attach a computer-use MCP server to the Harness. That never goes through Fidget, whose MCP server sends no input events.

[cua-driver](https://github.com/trycua/cua) (MIT; macOS, Windows, Linux) works with every Harness above, attached over stdio MCP. [The cua-driver guide](./docs/computer-use.md) covers the install for each OS, the permission each OS grants, the config for each Harness, and a way to check that your agent can see the tools. Think before you attach it. It controls your real desktop, with everything you're signed in to. The process that runs the driver picks its permission mode, not the agent that asks. Some Harnesses have their own computer use instead. The [Capture decision note](./docs/research/capture-drop-and-harness-cu-path.md) has a table per Harness and lists other drivers.

## Platform support

What works today on each OS.

| Capability | macOS | Linux | Windows |
|---|---|---|---|
| Overlay that never takes focus | yes | yes | yes |
| Click-through off the sprite | yes | yes | yes |
| Grab, Throw and Poke | yes | yes | yes |
| Perch on window edges | yes | yes | yes |
| Dock or panel as a Perch | yes | degraded¹ | degraded² |
| Fade out for a fullscreen app | yes | degraded⁵ | degraded³ |
| Capturable; opt-out in settings | yes | degraded⁴ | yes |
| Settings window | yes | yes | yes |

- `yes`: works.
- `degraded`: works in a reduced form. This is a supported mode, not an error.

Notes on the degraded cells:

1. **Linux desktop panels:** As on Windows, Fidget finds desktop panels from each display's work area. A bottom panel is the floor, a side panel is a wall, and a top panel is the ceiling. If the window manager publishes no work area per monitor (xfwm4), Fidget ignores desktop panels on displays other than the primary. Tracked in [#1300](https://github.com/omesser/fidget/issues/1300).
2. **Windows Dock/panel:** Fidget reads the taskbar from the work area as a strip across the whole edge, not its exact bounds. Windows has no API like macOS's `CoreDockGetRect`.
3. **Windows fullscreen:** Fidget fades for true fullscreen and for borderless windows that fill the screen. Apps with non-standard fullscreen, or that leave gaps, may not trigger the fade.
4. **Linux Capturable:** Your fidget always shows up in screen captures. Linux has no API to hide a window from capture tools ([ADR-0024](./docs/adr/0024-capturable-by-default.md)).
5. **Linux fullscreen:** On X11, every app works. On XWayland under Mutter or KWin, native Wayland apps going fullscreen don't trigger the fade or move, but XWayland apps still do. On pure Wayland without XWayland, nothing triggers the fade or move, because there are no XWayland apps and native Wayland apps don't trigger it ([#1369](https://github.com/omesser/fidget/issues/1369), [#1360](https://github.com/omesser/fidget/issues/1360)).

The full investigation is in [`docs/research/platform-support-degraded-cells.md`](./docs/research/platform-support-degraded-cells.md).

Linux is fully supported on normal desktops (X11 or XWayland under GNOME or KDE). On the rare pure Wayland session without an X server, your fidget only uses screen edges, with no window Perches, Grab, Throw, or fullscreen fade. See [DEVELOPMENT.md](./docs/DEVELOPMENT.md).

## FAQ

### Do I need an AI account?

No. Without one, your fidget still walks, naps, perches on windows, and reacts when you poke or throw it. Connect the agent you already use, like Claude Code, Codex or Cursor, or a Model API key, and it starts talking. A local model you serve through Ollama or MLX works too. A Harness gets you the most out of Fidget.

### Does it read my screen?

Fidget doesn't read pixels. It takes no screenshots and runs no OCR. With your permission, it reads only [window titles and app names](#computer-use), so its reactions fit what you're doing. Without your permission, it still knows where windows are, just not what they are. An agentic Harness like Claude Code or Hermes is different. Your permissions and plugins there decide what it can do, and that can include computer use and taking screenshots. That's powerful and risky, so Fidget leaves it to the Harness on purpose.

### Can it control my computer?

Fidget itself never clicks or types. It has no mouse or keyboard tools, by design. The agent you attach can still use its own tools, most of the ones it already has in your terminal.

### Will it get in my way while I work?

It shouldn't. It never takes window focus unless you type in the quick-message pill or use the chat, and clicks pass through everywhere except the sprite. It fades out for fullscreen apps, and Control-Option-Command-B hides it right away. On macOS and Windows, a setting also keeps it out of screenshots and screen shares.

### What does it cost?

Fidget is free and MIT licensed. A Harness runs on the subscription you already have, and you manage usage there. A Model API bills your own key with your provider. Left alone, Fidget costs very little, even with an AI connected. It only thinks and talks now and then, and its chatter uses few tokens. When you chat with it or ask it to do things, it uses your AI subscription like any other session.

### Does it work offline?

Yes, for everything except talking. Walking, poking, throwing, sleeping, perching, and every other gesture run on your machine. Only talking needs an AI, and that can be a local model. So whether you pay, and how much, is up to you.

### Which systems does it run on?

macOS on Apple Silicon, Windows on x86_64, and Linux on x86_64. On Linux, it's fully supported on normal X11 or XWayland desktops. Pure Wayland sessions without an X server fall back to screen edges only.

### Is it safe to install?

It's open source, so you can read every line. I take code reviews, security reviews, and updates seriously. The builds aren't signed yet, so macOS and Windows warn you the first time you open Fidget, and the [install steps](#get-it) say what to click. If you'd rather not trust a download, build it from source. If you find a problem, please [open an issue](https://github.com/omesser/fidget/issues).

## Developing

**Want to help?** Bugs, ideas, and PRs are all welcome in [issues](https://github.com/omesser/fidget/issues). Start with [DEVELOPMENT.md](./docs/DEVELOPMENT.md) for toolchains, hooks, verification, writing characters, and imports. To see how Fidget compares to other desktop pets, read [alternatives.md](./docs/research/alternatives.md).

**Design and decisions:**

- [GLOSSARY.md](./GLOSSARY.md): vocabulary
- [DESIGN.md](./DESIGN.md): design decisions. The chat window ships. The [chat mockups](https://omesser.github.io/fidget/chat-mockups.html) are a Dated page, a frozen proposal, not what ships.
- [docs/SPEC.md](./docs/SPEC.md): v1 scope
- [docs/adr/](./docs/adr/): ADRs

## Prior art and attribution

Harness brand marks identify each Harness and belong to their owners. The Grok
logomark is xAI's own file from [their brand guidelines](https://x.ai/legal/brand-guidelines),
used unaltered to refer to Grok, which those guidelines permit and may revoke.
The Nous Research mark (`docs/readme/nous.svg`) identifies the Hermes Harness.
The Codex row uses the OpenAI mark from
[Simple Icons](https://simpleicons.org), kept in the repo because the CDN no
longer serves that slug (CC0, trademark reserved to OpenAI).
`docs/readme/openai-on-light.svg` is that glyph in near-black, and
`docs/readme/openai-on-dark.svg` is the same path in white, so it stays visible
on a dark README. The Goose mark is the Goose icon from
[Lobe Icons](https://github.com/lobehub/lobe-icons) (MIT), split the same way
(`docs/readme/goose-on-light.svg`, `docs/readme/goose-on-dark.svg`). The
trademark stays with Block. Every other mark comes from Simple Icons (CC0, with each
brand's trademark reserved to its owner).

[WindowPet](https://github.com/SeakMengs/WindowPet) (MIT) inspired the Tauri desktop-pet shape. Fidget is a new build, not a fork ([ADR-0001](./docs/adr/0001-greenfield-tauri-not-fork-windowpet.md)). The overlay code is independent. The tray, launch-at-login, and updater follow WindowPet's MIT-licensed patterns.


The Chat window's mind mark, the small brain next to whoever is answering, is
the `brain` glyph from [Font Awesome Free](https://fontawesome.com/) 6.x, used
under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) and inlined as
a path in `src/chat.html`. This is the credit the license asks for.

Character credits are in each Character Package manifest, under `[source]`, and on the [Character Gallery](https://omesser.github.io/fidget/characters.html). In short: Buddy Bot and Nim are this project's own art. Timber Wolf is based, with the creator's permission, on [MekaRamen](https://mekaramen.com/)'s [Sketchfab model](https://sketchfab.com/3d-models/clans-timberwolf-battlemech-74e4d72e0cf3409ba3992cd0d895bc2f). BMO is cut from the [shimejishop BMO pack](https://shimejishop.com/free/bmo-shimeji/). Cat, Jotaro Kujo, Rubber Duck, Trump, Tux, and Tuxedo Bean are cut from [petscodex](https://petscodex.com/) pets. Black Mage is sliced from GigaGuy's sprite sheet on The Spriters Resource. A package is a personality, a manifest, and art. The personality and the manifest, which holds the animations, Behaviors, and Director and cursor tuning, are this project's work and MIT throughout. The art isn't always ours. Some characters adapt art that declares no license, and each manifest names what it adapts and whose IP the character is.

## License

MIT.
