// Оформление: тема, фон, сообщения и буквы. Живёт прямо в настройках, и всё видно сразу на примере
// переписки. Фон отдельного чата открывается своим окошком.

import { ACCENTS, FONTS, NO_PAPER, PATTERNS, PLAIN, READY, SIZES, THEMES, colorOf, colors, contrast, dress, isColor, isPalette, neatPaper, paint, paperOf, readTheme, recolored, themeCode } from "./design.js";
import { brush, colorList } from "./brush.js";
import { button, confirmed, open, text } from "./dialogs.js";
import { appear, h, tool } from "./dom.js";
import { face, inBase64 } from "./faces.js";
import { ask, notice, please } from "./link.js";
import { app, copied, place } from "./app.js";
import { tr } from "./words.js";

// ------------------------------------------------------------------ мелочи

const check = (label, about, value, onchange) => h("label.check", h("span.grow", h("span", label), about && h("div.soft.small", about)), h("input.switch", { type: "checkbox", checked: value, onchange: (event) => onchange(event.target.checked) }));

/** Ползунок: `on` зовут на каждом шаге, а `done` — когда его отпустили. */
function slide(label, value, { min = 0, max = 100, step = 1, unit = "%" }, on, done) {
  const shown = h("span");
  const input = h("input", { type: "range", min, max, step, oninput: () => { show(); on?.(Number(input.value)); }, onchange: () => done(Number(input.value)) });
  const show = () => (shown.textContent = `${input.value}${unit}`);
  input.value = value;
  show();
  return h("label.field", h("span.row", h("span.grow", label), shown), input);
}

const hue = (label, value, on, done) => {
  const input = h("input", { type: "color", value, "aria-label": label, oninput: () => on(input.value), onchange: () => done?.() });
  return input;
};

/** Несколько вариантов, из которых выбран один. */
function group(label, kind, list, value, draw, pick) {
  const host = h(kind, { role: "radiogroup", "aria-label": label });
  const mark = (now) => [...host.children].forEach((one, index) => one.setAttribute("aria-checked", String(list[index][0] === now)));
  host.append(...list.map((one) => Object.assign(draw(one), { onclick: () => { mark(one[0]); pick(one[0]); } })));
  mark(value);
  return host;
}
const tile = ([, title]) => h("button.choice", { type: "button", role: "radio" }, title);

/** Картинка по размеру экрана: снимок с телефона весит впятеро больше, чем видно. */
async function shrink(file) {
  const src = URL.createObjectURL(file);
  try {
    const image = h("img", { src });
    await image.decode();
    for (const [side, quality] of [[2560, 0.9], [2560, 0.75], [1920, 0.7]]) {
      const scale = Math.min(1, side / Math.max(image.naturalWidth, image.naturalHeight));
      const canvas = h("canvas", { width: Math.max(1, Math.round(image.naturalWidth * scale)), height: Math.max(1, Math.round(image.naturalHeight * scale)) });
      const pen = canvas.getContext("2d");
      pen.imageSmoothingQuality = "high";
      // Прозрачного в JPEG не бывает: иначе оно стало бы чёрным.
      pen.fillStyle = "#ffffff";
      pen.fillRect(0, 0, canvas.width, canvas.height);
      pen.drawImage(image, 0, 0, canvas.width, canvas.height);
      const blob = await new Promise((resolve) => canvas.toBlob(resolve, "image/jpeg", quality));
      if (blob && blob.size < 4_000_000) return blob;
    }
    throw new Error(tr("Эта картинка слишком тяжёлая, выберите другую"));
  } finally {
    URL.revokeObjectURL(src);
  }
}

// ------------------------------------------------------------------ пример переписки

function sample() {
  const [other, me] = [{ id: "sample-other", name: tr("Лиза") }, { id: "sample-me", name: tr("Вы") }];
  const line = (person, words, time, first, mine) => h("article.message", { class: `${first ? "first" : ""} ${mine ? "mine" : ""}` }, first && face(person),
    h("div.cloud", first && h("header", h(`strong.cut.t${mine ? 2 : 3}`, person.name), h("time", time)), h("div.text", words, h("time.stamp", time))));
  return h("div.sample", { "aria-label": tr("Пример переписки"), role: "img" }, h("div.messages",
    h("div.day", tr("сегодня")),
    line(other, tr("Привет! Созвонимся вечером?"), "18:20", true, false),
    line(me, tr("Давай в девять, я буду дома"), "18:24", true, true)));
}

// ------------------------------------------------------------------ редактор темы

