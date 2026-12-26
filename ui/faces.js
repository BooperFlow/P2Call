// Аватарки: показать, выбрать и сжать. Картинки ходят между устройствами напрямую, минуя сервер.

import { h, tool } from "./dom.js";
import { ask, notice, please } from "./link.js";
import { tr } from "./words.js";

const SIDE = 256;
/** Столько байт весит аватарка самое большее: она лежит у каждого знакомого. */
const LIMIT = 20000;
/** Сколько цветов у кружков; сами они лежат в style.css. */
const TINTS = 8;

/** «что/база/номер» → какая картинка уже загружена. */
const known = new Map();

/** `at` меняется вместе с картинкой: по нему видно, что прежняя устарела. */
function fetched(command, at, where) {
  const place = [command, ...Object.values(where)].join("/");
  const last = known.get(place);
  if (last?.at === at) return last;
  const fresh = { at, url: null };
  fresh.ready = window.__TAURI__.core.invoke(command, where).then((data) => {
    if (!data.byteLength) throw new Error(tr("аватарки нет"));
    fresh.url = URL.createObjectURL(new Blob([data]));
    // Прежняя ещё может быть на экране, пока его не перерисуют.
    if (last?.url) setTimeout(() => URL.revokeObjectURL(last.url), 5000);
    return fresh.url;
  });
  // Не вышло — в следующий раз попробуем снова, а пока останется буква.
  fresh.ready.catch(() => known.get(place) === fresh && known.delete(place));
  known.set(place, fresh);
  return fresh;
}

const load = (person) => fetched("face", person.look.at, { base: person.base, user: person.id });

function fill(host, picture) {
  const show = (url) => host.replaceChildren(h("img", { src: url, alt: "", draggable: false }));
  if (picture.url) show(picture.url);
  else picture.ready.then(show, () => {});
}

/** Каким цветом рисовать человека, пока он не выбрал свой. */
export const tintOf = (person) => person.look?.tint ?? [...person.id].reduce((sum, letter) => (sum * 31 + letter.charCodeAt(0)) % 9973, 7) % 6;

/** Кружок человека: аватарка, а без неё — первая буква имени. */
export function face(person, extra = "") {
  const letter = [...(person.name || "?")][0].toUpperCase();
  const circle = h("span.face", { class: `t${tintOf(person)} ${extra}`, "aria-hidden": "true" }, h("span.letter", letter));
  if (person.look?.face && person.base) fill(circle, load(person));
  return circle;
}

/** Две буквы вместо картинки сервера. */
function initials(name) {
  const words = name.split(/[\s_-]+/).filter(Boolean);
  // «Клуб 10» и «Клуб 11» по двум буквам не отличить.
  if (words.length > 1 && /^\d{1,2}$/.test(words.at(-1))) return ([...words[0]][0] + words.at(-1)).toUpperCase();
  const letters = words.length > 1 ? words.slice(0, 2).map((word) => [...word][0]) : [...(words[0] ?? "?")].slice(0, 2);
  return letters.join("").toUpperCase();
}

const tint = (id) => [...id].reduce((all, letter) => (all * 31 + letter.charCodeAt(0)) % 9973, 7) % 8;

/** Квадратик сервера: картинка, а без неё — буквы. */
export function crest(server, extra = "") {
  const plate = h("span.plate-letters", { class: `t${tint(server.id)} ${extra}`, "aria-hidden": "true" }, initials(server.name));
  if (server.face) fill(plate, fetched("crest", server.face, { base: server.base, server: server.id }));
  return plate;
}

/** Кружок, который по нажатию открывает аватарку крупно. Без картинки это просто кружок. */
export function showFace(person, extra = "") {
  const circle = face(person, extra);
  if (!person.look?.face || !person.base) return circle;
  return h("button.show-face", { type: "button", title: tr("Посмотреть аватарку"), "aria-label": tr`Аватарка: ${person.name}`, onclick: async () => {
    let src;
    try {
      src = await load(person).ready;
    } catch {
      return void notice(tr("Аватарка ещё не загрузилась"), true);
    }
    const dialog = h("dialog.viewer.portrait-view", { "aria-label": tr`Аватарка: ${person.name}`, onclick: () => dialog.close() },
      h("img", { src, alt: tr`Аватарка: ${person.name}`, draggable: false }), h("div.name", person.name), h("div.corner", tool("close", tr("Закрыть"), () => dialog.close())));
    dialog.addEventListener("close", () => dialog.remove());
    document.body.append(dialog);
    dialog.showModal();
  } }, circle);
}

/** Сжимает холст, пока он не станет достаточно лёгким. */
async function squeeze(canvas) {
  for (const quality of [0.86, 0.76, 0.66, 0.54, 0.42, 0.3, 0.15]) {
    const blob = await new Promise((resolve) => canvas.toBlob(resolve, "image/jpeg", quality));
    if (blob && blob.size <= LIMIT) return blob;
  }
  throw new Error(tr("Эту картинку не вышло сжать, выберите другую"));
}

export const inBase64 = (blob) => new Promise((resolve, reject) => {
  const reader = new FileReader();
  Object.assign(reader, { onload: () => resolve(reader.result.slice(reader.result.indexOf(",") + 1)), onerror: () => reject(reader.error) });
  reader.readAsDataURL(blob);
});

