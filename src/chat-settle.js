
// What a `chat` payload does to a waiting caret. Split from chat.js, which
// reads `window.__TAURI__` at import, so node can load this.

export const MISSING_ANSWER = "没有收到回答。";

// Keyed by the words `director::happened_cell` writes. The cause leads the
// sentence, because "your question was dropped" reads as a bug and naming
// the poke reads as what the user just did.
const PREEMPTED_BY = {
  "spoken to": "你问了别的事",
  poked: "你戳了我",
  thrown: "你把我扔了出去",
  summoned: "你召唤了我",
  grabbed: "你把我拎了起来",
  perched: "我落了下来",
  possessed: "你接管了我",
  released: "你放开了我",
  proactive: "我的下一个想法开始了",
};

export function preemptedNote(cause) {
  const clause = PREEMPTED_BY[cause] ?? "别的事开始了";
  return `${clause}，赶在那个回答送达之前，所以我把它丢掉了。`;
}

export function createChatTurns() {
  const waiting = [];
  let proactivePending = null;

  return {
    typed() {
      const turn = { alreadyHasDialogueAhead: false };
      if (proactivePending && waiting.includes(proactivePending)) {
        const at = waiting.indexOf(proactivePending);
        waiting.splice(at, 1);
        proactivePending = null;
      }
      waiting.push(turn);
      return turn;
    },

    drop(turn) {
      const at = waiting.indexOf(turn);
      if (at >= 0) {
        waiting.splice(at, 1);
      }
      if (turn === proactivePending) {
        proactivePending = null;
      }
    },

    popNewest() {
      const turn = waiting.pop();
      if (turn === proactivePending) {
        proactivePending = null;
      }
      return turn;
    },

    newest() {
      return waiting.at(-1) ?? null;
    },

    clear() {
      waiting.length = 0;
      proactivePending = null;
    },

    settle(payload) {
      // Attach notices are not turn outcomes. Handle them before waiting, or a
      // notice that lands after typed() steals the user's turn.
      if (payload.notice) {
        return { action: "notice", turn: null, note: payload.notice };
      }
      if (payload.streaming) {
        const turn = waiting.at(-1) ?? null;
        if (!turn) {
          if (!proactivePending) {
            proactivePending = { alreadyHasDialogueAhead: false, isProactive: true };
            waiting.push(proactivePending);
          }
          proactivePending.alreadyHasDialogueAhead = true;
          return { action: "dialogue", turn: proactivePending, said: payload.said ?? "" };
        }
        turn.alreadyHasDialogueAhead = true;
        return { action: "dialogue", turn, said: payload.said };
      }
      const turn = waiting.at(-1) ?? null;
      if (!turn) {
        return { action: "orphan", turn: null, said: payload.said ?? "" };
      }
      waiting.pop();
      if (turn === proactivePending) {
        proactivePending = null;
      }
      if (payload.said) {
        for (const leftover of waiting) {
          leftover.alreadyHasDialogueAhead = true;
        }
        return { action: "dialogue", turn, said: payload.said, reacting_to: payload.reacting_to };
      }
      if (payload.failure) {
        return { action: "failure", turn, said: payload.failure };
      }
      if (payload.error) {
        return { action: "error", turn, note: payload.error };
      }
      if (payload.superseded_by) {
        return { action: "preempted", turn, note: preemptedNote(payload.superseded_by) };
      }
      if (turn.alreadyHasDialogueAhead) {
        return { action: "silent", turn };
      }
      return { action: "missing", turn, note: MISSING_ANSWER };
    },
  };
}
