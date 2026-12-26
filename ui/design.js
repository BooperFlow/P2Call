// Оформление: тема, фон, шрифт, облачка. Живёт на устройстве и никуда не уходит.

import { PATHS } from "./dom.js";
import { NAMES, ON, css } from "./palette.js";
import { tr } from "./words.js";

export const THEMES = [["system", tr("Как в системе")], ["dark", tr("Тёмная")], ["black", tr("Чёрная")], ["light", tr("Светлая")]];
export const ACCENTS = [["mint", tr("Мятный"), "#5fe0b0"], ["sky", tr("Голубой"), "#7fc4ff"], ["violet", tr("Сиреневый"), "#c4b0ff"], ["rose", tr("Розовый"), "#ff9fbf"], ["amber", tr("Янтарный"), "#f5c156"], ["plain", tr("Спокойный"), "#dfe5e1"]];
export const PATTERNS = [["", tr("Без узора")], ["doodle", tr("Рисунки")], ["dots", tr("Точки")], ["grid", tr("Клетка")], ["waves", tr("Волны")], ["cells", tr("Соты")], ["stars", tr("Звёзды")], ["cross", tr("Крестики")], ["glow", tr("Сияние")]];
export const FONTS = [["", tr("Как в системе")], ["round", tr("Округлый")], ["serif", tr("С засечками")], ["mono", tr("Моноширинный")], ["own", tr("Другой, по названию")]];
/** Готовые фоны: цвета и узор. */
export const READY = [
  [tr("Рассвет"), ["#f7b267", "#f4845f", "#b5476b", "#5b3a8c"], "doodle"], [tr("Море"), ["#0f4c5c", "#1b7f8c", "#5fb7b0", "#163a5f"], "waves"],
  [tr("Сад"), ["#d4e7a1", "#8fc98a", "#5aa88b", "#dbe9b7"], "doodle"], [tr("Сирень"), ["#cdb4f6", "#8f7ae5", "#5a4bb8", "#e6a9dc"], "stars"],
  [tr("Ночь"), ["#101a35", "#26345f", "#432e63", "#0c1226"], "stars"], [tr("Хвоя"), ["#0d2b24", "#1c4a3c", "#2f6b4f", "#0b1f1c"], "cells"],
  [tr("Песок"), ["#efe3cd", "#e0c9a0"], "cross"], [tr("Уголь"), ["#1b1d20", "#33373d"], "dots"],
];
export const SIZES = [85, 140];
export const PLAIN = { theme: "system", accent: "mint", size: 100, dense: false, bubbles: false, wall: "", paper: null, papers: {}, spread: false, font: "", text: 100, radius: 14, clear: 0, sides: false, faces: true, names: false, square: false, own: [] };
export const NO_PAPER = { kind: "", colors: [], pattern: "", strength: 50, picture: null, dim: 0, blur: 0, tile: false, x: 50, y: 50 };

const system = matchMedia("(prefers-color-scheme: light)");
let now = {};

// ------------------------------------------------------------------ цвета

const HEX = /^#[0-9a-f]{6}$/i;
export const isColor = (color) => typeof color === "string" && HEX.test(color);
const parts = (hex) => [1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16));
/** Смесь двух цветов: `share` — доля второго. */
const mix = (one, two, share) => `#${parts(one).map((value, index) => Math.round(value + (parts(two)[index] - value) * share).toString(16).padStart(2, "0")).join("")}`;
function light(hex) {
  const [red, green, blue] = parts(hex).map((value) => (value / 255 <= 0.04045 ? value / 255 / 12.92 : ((value / 255 + 0.055) / 1.055) ** 2.4));
  return 0.2126 * red + 0.7152 * green + 0.0722 * blue;
}
/** Насколько один цвет видно на другом: от 1 до 21, для чтения нужно хотя бы 4,5. */
export function contrast(one, two) {
  const [more, less] = [light(one), light(two)].sort((a, b) => b - a);
  return (more + 0.05) / (less + 0.05);
}
/** Чёрный или белый: что на этом цвете виднее. */
const ink = (color) => (contrast("#ffffff", color) >= contrast("#101010", color) ? "#ffffff" : "#101010");
const readable = (text, on) => (contrast(text, on) >= 4.5 ? text : ink(on));

