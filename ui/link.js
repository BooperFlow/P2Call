// Связь страницы с приложением: просьбы, ошибки и короткие сообщения. Общее для всех окон.

import { h } from "./dom.js";

export const ask = (name, args) => window.__TAURI__.core.invoke("ask", { ask: args ? { name, args } : { name } });

/** Просьба, об ошибке которой достаточно сказать. */
export async function please(name, args) {
  try {
    return { value: await ask(name, args) };
  } catch (error) {
    notice(String(error), true);
    return null;
  }
}

export function notice(text, error = false) {
  const note = h("div.notice", { class: error ? "error" : "", onclick: () => note.remove() }, text);
  const host = document.getElementById("notices");
  while (host.children.length > 2) host.firstChild.remove();
  host.append(note);
  setTimeout(() => note.remove(), error ? 8000 : 4500);
}
