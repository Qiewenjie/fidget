
// The webview draws the Characters and owns none of their state. Each tick the
// Rust side sends every Instance's placement; this keeps the two most recent
// per Instance to interpolate between, and drops an id that stops arriving.
import { arrived, interpolate, onDisplay } from "./interpolate.js";
import {
  createBubbleMachine,
  wrapText,
  placeBubble,
  readableBubbleRect,
} from "./bubble.js";
import { mountChatAppearance } from "./chat-appearance.js";
import { applyChatUiClass } from "./chat-ui-class.js";
import { createCueMachine, cueAnchor, cueIo } from "./cue.js";
import { possessionEdge } from "./possession-keys.js";
import {
  chargeFill,
  draggedTo,
  paintPossession,
  placePossession,
  possessionBounds,
  possessionCard,
  possessionRects,
  wirePossessionCard,
} from "./possession-card.js";
import {
  CONNECT_HINT,
  applyQuickMessageGate,
  createDraftReporter,
  createQuickMessage,
  crossedDrag,
  focusAfterForeground,
  placeQuickMessage,
  quickMessageMirror,
  windowBlurred,
} from "./quick-message.js";

const stage = document.getElementById("stage");

// Whether this overlay can take a click that is not the art. The Shell answers,
// per platform lane, because it is the side that knows. False until `start`
// asks, which is the safe way to be wrong.
let clickableOffArt = false;
// True while any sprite on this overlay is possessed, paused or not.
let possessed = false;

// Every Character's art as data: URLs, keyed by Character name and fetched
// once. Art, not state, and one entry however many Instances draw from it.
let characters = {};

// A press on the pet, measured from pointerdown. The composer never arms
// this: a drag in the field is a selection, and it must not grab the pet.
let petDrag = null;

// Latch for the entire gesture: true from pointerdown on sprite through
// pointerup/cancel. Stays true even after petDrag clears on threshold cross.
let gestureActive = false;
// The pill's dwell in ms, from the latest frame, so a Settings change lands on the next hover.
let hoverDelayMs;
// The shell's usable area for this overlay, in overlay coordinates. Absent
// until the first frame, and then the card is inset from the menu bar.
let workArea = null;

const views = new Map();

function currentDisplayBounds() {
  return { x: 0, y: 0, width: window.innerWidth, height: window.innerHeight };
}

