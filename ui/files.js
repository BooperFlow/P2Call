// Фото и файлы в переписке, их скорость и срок, после которого всё исчезает.

import { h, icon, tool } from "./dom.js";
import { app, ask, notice, please } from "./app.js";
import { button, confirmed, form, open } from "./dialogs.js";
import { locale, tr } from "./words.js";

const photo = (base, id) => window.__TAURI__.core.invoke("photo", { base, id });

/** Что приложение говорит о каждом файле из открытого разговора. */
const views = new Map();
/** Картинки, которые уже показаны. Их держат в памяти, поэтому лишние отпускаем. */
const pictures = new Map();
const KEPT = 60;

const number = (value, digits) => value.toLocaleString(locale, { maximumFractionDigits: digits });

export function size(bytes) {
  const units = [tr("Б"), tr("КБ"), tr("МБ"), tr("ГБ"), tr("ТБ")];
  let at = 0;
  while (bytes >= 1000 && at < units.length - 1) [bytes, at] = [bytes / 1024, at + 1];
  return `${number(bytes, at && bytes < 100 ? 1 : 0)} ${units[at]}`;
}

const unit = (count, name) => new Intl.NumberFormat(locale, { style: "unit", unit: name, unitDisplay: "long" }).format(count);

/** «7 дней», «1 час» — самой крупной мерой, в которой выходит целое. */
export function term(seconds) {
  for (const [name, long] of [["day", 86400], ["hour", 3600], ["minute", 60]]) {
    if (seconds >= long && seconds % long === 0) return unit(seconds / long, name);
  }
  return unit(seconds, "second");
}

function left(seconds) {
  if (seconds < 60) return tr`${Math.max(1, Math.round(seconds))} с`;
  if (seconds < 3600) return tr`${Math.round(seconds / 60)} мин`;
  return tr`${Math.floor(seconds / 3600)} ч ${Math.round((seconds % 3600) / 60)} мин`;
}

const share = (done, whole) => (whole ? Math.min(100, Math.floor((done / whole) * 100)) : 100);

/** Строка о том, что с файлом сейчас. */
function words(view) {
  if (view.giving) {
    const { done, speed } = view.giving;
    return tr`Собеседник получает: ${share(done, view.size)}%${speed ? tr`, ${size(speed)}/с` : ""}`;
  }
  if (view.phase === "loading") {
    const rest = view.speed ? tr`, ${size(view.speed)}/с, осталось ${left((view.size - view.done) / view.speed)}` : "";
    return tr`${size(view.done)} из ${size(view.size)}${rest}`;
  }
  return {
    offered: size(view.size),
    here: size(view.size),
    waiting: tr("Ждём связи с собеседником. Всё, что уже получено, сохранится"),
    paused: tr`${size(view.size)}, остановлено`,
    lost: tr("Файла у отправителя больше нет, или его изменили"),
  }[view.phase];
}

export function remember(files) {
  Object.entries(files ?? {}).forEach(([id, view]) => views.set(id, view));
}

export function forgetFiles() {
  views.clear();
}

/** Приложение рассказало о файле: обновляем только его строку. */
export function onFile({ base, id, file }) {
  views.set(id, file);
  const shown = document.querySelector(`[data-file="${CSS.escape(id)}"]`);
  if (shown && shown.dataset.base === base) shown.redraw(file);
}

const save = async (base, id, file, name = "save_file") => {
  const got = await please(name, { base, id, title: file.name });
  return Boolean(got?.value);
};

/** Содержимое сообщения с фото или файлом. */
export function drawFile(base, id, file) {
  const view = views.get(id) ?? { phase: "lost", size: file.size, done: 0, speed: 0, giving: null, saved: false };
  return file.photo ? drawPhoto(base, id, file, view) : drawCard(base, id, file, view);
}

function bar(view) {
  const [done, moving] = view.giving ? [view.giving.done, true] : [view.done, view.phase === "loading"];
  const line = h("i");
  line.style.transform = `scaleX(${share(done, view.size) / 100})`;
  return moving && h("div.meter", { "aria-hidden": "true" }, line);
}

function drawCard(base, id, file, first) {
  const about = h("div.grow");
  const act = h("div");
  const card = h("div.file", { data: { file: id, base } }, icon("file"), about, act);
  card.redraw = (view) => {
    const step = (label, onclick, extra) => h("button.button", { type: "button", class: extra, onclick }, label);
    about.replaceChildren(h("div.cut", { title: file.name }, file.name), h("div.soft.small", words(view)), ...[bar(view)].filter(Boolean));
    const next = {
      offered: () => step(tr("Сохранить"), () => save(base, id, file), "main"),
      waiting: () => tool("pause", tr("Остановить"), () => please("pause_file", { base, id })),
      loading: () => tool("pause", tr("Остановить"), () => please("pause_file", { base, id })),
      paused: () => step(tr("Продолжить"), () => save(base, id, file, "resume_file")),
      lost: () => step(tr("Ещё раз"), () => save(base, id, file, "resume_file")),
      here: () => view.saved && tool(app.platform === "android" ? "popout" : "folder", app.platform === "android" ? tr("Открыть") : tr("Показать в папке"), () => please("show_file", { base, id })),
    }[view.phase]();
    // Кнопку под пальцем лишний раз не меняем: скорость приходит дважды в секунду.
    if (act.dataset.phase !== view.phase + view.saved) act.replaceChildren(...[next].filter(Boolean));
    act.dataset.phase = view.phase + view.saved;
  };
  card.redraw(first);
  return card;
}