/** Приложение перекрашивается сразу, а «Отмена» возвращает всё назад.
 *  `done` получает готовую тему, `null`, если её удалили, и ничего, если передумали. */
function themeEditor(from, look, done) {
  const seen = getComputedStyle(document.documentElement);
  const color = (name) => seen.getPropertyValue(`--${name}`).trim();
  const made = { id: from?.id ?? `own-${crypto.randomUUID()}`, name: from?.name ?? tr("Моя тема"), ground: from?.ground ?? color("ground"), text: from?.text ?? color("text"), accent: from?.accent ?? color("mint"), more: { ...from?.more } };
  let paper;
  const name = text({ value: made.name, maxLength: 30, oninput: () => (made.name = name.value.trim() || tr("Моя тема")) });
  const warning = h("p.warm.small", { role: "status" });
  const example = sample();
  const show = () => {
    dress({ ...look, theme: made.id, own: [made], ...(paper && { paper }) });
    const drawn = colors(made);
    const poor = [contrast(made.text, made.ground) < 4.5 && tr("Буквы плохо видно на таком фоне"), contrast(made.accent, made.ground) < 3 && tr("Кнопки и отметки сливаются с фоном"),
      contrast(drawn["mine-text"], drawn.mine) < 4.5 && tr("Буквы плохо видно в своих сообщениях"), contrast(drawn["cloud-text"], drawn.cloud) < 4.5 && tr("Буквы плохо видно в чужих сообщениях")].filter(Boolean);
    warning.textContent = poor.length ? `${poor.join(". ")}.` : "";
    warning.hidden = !poor.length;
    for (const { key, input } of main) input.value = made[key];
    all.refresh();
  };
  const main = [["ground", tr("Фон")], ["text", tr("Буквы")], ["accent", tr("Кнопки и отметки")]].map(([key, label]) => {
    const input = hue(label, made[key], (value) => { made[key] = value; show(); });
    return { key, input, row: h("label.row.color", h("span.grow", label), input) };
  });
  const all = colorList(() => made, () => show());
  const code = text({ required: false, placeholder: "p2theme:…", oninput: () => {
    const got = readTheme(code.value);
    if (!got) return;
    ({ paper } = got);
    Object.assign(made, { name: got.name, ground: got.ground, text: got.text, accent: got.accent, more: got.more });
    name.value = made.name;
    show();
  } });
  const repaint = () => paint(example, paper ?? paperOf(null));
  document.addEventListener("dressed", repaint);
  const finish = (result) => { document.removeEventListener("dressed", repaint); done(result, paper); };
  const parts = [
    h("div.row", h("h3.grow", from ? tr("Изменить тему") : tr("Новая тема")), button(tr("Отмена"), () => finish()), button(tr("Сохранить"), () => finish(made), "main")),
    example,
    h("p.soft", tr("Достаточно трёх цветов, остальные приложение подберёт само. Ниже можно поменять цвет каждого элемента отдельно.")),
    h("label.field", tr("Название"), name), main.map(({ row }) => row), warning,
    h("details", h("summary", tr("Цвет каждого элемента")), h("div.deep", all.host)),
    h("label.field", tr("Или вставьте тему друга"), code),
    from && h("div.actions", button(tr("Удалить"), () => finish(null), "danger")),
  ];
  show();
  return { parts, cancel: () => finish() };
}

// ------------------------------------------------------------------ фон