// Everything one Instance's sprite needs to be drawn. Per Instance rather than
// shared because two characters speak on their own schedules: one bubble machine
// would hand a line meant for one to whichever drew last.
function createView(id) {
  const sprite = document.createElement("img");
  sprite.className = "sprite";
  sprite.alt = "";
  sprite.dataset.instance = id;

  const bubble = document.createElement("div");
  bubble.className = "bubble";
  bubble.dataset.instance = id;
  const bubbleContent = document.createElement("div");
  bubbleContent.className = "bubble-content";
  const dots = document.createElement("div");
  dots.className = "thinking-dots";
  for (let i = 0; i < 3; i += 1) {
    dots.appendChild(document.createElement("span"));
  }
  // The way out of a line that did not fit. Drawn only when the turn was
  // truncated, and clicked, never implied: opening the Chat surface stays a
  // deliberate act, so nothing here reacts to the line arriving.
  const more = document.createElement("button");
  more.type = "button";
  more.className = "bubble-more";
  more.textContent = "Open chat";
  // The overlay's own pointer listeners report a press to the Engine, which
  // answers a click on the art with a Poke. This press is on a control, not on
  // the Character, so it stops here.
  const swallow = (event) => event.stopPropagation();
  more.addEventListener("pointerdown", swallow);
  more.addEventListener("pointerup", swallow);
  more.addEventListener("click", (event) => {
    event.stopPropagation();
    window.__TAURI__.core.invoke("overlay_open_chat", { id }).catch((err) => {
      console.error("overlay_open_chat", err);
    });
  });

  bubble.append(bubbleContent, dots, more);

  // The Instance's cues, in a layer of their own so a dismissed character takes
  // any still playing with it. Last of the three, so a cue sharing the sprite's
  // z-index is drawn over the art it marks rather than under it.
  const cueLayer = document.createElement("div");
  cueLayer.className = "cue-layer";
  cueLayer.dataset.instance = id;

  // All three in one call: a sprite and its bubble are stacked by the z-index
  // written every tick, not by append order, which would put the first-seen
  // Instance at the back and send a reappearing id to the front.
  stage.append(bubble, sprite, cueLayer);
  // A ghost's flight is reported when it is drawn and dropped when it is reaped.
  new MutationObserver(reportOverlayRects).observe(cueLayer, { childList: true });

  const view = {
    id,
    sprite,
    bubble,
    bubbleContent,
    more,
    cueLayer,
    // Where "Open chat" and the bubble are, in this overlay's coordinates, or
    // null when not drawn. `reportOverlayRects` sends them across; see there
    // for why the renderer is the one who has to.
    hotspot: null,
    bubbleRect: null,
    // The sprite's top-left the bubble and pill were last placed from. The
    // Shell sweeps their rects from here over the sprite's trail.
    placedFrom: null,
    // The two most recent placements and when each arrived. Drawing one sample
    // behind, interpolated, buys continuous motion (see interpolate.js); the
    // hit-test uses the unlagged position, so it leads the screen by one sample.
    //
    // ponytail: every overlay interpolates on its own clock — its own arrival
    // times and its own frame phase — so the two halves of a sprite on a seam
    // can round a point apart while it is moving. At rest they cannot, there
    // being nothing to interpolate. The upgrade is to carry the Engine's own
    // timestamp on the frame and solve for it, which needs a per-webview offset
    // between that clock and `performance.now()`; worth it if README item 19
    // ever shows a shimmer at the seam under a drag.
    previous: null,
    latest: null,
    // The last placement heard, serialized. A resend repeats it byte for byte
    // so a late listener hears `visible`; one already heard has nothing to draw.
    told: null,
    // Which frame and size were last written to the element. Only the transform
    // changes per display frame; writing the same src sixty times a second
    // would ask the loader for art it already has.
    drawn: null,
    // Which Character's art this view is drawing, so a change of art also
    // changes how it is filtered when scaled.
    character: null,
  };

  function spriteRect() {
    return {
      x: view.latest.x,
      y: view.latest.y,
      width: view.latest.width,
      height: view.latest.height,
    };
  }

  // One element in one of two modes makes bubble.js's rule (the speech mode and the
  // indicator never coincide) true of the pixels. Only opacity gates it: an exit
  // timed by `fade_ms`, the Character's presence fade, kept dismissed bubbles up.
  function show(mode) {
    bubble.dataset.mode = mode;
    bubble.classList.add("visible");
    view.quickMachine?.setBubble(true);
    positionBubble(view, spriteRect(), currentDisplayBounds());
    // Place now. Idle overlays may not paint after arm(), and a departed
    // bubble must not leave the quick-message at a stale top.
    if (view.quickMachine?.visible) positionQuick(view, spriteRect());
    arm();
  }

  function hide() {
    bubble.classList.remove("visible");
    view.quickMachine?.setBubble(false);
    view.hotspot = null;
    view.bubbleRect = null;
    reportOverlayRects();
    if (view.quickMachine?.visible) positionQuick(view, spriteRect());
    arm();
  }

  // Anchored when the cue fires rather than followed afterwards: a cue is a
  // burst where the gesture landed, and the sprite it marks may be halfway to
  // the cursor before it fades.
  view.cues = createCueMachine(cueIo(cueLayer, () => cueAnchor(view.latest), sprite));

  view.bubbles = createBubbleMachine({
    showSpeech(text, cutOff) {
      const canvas = document.createElement("canvas");
      const ctx = canvas.getContext("2d");
      ctx.font = "14px system-ui, sans-serif";
      const { lines, truncated } = wrapText(text, 260, ctx.measureText.bind(ctx));
      view.bubbleContent.textContent = lines.join("\n");
      more.textContent = "Open chat";
      bubble.removeAttribute("data-ask");
      // Set before `show`, which measures the bubble to place it: the control
      // is part of what it measures.
      bubble.toggleAttribute("data-more", truncated && clickableOffArt);
      show("speech");
      traceBubble(`showSpeech instance=${id}`);
    },
    // The question waiting in Chat. The last word is the control;
    // where the overlay cannot take that click it is plain text, and Summon
    // still opens Chat.
    showAsk() {
      view.bubbleContent.textContent = clickableOffArt
        ? "Question for you in the "
        : "Question for you in the chat";
      more.textContent = "chat";
      bubble.setAttribute("data-ask", "");
      bubble.toggleAttribute("data-more", clickableOffArt);
      show("speech");
      traceBubble(`showAsk instance=${id}`);
    },
    hideSpeech() {
      hide();
      traceBubble(`hideSpeech instance=${id}`);
    },
    showThinking() {
      // The same box in the other mode. main.css hides the control outside
      // the speech mode, so the attribute left over from the last line draws nothing.
      show("thinking");
      traceBubble(`showThinking instance=${id}`);
    },
    hideThinking() {
      hide();
      traceBubble(`hideThinking instance=${id}`);
    },
  });

  attachQuickMessage(view, id);
  return view;
}

function positionBubble(view, spriteRect, displayBounds) {
  const bubbleSize = { width: view.bubble.offsetWidth, height: view.bubble.offsetHeight };
  const pos = placeBubble(spriteRect, bubbleSize, displayBounds);
  view.bubble.style.left = `${pos.x}px`;
  view.bubble.style.top = `${pos.y}px`;
  view.bubble.style.setProperty("--tail-offset", `${pos.tailOffset}px`);
  view.bubble.classList.toggle("inverted", pos.inverted);

  // `clientLeft`/`clientTop` are the bubble's 2px ring; without them the rect
  // sits 2px up and left and an 18px target's bottom rows click through. The
  // attribute first spares a layout; zero width catches a CSS-hidden control.
  view.hotspot = view.bubble.hasAttribute("data-more") && view.more.offsetWidth
    ? [
        Math.round(pos.x) + view.bubble.clientLeft + view.more.offsetLeft,
        Math.round(pos.y) + view.bubble.clientTop + view.more.offsetTop,
        view.more.offsetWidth,
        view.more.offsetHeight,
      ]
    : null;
  view.bubbleRect = readableBubbleRect(view.bubble, pos);
  view.placedFrom = [Math.round(spriteRect.x), Math.round(spriteRect.y)];
  reportOverlayRects();
}

function speechRect(view) {
  if (!view.bubble.classList.contains("visible")) return null;
  // Dots sit in this same box, so the pill has to step clear of them too.
  // A fading box is the Character leaving, which dismisses the pill.
  const opacity = parseFloat(view.bubble.style.opacity);
  if (opacity < 1 && !isNaN(opacity)) return null;
  return {
    x: parseFloat(view.bubble.style.left) || 0,
    y: parseFloat(view.bubble.style.top) || 0,
    width: view.bubble.offsetWidth,
    height: view.bubble.offsetHeight,
  };
}

const CHARGE_BAR_PX = 8;
const POSSESSION_GAP_PX = 8;

function chargeRectFor(fill, placed) {
  if (fill == null) return null;
  return [placed.bar.x, placed.bar.y, placed.bar.width, placed.bar.height];
}