export const isPalette = (one) => Boolean(one) && [one.ground, one.text, one.accent].every(isColor);

/** Из трёх цветов — все остальные, а выбранные отдельно важнее. */
export function colors({ ground, text, accent, more = {} }) {
  const bright = light(ground) > 0.35;
  const set = (name, value) => (isColor(more?.[name]) ? more[name] : value);
  const panel = set("panel", mix(ground, text, 0.055));
  const raised = set("raised", mix(ground, text, 0.12));
  const mine = set("mine", mix(panel, accent, 0.24));
  const cloud = set("cloud", raised);
  return {
    ground, text, panel, raised, mine, cloud,
    line: set("line", mix(ground, text, 0.2)), soft: set("soft", mix(text, ground, 0.32)), rail: set("rail", ground),
    "mine-text": set("mine-text", readable(text, mine)), "cloud-text": set("cloud-text", readable(text, cloud)),
    "on-mint": set("on-mint", ink(accent)),
    warm: set("warm", bright ? "#8a5a00" : "#f0b45c"), bad: set("bad", bright ? "#b3261e" : "#ff8073"),
  };
}

const toned = ([red, green, blue]) => {
  const [most, least] = [Math.max(red, green, blue), Math.min(red, green, blue)];
  const [middle, span] = [(most + least) / 2, most - least];
  if (!span) return [0, 0, middle];
  const turn = most === red ? (green - blue) / span : most === green ? 2 + (blue - red) / span : 4 + (red - green) / span;
  return [(turn * 60 + 360) % 360, span / (1 - Math.abs(2 * middle - 1)), middle];
};
/** Тот же по яркости цвет, но оттенка `accent`. От бесцветного `accent` и он станет серым. */
export function tinted(hex, accent) {
  const [, own, middle] = toned(parts(hex).map((value) => value / 255));
  const [turn, strong] = toned(parts(accent).map((value) => value / 255));
  const full = own * Math.min(1, Math.max(0, (strong - 0.12) / 0.3));
  const reach = full * Math.min(middle, 1 - middle);
  const at = (shift) => {
    const place = (shift + turn / 30) % 12;
    return Math.round((middle - reach * Math.max(-1, Math.min(place - 3, 9 - place, 1))) * 255).toString(16).padStart(2, "0");
  };
  return `#${at(0)}${at(8)}${at(4)}`;
}
/** Обычные темы нарисованы под мятный цвет. С другим они меняют оттенок целиком, а не только кнопки. */
const CALM = ["ground", "panel", "raised", "line", "text", "soft"];
const SCENE = ["stage", "tile", "round", "round-hover", "clock", "plate", "shade", "logo", "base-open"];

// ------------------------------------------------------------------ тема одной строкой

const pickMore = (more) => Object.fromEntries(NAMES.map((name) => [name, more?.[name]]).filter(([, color]) => isColor(color)));
const within = (value, most, usual) => (Number.isFinite(value) ? Math.round(Math.min(most, Math.max(0, value))) : usual);

/** Фон, которому можно верить: незнакомое становится обычным. */
export function neatPaper(paper) {
  if (!paper || typeof paper !== "object") return null;
  const list = (Array.isArray(paper.colors) ? paper.colors : []).filter(isColor).slice(0, 4);
  const kind = paper.kind === "picture" && /^[0-9a-f-]{36}$/i.test(paper.picture ?? "") ? "picture" : paper.kind === "color" && list.length ? "color" : "";
  return { kind, colors: list, pattern: PATTERNS.some(([id]) => id === paper.pattern) ? paper.pattern : "", strength: within(paper.strength, 100, 50), picture: kind === "picture" ? paper.picture : null, dim: within(paper.dim, 80, 0), blur: within(paper.blur, 20, 0), tile: Boolean(paper.tile), x: within(paper.x, 100, 50), y: within(paper.y, 100, 50) };
}