/** Выбор фона. `get` отдаёт нынешний, `set` показывает новый, `keep` сохраняет. */
function paperPicker(get, set, keep) {
  const host = h("div.stack");
  const change = (more) => { set(neatPaper({ ...get(), ...more })); keep(); };
  const live = (more) => set(neatPaper({ ...get(), ...more }));
  const picker = h("input", { type: "file", accept: "image/*", hidden: true, onchange: async () => {
    const [file] = picker.files;
    picker.value = "";
    if (!file) return;
    let blob;
    try {
      blob = await shrink(file);
    } catch (error) {
      return void notice(error.name === "EncodingError" ? tr("Эта картинка не открывается") : error.message, true);
    }
    const got = await please("add_wall", { data: await inBase64(blob) });
    if (!got) return;
    change({ kind: "picture", picture: got.value, x: 50, y: 50, pattern: "" });
    draw();
  } });
  const swatch = ([title, list, pattern]) => {
    const one = h("button.ready", { type: "button", title, "aria-label": title, onclick: () => { change({ kind: "color", colors: list, pattern, dim: 0 }); draw(); } });
    paint(one, { ...NO_PAPER, kind: "color", colors: list, pattern });
    return one;
  };
  function draw() {
    const paper = get();
    const at = (index, value) => paper.colors.map((color, place) => (place === index ? value : color));
    const extra = paper.kind === "color" ? [
      h("div.field", h("div.soft.small", tr("Свои цвета, до четырёх")), h("div.tints", paper.colors.map((color, index) => h("span.tint", hue(tr`Цвет ${index + 1}`, color, (value) => { paper.colors = at(index, value); live({ colors: paper.colors }); }, keep),
        paper.colors.length > 1 && tool("close", tr`Убрать цвет ${index + 1}`, () => { change({ colors: paper.colors.filter((_, place) => place !== index) }); draw(); }))),
      paper.colors.length < 4 && tool("plus", tr("Добавить цвет"), () => { change({ colors: [...paper.colors, paper.colors.at(-1)] }); draw(); }))),
    ] : paper.kind === "picture" ? [
      !paper.tile && h("p.soft.small", tr("Сдвиньте картинку прямо на примере сверху, чтобы главное осталось на виду.")),
      slide(tr("Размытие"), paper.blur, { max: 20, unit: "" }, null, (blur) => change({ blur })),
      check(tr("Повторять плиткой"), tr("Для маленьких картинок и своих узоров"), paper.tile, (tile) => { change({ tile }); draw(); }),
    ] : [];
    host.replaceChildren(...[
      h("div.actions.start", button(paper.kind === "picture" ? tr("Сменить картинку") : tr("Своя картинка"), () => picker.click(), "main"),
        paper.kind !== "color" && button(tr("Свои цвета"), () => { change({ kind: "color", colors: paper.colors.length ? paper.colors : ["#3a6ea5", "#7b4fa3"] }); draw(); }),
        (paper.kind || paper.pattern) && button(tr("Убрать фон"), () => { change({ ...NO_PAPER }); draw(); })), picker,
      h("div.readies", { role: "group", "aria-label": tr("Готовые фоны") }, READY.map(swatch)),
      ...extra,
      paper.kind && slide(tr("Затемнение"), paper.dim, { max: 80, step: 5 }, (dim) => live({ dim }), (dim) => change({ dim })),
      h("label.field", tr("Узор"), h("select", { onchange: (event) => { change({ pattern: event.target.value }); draw(); } }, PATTERNS.map(([id, title]) => h("option", { value: id, selected: id === paper.pattern }, title)))),
      paper.pattern && slide(tr("Заметность узора"), paper.strength, { min: 5, step: 5 }, (strength) => live({ strength }), (strength) => change({ strength })),
    ].filter(Boolean));
  }
  draw();
  return { host, draw };
}

/** Картинку двигают пальцем или мышью прямо на примере. */
function movable(example, get, set, keep) {
  let last = null;
  example.addEventListener("pointerdown", (event) => {
    const paper = get();
    if (paper.kind !== "picture" || paper.tile) return;
    example.setPointerCapture(event.pointerId);
    last = { left: event.clientX, top: event.clientY, x: paper.x, y: paper.y };
  });
  example.addEventListener("pointermove", (event) => {
    if (!last) return;
    const to = (from, moved, size) => Math.round(Math.min(100, Math.max(0, from - (moved / size) * 130)));
    set({ ...get(), x: to(last.x, event.clientX - last.left, example.clientWidth), y: to(last.y, event.clientY - last.top, example.clientHeight) });
  });
  for (const name of ["pointerup", "pointercancel"]) example.addEventListener(name, () => { if (last) keep(); last = null; });
}

// ------------------------------------------------------------------ само оформление

/** Общее для настроек и для фона одного чата: пример сверху и всё, что меняет вид. */
function dressing(design, chat, onpainted) {
  const look = { ...PLAIN, ...design };
  look.papers = { ...look.papers };
  let saving = Promise.resolve();
  const save = () => (saving = saving.then(() => please("set_design", { design: look })));
  const show = (more) => { Object.assign(look, more); dress(look); };
  const change = (more) => { show(more); save(); };
  show({});

  const example = sample();
  const repaint = () => {
    paint(example, paperOf(chat));
    example.classList.toggle("movable", paperOf(chat).kind === "picture" && !paperOf(chat).tile);
  };
  document.addEventListener("dressed", repaint);
  const painted = ({ detail }) => { Object.assign(look, detail); onpainted?.(); };
  document.addEventListener("recolored", painted);
  const stop = () => { document.removeEventListener("dressed", repaint); document.removeEventListener("recolored", painted); };
  const get = () => neatPaper(paperOf(chat));
  const set = (paper) => show(chat ? { papers: { ...look.papers, [chat]: paper } } : { paper });
  movable(example, get, set, save);
  repaint();
  return { look, save, show, change, example, get, set, stop };
}

