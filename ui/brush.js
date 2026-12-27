// Раскраска: нажал на любое место приложения — поменял его цвет. И список всех цветов сразу.

import { PLAIN, dress, isPalette, shown, worn } from "./design.js";
import { h, tool } from "./dom.js";
import { ask, please } from "./link.js";
import { GROUPS, colorsAt } from "./palette.js";
import { tr } from "./words.js";

const MAIN = ["ground", "text", "accent"];
const section = new Map(GROUPS.flatMap(([title, list]) => list.map(([name]) => [name, title])));

const setColor = (made, name, value) => { (MAIN.includes(name) ? made : made.more)[name] = value; };

/** Строка с одним цветом. `on` зовут, пока цвет выбирают, а `done` — когда выбрали. */
function colorRow(made, [name, label], on, done) {
  const title = `${section.get(name)}: ${label}`;
  const input = h("input", { type: "color", "aria-label": title, oninput: () => { on(); setColor(made(), name, input.value); show(); }, onchange: () => done() });
  const back = tool("back", tr`${title} — подобрать автоматически`, () => { on(); delete made().more[name]; show(); done(); });
  const row = h("div.row.color", h("span.grow", label), back, input);
  let show = () => {};
  return { row, refresh: () => { input.value = shown(name); back.hidden = MAIN.includes(name) || !made().more[name]; }, listen: (work) => (show = work) };
}

/** Все цвета по разделам, с поиском. `made` отдаёт тему, `show` её показывает. */
export function colorList(made, show) {
  const parts = GROUPS.map(([title, list]) => {
    const rows = list.map((one) => ({ one, ...colorRow(made, one, () => {}, () => {}) }));
    rows.forEach(({ listen }) => listen(show));
    const host = h("details", { ontoggle: () => host.open && rows.forEach(({ refresh }) => refresh()) }, h("summary", title), h("div.rows", rows.map(({ row }) => row)));
    return { title, host, rows };
  });
  const find = h("input", { type: "text", placeholder: tr("Найти: облачко, кнопка, значок…"), "aria-label": tr("Найти цвет"), autocomplete: "off", spellcheck: false, oninput: () => {
    const words = find.value.trim().toLowerCase();
    for (const { title, host, rows } of parts) {
      let any = false;
      for (const { one, row } of rows) {
        row.hidden = Boolean(words) && !`${title} ${one[1]}`.toLowerCase().includes(words);
        any ||= !row.hidden;
      }
      host.hidden = !any;
      host.open = Boolean(words) && any;
    }
  } });
  return { host: h("div.palette", find, parts.map(({ host }) => host)), refresh: () => parts.forEach(({ host, rows }) => host.open && rows.forEach(({ refresh }) => refresh())) };
}

/** Тема, которая выглядит точно как сейчас: с неё начинают, когда красят обычную. */
function same() {
  const more = Object.fromEntries(["panel", "raised", "line", "soft", "on-mint", "warm", "bad", "lit"].map((name) => [name, shown(name)]));
  return { id: `own-${crypto.randomUUID()}`, name: tr("Моя раскраска"), ground: shown("ground"), text: shown("text"), accent: shown("accent"), more };
}

let stop = null;

/** Включает раскраску: дальше любое нажатие показывает цвета того, на что нажали. `done` зовут
 *  по кнопке «Готово». */
