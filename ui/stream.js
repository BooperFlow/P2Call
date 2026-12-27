// Отдельное окно с одним стримом. Закрывает его приложение, когда стрим кончается.

import { dress } from "./design.js";
import { h, icon, tool } from "./dom.js";
import { ask, please } from "./link.js";
import { cannotPin, hideWhenIdle, openMenu, volume } from "./tiles.js";
import { playVideo, screenFor } from "./video.js";
import { tr } from "./words.js";

const tauri = window.__TAURI__;
const root = document.getElementById("app");

let look = null;
let person = null;
let key = null;
let canvas = null;
let stop = () => {};

const note = h("div.note", tr("Подключаем стрим…"));
const bar = h("div.corner.row");
const tag = h("div.tag", icon("screen"), h("span.cut"));
root.append(h("section.solo-stage", { ondblclick: () => full(!look?.full), oncontextmenu: (event) => menu(event) }, note, tag, bar));
hideWhenIdle(document.body);
ask("settings").then(({ design }) => dress(design), () => {});

async function refresh() {
  look = await ask("window").catch(() => look);
  if (!look) return;
  bar.replaceChildren(
    tool("voice", tr("Громкость стрима"), (event) => menu(event)),
    tool("pin", look.pinned ? tr("Не держать поверх окон") : tr("Поверх всех окон"), pin, look.pinned ? "on" : ""),
    tool("full", look.full ? tr("Выйти из полного экрана") : tr("На весь экран"), () => full(!look.full), look.full ? "on" : ""),
    tool("close", tr("Закрыть окно"), () => please("close_window")),
  );
}

async function pin() {
  if (!look.can_pin) return cannotPin();
  if (await please("pin", { on: !look.pinned })) refresh();
}

async function full(on) {
  if (await please("full", { on, wide: false })) refresh();
}

function menu(event) {
  if (!person) return event.preventDefault();
  openMenu(event, tr`Стрим: ${person.name}`, [
    volume(tr("Громкость стрима"), person, true),
    ["pin", look.pinned ? tr("Не держать поверх окон") : tr("Поверх всех окон"), pin],
    ["full", look.full ? tr("Выйти из полного экрана") : tr("На весь экран"), () => full(!look.full)],
    ["close", tr("Вернуть в главное окно"), () => please("close_window")],
  ]);
}

function show(state) {
  const one = state.call?.people.find((known) => known.device === look?.device);
  if (!one) return;
  person = one.person;
  tag.lastChild.textContent = person.name;
  if (one.stream === key) return;
  // После обрыва у стрима новый ключ, а окно остаётся тем же.
  key = one.stream;
  stop();
  canvas?.remove();
  canvas = null;
  note.hidden = Boolean(key);
  if (!key) return;
  canvas = screenFor(key);
  root.firstChild.prepend(canvas);
  stop = playVideo(canvas, key);
}

document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && look?.full) full(false);
  if (event.key === "F11") {
    event.preventDefault();
    full(!look?.full);
  }
});
window.addEventListener("resize", refresh);

await tauri.event.listen("event", ({ payload }) => { if (payload.event === "state") show(payload.data); });
await refresh();
show(await ask("state"));