async function load(base, id) {
  const known = pictures.get(id);
  if (known) return known;
  const data = await photo(base, id);
  if (!data.byteLength) throw new Error(tr("фото нет"));
  const url = URL.createObjectURL(new Blob([data]));
  pictures.set(id, url);
  if (pictures.size > KEPT) {
    const [[old, gone]] = pictures;
    pictures.delete(old);
    URL.revokeObjectURL(gone);
  }
  return url;
}

/** Фото грузятся, когда до них почти долистали: в длинной переписке их сотни. Запас считаем от
 *  самой ленты: от края окна он не работает, ведь ленту обрезает её собственная прокрутка. */
const watchers = new WeakMap();
function awaited(frame) {
  const list = frame.closest(".messages");
  // Лента ещё не на странице: спросим, когда её нарисуют.
  if (!list) return void requestAnimationFrame(() => frame.closest(".messages") && awaited(frame));
  if (!watchers.has(list)) {
    const watcher = new IntersectionObserver((entries) => entries.forEach(({ isIntersecting, target }) => {
      if (!isIntersecting) return;
      watcher.unobserve(target);
      target.show();
    }), { root: list, rootMargin: "400px" });
    watchers.set(list, watcher);
  }
  watchers.get(list).observe(frame);
}

function drawPhoto(base, id, file, first) {
  const [width, height] = file.photo;
  const note = h("span.small");
  const act = h("div");
  const image = h("img", { alt: file.name, hidden: true, draggable: false });
  const frame = h("button.photo", { type: "button", "aria-label": tr`Фото ${file.name}`, onclick: () => !image.hidden && look(base, id, file, image.src) }, image, note);
  // Место под фото занято заранее, чтобы переписка не прыгала.
  const scale = Math.min(1, 340 / width, 340 / height);
  frame.style.width = `${Math.max(72, Math.round(width * scale))}px`;
  frame.style.aspectRatio = `${width} / ${height}`;
  const host = h("div.shot", { data: { file: id, base } }, frame, act);
  frame.show = async () => {
    try {
      image.src = await load(base, id);
      image.hidden = false;
      note.hidden = true;
    } catch {
      note.textContent = tr("Фото не открылось");
    }
  };
  host.redraw = (view) => {
    act.replaceChildren(...(view.giving ? [h("div.soft.small", words(view))] : []));
    if (view.phase === "here") return image.hidden && awaited(frame);
    const again = view.phase === "lost" || view.phase === "paused";
    note.textContent = view.phase === "loading" ? words(view) : again ? tr("Фото не пришло") : tr("Фото ещё в пути");
    if (again) act.replaceChildren(button(tr("Ещё раз"), () => please("resume_file", { base, id, title: file.name })));
  };
  host.redraw(first);
  return host;
}

/** Фото целиком. */
function look(base, id, file, src) {
  const dialog = h("dialog.viewer", { "aria-label": file.name, onclick: (event) => event.target.tagName !== "BUTTON" && !event.target.closest("button") && dialog.close() },
    h("img", { src, alt: file.name }),
    h("div.corner",
      tool("download", tr("Сохранить"), async () => (await save(base, id, file)) && notice(app.phone ? tr("Сохранено") : tr("Сохранено в «Загрузках»"))),
      tool("close", tr("Закрыть"), () => dialog.close())));
  dialog.addEventListener("close", () => dialog.remove());
  document.body.append(dialog);
  dialog.showModal();
}

// ------------------------------------------------------------------ отправка

/** По столько передаём приложению файл, выбранный на странице: целиком большой не поместился бы в память. */
const PART = 4 << 20;

function chosen() {
  return new Promise((done) => {
    const input = h("input", { type: "file", multiple: true, onchange: () => done([...input.files]), oncancel: () => done([]) });
    input.click();
  });
}

