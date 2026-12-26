// Аватарки: показать, выбрать и сжать. Картинки ходят между устройствами напрямую, минуя сервер.

import { h, tool } from "./dom.js";
import { ask, notice, please } from "./link.js";

const SIDE = 256;
/** Столько байт весит аватарка самое большее: она лежит у каждого знакомого. */
const LIMIT = 20000;
export const TINTS = ["#f0b45c", "#8fd3a4", "#a9c1f5", "#f2a59a", "#d7b9ee", "#d9d48a", "#8fd6d6", "#c9ccc4"];

/** «база/человек» → какая картинка уже загружена. */
const known = new Map();

function load(person) {
  const place = `${person.base}/${person.id}`;
  const { at } = person.look;
  const last = known.get(place);
  if (last?.at === at) return last;
  const fresh = { at, url: null };
  fresh.ready = window.__TAURI__.core.invoke("face", { base: person.base, user: person.id }).then((data) => {
    if (!data.byteLength) throw new Error("аватарки нет");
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

/** Каким цветом рисовать человека, пока он не выбрал свой. */
export const tintOf = (person) => person.look?.tint ?? [...person.id].reduce((sum, letter) => (sum * 31 + letter.charCodeAt(0)) % 9973, 7) % 6;

/** Кружок человека: аватарка, а без неё — первая буква имени. */
export function face(person, extra = "") {
  const letter = [...(person.name || "?")][0].toUpperCase();
  const circle = h("span.face", { class: `t${tintOf(person)} ${extra}`, "aria-hidden": "true" }, h("span.letter", letter));
  if (person.look?.face && person.base) {
    const show = (url) => circle.replaceChildren(h("img", { src: url, alt: "", draggable: false }));
    const picture = load(person);
    if (picture.url) show(picture.url);
    else picture.ready.then(show, () => {});
  }
  return circle;
}

/** Кружок, который по нажатию открывает аватарку крупно. Без картинки это просто кружок. */
export function showFace(person, extra = "") {
  const circle = face(person, extra);
  if (!person.look?.face || !person.base) return circle;
  return h("button.show-face", { type: "button", title: "Посмотреть аватарку", "aria-label": `Аватарка: ${person.name}`, onclick: async () => {
    let src;
    try {
      src = await load(person).ready;
    } catch {
      return void notice("Аватарка ещё не загрузилась", true);
    }
    const dialog = h("dialog.viewer.portrait-view", { "aria-label": `Аватарка: ${person.name}`, onclick: () => dialog.close() },
      h("img", { src, alt: `Аватарка: ${person.name}`, draggable: false }), h("div.name", person.name), h("div.corner", tool("close", "Закрыть", () => dialog.close())));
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
  throw new Error("Эту картинку не вышло сжать, выберите другую");
}

export const inBase64 = (blob) => new Promise((resolve, reject) => {
  const reader = new FileReader();
  Object.assign(reader, { onload: () => resolve(reader.result.slice(reader.result.indexOf(",") + 1)), onerror: () => reject(reader.error) });
  reader.readAsDataURL(blob);
});

/** Двигаем и приближаем картинку, а в кружке остаётся то, что увидят другие. */
async function crop(file, { open, button }) {
  const src = URL.createObjectURL(file);
  const image = h("img", { src });
  try {
    await image.decode();
  } catch {
    URL.revokeObjectURL(src);
    notice("Эта картинка не открывается", true);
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
  const zoom = h("input", { type: "range", min: 1, max: 5, step: 0.01, "aria-label": "Приблизить" });
  zoom.value = 1;
  const setZoom = (value) => {
    zoom.value = value;
    scale = least * Number(zoom.value);
    draw();
  };
  zoom.addEventListener("input", () => setZoom(zoom.value));
  const frame = h("div.crop", {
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
    const dialog = open("Аватарка", [h("p.soft", "Сдвиньте картинку так, чтобы главное было в кружке."), frame, h("label.field", "Приблизить", zoom),
      h("div.actions", button("Отмена", () => dialog.close()), button("Готово", async () => {
        try {
          made = await squeeze(canvas);
        } catch (error) {
          return void notice(error.message, true);
        }
        dialog.close();
      }, "main"))], { onclose: () => { URL.revokeObjectURL(src); resolve(made); } });
  });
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
  const swatches = h("div.swatches", { role: "radiogroup", "aria-label": "Цвет" });
  const about = text({ value: me().look?.about ?? "", maxLength: 120, required: false, placeholder: "Например: на связи по вечерам" });
  const save = (more) => please("set_look", { base, tint: me().look?.tint ?? null, about: me().look?.about ?? "", ...more });
  const draw = () => {
    const now = me();
    if (!now) return;
    portrait.replaceChildren(showFace(now), h("div.grow.stack", h("div.actions",
      button(now.look?.face ? "Сменить картинку" : "Выбрать картинку", () => picker.click(), now.look?.face ? "" : "main"),
      now.look?.face && button("Убрать", () => please("set_face", { base, data: null })))));
    swatches.replaceChildren(...TINTS.map((color, tint) => {
      const one = h("button.swatch", { type: "button", role: "radio", "aria-checked": String(now.look?.tint === tint), "aria-label": `Цвет ${tint + 1}`, onclick: () => save({ tint }) }, [...now.name][0]?.toUpperCase());
      one.style.setProperty("--dot", color);
      return one;
    }));
  };
  draw();
  document.addEventListener("state", draw);
  const part = h("div.stack", portrait, picker,
    h("details", h("summary", "Цвет и пара слов о себе"), h("div.stack.deep", swatches,
      h("form", { onsubmit: async (event) => { event.preventDefault(); if (await save({ about: about.value })) notice("Сохранено"); } },
        h("label.field", "О себе", h("div.row", about, h("button.button", { type: "submit" }, "Сохранить")))))),
    h("p.soft.small", "Картинка сжимается до 20 КБ и идёт знакомым напрямую: на сервере её нет. Увидят её, когда вы окажетесь в сети одновременно."));
  return { part, stop: () => document.removeEventListener("state", draw) };
}
