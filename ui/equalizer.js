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

/** Каналы микрофона: сколько взять из каждого. Работает, пока микрофон открыт. */
export function channels(read, write) {
  const host = h("div.stack");
  let shown = "";
  let meters = [];
  const draw = ({ device, peaks }) => {
    const mix = read()[device];
    const pick = (next) => { write(device, next); shown = ""; };
    if (peaks.length < 2) {
      host.replaceChildren(h("p.soft", tr("У этого микрофона один канал, сводить нечего.")));
      meters = [];
      return;
    }
    const level = (index) => mix?.[index] ?? (mix ? 0 : 1);
    const all = () => peaks.map((_, index) => level(index));
    meters = peaks.map(() => h("i"));
    host.replaceChildren(
      h("p.soft", tr("Скажите что-нибудь: полоска покажет, в каком канале ваш микрофон. Включённые каналы складываются в один, и собеседники слышат их вместе.")),
      ...peaks.map((_, index) => {
        const input = h("input", { type: "range", min: 0, max: 200, step: 5, disabled: !level(index), "aria-label": tr`Громкость канала ${index + 1}`, onchange: () => { const next = all(); next[index] = input.value / 100; pick(next); } });
        input.value = (level(index) || 1) * 100;
        return h("div.channel",
          h("label.row", h("input", { type: "checkbox", checked: level(index) > 0, onchange: (event) => { const next = all(); next[index] = event.target.checked ? 1 : 0; pick(next); } }), tr`Канал ${index + 1}`),
          h("div.meter", { "aria-hidden": "true" }, meters[index]), input);
      }),
      h("div.actions", mix && h("button.button", { type: "button", onclick: () => pick(null) }, tr("Как было: все поровну"))));
  };
  const look = async () => {
    const got = await ask("mic_channels").catch(() => null);
    if (!got) return void host.replaceChildren(h("p.soft", tr("Нажмите «Послушать себя», и здесь появятся каналы микрофона.")));
    const now = `${got.device}/${got.peaks.length}`;
    if (now !== shown) {
      draw(got);
      shown = now;
    }
    got.peaks.forEach((peak, index) => meters[index] && (meters[index].style.transform = `scaleX(${peak})`));
  };
  let timer = 0;
  const stop = () => { clearInterval(timer); timer = 0; };
  const start = () => { stop(); look(); timer = setInterval(look, 120); };
  return { host, start, stop };
}