/** На iPhone системное окно со снимками, камерой и файлами открывает сама страница. */
async function fromPage(base, chat) {
  const files = await chosen();
  if (!files.length) return;
  try {
    for (const file of files) {
      let at = 0;
      do {
        const part = new Uint8Array(await file.slice(at, at + PART).arrayBuffer());
        const last = at + part.length >= file.size;
        await window.__TAURI__.core.invoke("upload", part, { headers: { name: encodeURIComponent(file.name), at: String(at), last: last ? "1" : "0" } });
        at += part.length;
      } while (at < file.size);
    }
  } catch (error) {
    ask("drop_dropped").catch(() => {});
    return void notice(tr`Файлы не отправились: ${error}`, true);
  }
  askAboutOdd(await please("send_dropped", { base, chat }), base, chat);
}

export const attach = async ({ base, chat }) => (app.platform === "ios" ? fromPage(base, chat)
  : askAboutOdd(await please("send_files", { base, chat }), base, chat));

/** В этих файлах остались скрытые данные: отправить их всё равно решает человек. */
async function askAboutOdd(sent, base, chat) {
  const odd = sent?.value ?? [];
  if (!odd.length) return;
  const yes = await confirmed(tr("Отправить как есть?"), tr`Из этих файлов не вышло убрать место и время съёмки и другие скрытые данные: ${odd.join(", ")}. Получатель сможет их увидеть.`, tr("Отправить как есть"));
  please("send_raw", { base, chat, yes: Boolean(yes) });
}

/** На окно бросили файлы: спрашиваем, прежде чем отправить. */
export async function onDropped(list, place) {
  if (!place) {
    notice(tr("Сначала откройте разговор, в который нужно отправить файлы"));
    return void please("drop_dropped");
  }
  const { base, chat, title } = place;
  const names = list.slice(0, 5).map((one) => `${one.name} (${size(one.size)})`).join(", ");
  const text = list.length > 5 ? tr`${names} и ещё ${list.length - 5}` : names;
  if (await confirmed(tr`Отправить в «${title}»?`, text, tr("Отправить"), "main")) askAboutOdd(await please("send_dropped", { base, chat }), base, chat);
  else please("drop_dropped");
}

/** Картинка из буфера обмена. */
export function onPaste(event, place) {
  const picture = [...(event.clipboardData?.files ?? [])].find((file) => file.type.startsWith("image/"));
  if (!picture || !place) return;
  event.preventDefault();
  const src = URL.createObjectURL(picture);
  const dialog = form(tr`Отправить в «${place.title}»?`, h("img.preview", { src, alt: tr("Картинка из буфера обмена") }), tr("Отправить"), async () => {
    const data = await new Promise((resolve, reject) => {
      const reader = Object.assign(new FileReader(), { onload: () => resolve(reader.result), onerror: () => reject(reader.error) });
      reader.readAsDataURL(picture);
    });
    await ask("send_picture", { base: place.base, chat: place.chat, name: picture.name || tr("Снимок.png"), data: data.slice(data.indexOf(",") + 1) });
  });
  dialog.addEventListener("close", () => URL.revokeObjectURL(src));
}

// ------------------------------------------------------------------ автоудаление

const TERMS = [[0, tr("Никогда")], [3600, tr("Через час")], [86400, tr("Через день")], [7 * 86400, tr("Через неделю")], [30 * 86400, tr("Через месяц")]];

export function timerCard({ base, chat, timer, channel }) {
  const usual = TERMS.some(([seconds]) => seconds === timer);
  const count = h("input", { type: "number", min: 1, max: 999, value: 10, "aria-label": tr("Сколько") });
  const units = h("select", { "aria-label": tr("Чего") }, [[60, tr("минут")], [3600, tr("часов")], [86400, tr("дней")]].map(([seconds, name]) => h("option", { value: seconds }, name)));
  if (!usual) {
    const whole = [86400, 3600, 60].find((seconds) => timer % seconds === 0) ?? 60;
    units.value = whole;
    count.value = Math.max(1, Math.round(timer / whole));
  }
  const own = h("div.row", { hidden: usual }, count, units);
  const choice = h("select", { onchange: () => (own.hidden = choice.value !== "own") },
    TERMS.map(([seconds, name]) => h("option", { value: seconds, selected: seconds === timer }, name)), h("option", { value: "own", selected: !usual }, tr("Свой срок")));
  form(tr("Автоудаление"), [
    h("p.soft", channel ? tr("Новые сообщения, фото и файлы исчезнут из этого канала у всех участников. Срок выбирает владелец сервера.") : tr("Новые сообщения, фото и файлы исчезнут у вас обоих. Срок виден обоим, и поменять его может каждый.")),
    h("label.field", tr("Удалять после отправки"), choice), own,
    h("p.soft.small", tr("Срок считается от отправки. Выключенное устройство удалит просроченное, когда включится. Приложение не помешает сделать снимок экрана или сохранить файл себе, а в версиях до 0.6 автоудаления нет.")),
  ], tr("Сохранить"), () => ask("set_timer", { base, chat, seconds: choice.value === "own" ? count.value * units.value : Number(choice.value) }));
}
