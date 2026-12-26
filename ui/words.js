// Язык приложения. Ключ перевода — сама русская фраза, поэтому забытое видно сразу: оно по-русски.

export const LANGUAGES = [
  ["ru", "Русский"], ["en", "English"], ["uk", "Українська"], ["be", "Беларуская"],
  ["pl", "Polski"], ["de", "Deutsch"], ["fr", "Français"], ["it", "Italiano"],
];

const ask = (name, args) => window.__TAURI__.core.invoke("ask", { ask: args ? { name, args } : { name } });

/** Язык системы, если мы его знаем, а иначе английский. */
function guess() {
  const wanted = (navigator.languages?.length ? navigator.languages : [navigator.language ?? ""]).map((one) => one.slice(0, 2).toLowerCase());
  return wanted.find((one) => LANGUAGES.some(([known]) => known === one)) ?? "en";
}

async function choose() {
  const chosen = await ask("language").catch(() => "ru");
  if (chosen) return chosen;
  const language = guess();
  await ask("set_language", { language, quiet: true }).catch(() => {});
  return language;
}

export let locale = "ru";
let words = {};

/** Берёт язык до того, как загрузятся остальные файлы: в них фразы переводятся сразу. */
export async function prepare() {
  locale = await choose();
  if (locale !== "ru") words = await import(`./words/${locale}.js`).then((module) => module.default, () => ({}));
  document.documentElement.lang = locale;
  window.__TAURI__.event.listen("language", () => location.reload());
}

/** Перевод: `tr("Чат")` или tr`Удалить ${имя}?`. */
export function tr(text, ...parts) {
  const key = typeof text === "string" ? text : text.reduce((all, piece, index) => `${all}{${index - 1}}${piece}`);
  const found = words[key] ?? key;
  return typeof text === "string" ? found : found.replace(/\{(\d)\}/g, (_, index) => parts[index]);
}

export const setLanguage = (language) => ask("set_language", { language, quiet: false });