/** Тема одной строкой: её можно отправить другу. Фон едет вместе с ней, если это не картинка. */
export function themeCode({ name, ground, text, accent, more }, paper = null) {
  const own = pickMore(more);
  const wall = paper && paper.kind !== "picture" && (paper.kind || paper.pattern) ? neatPaper(paper) : null;
  // Короткий вид понимают и прежние версии.
  if (!Object.keys(own).length && !wall) return `p2theme:${[ground, text, accent].map((color) => color.slice(1).toLowerCase()).join("-")}:${encodeURIComponent(name)}`;
  const about = JSON.stringify({ name, ground, text, accent, more: own, ...(wall && { paper: { kind: wall.kind, colors: wall.colors, pattern: wall.pattern, strength: wall.strength, dim: wall.dim } }) });
  return `p2theme2:${btoa(String.fromCharCode(...new TextEncoder().encode(about))).replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "")}`;
}

const nameOf = (name) => (typeof name === "string" && [...name].slice(0, 30).join("").trim()) || tr("Без имени");

export function readTheme(code) {
  const rich = /^p2theme2:([\w-]{1,20000})$/.exec(code.trim());
  if (rich) {
    try {
      const bytes = Uint8Array.from(atob(rich[1].replaceAll("-", "+").replaceAll("_", "/")), (letter) => letter.charCodeAt(0));
      const got = JSON.parse(new TextDecoder().decode(bytes));
      if (!isPalette(got)) return null;
      const paper = neatPaper(got.paper);
      return { name: nameOf(got.name), ground: got.ground, text: got.text, accent: got.accent, more: pickMore(got.more), ...(paper && paper.kind !== "picture" && { paper }) };
    } catch {
      return null;
    }
  }
  const found = /^p2theme:([0-9a-f]{6})-([0-9a-f]{6})-([0-9a-f]{6}):([^\s:]{0,400})$/i.exec(code.trim());
  if (!found) return null;
  let name = "";
  try {
    name = decodeURIComponent(found[4]);
  } catch { /* имя испортилось, а цвета целы */ }
  return { name: nameOf(name), ground: `#${found[1]}`, text: `#${found[2]}`, accent: `#${found[3]}`, more: {} };
}

// ------------------------------------------------------------------ фон

const DOODLES = [["chat", 14, 12, -12], ["phone", 78, 22, 14], ["ear", 140, 8, -8], ["camera", 198, 30, 10], ["send", 34, 74, 8], ["hash", 104, 70, -16], ["voice", 166, 78, 12], ["clock", 214, 96, -10], ["mic", 8, 136, 10], ["screen", 66, 126, -8], ["people", 126, 136, 8], ["pin", 184, 142, 18], ["shieldOk", 36, 190, -10], ["clip", 98, 194, 14], ["flip", 152, 200, -14], ["chat", 206, 196, 12]];

/** Рисунок узора: размер плитки и что в ней; `glow` рисуется иначе. */
const DRAWN = {
  doodle: [240, 240, `<g stroke-width="1.5" fill="none" stroke-linecap="round" stroke-linejoin="round">${DOODLES.map(([name, x, y, turn]) => `<path transform="translate(${x} ${y}) rotate(${turn} 12 12)" d="${PATHS[name]}"/>`).join("")}</g>`],
  dots: [22, 22, '<circle cx="11" cy="11" r="1.7" stroke="none"/>'],
  grid: [28, 28, '<path fill="none" d="M0 .5h28M.5 0v28"/>'],
  waves: [40, 20, '<path fill="none" stroke-width="1.4" d="M0 10q10-10 20 0t20 0"/>'],
  cells: [42, 73, '<path fill="none" d="M21 0v12L0 24.5v24L21 61v12M21 12l21 12.5v24L21 61"/>'],
  stars: [90, 90, '<path stroke="none" d="M20 12l2 6 6 2-6 2-2 6-2-6-6-2 6-2zM66 48l3 9 9 3-9 3-3 9-3-9-9-3 9-3z"/><circle cx="62" cy="18" r="1.4" stroke="none"/><circle cx="24" cy="64" r="1.8" stroke="none"/>'],
  cross: [32, 32, '<path fill="none" stroke-width="1.6" stroke-linecap="round" d="M8 5v6M5 8h6M24 21v6M21 24h6"/>'],
};