function positionPossession(view, latest) {
  const model = possessionCard({
    possessed: Boolean(latest.possessed),
    paused: Boolean(latest.paused),
    digits: latest.digits,
  });
  const fill = chargeFill(latest.charge);
  const rebuilt = paintPossession(view.card, view.bar, model, fill);
  if (!model) {
    view.cardSize = null;
    view.possessionRect = null;
    view.chargeRect = null;
    view.possessionSeat = null;
    view.cardAt = null;
    view.cardFrom = null;
    reportOverlayRects();
    return;
  }
  const bounds = possessionBounds(workArea, currentDisplayBounds());
  const seat = view.possessionSeat;
  const sameSeat =
    seat &&
    seat.x === bounds.x &&
    seat.y === bounds.y &&
    seat.width === bounds.width &&
    seat.height === bounds.height &&
    seat.paused === model.paused &&
    seat.at === view.cardAt;
  // Skip the measure: a charge tick only widens the fill. Still publish the
  // bar. Windows clips to the reported region, so a bar that appears after
  // the card is seated stays invisible until its rect is sent.
  if (!rebuilt && sameSeat && view.cardSize?.width) {
    const placed = placePossession(view.cardSize, CHARGE_BAR_PX, POSSESSION_GAP_PX, bounds, view.cardAt);
    view.chargeRect = chargeRectFor(fill, placed);
    return;
  }
  if (rebuilt || !view.cardSize?.width) {
    view.cardSize = { width: view.card.offsetWidth, height: view.card.offsetHeight };
  }
  const placed = placePossession(view.cardSize, CHARGE_BAR_PX, POSSESSION_GAP_PX, bounds, view.cardAt);
  view.card.style.transform = `translate(${placed.card.x}px, ${placed.card.y}px)`;
  view.bar.style.transform = `translate(${placed.bar.x}px, ${placed.bar.y}px)`;
  view.bar.style.width = `${placed.bar.width}px`;
  view.possessionSeat = {
    x: bounds.x,
    y: bounds.y,
    width: bounds.width,
    height: bounds.height,
    paused: model.paused,
    at: view.cardAt,
  };
  view.possessionRect = [placed.card.x, placed.card.y, view.cardSize.width, view.cardSize.height];
  view.chargeRect = chargeRectFor(fill, placed);
  reportOverlayRects();
  traceBubble(`possession card at (${placed.card.x},${placed.card.y}) ${view.cardSize.width}x${view.cardSize.height} paused=${model.paused}`);
}

function positionQuick(view, spriteRect) {
  const size = { width: view.quick.offsetWidth, height: view.quick.offsetHeight };
  const pos = placeQuickMessage(spriteRect, size, currentDisplayBounds(), speechRect(view));
  view.quick.style.left = `${pos.x}px`;
  view.quick.style.top = `${pos.y}px`;
  view.quick.classList.toggle("inverted", pos.inverted);
  view.placedFrom = [Math.round(spriteRect.x), Math.round(spriteRect.y)];
  view.quickHotspot =
    clickableOffArt && size.width > 0 && size.height > 0
      ? [Math.round(pos.x), Math.round(pos.y), size.width, size.height]
      : null;
}

// Whether this overlay is the foreground window, from the Shell. False when
// it cannot say, so a blur then closes an empty pill as before.
function overlayHasForeground() {
  return window.__TAURI__.core.invoke("overlay_has_foreground").catch(() => false);
}

// FIDGET_TRACE_BUBBLE: the Shell prints it to stderr only when the flag is on.
function traceBubble(message) {
  const label = window.__TAURI__.webviewWindow.getCurrentWebviewWindow().label;
  window.__TAURI__.core.invoke("overlay_trace_bubble", { label, message }).catch(() => {});
}

let reportedComposing = null;
const drafts = createDraftReporter(window.__TAURI__.core.invoke);

function reportDraft(view) {
  drafts.sync(view.id, view.quickMachine);
}

// A newer opening, from the command or from `chat-opening`, wins. The pill
// stays frozen until one says chat can answer.
function paintQuickGate(view, opening) {
  applyQuickMessageGate(view.quickGate, opening);
  // setAvailable skips the paint when the bit did not move. The sentence
  // still can, and the mirror has to grow to fit it.
  syncQuick(view);
}

function refreshQuickGate(view, id) {
  const token = (view.gateToken = (view.gateToken ?? 0) + 1);
  window.__TAURI__.core
    .invoke("chat_opening", { instance: id })
    .then((opening) => {
      if (view.gateToken !== token) return;
      paintQuickGate(view, opening);
    })
    .catch((err) => {
      console.error("chat_opening", err);
      if (view.gateToken !== token) return;
      paintQuickGate(view, null);
    });
}

function noteQuickOpening(opening) {
  for (const view of views.values()) {
    if (!view.quickGate) continue;
    view.gateToken = (view.gateToken ?? 0) + 1;
    paintQuickGate(view, opening);
  }
}

function reportComposing() {
  let id = "";
  for (const [viewId, view] of views) {
    if (view.quickMachine.typing) {
      id = viewId;
      break;
    }
  }
  if (id === reportedComposing) return;
  reportedComposing = id;
  window.__TAURI__.core.invoke("overlay_composing", { instance: id }).catch((err) => {
    console.error("overlay_composing", err);
  });
}

