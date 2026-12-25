
// Hover-to-compose above a Character. The overlay owns the DOM. This decides
// when the composer is up and whether a press still belongs to the pet.
import { placeBubble } from "./bubble.js";
import { canAnswer, composerPlaceholder } from "./chat-connect.js";

const CONNECT_PROMPT = "连接一个 AI 来和我聊天";
// Shorter than the prompt, so the hint and Open chat fit on one line.
export const CONNECT_HINT = "还没有连接 AI。";

// Every unavailable state is fixed in Chat's landing, so the pill links there.
// A Harness still starting clears on its own and keeps Chat's sentence.
export function quickMessageConnects(opening) {
  return !canAnswer(opening) && !opening?.harness?.initializing;
}

export function quickMessagePrompt(opening) {
  if (canAnswer(opening)) return "和我聊聊";
  if (quickMessageConnects(opening)) return CONNECT_PROMPT;
  return composerPlaceholder(opening);
}

// `field` and `send` are the overlay's controls. `machine` is this module.
// One opening, the same one Chat paints from.
// `link` is absent where the overlay cannot take a click off the art.
export function applyQuickMessageGate({ field, send, link, machine }, opening) {
  const ready = canAnswer(opening);
  // Enable before the machine claims the caret. focus() on a still-disabled
  // field is dropped, and the pill would thaw with nowhere to type.
  field.disabled = !ready;
  send.disabled = !ready;
  field.placeholder = quickMessagePrompt(opening);
  field.setAttribute("aria-label", ready ? "快捷消息" : field.placeholder);
  if (link) link.hidden = !quickMessageConnects(opening);
  // A disabled Send beside the link would read as a second, dead control.
  send.hidden = Boolean(link) && !link.hidden;
  machine.setAvailable(ready);
}

// The mirror gives the pill its width. An empty draft mirrors a hairline,
// which clips the unavailable sentence under overflow: hidden.
export function quickMessageMirror(text, prompt, available) {
  if (text) return `${text}\u200b`;
  if (!available && prompt) return `${prompt}\u200b`;
  return "\u200b";
}

// Auto-hide after 1.5s continuously away from both sprite and pill.
// Re-entering resets the wait.
export const AUTO_HIDE_DELAY_MS = 1500;

// While the Speech bubble or thinking is up the Character has the floor, so an empty
// pill the pointer left gives way. Only long enough to cross onto the pill.
export const BUBBLE_YIELD_MS = 1000;

// A click that stays put is a poke. Past this, the same press is a drag.
export const DRAG_DISMISS_PX = 4;

export function crossedDrag(dx, dy) {
  return dx * dx + dy * dy >= DRAG_DISMISS_PX * DRAG_DISMISS_PX;
}

// A typed line is never lost to a drag. The pill follows the Character
// to whichever display owns it. An empty one closes, as any click away does.
export function keepOnDrag(text) {
  return text.trim().length > 0;
}

// The page lost focus. With the overlay still in front, or a pet drag on,
// nothing changes. Otherwise another window took the keyboard. A pill with
// text stays, and an empty one goes.
export function windowBlurred(machines, gestureActive, hasForeground = false) {
  if (gestureActive || hasForeground) return;
  for (const machine of machines) machine.away();
}

// The pill takes the caret once the overlay is in front, because that
// activation blurs a field focused first. Skipped if the pill closed
// meanwhile. A refused request still focuses it.
export async function focusAfterForeground(requestForeground, focusField, stillTyping = () => true) {
  try {
    await requestForeground();
  } catch (err) {
    console.error("overlay_request_focus", err);
  }
  if (stillTyping()) focusField();
}

