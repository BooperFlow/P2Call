// Эквалайзер и сведение каналов звуковой карты.

import { h } from "./dom.js";
import { ask } from "./link.js";
import { tr } from "./words.js";

const BANDS = ["31", "62", "125", "250", "500", tr("1к"), tr("2к"), tr("4к"), tr("8к"), tr("16к")];
const MAX = 12;
const FLAT = Array(10).fill(0);
const SHAPES = [
  [tr("Ровно"), FLAT],
  [tr("Разборчивее"), [-6, -4, -2, -1, 0, 1, 3, 4, 2, 0]],
  [tr("Теплее"), [0, 1, 3, 3, 1, 0, 0, -1, -1, 0]],
  [tr("Больше низа"), [5, 6, 4, 2, 0, 0, 0, 0, 0, 0]],
  [tr("Больше верха"), [0, 0, 0, 0, 0, 0, 1, 3, 5, 5]],
];
const same = (one, two) => one.every((value, index) => value === two[index]);

/** Десять ползунков. `read` отдаёт нынешние значения, `write` сохраняет новые. */
export function equalizer(label, read, write) {
  const values = () => [...(read() ?? FLAT)];
  const sliders = BANDS.map((name, index) => {
    const shown = h("output");
    const input = h("input", { type: "range", min: -MAX, max: MAX, step: 1, "aria-label": tr`${name} Гц`,
      oninput: () => draw(index, input.value), onchange: () => { const now = values(); now[index] = Number(input.value); write(now); mark(); },
      ondblclick: () => { input.value = 0; input.dispatchEvent(new Event("change")); draw(index, 0); } });
    return { input, shown, column: h("label.band", shown, input, h("span", name)) };
  });
  const draw = (index, value) => (sliders[index].shown.textContent = Number(value) > 0 ? `+${value}` : `${value}`);
  const shapes = h("div.shapes", SHAPES.map(([title, gains]) => h("button.button", { type: "button", onclick: () => { write([...gains]); fill(); } }, title)));
  const mark = () => SHAPES.forEach(([, gains], index) => shapes.children[index].setAttribute("aria-pressed", String(same(values(), gains))));
  const fill = () => {
    values().forEach((value, index) => { sliders[index].input.value = value; draw(index, value); });
    mark();
  };
  fill();
  return { part: h("div.stack", { role: "group", "aria-label": label }, shapes, h("div.bands", sliders.map(({ column }) => column)), h("p.soft.small", tr("Ниже — гул и бас, выше — шипение и звонкость. Числа внизу — герцы."))), fill };
}

/** Каналы микрофона: сколько взять из каждого. Уровни видны, пока микрофон открыт. */
export function channels(read, write) {
  const host = h("div.stack");
  let shown = "";
  let now = null;
  let rows = [];
  /** Без своей смеси звучат все каналы самого микрофона, а соседние входы карты молчат. */
  const level = (index) => {
    const mix = read()[now.device];
    return mix ? mix[index] ?? 0 : Number(index < now.own);
  };
  const hint = h("p.soft");
  const even = h("div.actions", h("button.button", { type: "button", onclick: () => { write(now.device, null); mark(); } }, tr("Как было: все поровну")));
  /** Строки остаются на месте: ползунок под пальцем не должен исчезнуть. */
  const mark = () => {
    rows.forEach(({ on, loud }, index) => {
      on.checked = level(index) > 0;
      loud.disabled = !on.checked;
      if (on.checked) loud.value = level(index) * 100;
    });
    even.hidden = !read()[now.device];
  };
  const pick = (index, value) => {
    const next = rows.map((_, place) => level(place));
    next[index] = value;
    write(now.device, next);
    mark();
  };
  const draw = () => {
    rows = now.names.map((name, index) => {
      const title = name || tr`Канал ${index + 1}`;
      const loud = h("input", { type: "range", min: 0, max: 200, step: 5, "aria-label": tr`Громкость: ${title}`, onchange: () => pick(index, loud.value / 100) });
      loud.value = 100;
      const on = h("input", { type: "checkbox", onchange: () => pick(index, on.checked ? loud.value / 100 || 1 : 0) });
      const meter = h("i");
      return { on, loud, meter, row: h("div.channel", h("label.row", on, h("span.cut", { title }, title)), h("div.meter", { "aria-hidden": "true" }, meter), loud) };
    });
    host.replaceChildren(hint, h("div.channels", rows.map(({ row }) => row)), now.names.length > now.own && !now.device.startsWith("asio:") && h("p.soft.small", tr("Входы этой же карты, которые система показывает отдельными микрофонами, тоже здесь.")) || "", even);
    mark();
  };
  const look = async () => {
    const got = await ask("mic_channels").catch(() => null);
    if (!got) {
      shown = "";
      return void host.replaceChildren(h("p.soft", tr("Микрофон не найден.")));
    }
    now = got;
    const name = `${got.device}/${got.names.join("/")}`;
    if (got.names.length < 2) {
      shown = name;
      return void host.replaceChildren(h("p.soft", tr("У этого микрофона один канал, сводить нечего.")));
    }
    if (name !== shown) draw();
    shown = name;
    hint.textContent = got.open
      ? tr("Скажите что-нибудь: полоска покажет, в каком канале ваш микрофон. Включённые каналы складываются в один, и собеседники слышат их вместе.")
      : tr("Включённые каналы складываются в один, и собеседники слышат их вместе. Чтобы увидеть, в каком из них ваш микрофон, нажмите «Послушать себя».");
    rows.forEach(({ meter }, index) => (meter.style.transform = `scaleX(${got.open ? Math.min(1, got.peaks[index] ?? 0) : 0})`));
  };
  let timer = 0;
  let turn = 0;
  const stop = () => { clearTimeout(timer); turn++; };
  const start = () => {
    stop();
    const mine = turn;
    const step = async () => {
      await look();
      // Закрытому микрофону показывать нечего, и спрашивать о нём часто незачем.
      if (mine === turn) timer = setTimeout(step, now?.open ? 120 : 1000);
    };
    step();
  };
  return { host, start, stop };
}