function syncQuick(view) {
  const visible = view.quickMachine.visible;
  view.quick.classList.toggle("visible", visible);
  // A disabled field can still hold the caret from the moment it was ready.
  if (
    (!visible || !view.quickMachine.available) &&
    document.activeElement === view.quickField
  ) {
    view.quickField.blur();
  }
  if (view.quickField.value !== view.quickMachine.text) {
    view.quickField.value = view.quickMachine.text;
  }
  view.quickMirror.textContent = quickMessageMirror(
    view.quickField.value,
    view.quickField.placeholder,
    view.quickMachine.available,
  );
  if (view.quickMachine.takeFocus()) {
    focusAfterForeground(
      () => window.__TAURI__.core.invoke("overlay_request_focus"),
      () => view.quickField.focus(),
      () => view.quickMachine.typing,
    );
  }
  reportComposing();
  reportDraft(view);
  if (!visible || !view.latest) {
    view.quickHotspot = null;
    reportOverlayRects();
    arm();
    return;
  }
  positionQuick(view, {
    x: Math.round(view.latest.x),
    y: Math.round(view.latest.y),
    width: view.latest.width,
    height: view.latest.height,
  });
  reportOverlayRects();
  arm();
}

// Possession, Do Not Disturb, the Character leaving the screen, or one tick
// of `aside`. The next hover is the pointer already here, so the pill stays
// down. The first frame only records the mode.
function noteQuickMessageMode(view, sprite, payload) {
  const mode = {
    possessed: Boolean(sprite.possessed),
    dnd: Boolean(payload.do_not_disturb),
    visible: payload.visible !== false,
  };
  const prev = view.mode;
  view.mode = mode;
  const chose =
    payload.aside ||
    (prev &&
      (mode.possessed !== prev.possessed ||
        mode.dnd !== prev.dnd ||
        (prev.visible && !mode.visible)));
  if (chose) view.quickMachine.aside();
}

// The card and its bar are app chrome, so they wear the Chat UI and
// Light/Dark the Shell sends on every frame. Repainted only on a change.
function noteChatUi(view, payload) {
  const key = `${payload.chat_ui}/${payload.chat_appearance}`;
  if (view.chatUiKey === key) return;
  view.chatUiKey = key;
  for (const el of [view.card, view.bar]) applyChatUiClass(el, payload.chat_ui);
  for (const apply of view.chatAppearance) apply(payload.chat_appearance);
}

// Click-through can drop the pointerleave. The next frame still knows the
// cursor is gone, because :hover is clear once the window ignores it.
// Runs before the pill is up too: a leave during the dwell cancels it.
function notePointerLeft(view) {
  if (!gestureActive) {
    // The Shell's hit test, sent only to the pill's overlay: :hover sticks after Chat.
    if (view.latest?.hovered) view.quickMachine.enterSprite();
    else view.quickMachine.leaveSprite();
    if (view.quick.matches(":hover")) view.quickMachine.enterPill();
    else view.quickMachine.leavePill();
  }
}

function attachQuickMessage(view, id) {
  const quick = document.createElement("div");
  quick.className = "bubble quick-message";
  quick.dataset.instance = id;

  const row = document.createElement("div");
  row.className = "quick-message-row";
  const mirror = document.createElement("div");
  mirror.className = "quick-message-mirror";
  mirror.setAttribute("aria-hidden", "true");
  const field = document.createElement("textarea");
  field.className = "quick-message-field";
  field.rows = 1;
  // Same bound the Chat composer declares, which is CHAT_LIMIT.
  field.maxLength = 16000;
  field.disabled = true;
  field.autocomplete = "off";
  // On macOS, WebKit autocorrects a spellchecked field, and its correction
  // panel takes the next Escape for itself, so Escape would not reach the pill.
  field.spellcheck = false;
  field.setAttribute("aria-label", "Quick message");
  // Only where a click off the art lands. Elsewhere the hint stays text.
  // A muted hint whose last words are the control, as the ask bubble does.
  let link = null;
  if (clickableOffArt) {
    link = document.createElement("span");
    link.className = "quick-message-connect";
    link.hidden = true;
    const openChat = document.createElement("button");
    openChat.type = "button";
    openChat.className = "quick-message-open";
    openChat.textContent = "Open chat";
    const swallow = (event) => event.stopPropagation();
    openChat.addEventListener("pointerdown", swallow);
    openChat.addEventListener("pointerup", swallow);
    openChat.addEventListener("click", (event) => {
      event.stopPropagation();
      view.quickMachine.summon();
      window.__TAURI__.core.invoke("overlay_open_chat", { id }).catch((err) => {
        console.error("overlay_open_chat", err);
      });
    });
    link.append(`${CONNECT_HINT} `, openChat);
  }
  const send = document.createElement("button");
  send.type = "button";
  send.className = "quick-message-send";
  send.setAttribute("aria-label", "Send");
  send.disabled = true;
  const icon = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  icon.setAttribute("viewBox", "0 0 12 12");
  icon.setAttribute("aria-hidden", "true");
  const point = document.createElementNS("http://www.w3.org/2000/svg", "path");
  point.setAttribute("d", "M2.2 1.4 L10.2 6 L2.2 10.6 L2.2 7.1 L6.5 6 L2.2 4.9 Z");
  point.setAttribute("fill", "#14171e");
  icon.append(point);
  send.append(icon);
  // Before the field, so the sibling rule in main.css can hide the
  // placeholder that would otherwise draw under the link.
  row.append(mirror, ...(link ? [link] : []), field);
  quick.append(row, send);
  stage.append(quick);

  view.quick = quick;
  view.quickField = field;
  view.quickMirror = mirror;

  const card = document.createElement("div");
  card.className = "possession";
  const bar = document.createElement("div");
  bar.className = "possession-charge";
  const charge = document.createElement("div");
  charge.className = "possession-charge-fill";
  bar.append(charge);
  for (const el of [card, bar]) el.dataset.desktopBlur = "none";
  wirePossessionCard(card, window.__TAURI__.core.invoke, {
    move(dx, dy) {
      const seat = view.possessionSeat;
      if (!view.possessionRect || !seat) return;
      const [x, y] = view.possessionRect;
      view.cardFrom ??= { x, y };
      view.cardAt = draggedTo(view.cardFrom, dx, dy, view.cardSize, seat);
      positionPossession(view, view.latest);
    },
    drop() {
      view.cardFrom = null;
      reportOverlayRects();
    },
  });
  stage.append(card, bar);
  view.card = card;
  view.bar = bar;
  view.chatUiKey = null;
  view.chatAppearance = [card, bar].map((el) => mountChatAppearance(el));
  view.possessionRect = null;
  view.cardAt = null;
  view.cardFrom = null;
  view.chargeRect = null;

  let machine;
  machine = createQuickMessage({
    schedule: (fn, ms) => window.setTimeout(fn, ms),
    clear: (timer) => window.clearTimeout(timer),
    hoverDelay: () => hoverDelayMs,
    // Frozen until the first opening. The fetch below is what thaws it.
    available: false,
    onChange() {
      syncQuick(view);
    },
    send(text) {
      // The dots show on send, not after the opening check comes back.
      view.bubbles.aiTurnStarted();
      const token = (view.gateToken = (view.gateToken ?? 0) + 1);
      window.__TAURI__.core
        .invoke("chat_opening", { instance: id })
        .then((opening) => {
          // A newer opening already painted. Trust that one: this fetch is a
          // stale picture, and the line still goes if that picture can answer.
          if (view.gateToken === token) paintQuickGate(view, opening);
          if (!machine.available) {
            view.bubbles.aiTurnAbandoned();
            machine.restore(text);
            return;
          }
          return window.__TAURI__.core.invoke("chat_send", { instance: id, text, echo: true });
        })
        .catch((err) => {
          view.bubbles.aiTurnAbandoned();
          if (machine.available) machine.restore(text);
          console.error("chat_send", err);
        });
    },
  });
  view.quickMachine = machine;
  view.quickGate = { field, send, link, machine };
  view.quickMirror.textContent = "\u200b";
  paintQuickGate(view, null);
  refreshQuickGate(view, id);

  view.sprite.addEventListener("pointerenter", () => {
    machine.enterSprite();
    refreshQuickGate(view, id);
  });
  view.sprite.addEventListener("pointerleave", () => machine.leaveSprite());
  quick.addEventListener("pointerenter", () => machine.enterPill());
  quick.addEventListener("pointerleave", () => machine.leavePill());
  field.addEventListener("focus", () => machine.focus());
  field.addEventListener("blur", () => machine.blur());
  field.addEventListener("input", () => {
    machine.setText(field.value);
    syncQuick(view);
  });
  field.addEventListener("keydown", (event) => {
    const handled = machine.keydown(event.key, {
      shiftKey: event.shiftKey,
      composing: event.isComposing,
    });
    if (!handled) return;
    event.preventDefault();
    event.stopPropagation();
  });
  send.addEventListener("click", (event) => {
    event.stopPropagation();
    machine.submit();
  });
}