function patternLayer(name, color, strength) {
  if (!strength) return null;
  if (name === "glow") return `radial-gradient(120% 75% at 100% 100%, ${color}${Math.round(strength * 0.9).toString(16).padStart(2, "0")}, transparent 72%)`;
  if (!DRAWN[name]) return null;
  const [width, height, inside] = DRAWN[name];
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" stroke="${color}" fill="${color}" opacity="${(strength / 100) * 0.42}">${inside}</svg>`;
  return `url("data:image/svg+xml,${encodeURIComponent(svg)}") 0 0 / ${width}px ${height}px`;
}

const gradient = ([one, two, three, four]) => {
  if (!two) return `linear-gradient(${one}, ${one})`;
  if (!three) return `linear-gradient(160deg, ${one}, ${two})`;
  return `radial-gradient(at 0% 0%, ${one}, transparent 62%), radial-gradient(at 100% 8%, ${two}, transparent 62%), radial-gradient(at 92% 100%, ${three}, transparent 66%), linear-gradient(${four ?? one}, ${four ?? one})`;
};

/** Картинки, которые уже достали: «номер/размытие» → обещание адреса. */
const pictures = new Map();

async function loadPicture(id, blur) {
  const data = await window.__TAURI__.core.invoke("wall", { id });
  if (!data.byteLength) throw new Error(tr("картинки фона нет"));
  const blob = new Blob([data]);
  return URL.createObjectURL(blur ? await soften(blob, blur) : blob);
}

function pictureUrl(id, blur) {
  const name = `${id}/${blur}`;
  if (!pictures.has(name)) {
    const url = loadPicture(id, blur);
    url.catch(() => pictures.delete(name));
    pictures.set(name, url);
    // Ползунок размытия оставил бы за собой два десятка картинок.
    for (const [old, gone] of pictures) {
      if (pictures.size <= 6) break;
      pictures.delete(old);
      gone.then((address) => setTimeout(() => URL.revokeObjectURL(address), 5000), () => {});
    }
  }
  return pictures.get(name);
}

/** Размывает сам: фильтры холста есть не в каждом WebView, а фильтр страницы считался бы на каждый кадр. */
async function soften(blob, blur) {
  const image = await createImageBitmap(blob);
  const scale = Math.min(1, 480 / Math.max(image.width, image.height));
  const [width, height] = [image.width, image.height].map((side) => Math.max(1, Math.round(side * scale)));
  const canvas = Object.assign(document.createElement("canvas"), { width, height });
  const pen = canvas.getContext("2d", { willReadFrequently: true });
  pen.imageSmoothingQuality = "high";
  pen.drawImage(image, 0, 0, width, height);
  image.close();
  const shot = pen.getImageData(0, 0, width, height);
  // Три средних подряд почти не отличить от настоящего размытия.
  for (let pass = 0; pass < 3; pass++) {
    average(shot.data, width, height, 4, width * 4, blur);
    average(shot.data, height, width, width * 4, 4, blur);
  }
  pen.putImageData(shot, 0, 0);
  return new Promise((resolve) => canvas.toBlob(resolve, "image/jpeg", 0.92));
}