export function createQuickMessage({
  schedule,
  clear,
  send,
  onChange,
  available = true,
  // The Shell's delay in force, in ms, read as each hover starts.
  hoverDelay,
}) {
  let visible = false;
  let text = "";
  let focused = false;
  let claimFocus = false;
  let disposed = false;
  let hoverTimer = null;
  let autoHideTimer = null;
  let overSprite = false;
  let overPill = false;
  // The overlay re-reports hover every frame. Summon and Send leave the
  // pointer on the Character, and that report would open the pill again.
  let yielded = false;
  // The Character's menu is open. The user is there, not here.
  let menuOpen = false;
  let bubbleUp = false;
  let ready = available;
  // Whether this overlay owns the Instance's bubble, as the last placement said.
  let owned = false;
  // The open draft came from the Shell and is untouched here, so it stays only
  // while the Shell still carries it.
  let carried = false;

  function changed() {
    if (!disposed) onChange?.();
  }

  function cancelHover() {
    if (hoverTimer === null) return;
    clear(hoverTimer);
    hoverTimer = null;
  }

  function cancelAutoHide() {
    if (autoHideTimer === null) return;
    clear(autoHideTimer);
    autoHideTimer = null;
  }

  function hasText() {
    return text.trim().length > 0;
  }

  function startAutoHideIfNeeded() {
    if (disposed || !visible || hasText() || focused || overSprite || overPill) return;
    if (autoHideTimer !== null) return;
    autoHideTimer = schedule(() => {
      autoHideTimer = null;
      if (disposed || !visible || hasText() || focused || overSprite || overPill) return;
      hide();
    }, bubbleUp ? BUBBLE_YIELD_MS : AUTO_HIDE_DELAY_MS);
  }

  function hide() {
    cancelHover();
    cancelAutoHide();
    carried = false;
    const was = visible;
    visible = false;
    focused = false;
    claimFocus = false;
    if (was) changed();
  }

  // An empty pill is the dwell this menu suspends. A typed draft stays.
  function hideEmpty() {
    if (visible && !hasText()) hide();
  }

  function show() {
    if (visible || disposed) return;
    visible = true;
    // The caret is the typing hold. A frozen pill is a status, so claiming
    // it would stop the walk for a field that takes nothing.
    if (ready) {
      focused = true;
      claimFocus = true;
    }
    changed();
  }

  function dismissOpen() {
    // A click away also abandons a dwell that has not opened yet, so the
    // pill cannot appear after the pointer has already gone.
    cancelHover();
    if (!visible) return;
    text = "";
    hide();
  }

  // Typed text keeps the pill through a drag or a click away. An empty one goes.
  function keepTyped() {
    if (!keepOnDrag(text)) dismissOpen();
  }

  function submit() {
    const line = text.trim();
    if (!ready || !visible || !line) return false;
    text = "";
    yielded = true;
    send(line);
    hide();
    return true;
  }

  // `hold` is the Summon rule: a pointer still on the Character must not
  // reopen the pill. A choice made after the pointer left must not swallow
  // the next hover.
  function yieldPill(hold) {
    if (hold) yielded = true;
    dismissOpen();
  }

  return {
    get visible() {
      return visible;
    },
    get text() {
      return text;
    },
    get available() {
      return ready;
    },
    get typing() {
      return visible && focused && ready;
    },
    // What the owning overlay reports, so the text survives a seam crossing.
    get draft() {
      return visible ? { text, focused } : null;
    },
    takeFocus() {
      if (!claimFocus) return false;
      claimFocus = false;
      return true;
    },
    enterSprite() {
      if (disposed) return;
      overSprite = true;
      cancelAutoHide();
      if (yielded || menuOpen || visible || hoverTimer !== null) return;
      hoverTimer = schedule(() => {
        hoverTimer = null;
        if (disposed || !overSprite) return;
        show();
      }, hoverDelay());
    },
    leaveSprite() {
      overSprite = false;
      yielded = false;
      cancelHover();
      startAutoHideIfNeeded();
    },
    enterPill() {
      if (disposed) return;
      overPill = true;
      cancelAutoHide();
    },
    leavePill() {
      overPill = false;
      startAutoHideIfNeeded();
    },
    setBubble(up) {
      if (up === bubbleUp) return;
      bubbleUp = up;
      if (!up) return;
      cancelAutoHide();
      startAutoHideIfNeeded();
    },
    setAvailable(next) {
      if (disposed || next === ready) return;
      ready = next;
      if (!ready) {
        // The placeholder is the only place this pill can say why. A draft
        // would hide that sentence.
        text = "";
        focused = false;
        claimFocus = false;
      } else if (visible) {
        focused = true;
        claimFocus = true;
      }
      changed();
    },
    setText(value) {
      if (!ready) return;
      text = value;
      carried = false;
      if (hasText()) {
        cancelAutoHide();
      } else {
        startAutoHideIfNeeded();
      }
    },
    focus() {
      if (!ready || focused) return;
      focused = true;
      if (visible) changed();
    },
    blur() {
      if (!focused) return;
      focused = false;
      startAutoHideIfNeeded();
      if (visible) changed();
    },
    keydown(key, mods = {}) {
      if (!visible || !ready) return false;
      if (key === "Enter" && !mods.shiftKey && !mods.composing) return submit();
      if (key === "Escape" && !mods.composing) {
        // Like Send. A cursor still resting on the Character must not reopen it.
        yielded = true;
        dismissOpen();
        return true;
      }
      return false;
    },
    // A press on the composer is text, not a Poke. The character still is.
    press(where, report) {
      if (where === "composer") return;
      report();
    },
    outside: dismissOpen,
    drag: keepTyped,
    // The overlay lost the keyboard to another window. The same as a drag.
    away: keepTyped,
    summon() {
      yieldPill(true);
    },
    // The user picked another activity. Hold only while the pointer is still here.
    aside() {
      yieldPill(overSprite || overPill);
    },
    // A right-press on the Character opens its menu. The native menu blocks
    // the Shell, so its menu_open frame lands only after the close while this
    // timer keeps running. Hold like a Summon from the press itself.
    menuPress() {
      yielded = true;
      cancelHover();
      hideEmpty();
    },
    // No dwell runs under the menu. Its close holds like a Summon, because
    // the pointer it leaves on the Character is not a new hover.
    setMenu(open) {
      if (open === menuOpen) return;
      menuOpen = open;
      cancelHover();
      if (open) {
        hideEmpty();
        return;
      }
      yielded = true;
    },
    submit,
    restore(value) {
      if (disposed) return;
      visible = true;
      if (!ready) {
        // A refused send had already hidden the pill. Bring it back so the
        // unavailable sentence is on screen, not the line that could not go.
        text = "";
        focused = false;
        claimFocus = false;
        changed();
        return;
      }
      text = value;
      focused = true;
      claimFocus = true;
      changed();
    },
    dismiss() {
      text = "";
      hide();
    },
    get owner() {
      return owned;
    },
    get carried() {
      return carried;
    },
    // Every frame names the owner. Gaining it opens the carried draft.
    // Keeping it ignores a trailing draft, except a carried pill goes once
    // the Shell drops it. The old owner closed it as the bubble moved on.
    setOwner(next, draft) {
      if (disposed) return;
      const gained = next && !owned;
      owned = next;
      if (!next) {
        if (!visible) return;
        text = "";
        hide();
        return;
      }
      if (!gained) {
        if (carried && visible && !draft) {
          text = "";
          hide();
        }
        return;
      }
      if (!draft) return;
      cancelHover();
      visible = true;
      text = ready ? draft.text : "";
      carried = true;
      focused = ready && draft.focused;
      claimFocus = focused;
      changed();
    },
    dispose() {
      // Tell the overlay while this Instance is still mapped. The composing
      // report scans views, and a removed one must not leave its caret held.
      cancelHover();
      cancelAutoHide();
      text = "";
      visible = false;
      focused = false;
      claimFocus = false;
      if (!disposed) onChange?.();
      disposed = true;
    },
  };
}