// Tell the Rust side what this overlay draws outside the art. Clicks pass
// through wherever the art is not, so "Open chat" and the pill are clickable;
// Windows' region clips drawing too, so the bubble is reported as well. Only
// the renderer knows where, because the bubble is sized by text measured here.
//
// ponytail: sent whenever a rectangle changes, which while a bubble is up and
// the Character is walking is once a frame. A few hundred bytes an invoke and
// only while a bubble or pill is on screen; if that ever shows up in a profile,
// the upgrade is to send offsets from the sprite once per line and let the
// frame loop follow the sprite itself.
let reportedRects = "";

function reportOverlayRects() {
  const rects = [];
  for (const view of views.values()) {
    // Each rides with its sprite. A rect lands in the Shell a frame or more
    // after it was measured, so Windows keeps it over the sprite's whole trail
    // from where it was placed, not only there.
    const follows = view.placedFrom ? { instance: view.id, at: view.placedFrom } : null;
    const push = (rect, clickable) => rects.push(follows ? { rect, clickable, follows } : { rect, clickable });
    if (view.hotspot) push(view.hotspot, true);
    if (view.quickHotspot) push(view.quickHotspot, true);
    if (view.bubbleRect) push(view.bubbleRect, false);
    // The card stays where it was put. `follows` would sweep its rect along
    // the sprite's trail. Mid-drag the whole usable area takes the pointer, so
    // a drag that outruns the card does not fall through to the desktop.
    const seat = view.possessionSeat;
    const card = view.cardFrom && seat ? [seat.x, seat.y, seat.width, seat.height] : view.possessionRect;
    for (const part of possessionRects(card, view.chargeRect)) {
      rects.push({ rect: part.rect, clickable: part.clickable });
    }
    // Stays put: the ghost flies to where the sprite was when the cue drew.
    for (const cue of view.cueLayer.children) {
      if (cue.flight) rects.push({ rect: cue.flight, clickable: false, see_through: true });
    }
  }
  const serialized = JSON.stringify(rects);
  if (serialized === reportedRects) return;
  reportedRects = serialized;
  window.__TAURI__.core.invoke("overlay_rects", { rects }).catch((err) => {
    console.error("overlay_rects", err);
  });
}

// An Instance that stopped arriving was dismissed. Its elements go with it.
// Dispose while it is still mapped: the composing report scans views, so a
// gone Instance must not leave its caret held.
function removeView(id) {
  const view = views.get(id);
  if (!view) return;
  view.bubbles.hideAllNow();
  view.quickMachine.dispose();
  view.sprite.remove();
  view.bubble.remove();
  view.quick.remove();
  view.card.remove();
  view.bar.remove();
  view.cueLayer.remove();
  views.delete(id);
  // After the view is gone, so a scan cannot still name it. dispose already
  // dropped the caret; this is the report that clears a stale id.
  reportComposing();
  drafts.forget(id);
}

