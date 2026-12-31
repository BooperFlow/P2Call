// Мелочи для построения страницы. Чужой текст попадает в неё только как текст, не как разметка.

import { LANGUAGES, locale, setLanguage, tr } from "./words.js";

/** h("button.main", { onclick }, "Войти") */
export function h(what, ...parts) {
  const [tag, ...classes] = what.split(".");
  const element = document.createElement(tag || "div");
  element.classList.add(...classes);
  add(element, parts);
  return element;
}

function add(element, parts) {
  for (const part of parts.flat(3)) {
    if (part === null || part === undefined || part === false) continue;
    if (part instanceof Node || typeof part !== "object") element.append(part);
    else set(element, part);
  }
}

function set(element, options) {
  for (const [name, value] of Object.entries(options)) {
    if (value === undefined || value === null) continue;
    if (name === "class") element.classList.add(...String(value).split(" ").filter(Boolean));
    else if (name === "data") Object.assign(element.dataset, value);
    else if (name in element) element[name] = value;
    else if (value !== false) element.setAttribute(name, value === true ? "" : value);
  }
}

export const PATHS = {
  brush: "M20 4c-5 1-9 5-11 9l2 2c4-2 8-6 9-11zM8 14c-2 0-3 1.500-3 3 0 1.500-1 2-2 2.500 3 1.500 7 .500 7-3.500z",
  edit: "M4 20l1-4L16 5l3 3L8 19zM14 7l3 3",
  back: "M15 5l-7 7 7 7",
  plus: "M12 5v14M5 12h14",
  copy: "M9 9h10v11H9zM15 9V4H5v11h4",
  trash: "M5 7h14M10 7V4h4v3M7 7l1 13h8l1-13M10 11v5M14 11v5",
  close: "M6 6l12 12M18 6L6 18",
  more: "M5 12h.01M12 12h.01M19 12h.01",
  gear: "M12 9a3 3 0 100 6 3 3 0 000-6zM19 12a7 7 0 00-.1-1.2l2-1.5-2-3.4-2.3 1a7 7 0 00-2.1-1.2L14 3h-4l-.5 2.7a7 7 0 00-2.1 1.2l-2.3-1-2 3.4 2 1.5a7 7 0 000 2.4l-2 1.5 2 3.4 2.3-1a7 7 0 002.1 1.2L10 21h4l.5-2.7a7 7 0 002.1-1.2l2.3 1 2-3.4-2-1.5c.1-.4.1-.8.1-1.2z",
  tone: "M6 4v9M6 17v3M12 4v3M12 11v9M18 4v9M18 17v3M4 15h4M10 9h4M16 15h4",
  bell: "M6 16v-5a6 6 0 0112 0v5l2 2H4zM10 21h4",
  mic: "M12 3a3 3 0 00-3 3v5a3 3 0 006 0V6a3 3 0 00-3-3zM5 11a7 7 0 0014 0M12 18v3",
  micOff: "M4 4l16 16M9 9v2a3 3 0 004.5 2.6M15 11V6a3 3 0 00-5.8-1M5 11a7 7 0 0010.5 6M19 11a7 7 0 01-.8 3.2M12 18v3",
  ear: "M4 14v-2a8 8 0 0116 0v2M4 14h3v6H5a1 1 0 01-1-1zM20 14h-3v6h2a1 1 0 001-1z",
  earOff: "M4 4l16 16M4 14v-2a8 8 0 012-5.3M10 4.3A8 8 0 0120 12v2M4 14h3v6H5a1 1 0 01-1-1zM17 14h3v3",
  earpiece: "M8 3h8a1 1 0 011 1v16a1 1 0 01-1 1H8a1 1 0 01-1-1V4a1 1 0 011-1zM10.500 6h3M12 18h.01M3.500 9.500a4 4 0 000 5M20.500 9.500a4 4 0 010 5",
  wireless: "M7 8l10 8-5 4V4l5 4L7 16",
  camera: "M4 7h10a1 1 0 011 1v8a1 1 0 01-1 1H4a1 1 0 01-1-1V8a1 1 0 011-1zM15 11l6-3v8l-6-3",
  flip: "M4 12a8 8 0 0113.7-5.6L20 9M20 4v5h-5M20 12a8 8 0 01-13.7 5.6L4 15M4 20v-5h5",
  check: "M5 12l5 5 9-10",
  down: "M7 10l5 5 5-5",
  find: "M11 5a6 6 0 100 12 6 6 0 000-12zM20 20l-4.7-4.7",
  clip: "M20 11l-8.5 8.5a5 5 0 01-7-7L13 4a3.3 3.3 0 014.7 4.7L9.5 17a1.7 1.7 0 01-2.4-2.4L14.5 7",
  file: "M6 3h8l5 5v12a1 1 0 01-1 1H6a1 1 0 01-1-1V4a1 1 0 011-1zM14 3v5h5",
  folder: "M3 7a1 1 0 011-1h5l2 2h9a1 1 0 011 1v9a1 1 0 01-1 1H4a1 1 0 01-1-1z",
  download: "M12 4v11M7 11l5 5 5-5M4 20h16",
  pause: "M8 5v14M16 5v14",
  base: "M4 6h16v5H4zM4 13h16v5H4zM7 8.5h.01M7 15.5h.01",
  screen: "M4 5h16a1 1 0 011 1v9a1 1 0 01-1 1H4a1 1 0 01-1-1V6a1 1 0 011-1zM9 20h6M12 16v4",
  phone: "M6 3h3l2 5-2.5 1.5a11 11 0 006 6L16 13l5 2v3a3 3 0 01-3 3A15 15 0 013 6a3 3 0 013-3z",
  hangUp: "M3 14c0-3 4-5 9-5s9 2 9 5v2l-5 1v-3c-2.5-.8-5.5-.8-8 0v3l-5-1z",
  voice: "M4 10v4h3l5 4V6L7 10zM16 9a4 4 0 010 6M18.5 6.5a8 8 0 010 11",
  chat: "M5 5h14a1 1 0 011 1v10a1 1 0 01-1 1h-8l-5 4v-4H5a1 1 0 01-1-1V6a1 1 0 011-1z",
  hash: "M9 4L7 20M17 4l-2 16M4 9h16M3 15h16",
  shield: "M12 3l7 3v5c0 5-3 8-7 10-4-2-7-5-7-10V6z",
  shieldOk: "M12 3l7 3v5c0 5-3 8-7 10-4-2-7-5-7-10V6zM9 12l2 2 4-4",
  send: "M4 12l16-8-5 16-3-6z",
  full: "M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5",
  popout: "M14 4h6v6M20 4l-9 9M10 5H5a1 1 0 00-1 1v13a1 1 0 001 1h13a1 1 0 001-1v-5",
  pin: "M9 4h6l-1 6 3 3H7l3-3zM12 13v7",
  clock: "M12 4a8 8 0 100 16 8 8 0 000-16zM12 8v4l3 2",
  invite: "M10 11a3.5 3.5 0 100-7 3.5 3.5 0 000 7zM3.5 20a6.5 6.5 0 0113 0M19 7v6M16 10h6",
  people: "M9 11a3.5 3.5 0 100-7 3.5 3.5 0 000 7zM2.5 20a6.5 6.5 0 0113 0M16 4.5a3.5 3.5 0 010 6.3M18 14.5a6.5 6.5 0 013.5 5.5",
};