// Tells the Shell each Instance's draft once per change. Remembered per
// Instance. One shared memory would swallow the second of two closes,
// and that Character would stand still for good.
export function createDraftReporter(invoke) {
  const reported = new Map();
  const tell = (instance, payload) =>
    invoke("overlay_report_qm_draft", { instance, payload }).catch((err) => {
      console.error("overlay_report_qm_draft", err);
    });
  return {
    report(instance, draft) {
      const told = JSON.stringify(draft);
      if (reported.get(instance) === told) return;
      reported.set(instance, told);
      tell(instance, draft);
    },
    forget(instance) {
      reported.delete(instance);
      tell(instance, null);
    },
    // Another overlay speaks for this Instance now, so what this one last
    // told is no longer what the Shell holds.
    release(instance) {
      reported.delete(instance);
    },
    // Only the owner speaks, and not for a draft the Shell handed it.
    // Echoed back, that could land after the old owner's close and revive it.
    sync(instance, machine) {
      if (machine.owner && !machine.carried) this.report(instance, machine.draft);
      else this.release(instance);
    },
  };
}

// Same seat as the Speech bubble or the thinking dots. When that box is already
// there, step clear of it so a hover does not cover it.
export function placeQuickMessage(spriteRect, size, bounds, speechRect) {
  const pos = placeBubble(spriteRect, size, bounds);
  if (!speechRect) return pos;
  const overlaps =
    pos.x < speechRect.x + speechRect.width &&
    pos.x + size.width > speechRect.x &&
    pos.y < speechRect.y + speechRect.height &&
    pos.y + size.height > speechRect.y;
  if (!overlaps) return pos;
  const gap = 10;
  let y = speechRect.y - size.height - gap;
  if (y < bounds.y) y = speechRect.y + speechRect.height + gap;
  y = Math.max(bounds.y, Math.min(y, bounds.y + bounds.height - size.height));
  // The step can cross the sprite, so the tail reads the final seat.
  return { ...pos, y, inverted: y > spriteRect.y + spriteRect.height / 2 };
}