function drawView(view, now) {
  const { latest } = view;
  const at = view.previous ? interpolate(view.previous, latest, now) : latest;
  const spriteX = Math.round(at.x);
  const spriteY = Math.round(at.y);

  // Whole pixels, so an integer-scaled sprite is not resampled onto a fractional
  // grid by the compositor. `mirror` comes from the Shell, not the
  // heading: a Character that draws its own left strip is sent as authored.
  view.sprite.style.transform = `translate(${spriteX}px, ${spriteY}px)`;
  // The possession shake's `rotate` applies after `transform`, so the origin
  // tracks the drawn centre, and the mirror moves to `scale` to pivot there.
  view.sprite.style.transformOrigin = `${spriteX + latest.width / 2}px ${spriteY + latest.height / 2}px`;
  view.sprite.style.scale = `${latest.mirror} 1`;
  view.sprite.dataset.mirror = latest.mirror;

  // Carried on every frame rather than announced on change: a change announced
  // while this file was still fetching its art is a change nobody heard.
  // Rewriting the same values restarts no transition; the hotkey sends zero.
  view.sprite.style.transition = `opacity ${latest.fade_ms}ms linear`;
  view.sprite.style.opacity = latest.visible ? "1" : "0";

  // Character presence uses fade_ms; speech/thinking keep the CSS fade so a
  // line does not inherit a 0ms or multi-second presence transition.
  if (!latest.visible) {
    view.bubble.style.transition = `opacity ${latest.fade_ms}ms linear`;
    view.bubble.style.opacity = "0";
    // A control nobody can see is not one to click, and a fading bubble is
    // still `.visible`, so this is cleared here as well as in `hide`.
    view.hotspot = null;
    view.bubbleRect = null;
    view.possessionRect = null;
    view.chargeRect = null;
    paintPossession(view.card, view.bar, null, null);
    reportOverlayRects();
    if (view.quickMachine.visible) view.quickMachine.dismiss();
    if (latest.fade_ms === 0) {
      view.bubbles.hideAllNow();
    }
  } else {
    view.bubble.style.transition = "";
    view.bubble.style.opacity = "";
  }

  // Bubble decisions before placement so this frame's show/hide is what
  // speechRect and the pill offset see (show/hide also place when idle).
  view.bubbles.frame(latest);

  if (latest.visible) {
    const rect = { x: spriteX, y: spriteY, width: latest.width, height: latest.height };
    if (view.bubble.classList.contains("visible")) {
      positionBubble(view, rect, currentDisplayBounds());
    }
    if (view.quickMachine.visible) {
      positionQuick(view, rect);
    }
    positionPossession(view, latest);
  } else {
    view.possessionRect = null;
    view.chargeRect = null;
    paintPossession(view.card, view.bar, null, null);
  }

  // Frames arrive before the art does. Drawing now would show an art-less box
  // and record it as drawn; the redraw after the character load fills it.
  if (!characters[latest.character]) return;

  const placement = `${latest.character} ${latest.animation}#${latest.frame_index} ${latest.width}x${latest.height}`;
  if (placement === view.drawn) {
    return;
  }
  view.drawn = placement;

  const art = characters[latest.character];
  if (view.character !== latest.character) {
    view.character = latest.character;
    // The Character Manifest's render_mode: smooth art asks the compositor to
    // filter when scaling, where pixel art (main.css's default) must not.
    view.sprite.style.imageRendering = art?.smooth ? "auto" : "";
  }

  const src = art?.art[latest.animation]?.[latest.frame_index];
  if (src) {
    view.sprite.src = src;
    tellDrew(view);
  }
  view.sprite.style.width = `${latest.width}px`;
  view.sprite.style.height = `${latest.height}px`;
  view.sprite.dataset.animation = latest.animation;
  view.sprite.dataset.frameIndex = latest.frame_index;
  view.sprite.style.visibility = "visible";
  const cs = getComputedStyle(view.sprite);
  const r = view.sprite.getBoundingClientRect();
  traceBubble(
    `draw-debug visible=${latest.visible} fade=${latest.fade_ms} opacity=${cs.opacity} ` +
      `visibility=${cs.visibility} rect=${Math.round(r.x)},${Math.round(r.y)} ${Math.round(r.width)}x${Math.round(r.height)} ` +
      `natural=${view.sprite.naturalWidth}x${view.sprite.naturalHeight} complete=${view.sprite.complete} ` +
      `srcLen=${(view.sprite.src || "").length} srcHead=${(view.sprite.src || "").slice(0, 30)} ` +
      `dpr=${window.devicePixelRatio} inner=${window.innerWidth}x${window.innerHeight}`,
  );
}

// The Shell holds a launch sprite's drop until the overlay under it shows its
// spawn pose. Once per view, a frame after its own decode, so the report follows
// that sprite's paint. A failed decode reports too: it is not worth the ceiling.
function tellDrew(view) {
  if (view.toldDrew) return;
  view.toldDrew = true;
  view.sprite
    .decode()
    .catch(() => {})
    .then(() =>
      requestAnimationFrame(() =>
        window.__TAURI__.core.invoke("overlay_drew", { id: view.sprite.dataset.instance }).catch(console.error),
      ),
    );
}

// Armed rather than looping. A looping overlay keeps a CVDisplayLink running
// in the host while the sprite is idle. A new placement arms this again.
// A seam sprite is not work on this display.
let armed = false;

// A pixel would cover what two displays at different scale factors round apart
// at a seam. Eight costs nothing: a sprite that close to the edge straddles it
// and arms both overlays anyway.
const SEAM_MARGIN = 8;

function needsFrame(view) {
  return onDisplay(view.previous, view.latest, currentDisplayBounds(), SEAM_MARGIN);
}

