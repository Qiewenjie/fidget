
// Local clock stamps for Chat turns. Split from chat.js, which reads
// `window.__TAURI__` at import, so node can load this.
const MONTHS = [
  "1月",
  "2月",
  "3月",
  "4月",
  "5月",
  "6月",
  "7月",
  "8月",
  "9月",
  "10月",
  "11月",
  "12月",
];

function pad2(n) {
  return String(n).padStart(2, "0");
}

function localHm(at) {
  return `${pad2(at.getHours())}:${pad2(at.getMinutes())}`;
}

function dayMonth(at) {
  return `${MONTHS[at.getMonth()]}${at.getDate()}日`;
}

function sameLocalDay(a, b) {
  return (
    a.getFullYear() === b.getFullYear() &&
    a.getMonth() === b.getMonth() &&
    a.getDate() === b.getDate()
  );
}

// Five-character HH:mm on a 420-point surface until the local day changes,
// then the date once. Year and seconds stay on the title.
export function stampWhen(at, previousAt) {
  const time = localHm(at);
  const dayChanged = previousAt !== null && !sameLocalDay(previousAt, at);
  return {
    label: dayChanged ? `${dayMonth(at)} ${time}` : time,
    datetime: at.toISOString(),
    title: `${at.getFullYear()}年${dayMonth(at)} ${time}:${pad2(at.getSeconds())}`,
  };
}