const calm = matchMedia("(prefers-reduced-motion: reduce)");

/** Мягко показывает то, что только что появилось. Кому движение мешает, тот увидит его сразу. */
export function appear(element, { x = 0, y = 6, time = 160 } = {}) {
  if (!calm.matches) element?.animate([{ opacity: 0, transform: `translate(${x}px, ${y}px)` }, { opacity: 1, transform: "none" }], { duration: time, easing: "ease-out" });
}

export function icon(name) {
  const space = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(space, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  svg.classList.add("icon", `icon-${name}`);
  const path = document.createElementNS(space, "path");
  path.setAttribute("d", PATHS[name]);
  svg.append(path);
  return svg;
}

/** Кнопка-значок: подпись читают вслух и видят при наведении. */
export function tool(name, label, onclick, extra = "") {
  return h("button.tool", { type: "button", title: label, "aria-label": label, onclick, class: extra }, icon(name));
}

/** Текст, в котором адреса сайтов стали ссылками. */
export function linked(text, open) {
  const parts = [];
  let from = 0;
  for (const found of text.matchAll(/https?:\/\/[^\s<>"']+/g)) {
    const url = found[0].replace(/[.,;:!?)\]]+$/, "");
    parts.push(text.slice(from, found.index));
    parts.push(h("a", { href: url, onclick: (event) => { event.preventDefault(); open(url); } }, url));
    from = found.index + url.length;
  }
  return [...parts, text.slice(from)];
}

/** `secret` — это код с ключами, и системе не надо хранить его в журнале копирования. */
export async function copy(text, secret = false) {
  // В Linux пометить копию нечем, а после ожидания WebKit уже не дал бы странице копировать самой.
  if (/Windows|Android/.test(navigator.userAgent)) {
    try {
      if (await window.__TAURI__.core.invoke("ask", { ask: { name: "copy", args: { text, secret } } })) return;
    } catch (error) {
      console.warn("clipboard:", error);
    }
  }
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    // Не каждый WebView умеет Clipboard API.
    const area = h("textarea", { value: text });
    (document.querySelector("dialog[open]") ?? document.body).append(area);
    area.select();
    document.execCommand("copy");
    area.remove();
  }
}

/** Выбор языка. Слово Language поймёт и тот, кому достался незнакомый язык. */
export const languages = () => h("label.field", locale === "en" ? "Language" : `${tr("Язык")} · Language`, h("select", { onchange: (event) => setLanguage(event.target.value) },
  LANGUAGES.map(([value, name]) => h("option", { value, lang: value, selected: value === locale }, name))));