function arm() {
  if (armed) return;
  armed = true;
  requestAnimationFrame(draw);
}

function draw(now) {
  armed = false;
  for (const view of views.values()) {
    if (!view.latest) continue;
    drawView(view, now);
    if (!arrived(view.previous, view.latest, now) && needsFrame(view)) {
      arm();
    }
  }
  reportOverlayRects();
  if (cadence) noteCadence(now);
}

// Null unless FIDGET_TRACE_CADENCE is on. Each display frame as Unix ms, with
// whether it asked for the next one and the two arrivals it drew between, for
// scripts/frame-cadence.mjs. Sent once a second, and only after a frame.
let cadence = null;

function noteCadence(now) {
  // ponytail: the first Instance only, which is all the bench launches.
  const view = views.values().next().value;
  if (!view?.latest) return;
  const origin = performance.timeOrigin;
  cadence.push([
    origin + now,
    armed,
    view.previous ? origin + view.previous.at : null,
    origin + view.latest.at,
  ]);
  if (cadence.length === 1) setTimeout(flushCadence, 1000);
}

function flushCadence() {
  const frames = cadence;
  cadence = [];
  window.__TAURI__.core.invoke("overlay_cadence", { frames }).catch((err) => {
    console.error("overlay_cadence", err);
  });
}