/** Фон одного разговора. */
export async function appearance(chat) {
  const got = await please("settings");
  if (!got) return;
  const { look, save, change, example, get, set, stop } = dressing(got.value.design, chat);
  const own = h("div.actions");
  const drawOwn = () => own.replaceChildren(...(look.papers[chat] ? [button(tr("Как во всех чатах"), () => {
    const { [chat]: _, ...papers } = look.papers;
    change({ papers });
    picker.draw();
    drawOwn();
  })] : []), button(tr("Для всех чатов"), async () => {
    const paper = get();
    if (Object.keys(look.papers).length > 1 && !(await confirmed(tr("Поставить этот фон всем чатам?"), tr("Свои фоны остальных чатов исчезнут."), tr("Поставить")))) return;
    change({ paper, papers: {} });
    drawOwn();
    notice(tr("Теперь этот фон во всех чатах"));
  }));
  const picker = paperPicker(get, (paper) => { set(paper); drawOwn(); }, save);
  drawOwn();
  open(tr`Фон: ${place(chat)?.title ?? tr("чат")}`, [example, h("p.soft", tr("Этот фон видите только вы, и только в этом чате.")), picker.host, own], { wide: true, onclose: stop });
}

/** Раздел настроек. `leave` зовут, когда человек идёт красить само приложение. */
export function looks(design, leave) {
  let editor = null;
  const { look, save, show, change, example, get, set, stop } = dressing(design, null, () => drawThemes());
  const picker = paperPicker(get, (paper) => {
    // На пёстром фоне без облачков читать тяжело, поэтому вместе с ним включаем и их.
    const first = paper.kind && !paperOf(null).kind && !look.bubbles;
    set(paper);
    if (first) { show({ bubbles: true }); drawMessages(); }
  }, save);

  const themes = h("div.stack");
  const drawThemes = () => {
    const own = (look.own ?? []).filter(isPalette);
    const chosen = own.find((one) => one.id === look.theme);
    const list = group(tr("Тема"), "div.themes", [...THEMES, ...own.map((one) => [one.id, one.name, one])], look.theme, ([id, title, palette]) => {
      const one = tile([id, title]);
      if (palette) Object.assign(one.style, { background: palette.ground, color: palette.text, borderColor: palette.accent });
      return one;
    }, (theme) => { change({ theme }); drawThemes(); });
    const edit = (from) => {
      editor = themeEditor(from, look, (made, paper) => {
        editor = null;
        if (made === undefined) dress(look);
        else change({ own: [...own.filter((one) => one.id !== made?.id && one.id !== from?.id), made].filter(Boolean), theme: made?.id ?? "system", ...(made && paper && { paper }) });
        drawThemes();
        picker.draw();
        turn(parts);
      });
      turn(editor.parts);
    };
    const recolor = (color) => ({ own: own.map((one) => (one === chosen ? recolored(chosen, color) : one)) });
    const accent = chosen?.accent ?? look.accent;
    const swatches = group(tr("Главный цвет"), "div.swatches", ACCENTS.map(([id, title, color]) => [chosen ? color : id, title, color]), accent, ([, title, color]) => {
      const one = h("button.swatch", { type: "button", role: "radio", "aria-label": title, title });
      one.style.setProperty("--dot", color);
      return one;
    }, (accent) => { change(chosen ? recolor(accent) : { accent }); drawThemes(); });
    // Последний кружок — любой цвет: он виден сразу, а сохраняется, когда выбрали.
    const free = hue(tr("Свой цвет"), chosen ? accent : colorOf(look), (color) => { show(chosen ? recolor(color) : { accent: color }); any.classList.add("chosen"); any.style.setProperty("--dot", color); }, () => { save(); drawThemes(); });
    const any = h("label.swatch.own-color", { title: tr("Свой цвет") }, free);
    if (isColor(accent) && !ACCENTS.some(([, , color]) => color === accent)) {
      any.classList.add("chosen");
      any.style.setProperty("--dot", accent);
      any.setAttribute("aria-checked", "true");
    }
    themes.replaceChildren(list,
      h("div.field", h("div.soft.small", tr("Главный цвет: за ним меняется оттенок всей темы")), h("div.swatches", swatches, any)),
      h("div.card", h("p", tr("Можно поменять цвет любого элемента: нажмите на него прямо в приложении.")), h("div.actions.start", button(tr("Раскрасить нажатием"), leave, "main"))),
      h("div.actions", chosen && button(tr("Скопировать тему"), () => copied(themeCode(chosen, look.paper))), chosen && button(tr("Изменить тему"), () => edit(chosen)), button(tr("Создать тему"), () => edit(null))));
  };

  const messages = h("div.stack");
  function drawMessages() {
    messages.replaceChildren(...[
      check(tr("Сообщения облачками"), null, look.bubbles, (bubbles) => { change({ bubbles }); drawMessages(); }),
      ...(look.bubbles ? [
        check(tr("Свои сообщения справа"), null, look.sides, (sides) => change({ sides })),
        slide(tr("Скругление"), look.radius, { max: 24, unit: "" }, (radius) => show({ radius }), (radius) => change({ radius })),
        slide(tr("Прозрачность облачков"), look.clear, { max: 70, step: 5 }, (clear) => show({ clear }), (clear) => change({ clear })),
      ] : []),
      check(tr("Аватарки в переписке"), null, look.faces, (faces) => change({ faces })),
      check(tr("Имена разного цвета"), null, look.names, (names) => change({ names })),
      check(tr("Плотнее"), tr("На экран помещается больше сообщений и людей"), look.dense, (dense) => change({ dense })),
    ]);
  }

  const letters = h("div.stack");
  function drawLetters() {
    const own = look.font.startsWith("own:");
    const name = text({ required: false, maxLength: 60, value: own ? look.font.slice(4) : "", placeholder: tr("Например, Comic Sans MS"), onchange: () => change({ font: `own:${name.value.trim()}` }) });
    letters.replaceChildren(...[
      h("label.field", tr("Шрифт"), h("select", { onchange: (event) => { change({ font: event.target.value === "own" ? "own:" : event.target.value }); drawLetters(); } }, FONTS.map(([id, title]) => h("option", { value: id, selected: id === (own ? "own" : look.font) }, title)))),
      own && h("label.field", tr("Название шрифта"), name),
      own && h("p.soft.small", tr("Подойдёт любой шрифт, который установлен на этом устройстве. Если такого нет, буквы останутся обычными.")),
      // Буквы под пальцем не прыгают: размер меняется, когда ползунок отпустили.
      slide(tr("Размер букв"), look.size, { min: SIZES[0], max: SIZES[1], step: 5 }, null, (size) => change({ size })),
      slide(tr("Размер букв в сообщениях"), look.text, { min: 80, max: 180, step: 5 }, (size) => show({ text: size }), (size) => change({ text: size })),
    ].filter(Boolean));
  }

  const other = h("div.stack");
  const drawOther = () => other.replaceChildren(
    check(tr("Фон во всём приложении"), tr("Он просвечивает и под списком слева"), look.spread, (spread) => change({ spread })),
    check(tr("Квадратные аватарки"), null, look.square, (square) => change({ square })));

  const draw = () => { drawThemes(); picker.draw(); drawMessages(); drawLetters(); drawOther(); };
  draw();
  const part = (title, ...inside) => h("section", h("h3", title), inside);
  const parts = [example,
    part(tr("Тема"), themes),
    part(tr("Фон"), picker.host, h("p.soft.small", tr("У отдельного чата может быть свой фон: нажмите на него в списке правой кнопкой или подержите палец."))),
    part(tr("Сообщения"), messages),
    part(tr("Буквы"), letters),
    part(tr("Остальное"), other,
      h("div.actions", button(tr("Вернуть обычный вид"), async () => {
        if (!(await confirmed(tr("Вернуть обычный вид?"), tr("Фоны и настройки оформления сбросятся. Свои темы останутся."), tr("Вернуть")))) return;
        change({ ...PLAIN, papers: {}, own: look.own });
        draw();
      })))];
  const host = h("div.stack.looks");
  /** Редактор темы занимает место раздела, а не ложится поверх ещё одним окошком. */
  function turn(inside) {
    host.replaceChildren(...inside.flat().filter(Boolean));
    host.closest(".pages, .settings")?.scrollTo(0, 0);
    if (host.closest(".settings")) host.closest(".settings").scrollTop = 0;
    appear(host);
  }
  host.replaceChildren(...parts);
  // «Назад» и уход из раздела отменяют недоделанную тему.
  const back = () => Boolean(editor) && (editor.cancel(), true);
  return { host, back, stop: () => { back(); stop(); } };
}