/** Двигаем и приближаем картинку, а в кружке остаётся то, что увидят другие. */
async function crop(file, { open, button }, { round = true } = {}) {
  const src = URL.createObjectURL(file);
  const image = h("img", { src });
  try {
    await image.decode();
  } catch {
    URL.revokeObjectURL(src);
    notice(tr("Эта картинка не открывается"), true);
    return null;
  }
  const { naturalWidth: width, naturalHeight: height } = image;
  const canvas = h("canvas", { width: SIDE, height: SIDE });
  const pen = canvas.getContext("2d");
  pen.imageSmoothingQuality = "high";
  const least = SIDE / Math.min(width, height);
  let [scale, x, y] = [least, width / 2, height / 2];
  const draw = () => {
    const half = SIDE / 2 / scale;
    x = Math.min(width - half, Math.max(half, x));
    y = Math.min(height - half, Math.max(half, y));
    // Прозрачного в JPEG не бывает: иначе фон стал бы чёрным.
    pen.fillStyle = "#ffffff";
    pen.fillRect(0, 0, SIDE, SIDE);
    pen.drawImage(image, SIDE / 2 - x * scale, SIDE / 2 - y * scale, width * scale, height * scale);
  };
  draw();
  const zoom = h("input", { type: "range", min: 1, max: 5, step: 0.01, "aria-label": tr("Приблизить") });
  zoom.value = 1;
  const setZoom = (value) => {
    zoom.value = value;
    scale = least * Number(zoom.value);
    draw();
  };
  zoom.addEventListener("input", () => setZoom(zoom.value));
  const frame = h("div.crop", { class: round ? "" : "plate",
    onpointerdown: (event) => frame.setPointerCapture(event.pointerId),
    onpointermove: (event) => {
      if (!frame.hasPointerCapture(event.pointerId)) return;
      const step = SIDE / frame.clientWidth / scale;
      x -= event.movementX * step;
      y -= event.movementY * step;
      draw();
    },
    onwheel: (event) => { event.preventDefault(); setZoom(Number(zoom.value) - Math.sign(event.deltaY) * 0.15); },
  }, canvas);
  return new Promise((resolve) => {
    let made = null;
    const dialog = open(round ? tr("Аватарка") : tr("Картинка сервера"), [h("p.soft", round ? tr("Сдвиньте картинку так, чтобы главное было в кружке.") : tr("Сдвиньте картинку так, чтобы главное было в рамке.")), frame, h("label.field", tr("Приблизить"), zoom),
      h("div.actions", button(tr("Отмена"), () => dialog.close()), button(tr("Готово"), async () => {
        try {
          made = await squeeze(canvas);
        } catch (error) {
          return void notice(error.message, true);
        }
        dialog.close();
      }, "main"))], { onclose: () => { URL.revokeObjectURL(src); resolve(made); } });
  });
}

/** Картинка сервера: видна всем, а меняет её владелец. */
export function crestPart(server, parts) {
  const { base, id } = server;
  const picker = h("input", { type: "file", accept: "image/*", hidden: true, onchange: async () => {
    const [file] = picker.files;
    picker.value = "";
    const made = file && (await crop(file, parts, { round: false }));
    if (made) await please("set_crest", { base, server: id, data: await inBase64(made) });
  } });
  const look = h("div");
  const acts = h("div.actions");
  const draw = (now) => {
    look.replaceChildren(crest(now, "large"));
    if (now.mine) acts.replaceChildren(...[parts.button(now.face ? tr("Сменить картинку") : tr("Выбрать картинку"), () => picker.click()),
      now.face && parts.button(tr("Убрать"), () => please("set_crest", { base, server: id, data: null }))].filter(Boolean));
  };
  draw(server);
  return { look, acts: server.mine && h("div.stack", acts, picker), draw };
}

/** Своя внешность в карточке базы. `me` спрашиваем каждый раз: она могла смениться. */
export function lookPart(base, me, parts) {
  const { button, text } = parts;
  const portrait = h("div.portrait");
  const picker = h("input", { type: "file", accept: "image/*", hidden: true, onchange: async () => {
    const [file] = picker.files;
    picker.value = "";
    const made = file && (await crop(file, parts));
    if (made) await please("set_face", { base, data: await inBase64(made) });
  } });
  const swatches = h("div.swatches", { role: "radiogroup", "aria-label": tr("Цвет") });
  const about = text({ value: me().look?.about ?? "", maxLength: 120, required: false, placeholder: tr("Например: на связи по вечерам") });
  const save = (more) => please("set_look", { base, tint: me().look?.tint ?? null, about: me().look?.about ?? "", ...more });
  const draw = () => {
    const now = me();
    if (!now) return;
    portrait.replaceChildren(showFace(now), h("div.grow.stack", h("div.actions",
      button(now.look?.face ? tr("Сменить картинку") : tr("Выбрать картинку"), () => picker.click(), now.look?.face ? "" : "main"),
      now.look?.face && button(tr("Убрать"), () => please("set_face", { base, data: null })))));
    swatches.replaceChildren(...Array.from({ length: TINTS }, (_, tint) => {
      const one = h("button.swatch", { type: "button", role: "radio", "aria-checked": String(now.look?.tint === tint), "aria-label": tr`Цвет ${tint + 1}`, onclick: () => save({ tint }) }, [...now.name][0]?.toUpperCase());
      one.style.setProperty("--dot", `var(--face${tint})`);
      return one;
    }));
  };
  draw();
  document.addEventListener("state", draw);
  const part = h("div.stack", portrait, picker,
    h("details", h("summary", tr("Цвет и пара слов о себе")), h("div.stack.deep", swatches,
      h("form", { onsubmit: async (event) => { event.preventDefault(); if (await save({ about: about.value })) notice(tr("Сохранено")); } },
        h("label.field", tr("О себе"), h("div.row", about, h("button.button", { type: "submit" }, tr("Сохранить"))))))),
    h("p.soft.small", tr("Картинка сжимается до 20 КБ и идёт знакомым напрямую: на сервере её нет. Увидят её, когда вы окажетесь в сети одновременно.")));
  return { part, stop: () => document.removeEventListener("state", draw) };
}