export async function brush(done) {
  stop?.();
  const got = await please("settings");
  if (!got) return;
  const first = { ...PLAIN, ...got.value.design };
  dress(first);
  const before = (first.own ?? []).find((one) => one.id === first.theme && isPalette(one));
  let made = before ? structuredClone(before) : same();
  made.more ??= {};
  const past = [];
  let choosing = false;
  let picking = true;
  let rows = [];
  let queue = Promise.resolve();

  const mine = (design) => {
    // Обычную тему трогать нельзя, поэтому, пока ничего не поменяли, остаётся она.
    const touched = past.length > 0;
    const list = design.own ?? [];
    if (!touched && !before) return { own: list.filter((one) => one.id !== made.id), theme: first.theme };
    return { own: list.some((one) => one.id === made.id) ? list.map((one) => (one.id === made.id ? made : one)) : [...list, made], theme: made.id };
  };
  const show = () => {
    dress({ ...worn(), ...mine(worn()) });
    rows.forEach(({ refresh }) => refresh());
    undo.disabled = !past.length;
  };
  const save = () => {
    choosing = false;
    // Пока красили, в окне оформления могли поменять что-то ещё: берём его свежим.
    queue = queue.then(async () => {
      const fresh = await ask("settings").catch(() => null);
      if (!fresh) return;
      const design = { ...PLAIN, ...fresh.design };
      const change = structuredClone(mine(design));
      if (await please("set_design", { design: { ...design, ...change } })) document.dispatchEvent(new CustomEvent("recolored", { detail: change }));
    });
  };
  const remember = () => {
    if (choosing) return;
    choosing = true;
    past.push(structuredClone(made));
  };

  const hint = h("p");
  const list = h("div.rows");
  const button = (label, onclick, extra = "") => h("button.button", { type: "button", class: extra, onclick }, label);
  const toggle = button("", () => { picking = !picking; draw(); });
  const undo = button(tr("Шаг назад"), () => { made = past.pop(); show(); save(); });
  const bar = h("div.brush", { role: "region", "aria-label": tr("Раскраска") }, hint, list, h("div.actions", toggle, undo, button(tr("Готово"), () => { stop(); done?.(); }, "main")));
  const box = h("div.brush-box", { hidden: true });

  function draw() {
    document.documentElement.classList.toggle("brushing", picking);
    toggle.textContent = picking ? tr("Открыть другое место") : tr("Выбирать цвета");
    if (!picking) {
      list.replaceChildren();
      rows = [];
      box.hidden = true;
      hint.textContent = tr("Приложение работает как обычно. Откройте нужный чат, окошко или звонок и нажмите «Выбирать цвета».");
    } else if (!rows.length) {
      hint.textContent = tr`Нажмите на то, что хотите перекрасить.${first.theme === "system" && !before ? tr(" Раскрашенная тема одна и та же днём и ночью.") : ""}`;
    }
  }

  const outline = (element) => {
    const { left, top, width, height } = element.getBoundingClientRect();
    Object.assign(box.style, { left: `${left}px`, top: `${top}px`, width: `${width}px`, height: `${height}px` });
    box.hidden = false;
  };
  const place = (target) => target.closest(colorsAt(target)[0]?.[2] ?? "*") ?? target;

  function pick(target) {
    const found = colorsAt(target);
    rows = found.map((one) => ({ one, ...colorRow(() => made, one, remember, save) }));
    rows.forEach(({ listen }) => listen(show));
    hint.textContent = tr("Цвета этого места: сначала самого элемента, ниже — того, что вокруг.");
    list.replaceChildren(...rows.map(({ row, one }, index) => (index && section.get(one[0]) !== section.get(rows[index - 1].one[0]) ? h("div.rows", h("div.soft.small", section.get(one[0])), row) : row)));
    list.scrollTop = 0;
    show();
    const element = place(target);
    outline(element);
    // Кисть не должна заслонять то, что красят.
    const { top, bottom } = element.getBoundingClientRect();
    bar.classList.toggle("up", (top + bottom) / 2 > innerHeight / 2);
  }

  const over = (event) => bar.contains(event.target) || event.target === box;
  const catching = (event) => {
    if (!picking || over(event) || !(event.target instanceof Element)) return;
    // Прокрутку пальцем не трогаем: она начинается с касания.
    if (event.type !== "pointerdown") event.preventDefault();
    event.stopImmediatePropagation();
    if (event.type === "click") pick(event.target);
  };
  const hover = (event) => {
    if (picking && event.pointerType === "mouse" && !over(event) && event.target instanceof Element) outline(place(event.target));
  };
  const hide = (event) => { if (!bar.contains(event.target)) box.hidden = true; };
  const kinds = ["pointerdown", "pointerup", "mousedown", "mouseup", "click", "dblclick", "contextmenu"];
  // Всё, что лежит под открытым окошком, не нажимается, поэтому кисть переезжает в него.
  const settle = () => {
    const host = [...document.querySelectorAll("dialog[open]")].at(-1) ?? document.body;
    if (bar.parentNode !== host) host.append(box, bar);
  };
  const watch = new MutationObserver(settle);
  kinds.forEach((kind) => addEventListener(kind, catching, true));
  addEventListener("pointerover", hover, true);
  addEventListener("scroll", hide, true);
  watch.observe(document.body, { childList: true });
  stop = () => {
    stop = null;
    kinds.forEach((kind) => removeEventListener(kind, catching, true));
    removeEventListener("pointerover", hover, true);
    removeEventListener("scroll", hide, true);
    watch.disconnect();
    bar.remove();
    box.remove();
    document.documentElement.classList.remove("brushing");
  };
  settle();
  draw();
  undo.disabled = true;
}
