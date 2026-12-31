// Общее для плитки в разговоре и отдельного окна стрима: меню, громкость и полный экран.

import { h, icon } from "./dom.js";
import { ask, notice, please } from "./link.js";
import { tr } from "./words.js";

/** Громкость человека или его стрима. Меняется сразу, пока ползунок ведут. */
export function volume(label, person, stream, known) {
  const range = h("input", { type: "range", min: 0, max: 200, step: 5 });
  const shown = h("span");
  const show = () => (shown.textContent = `${range.value}%`);
  const set = (settings) => {
    range.value = Math.round((settings[stream ? "stream_volumes" : "volumes"][person.id] ?? 1) * 100);
    show();
  };
  let wanted = null;
  let busy = false;
  range.addEventListener("input", async () => {
    show();
    wanted = range.value / 100;
    // Одна просьба за раз: ползунок шлёт их десятками.
    if (busy) return;
    busy = true;
    while (wanted !== null) {
      const value = wanted;
      wanted = null;
      await please("volume", { user: person.id, stream, value });
    }
    busy = false;
  });
  if (known) set(known);
  else ask("settings").then(set, () => {});
  return h("label.field", h("span.row", h("span.grow", label), shown), range);
}

let opened = null;

export function closeMenu() {
  opened?.remove();
  opened = null;
}

/** Меню у курсора, а с `drop` — под самой кнопкой или над ней, если снизу нет места. `items` — ползунки и
 * тройки «значок, подпись, действие». */
export function openMenu(event, title, items, drop = false) {
  event.preventDefault();
  event.stopPropagation();
  closeMenu();
  const menu = h("div.menu", { role: "menu", "aria-label": title }, h("div.soft.small.cut", title), items.filter(Boolean).map((item) => (item instanceof Node ? item : h("button.item", {
    type: "button",
    role: "menuitem",
    onclick: () => { closeMenu(); item[2](); },
  }, icon(item[0]), h("span.grow", item[1])))));
  opened = menu;
  // На весь экран показана только сцена: снаружи неё меню не было бы видно.
  document.body.append(menu);
  const button = event.currentTarget?.getBoundingClientRect?.();
  let [x, y] = !drop && (event.clientX || event.clientY) ? [event.clientX, event.clientY] : [button?.left ?? 0, button?.bottom ?? 0];
  if (drop && button) y = y + 6 + menu.offsetHeight + 8 > innerHeight ? button.top - 6 - menu.offsetHeight : y + 6;
  menu.style.left = `${Math.max(8, Math.min(x, innerWidth - menu.offsetWidth - 8))}px`;
  menu.style.top = `${Math.max(8, Math.min(y, innerHeight - menu.offsetHeight - 8))}px`;
  menu.querySelector("input, button")?.focus({ preventScroll: true });
}

document.addEventListener("pointerdown", (event) => { if (opened && !opened.contains(event.target)) closeMenu(); }, true);
document.addEventListener("keydown", (event) => {
  if (event.key !== "Escape" || !opened) return;
  event.stopImmediatePropagation();
  closeMenu();
}, true);
window.addEventListener("blur", closeMenu);
window.addEventListener("resize", closeMenu);

export const cannotPin = () => notice(tr("В этом сеансе Linux окно закрепляет только система: нажмите Alt+Пробел в окне стрима и выберите «Всегда сверху»"));

/** Прячет кнопки и курсор, пока мышь не трогают. Возвращает функцию, которая всё отменяет. */
export function hideWhenIdle(host) {
  let timer = 0;
  const wake = () => {
    host.classList.remove("idle");
    clearTimeout(timer);
    timer = setTimeout(() => {
      if (opened || host.querySelector(".controls :focus-visible, .corner :focus-visible")) wake();
      else host.classList.add("idle");
    }, 2500);
  };
  const events = ["pointermove", "pointerdown", "keydown"];
  events.forEach((name) => document.addEventListener(name, wake));
  wake();
  return () => {
    clearTimeout(timer);
    events.forEach((name) => document.removeEventListener(name, wake));
    host.classList.remove("idle");
  };
}
