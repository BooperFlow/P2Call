// Оформление: тема, цвет, размер букв, рисунок переписки. Живёт на устройстве и никуда не уходит.

export const THEMES = [["system", "Как в системе"], ["dark", "Тёмная"], ["black", "Чёрная"], ["light", "Светлая"]];
export const ACCENTS = [["mint", "Мятный", "#5fe0b0"], ["sky", "Голубой", "#7fc4ff"], ["violet", "Сиреневый", "#c4b0ff"], ["rose", "Розовый", "#ff9fbf"], ["amber", "Янтарный", "#f5c156"], ["plain", "Спокойный", "#dfe5e1"]];
export const WALLS = [["", "Без рисунка"], ["dots", "Точки"], ["grid", "Клетка"], ["waves", "Волны"], ["glow", "Сияние"]];
export const SIZES = [85, 140];

const system = matchMedia("(prefers-color-scheme: light)");
let now = null;

// ------------------------------------------------------------------ свои темы

const HEX = /^#[0-9a-f]{6}$/i;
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

export const isPalette = (one) => Boolean(one) && [one.ground, one.text, one.accent].every((color) => typeof color === "string" && HEX.test(color));

/** Из трёх цветов — все остальные. */
function colors({ ground, text, accent }) {
  const bright = light(ground) > 0.35;
  return {
    ground, text, mint: accent,
    panel: mix(ground, text, 0.055), raised: mix(ground, text, 0.12), line: mix(ground, text, 0.2), soft: mix(text, ground, 0.32),
    "on-mint": contrast(accent, "#ffffff") > contrast(accent, "#101614") ? "#ffffff" : "#101614",
    warm: bright ? "#8a5a00" : "#f0b45c", bad: bright ? "#b3261e" : "#ff8073",
  };
}
const NAMES = ["ground", "text", "mint", "panel", "raised", "line", "soft", "on-mint", "warm", "bad"];

/** Тема одной строкой: её можно отправить другу. */
export const themeCode = ({ name, ground, text, accent }) => `p2theme:${[ground, text, accent].map((color) => color.slice(1).toLowerCase()).join("-")}:${encodeURIComponent(name)}`;
export function readTheme(code) {
  const found = /^p2theme:([0-9a-f]{6})-([0-9a-f]{6})-([0-9a-f]{6}):([^\s:]{0,400})$/i.exec(code.trim());
  if (!found) return null;
  let name = "Без имени";
  try {
    name = decodeURIComponent(found[4]).slice(0, 30) || name;
  } catch { /* имя испортилось, а цвета целы */ }
  return { name, ground: `#${found[1]}`, text: `#${found[2]}`, accent: `#${found[3]}` };
}

const known = (list, value) => (list.some(([id]) => id === value) ? value : list[0][0]);

/** Применяет оформление ко всей странице. Незнакомое значение — это обычное. */
export function dress(design) {
  now = design ?? now ?? {};
  const root = document.documentElement;
  const own = (now.own ?? []).find((one) => one.id === now.theme && isPalette(one));
  const drawn = own && colors(own);
  for (const name of NAMES) drawn ? root.style.setProperty(`--${name}`, drawn[name]) : root.style.removeProperty(`--${name}`);
  const theme = own ? (light(own.ground) > 0.35 ? "light" : "dark") : known(THEMES, now.theme);
  Object.assign(root.dataset, { theme: theme === "system" ? (system.matches ? "light" : "dark") : theme, accent: known(ACCENTS, now.accent), wall: known(WALLS, now.wall) });
  root.classList.toggle("dense", Boolean(now.dense));
  root.classList.toggle("bubbles", Boolean(now.bubbles));
  root.style.fontSize = `${(16 * Math.min(SIZES[1], Math.max(SIZES[0], now.size || 100))) / 100}px`;
  document.dispatchEvent(new Event("dressed"));
}

/** Светлая ли сейчас тема. */
export const isLight = () => document.documentElement.dataset.theme === "light";

system.addEventListener("change", () => dress());
dress();