function average(data, length, lines, step, stride, radius) {
  const reach = Math.min(radius, length - 1);
  const line = new Uint8ClampedArray(length);
  const at = (index) => Math.min(length - 1, Math.max(0, index));
  for (let row = 0; row < lines; row++) {
    for (let channel = 0; channel < 3; channel++) {
      const start = row * stride + channel;
      for (let index = 0; index < length; index++) line[index] = data[start + index * step];
      let sum = 0;
      for (let index = -reach; index <= reach; index++) sum += line[at(index)];
      for (let index = 0; index < length; index++) {
        data[start + index * step] = sum / (reach * 2 + 1);
        sum += line[at(index + reach + 1)] - line[at(index - reach)];
      }
    }
  }
}

const painting = new WeakMap();

/** Рисует фон внутри `host`. Пустой фон — это цвет темы. */
export async function paint(host, given) {
  const paper = neatPaper(given) ?? NO_PAPER;
  const mark = {};
  painting.set(host, mark);
  let base = null;
  if (paper.kind === "picture") {
    try {
      const url = await pictureUrl(paper.picture, paper.blur);
      if (painting.get(host) !== mark) return;
      base = paper.tile ? `url("${url}") 0 0 / 320px auto` : `url("${url}") ${paper.x}% ${paper.y}% / cover no-repeat`;
    } catch (error) {
      console.warn(error);
    }
    if (painting.get(host) !== mark) return;
  } else if (paper.kind === "color") {
    base = gradient(paper.colors);
  }
  const seen = getComputedStyle(document.documentElement);
  const color = paper.kind === "color" ? ink(mix(paper.colors[0], paper.colors[1] ?? paper.colors[0], 0.5)) : base ? "#ffffff" : seen.getPropertyValue("--mint").trim();
  const shade = base && paper.dim ? `linear-gradient(rgb(0 0 0 / ${paper.dim}%), rgb(0 0 0 / ${paper.dim}%))` : null;
  host.style.background = [patternLayer(paper.pattern, color, base ? paper.strength : paper.strength * 0.7), shade, base].filter(Boolean).join(", ");
  host.classList.toggle("papered", Boolean(base));
}

/** Фон разговора: свой, а без него общий. */
export const paperOf = (chat) => now.papers?.[chat] ?? now.paper ?? { ...NO_PAPER, pattern: now.wall ?? "" };

// ------------------------------------------------------------------ применить

const known = (list, value) => (list.some(([id]) => id === value) ? value : list[0][0]);