async function start() {
  // One overlay per display, each told every sprite in its own coordinates. A
  // listener with no target is an `Any` listener that tauri hands every emit,
  // so without this each display would draw whichever overlay's frame came last.
  const overlay = window.__TAURI__.webviewWindow.getCurrentWebviewWindow();

  await window.__TAURI__.event.listen(
    "frame",
    ({ payload }) => {
      hoverDelayMs = payload.hover_delay_ms;
      const area = payload.work_area;
      const areaMoved =
        Boolean(area) &&
        (workArea?.x !== area.x ||
          workArea?.y !== area.y ||
          workArea?.width !== area.width ||
          workArea?.height !== area.height);
      if (area && area.width > 0 && area.height > 0) workArea = area;
      const seen = new Set();

      possessed = payload.sprites.some((sprite) => sprite.possessed);

      payload.sprites.forEach((sprite, index) => {
        seen.add(sprite.id);
        let view = views.get(sprite.id);
        if (!view) {
          view = createView(sprite.id);
          views.set(sprite.id, view);
        }

        // Stacked in the order sent, last in front, which is what
        // `input::press_target` picks too. A bubble sits above its own sprite so
        // a line clamped onto the head near a display's top stays readable.
        view.bubble.style.zIndex = `${index * 2 + 1}`;
        view.quick.style.zIndex = `${index * 2 + 2}`;
        view.card.style.zIndex = `${index * 2 + 3}`;
        view.bar.style.zIndex = `${index * 2 + 3}`;
        view.sprite.style.zIndex = `${index * 2}`;
        view.cueLayer.style.zIndex = `${index * 2}`;

        // One overlay owns each Instance's bubble. The Speech bubble hides on its reading
        // timer, not the next frame, so the overlay that lost ownership drops its
        // bubble once, on the change, and keeps the turn so a reply still shows.
        if (!sprite.bubble && view.latest?.bubble !== false) view.bubbles.hideButKeepTurn();

        const placement = {
          ...sprite,
          visible: payload.visible,
          fade_ms: payload.fade_ms,
          // Whether a cue may be heard as well as seen. Settings and Do Not
          // Disturb decide; this only obeys.
          sound: payload.sound,
        };
        // One sprite's share of what the Shell compares before sending, so its
        // resend of an unchanged Placement is unchanged here too.
        const told = JSON.stringify(placement);
        const changed = told !== view.told;
        view.told = told;
        view.previous = view.latest;
        view.latest = { ...placement, at: performance.now() };
        // Dialogue rides one tick and `latest` keeps only the newest placement,
        // so an Engine outpacing the display would lose pulses before `draw`
        // read them. The machine latches the pulse here, where every delivery is seen.
        view.bubbles.event(sprite);
        // A cue is the same shape of pulse, latched in the same place. It reads
        // `latest` rather than `sprite` for the two answers that belong to the
        // desktop: whether the Character is on screen, and whether it may be heard.
        view.cues.event(view.latest);
        // The pill goes where the bubble goes, carrying the Shell's draft.
        const owned = view.quickMachine.owner;
        view.quickMachine.setOwner(sprite.bubble, sprite.qm ?? null);
        view.quickMachine.setMenu(Boolean(sprite.menu_open));
        noteQuickMessageMode(view, sprite, payload);
        noteChatUi(view, payload);
        if (!owned && view.quickMachine.owner && view.quickMachine.visible) {
          // A length, not the text: a trace is no place for what was typed.
          const chars = view.quickMachine.text.length;
          traceBubble(`pill follows instance=${sprite.id} chars=${chars} focused=${Boolean(sprite.qm?.focused)}`);
        }
        notePointerLeft(view);

        if (areaMoved || (changed && needsFrame(view))) arm();
      });

      // An id that stopped arriving was dismissed, so its elements go. The Rust
      // side must never drop a live Instance from the list to mean anything
      // else: a sprite taken away here loses its bubble and its interpolation.
      for (const id of [...views.keys()]) {
        if (!seen.has(id)) {
          removeView(id);
        }
      }
    },
    { target: overlay.label },
  );
  // Rust keeps a reply line until this, then sends it. Before character and
  // the other awaits, so a reply waits only on the listener, not on them.
  window.__TAURI__.core.invoke("overlay_listening").catch(console.error);

  characters = (await window.__TAURI__.core.invoke("character")).characters;
  // Caught, because the overlay is worth more than the control: an unanswered
  // question leaves `clickableOffArt` false, where an uncaught reject would
  // abort the rest of `start` and there would be no sprite at all.
  try {
    clickableOffArt = await window.__TAURI__.core.invoke(
      "overlay_hit_tests_hotspots",
    );
  } catch (err) {
    console.error("overlay_hit_tests_hotspots", err);
  }
  try {
    if (await window.__TAURI__.core.invoke("overlay_traces_cadence")) {
      cadence = [];
      document.body.style.background = "rgba(255,0,0,0.18)";
    }
  } catch (err) {
    console.error("overlay_traces_cadence", err);
  }

  // Same event Chat's composer freezes on. Addressed here too, because
  // emit_to the Chat label does not reach this window, and Chat may not
  // be open when the harness settles.
  await window.__TAURI__.event.listen(
    "chat-opening",
    ({ payload }) => {
      noteQuickOpening(payload);
    },
    { target: overlay.label },
  );

  arm();

  // Received only while click-through is off, over the art; the Rust side's
  // button poll has been seen to miss that press. Last write wins: two in-flight
  // invokes can finish out of order, and an up before its down sticks the latch.
  const reporter = (command) => {
    let inflight = false;
    let queued = null;
    const send = (down) => {
      inflight = true;
      window.__TAURI__.core
        .invoke(command, { down })
        .catch((err) => {
          console.error(command, err);
        })
        .finally(() => {
          inflight = false;
          if (queued !== null) {
            const next = queued;
            queued = null;
            send(next);
          }
        });
    };
    return (down) => {
      if (inflight) {
        queued = down;
        return;
      }
      send(down);
    };
  };
  const reportPrimary = reporter("overlay_primary");
  const reportSecondary = reporter("overlay_secondary");
  // The webview's own menu is a browser menu. Ours is native and opened
  // from Verb::Menu once the latch above is seen. A macOS Control-click is a
  // primary press, so its contextmenu is what holds the dwell for that menu.
  document.addEventListener("contextmenu", (event) => {
    event.preventDefault();
    const sprite = event.target.closest?.(".sprite");
    for (const view of views.values()) if (sprite && view.sprite === sprite) view.quickMachine.menuPress();
  });
  const onPossessionKey = (event) => {
    const inField = Boolean(event.target?.closest?.("textarea, input"));
    const edge = possessionEdge(event.key, event.repeat, event.type === "keydown", event.code, inField, possessed);
    if (!edge) return;
    if (possessed && !inField) event.preventDefault();
    window.__TAURI__.core.invoke("overlay_possession_key", { key: edge.key, down: edge.down }).catch((err) => {
      console.error("overlay_possession_key", err);
    });
  };
  document.addEventListener("keydown", onPossessionKey);
  document.addEventListener("keyup", onPossessionKey);
  petDrag = null;
  gestureActive = false;
  // A window blur is only a cue to ask the Shell once whether the overlay is
  // still in front; WebView2 fires one as the overlay itself activates.
  window.addEventListener("blur", async () => {
    const machines = [...views.values()].map((view) => view.quickMachine);
    const gesture = gestureActive;
    const front = await overlayHasForeground();
    traceBubble(`window blur foreground=${front}`);
    windowBlurred(machines, gesture, front);
  });
  window.addEventListener("focus", () => traceBubble("window focus"));
  document.addEventListener("pointerdown", (event) => {
    const composer = event.target.closest?.(".quick-message");
    const sprite = event.target.closest?.(".sprite");
    if (!composer && !sprite) {
      for (const view of views.values()) view.quickMachine.outside();
      petDrag = null;
      gestureActive = false;
      return;
    }
    const where = composer ? "composer" : "character";
    let reachPet = views.size === 0;
    let owner = null;
    for (const view of views.values()) {
      const hit = (composer && view.quick === composer) || (sprite && view.sprite === sprite);
      if (!hit) continue;
      owner = view;
      // A press on the composer must not capture the pointer or the pet gets the Poke.
      view.quickMachine.press(where, () => {
        reachPet = true;
      });
      break;
    }
    if (where === "character" && event.button === 2 && owner) owner.quickMachine.menuPress();
    if (where === "character" && event.button === 0 && owner) {
      petDrag = { x: event.clientX, y: event.clientY, id: event.pointerId };
      gestureActive = true;
    } else {
      petDrag = null;
      gestureActive = false;
    }
    if (!reachPet) return;
    if (event.button === 0) {
      event.target.setPointerCapture?.(event.pointerId);
      reportPrimary(true);
    } else if (event.button === 2) {
      reportSecondary(true);
    }
  });
  document.addEventListener("pointermove", (event) => {
    if (!petDrag || event.pointerId !== petDrag.id) return;
    if (!crossedDrag(event.clientX - petDrag.x, event.clientY - petDrag.y)) return;
    petDrag = null;
    for (const view of views.values()) view.quickMachine.drag();
  });
  document.addEventListener("dblclick", (event) => {
    if (!event.target.closest?.(".sprite")) return;
    // Summon opens Chat. The composer yields so the two are not up together.
    for (const view of views.values()) view.quickMachine.summon();
  });
  document.addEventListener("pointerup", (event) => {
    if (event.button === 0) {
      petDrag = null;
      gestureActive = false;
      reportPrimary(false);
    } else if (event.button === 2) {
      reportSecondary(false);
    }
  });
  document.addEventListener("pointercancel", () => {
    petDrag = null;
    gestureActive = false;
    reportPrimary(false);
    reportSecondary(false);
  });
}

start().catch((err) => {
  // No art or no frames means nothing to draw and nothing to hit-test, so say
  // so loudly rather than showing an empty overlay that looks like a hung app.
  console.error("fidget could not draw the Character:", err);
});