function fontOf(font) {
  if (font?.startsWith("own:")) {
    const name = font.slice(4).replace(/["\\;{}<>]/g, "").trim();
    return name && `"${name}", system-ui, sans-serif`;
  }
  return { round: 'ui-rounded, "Nunito", "Varela Round", "Comfortaa", "Quicksand", "Arial Rounded MT Bold", system-ui, sans-serif', serif: 'ui-serif, "Noto Serif", Georgia, "Times New Roman", serif', mono: 'ui-monospace, "Cascadia Mono", "Noto Sans Mono", "DejaVu Sans Mono", Consolas, monospace' }[font] ?? "";
}

const BASES = ["#f0b45c", "#a9c1f5", "#f2a59a", "#d7b9ee", "#d9d48a"];
const near = (one, two) => parts(one).reduce((sum, value, index) => sum + Math.abs(value - parts(two)[index]), 0) < 60;

let probe;
/** Каким этот цвет сейчас виден, вида #rrggbb. */
export function shown(name) {
  probe ??= Object.assign(document.createElement("i"), { hidden: true });
  if (!probe.isConnected) document.body.append(probe);
  probe.style.color = `var(${css(name)})`;
  const seen = getComputedStyle(probe).color;
  // «rgb(1, 2, 3)» или, если цвет смешанный, «color(srgb 0.1 0.2 0.3)».
  const scale = seen.startsWith("color(") ? 255 : 1;
  return `#${seen.match(/[\d.]+(e-\d+)?/g).slice(0, 3).map((value) => Math.round(value * scale).toString(16).padStart(2, "0")).join("")}`;
}
/** Выбранный главный цвет обычной темы: готовый или любой свой. */
export const colorOf = ({ accent }) => (isColor(accent) ? accent : ACCENTS.find(([id]) => id === known(ACCENTS, accent))[2]);

/** Та же тема с другим главным цветом. Оттенки за ним идут, а цвета, выбранные отдельно, остаются. */
export function recolored(theme, accent) {
  const follow = (color) => (near(color, tinted(color, theme.accent)) ? tinted(color, accent) : color);
  const { "on-mint": _, lit, ...more } = theme.more ?? {};
  return { ...theme, ground: follow(theme.ground), text: follow(theme.text), accent, more: Object.fromEntries(Object.entries(more).map(([name, color]) => [name, CALM.includes(name) && isColor(color) ? follow(color) : color])) };
}

/** Нынешнее оформление. */
export const worn = () => now;

/** Применяет оформление ко всей странице. Незнакомое значение — это обычное. */
export function dress(design) {
  now = { ...PLAIN, ...(design ?? now) };
  const root = document.documentElement;
  const own = (now.own ?? []).find((one) => one.id === now.theme && isPalette(one));
  const theme = own ? (light(own.ground) > 0.35 ? "light" : "dark") : known(THEMES, now.theme);
  const chosen = !own && isColor(now.accent) ? now.accent : "";
  // Сначала всё обычное: от него считаются оттенки.
  for (const name of ["accent", "ground", "text", "on-lit", ...NAMES]) root.style.removeProperty(css(name));
  Object.assign(root.dataset, { theme: theme === "system" ? (system.matches ? "light" : "dark") : theme, accent: known(ACCENTS, now.accent) });
  const usual = getComputedStyle(root);
  const bold = own ? own.accent : colorOf(now);
  const made = {};
  if (own || bold !== ACCENTS[0][2]) {
    for (const name of [...(own ? [] : CALM), ...SCENE]) {
      const color = usual.getPropertyValue(css(name)).trim();
      if (isColor(color)) made[name] = tinted(color, bold);
    }
  }
  if (chosen) Object.assign(made, { accent: chosen, "on-mint": ink(chosen) });
  const lit = isColor(own?.more?.lit) ? own.more.lit : contrast(bold, "#08110f") >= 4.5 ? bold : mix(bold, "#ffffff", 0.55);
  Object.assign(made, { lit, "on-lit": ink(lit) });
  // Метка первой базы — главного цвета: с остальными её путать нельзя.
  BASES.forEach((color, index) => { if (near(color, lit)) made[`base${index + 1}`] = "#8fd6d6"; });
  if (own) Object.assign(made, colors(own), { accent: own.accent }, pickMore(own.more));
  for (const [name, color] of Object.entries(made)) root.style.setProperty(css(name), color);
  if (own) {
    for (const [back, words] of Object.entries(ON)) {
      if (!isColor(own.more?.[back])) continue;
      for (const name of words) if (!isColor(own.more[name])) root.style.setProperty(css(name), readable(shown(name), own.more[back]));
    }
  }
  for (const [name, on] of Object.entries({ dense: now.dense, bubbles: now.bubbles, sides: now.bubbles && now.sides, "no-faces": !now.faces, names: now.names, square: now.square, spread: now.spread })) root.classList.toggle(name, Boolean(on));
  root.style.fontSize = `${(16 * Math.min(SIZES[1], Math.max(SIZES[0], now.size || 100))) / 100}px`;
  root.style.fontFamily = fontOf(now.font);
  root.style.setProperty("--letters", `${Math.min(180, Math.max(80, now.text || 100)) / 100}em`);
  root.style.setProperty("--radius", `${within(now.radius, 24, 14)}px`);
  root.style.setProperty("--solid", `${100 - within(now.clear, 70, 0)}%`);
  document.dispatchEvent(new Event("dressed"));
}

/** Светлая ли сейчас тема. */
export const isLight = () => document.documentElement.dataset.theme === "light";

system.addEventListener("change", () => dress());
dress();
