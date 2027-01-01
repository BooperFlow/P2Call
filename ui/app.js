// Интерфейс P2Call. Приложение присылает состояние целиком, а страница его рисует.

import { appear, copy, h, icon, languages, linked, tool } from "./dom.js";
import { dress, paint, paperOf } from "./design.js";
import { face, tintOf } from "./faces.js";
import { button, confirmed, personCard, renameChannel, safety, startStream } from "./dialogs.js";
import { settings } from "./settings.js";
import { appearance } from "./look.js";
import { ask, notice, please } from "./link.js";
import { attach, drawFile, forgetFiles, onDropped, onFile, onPaste, remember, term, timerCard } from "./files.js";
import { OPEN, askAboutMeets, beginning, continueInvite, invited, scan } from "./open.js";
import { adoptNav, buildNav, follow, goHome, isQuiet, membersTool, neverMind, remindAgain, renderNav } from "./nav.js";
import { cannotPin, closeMenu, hideWhenIdle, openMenu, volume } from "./tiles.js";
import { ability } from "./light.js";
import { playVideo, screenFor } from "./video.js";
import { locale, tr } from "./words.js";

export { ask, notice, please };

const tauri = window.__TAURI__;
const root = document.getElementById("app");

export const app = {
  state: null,
  platform: "linux",
  /** Android или iPhone. */
  phone: false,
  version: "",
  visible: true,
  /** Android: оставлять ли стрим в окошке, когда приложение свернули. */
  floats: false,
  update: { state: "none" },
  /** Открытый разговор: «база/dm:…» или «база/ch:…». */
  chat: null,
  /** В какую базу входят на экране входа. */
  entering: null,
  speaking: new Set(),
  /** Чьи стримы показаны в отдельных окнах. */
  popped: new Set(),
  canPin: false,
  /** Android: куда можно отправить разговор. */
  routes: [],
  /** Звенеть ли о вызове: настройка компьютера. */
  ringSound: true,
};

export async function copied(text, secret = false) {
  await copy(text, secret);
  notice(tr("Скопировано"));
}

/** Людям и серверам в разных базах доверять одинаковые номера нельзя, поэтому у каждого своя база. */
function adopt(state) {
  const mark = (base, things) => things.forEach((thing) => (thing.base = base));
  for (const base of state.bases) {
    base.name = base.open ? tr("Без аккаунта") : (base.title ?? base.id);
    // Название закрыто, а ключа ещё нет.
    for (const server of base.servers) server.name ||= tr("Закрытый сервер");
    mark(base.id, [base.me, ...base.chats, ...base.servers, ...base.servers.flatMap((server) => server.members)]);
  }
  const { call } = state;
  if (call) mark(call.base, [call.user, ...call.people.map((one) => one.person)].filter(Boolean));
  app.state = state;
}

export const baseOf = (id) => app.state.bases.find((base) => base.id === id);
/** Цветная метка с именем базы: по ней видно, откуда человек, сервер или звонок. Пока база одна,
 *  отличать её не от чего. */
export function badge(id) {
  const at = app.state.bases.findIndex((base) => base.id === id);
  if (at < 0 || app.state.bases.length < 2) return null;
  const { name } = app.state.bases[at];
  return h("span.badge", { class: hue(id), title: name }, icon(id === OPEN ? "people" : "base"), h("span.cut", name));
}
export const hue = (id) => (id === OPEN ? "b-open" : `b${app.state.bases.findIndex((base) => base.id === id) % 6}`);
/** Логин есть только у тех, кто в базе. */
export const handle = (person) => (person.username ? `@${person.username}` : tr("Без аккаунта"));
export const dm = (person) => `${person.base}/dm:${person.id}`;
export const ch = (base, channel) => `${base}/ch:${channel}`;

/** Имя разговора по частям: в адресе базы косой черты не бывает. */
function split(chat) {
  const at = chat.indexOf("/");
  return { base: chat.slice(0, at), chat: chat.slice(at + 1) };
}

const narrow = matchMedia("(max-width: 720px)");

// ------------------------------------------------------------------ вход

/** Форма, которая сама показывает ошибку и не даёт нажать дважды. */
function gate(title, about, fields, submit, onsubmit, ...rest) {
  const problem = h("p.bad", { role: "alert", hidden: true });
  const button = h("button.button.main", { type: "submit" }, submit);
  const form = h("form.stack", {
    onsubmit: async (event) => {
      event.preventDefault();
      button.disabled = true;
      problem.hidden = true;
      try {
        await onsubmit();
      } catch (error) {
        problem.textContent = String(error);
        problem.hidden = false;
      }
      button.disabled = false;
    },
  }, brand(), h("h1", title), about && h("p.soft", about), fields, problem, button, rest, languages());
  return h("main.gate", form);
}

function brand() {
  const space = "http://www.w3.org/2000/svg";
  const make = (tag, values) => {
    const element = document.createElementNS(space, tag);
    Object.entries(values).forEach(([name, value]) => element.setAttribute(name, value));
    return element;
  };
  const svg = make("svg", { viewBox: "0 0 1024 1024", class: "brand", "aria-hidden": "true" });
  svg.append(
    make("rect", { width: 1024, height: 1024, rx: 232, class: "plate" }),
    make("path", { d: "M348 676 676 348", class: "line", "stroke-width": 64 }),
    make("circle", { cx: 330, cy: 694, r: 118, class: "two" }),
    make("circle", { cx: 694, cy: 330, r: 118, class: "one" }),
    make("path", { d: "M250 440a240 240 0 0 1 190-190M774 584a240 240 0 0 1-190 190", class: "arcs", "stroke-width": 52 }),
  );
  return svg;
}

export const field = (label, options) => h("label.field", label, h("input", { type: "text", autocomplete: "off", autocapitalize: "off", spellcheck: false, required: true, ...options }));

function lockedScreen() {
  if (app.state.locked) {
    const { covered } = app.state;
    const password = field(tr("Пароль"), { type: "password", autocomplete: "current-password", autofocus: true });
    return gate(tr("Приложение закрыто паролем"), covered ? tr("Звонки и сообщения приходят и ждут вас.") : tr("Пока оно закрыто, звонки и сообщения сюда не приходят."), [covered && h("p.rings", { role: "status" }), password], tr("Открыть"), () => ask("unlock_with", { password: password.querySelector("input").value }));
  }
  return gate(tr("Хранилище не открылось"), app.state.problem, null, tr("Попробовать снова"), () => ask("unlock"));
}

const OWN_SERVER = "https://github.com/BooperFlow/P2Call#свой-сервер";

/** Адрес сервера, а не код подключения: в нём есть протокол, точка, порт или это сам компьютер. */
const isAddress = (text) => !/^\s*p2call\d*\./i.test(text) && /[.:]|^\s*localhost/i.test(text);

/** Поля для подключения базы; `submit` возвращает её имя. */
export function connection() {
  const place = field(tr("Код подключения или адрес сервера"), {
    placeholder: tr("p2call1.… или https://…"),
    oninput: () => {
      const own = isAddress(value(place));
      key.hidden = !own;
      key.querySelector("input").required = own;
      open.hidden = !/^\s*http:/i.test(value(place));
    },
  });
  const key = field(tr("Публичный ключ сервера"), { placeholder: "sb_publishable_…", required: false });
  const open = h("p.soft.small", tr("Адрес начинается с http://: пароль и список знакомых пройдут по сети без шифрования. Так можно только в своей сети, которой вы доверяете. Сообщения и звонки зашифрованы в любом случае."));
  [key.hidden, open.hidden] = [true, true];
  const value = (part) => part.querySelector("input").value;
  return {
    fields: [place, app.phone && h("div.actions", button(tr("Сканировать QR-код"), () => scan((found) => { place.querySelector("input").value = found; place.querySelector("input").dispatchEvent(new Event("input")); }))), key, open, h("p.soft.small", tr("Сервер может быть и вашим: на старом телефоне, компьютере или в Supabase. "), link(tr("Как его поднять"), () => please("open_link", { url: OWN_SERVER })))],
    submit: () => (isAddress(value(place)) ? ask("add_project", { url: value(place), key: value(key) }) : ask("add_base", { code: value(place) })),
  };
}

/** Поля для входа или нового аккаунта. */
export function credentials(fresh) {
  const login = field(tr("Логин"), { name: "username", maxLength: 24, autocomplete: "username" });
  const password = field(tr("Пароль"), { type: "password", name: "password", autocomplete: fresh ? "new-password" : "current-password" });
  const again = fresh && field(tr("Пароль ещё раз"), { type: "password", autocomplete: "new-password" });
  const value = (part) => part.querySelector("input").value;
  // Решает только человек: сервер мог бы и соврать, что пароль не подошёл.
  const plain = h("input", { type: "checkbox" });
  const old = !fresh && h("label.check", { hidden: true }, plain, h("span", tr("Аккаунт создан до версии 0.11.0, и пароль с тех пор не меняли"),
    h("div.soft.small", tr("Тогда вход старый: владелец базы сможет увидеть пароль. После входа смените его."))));
  return {
    about: fresh ? tr("Почта и телефон не нужны. Забытый пароль восстановить нельзя, поэтому сохраните его.") : null,
    fields: [login, password, again, old],
    submit: async (base) => {
      if (fresh && value(password) !== value(again)) throw tr("Пароли не совпадают");
      if (fresh) return ask("sign_up", { base, login: value(login), password: value(password) });
      try {
        return await ask("sign_in", { base, login: value(login), password: value(password), plain: plain.checked });
      } catch (error) {
        old.hidden = false;
        throw error;
      }
    },
  };
}

const redraw = () => {
  screen = "";
  render();
};

function link(label, onclick) {
  return h("button", { type: "button", class: "link", onclick }, h("u", label));
}

function connectScreen(more = false) {
  const { fields, submit } = connection();
  return gate(
    more ? tr("Ещё одна база") : tr("Подключение к базе"),
    tr("Вставьте код, который дал её владелец. Он хранится только на этом устройстве."),
    fields,
    tr("Подключиться"),
    async () => {
      app.entering = await submit();
      redraw();
    },
    more
      ? h("button.button", { type: "button", onclick: redraw }, tr("Назад"))
      : [h("div.or", tr("или")), h("button.button", { type: "button", onclick: showBeginning }, tr("Без аккаунта")),
        h("p.soft.small", tr("Нужно только имя. Друзей добавляют по ссылке или рядом, а базу можно подключить и позже."))],
  );
}

const showBeginning = () => root.replaceChildren(beginningScreen());

function beginningScreen() {
  const { title, about, fields, submit, rest } = beginning(redraw);
  return gate(title, about, fields, tr("Начать"), submit, rest);
}

function loginScreen(fresh = false) {
  const { bases } = app.state;
  const base = bases.find((known) => known.id === app.entering) ?? bases.at(-1);
  const { about, fields, submit } = credentials(fresh);
  const again = (next) => root.replaceChildren(loginScreen(next));
  const choice = bases.length > 1 && h("label.field", tr("База"), h("select", {
    onchange: (event) => {
      app.entering = event.target.value;
      again(fresh);
    },
  }, bases.map((known) => h("option", { value: known.id, selected: known === base }, known.name))));
  return gate(
    fresh ? tr("Новый аккаунт") : tr("Вход"),
    about,
    [choice, ...fields],
    fresh ? tr("Создать аккаунт") : tr("Войти"),
    () => submit(base.id),
    h("button.button", { type: "button", onclick: () => again(!fresh) }, fresh ? tr("У меня уже есть аккаунт") : tr("Создать аккаунт")),
    h("p.soft.small", tr`База: ${base.name}. `, link(tr("Отключить"), () => please("forget_base", { base: base.id })), " · ", link(tr("Подключить ещё"), () => root.replaceChildren(connectScreen(true))), " · ", link(tr("Без аккаунта"), showBeginning)),
  );
}

// ------------------------------------------------------------------ каркас

let frame = null;
let screen = "";

function buildFrame() {
  const parts = {
    offline: h("div.offline", { hidden: true }, tr("Нет связи с сервером, подключаемся…")),
    live: h("div.live-bar", { hidden: true }),
    me: h("div.bar.row"),
    head: h("header.head"),
    caution: h("div.caution", { hidden: true }),
    stage: h("section.stage", { hidden: true, "aria-label": tr("Разговор") }),
    tiles: h("div.tiles"),
    controls: h("div.controls"),
    messages: h("div.messages", { role: "log", "aria-label": tr("Сообщения") }),
    empty: h("div.empty"),
  };
  parts.stage.append(parts.tiles, parts.controls);
  parts.input = h("textarea", {
    rows: 1,
    placeholder: tr("Сообщение"),
    "aria-label": tr("Сообщение"),
    maxLength: 4000,
    oninput: fitInput,
    onpaste: (event) => onPaste(event, spot()),
    onkeydown: (event) => {
      if (event.key === "Escape" && editing) {
        event.preventDefault();
        stopEditing();
      } else if (event.key === "ArrowUp" && !parts.input.value && !editing) {
        const last = loaded.findLast(canEdit);
        if (last) { event.preventDefault(); startEditing(last); }
      }
      // На телефоне Enter переводит строку: для отправки там есть кнопка.
      if (event.key === "Enter" && !event.shiftKey && !event.isComposing && !app.phone) {
        event.preventDefault();
        send();
      }
    },
  });
  parts.attach = tool("clip", tr("Отправить фото или файлы"), async () => {
    parts.attach.disabled = true;
    await attach(split(app.chat));
    parts.attach.disabled = false;
  });
  parts.editing = h("div.editing", { hidden: true });
  // Поле и кнопки висят над перепиской: она проходит под ними до самого низа окна.
  const dock = h("div.dock", parts.editing,
    h("form.composer", { onsubmit: (event) => { event.preventDefault(); send(); } }, parts.attach, parts.input,
      h("button.send", { type: "submit", "aria-label": tr("Отправить"), title: tr("Отправить") }, icon("send"))));
  parts.talk = h("section.talk", { "aria-label": tr("Чат") }, parts.messages, dock);
  parts.body = h("div.body", parts.stage, parts.talk);
  parts.main = h("main.main", parts.head, parts.caution, parts.body, parts.empty);
  const [nav, beside] = buildNav();
  parts.root = h("div.frame", h("aside.side", nav, parts.offline, parts.live, parts.me), parts.main, beside);
  parts.messages.addEventListener("scroll", () => {
    if (parts.messages.scrollTop < 200) loadOlder();
  }, { passive: true });
  // Ни клавиатура телефона, ни выросшее поле не должны закрывать последние сообщения.
  let before = 0;
  const watch = new ResizeObserver(() => {
    const list = parts.messages;
    // Переписку только что показали: прежней высоты нет, а прокрутить её вниз уже могли.
    const low = list.scrollHeight - list.scrollTop - (before || list.clientHeight) < 60;
    list.style.paddingBottom = `${dock.offsetHeight + 6}px`;
    if (low) list.scrollTop = list.scrollHeight;
    before = list.clientHeight;
  });
  watch.observe(parts.messages);
  watch.observe(dock);
  return parts;
}

function render() {
  const { state } = app;
  if (state.stage !== "main") {
    const now = [state.stage, state.problem, state.locked, state.covered, ...state.bases.map((base) => base.id)].join("/");
    if (screen !== now) {
      screen = now;
      frame = null;
      stopTiles();
      ring(null);
      app.chat = null;
      document.querySelectorAll("dialog").forEach((dialog) => dialog.close());
      root.replaceChildren({ locked: lockedScreen, connect: () => connectScreen(), login: () => loginScreen() }[state.stage]());
    }
    const rings = root.querySelector(".rings");
    if (rings) rings.textContent = state.rings ? tr("Вам звонят. Введите пароль, чтобы ответить.") : "";
    tone(state.rings && app.platform !== "android" && app.ringSound ? "ringing" : null);
    return;
  }
  if (!frame) {
    screen = "main";
    frame = buildFrame();
    root.replaceChildren(frame.root);
    showChat();
  }
  if (app.chat && !place(app.chat)) openChat(null);
  const inside = state.bases.filter((base) => base.signed);
  frame.offline.hidden = inside.some((base) => base.online);
  renderList();
  renderHead();
  renderCall();
  ring(state.incoming);
}

/** Что за разговор: человек или канал. */
export function place(name) {
  if (!name) return null;
  const { base: id, chat } = split(name);
  const base = baseOf(id);
  if (!base) return null;
  if (chat.startsWith("dm:")) {
    const person = base.chats.find((known) => `dm:${known.id}` === chat);
    return person && { base, person, title: person.name };
  }
  for (const server of base.servers) {
    const channel = server.channels.find((known) => `ch:${known.id}` === chat);
    if (channel) return { base, server, channel, title: channel.name };
  }
  return null;
}

function renderList() {
  renderNav();
  const { me } = place(app.chat)?.base ?? app.state.bases.find((base) => base.signed);
  frame.me.replaceChildren(...[h("button.mine-card.grow", { type: "button", title: tr("Ваш профиль"), onclick: () => personCard(me) }, face(me), h("span.grow", h("div.cut", me.name), h("div.soft.small.cut", handle(me)))),
    badge(me.base), app.update.state === "ready" && h("button.button.main", { type: "button", onclick: () => please("install_update") }, tr("Обновить")),
    tool("gear", tr("Настройки"), () => settings())].filter(Boolean));
}

function renderHead() {
  const here = place(app.chat);
  frame.body.hidden = !here && !app.state.call;
  frame.empty.hidden = !frame.body.hidden;
  frame.root.classList.toggle("inside-chat", Boolean(here || app.stageOpen));
  if (!here) {
    frame.caution.hidden = true;
    const { call } = app.state;
    frame.head.hidden = !call;
    frame.head.replaceChildren(tool("back", tr("К списку"), goBack, "back"), h("h2.grow.cut", call?.title ?? ""));
    if (!frame.empty.childElementCount) {
      frame.empty.append(brand(), h("h1", tr("С кем поговорим?")), h("p", tr("Выберите человека или канал слева. Сообщения и звонки зашифрованы: прочитать и услышать их можете только вы и собеседники.")));
    }
    return;
  }
  frame.head.hidden = false;
  const { base, person, channel, server } = here;
  // Тому, кто вышел, можно позвонить ещё раз.
  const calling = sameCall(here) && !(app.state.call.phase === "waiting" && app.state.call.since);
  const timer = (person ?? channel).timer ?? 0;
  const clearing = (person ? !person.asks && !person.blocked : server.mine || timer > 0) && tool("clock", timer ? tr`Автоудаление: ${term(timer)}` : tr("Автоудаление"), () => {
    if (person || server.mine) timerCard({ ...split(app.chat), timer, channel });
    else notice(tr`Сообщения в этом канале удаляются через ${term(timer)}. Срок выбирает владелец сервера`);
  }, timer ? "lit" : "");
  frame.head.replaceChildren(
    tool("back", tr("К списку"), goBack, "back"),
    person ? face(person, "small") : icon(channel.kind === "voice" ? "voice" : "hash"),
    h("div.grow", h("h2.cut", here.title), h("div.row.small", h("span.soft.cut", person ? handle(person) : server.name), badge(base.id))),
    ...(person ? [
      clearing,
      tool(person.trust === "verified" ? "shieldOk" : "shield", tr("Проверить шифрование"), () => safety(person)),
      !calling && tool("phone", tr("Позвонить"), () => please("call", { base: base.id, user: person.id })),
      tool("more", tr("О человеке"), () => personCard(person)),
    ] : [
      clearing,
      channel.kind === "voice" && !calling && h("button.button.main", { type: "button", onclick: () => please("join", { base: base.id, server: server.id, channel: channel.id }) }, tr("Войти")),
      membersTool(server),
      tool("more", tr("Канал"), (event) => openMenu(event, `#${channel.name}`, channelItems(server, channel))),
    ]).filter(Boolean),
  );
  const warning = person ? caution(base, person) : exposure(base, server);
  frame.caution.hidden = !warning;
  if (warning) frame.caution.replaceChildren(...warning);
}

/** Предупреждение, от которого можно отказаться насовсем. */
const warn = (about, ...parts) => (isQuiet(about) ? null : [...parts, neverMind(about)]);

/** Что мешает говорить с этим человеком и что с этим делать. */
function caution(base, person) {
  const about = `${base.id}/${person.id}`;
  if (person.trust !== "changed" && isQuiet(`${about}/device`)) queueMicrotask(() => remindAgain(`${about}/device`));
  const block = (blocked) => () => please("set_blocked", { base: base.id, user: person.id, blocked });
  const act = (label, onclick, extra = "") => h("button.button", { type: "button", class: extra, onclick }, label);
  if (person.blocked) return [icon("shield"), h("span.grow", tr("Вы заблокировали этого человека.")), act(tr("Разблокировать"), block(false))];
  if (person.trust === "changed") return warn(`${about}/device`, icon("shield"), h("span.grow", tr("У собеседника новое устройство. Пока вы его не подтвердите, на него ничего не уйдёт, а звонки и сообщения с него не дойдут.")), act(tr("Проверить"), () => safety(person)));
  if (person.asks) {
    return [icon("chat"), h("span.grow", tr`${person.name} хочет написать вам. Сообщения идут напрямую, поэтому собеседник увидит ваш IP-адрес.`),
      act(tr("Заблокировать"), block(true)), act(tr("Принять"), () => please("open_chat", { base: base.id, user: person.id }), "main")];
  }
  if (base.hides && !base.detour) {
    return warn(`${base.id}/hides`, icon("shield"), h("span.grow", tr("Вы прячете свой IP-адрес от всех, а медиасервера в этой базе нет. Поэтому соединиться ни с кем нельзя, и сообщения ждут.")),
      act(tr("Настройки"), settings));
  }
  if (person.hidden && !base.detour) {
    return warn(`${about}/hidden`, icon("shield"), h("span.grow", tr("Вы прячете свой IP-адрес от этого человека, а медиасервера в этой базе нет. Поэтому соединиться с ним нельзя, и сообщения ждут.")),
      act(tr("Не прятать"), () => please("hide_address", { base: base.id, user: person.id, hidden: false })));
  }
  if (person.unreachable) return warn(`${about}/unreachable`, icon("clock"), h("span.grow", tr("Собеседник в сети, но напрямую соединиться не выходит: мешает одна из сетей. Сообщения подождут здесь и уйдут, как только получится. Обычно помогает версия 0.6.0 у обоих, а если нет — медиасервер.")));
  return null;
}

/** Соседи по серверу незнакомы: показывать ли им свой адрес, решает сам человек. */
function exposure(base, server) {
  const known = new Set(base.chats.filter((chat) => !chat.asks).map((chat) => chat.id));
  const strangers = server.members.some((member) => member.id !== base.me.id && !known.has(member.id));
  if (!strangers || (base.hides && base.detour) || (server.shown && !base.hides) || (server.shown === false && base.detour)) return null;
  const act = (label, on, extra = "") => h("button.button", { type: "button", class: extra, onclick: () => please("show_address", { base: base.id, server: server.id, on }) }, label);
  const about = `${base.id}/${server.id}`;
  if (base.hides) return warn(`${base.id}/hides`, icon("shield"), h("span.grow", tr("Вы прячете свой IP-адрес от всех, а медиасервера в этой базе нет. Поэтому соединиться ни с кем нельзя, и сообщения ждут.")), h("button.button", { type: "button", onclick: settings }, tr("Настройки")));
  if (server.shown === false) return warn(`${about}/hidden`, icon("shield"), h("span.grow", tr("Вы прячете свой IP-адрес, а медиасервера в этой базе нет. С незнакомыми участниками соединиться нельзя.")), act(tr("Показывать адрес"), true));
  return [icon("shield"), h("span.grow", base.detour
    ? tr("Показать участникам ваш IP-адрес? С ним соединение быстрее, а без него разговор пойдёт через медиасервер.")
    : tr("Сообщения и звонки идут напрямую, поэтому участники увидят ваш IP-адрес. Если спрятать его, с незнакомыми участниками соединиться не получится.")),
    act(tr("Спрятать"), false), act(tr("Показывать"), true, "main")];
}

/** Что можно сделать с каналом: в меню и списка, и шапки. */
export const channelItems = (server, channel) => [
  ["brush", tr("Фон этого чата"), () => appearance(ch(server.base, channel.id))],
  server.mine && ["edit", tr("Переименовать"), () => renameChannel(server, channel)],
  server.mine && ["close", tr("Удалить канал"), () => channelCard(server, channel)],
];

async function channelCard(server, channel) {
  const text = tr("Вместе с каналом исчезнут сообщения, которые ещё не дошли. Те, что уже получены, останутся на устройствах участников.");
  if (await confirmed(tr`Удалить канал «${channel.name}»?`, text, tr("Удалить канал"))) please("delete_channel", { base: server.base, channel: channel.id });
}

const sameCall = (here) => {
  const { call } = app.state;
  if (!call || !here || call.base !== here.base.id) return false;
  return here.person ? call.user?.id === here.person.id : call.channel === here.channel.id;
};

// ------------------------------------------------------------------ чат

let page = { start: 0, busy: false };
/** Показанные сообщения по порядку и те из них, которых ещё никто не получил. */
let loaded = [];
let unsent = new Set();

export function openChat(chat, user = true) {
  if (app.chat === chat && chat) app.stageOpen = false;
  const before = app.chat;
  if (before && frame) drafts.set(before, editing ? editing.draft : frame.input.value);
  app.chat = chat;
  app.stageOpen = false;
  follow(chat);
  // «Назад» на телефоне возвращает к списку.
  if (user && chat && narrow.matches && !history.state?.chat) history.pushState({ chat: true }, "");
  if (frame && before !== chat) showChat();
  if (frame) render();
  if (frame && chat && before !== chat) appear(frame.messages, { y: 8 });
}

const drafts = new Map();

function goBack() {
  // Запись в истории есть, только если чат открыли на узком экране.
  if (history.state?.chat) history.back();
  else openChat(null, false);
}

// Скрыли участников или окно стало шире: шапка меняется вместе со списком.
document.addEventListener("roomy", () => frame && render());

window.addEventListener("popstate", () => openChat(null, false));

/** Куда отправлять то, что вставили или бросили на окно. */
const spot = () => {
  const here = place(app.chat);
  return here && { ...split(app.chat), title: here.title };
};

const callName = (call) => (call.user ? dm(call.user) : ch(call.base, call.channel));

/** Фон открытого разговора: под перепиской или под всем приложением. */
function repaint() {
  if (!frame) return;
  const spread = document.documentElement.classList.contains("spread");
  paint(spread ? frame.root : frame.talk, paperOf(app.chat));
  paint(spread ? frame.talk : frame.root, null);
}

async function showChat() {
  const { chat } = app;
  view();
  repaint();
  frame.messages.replaceChildren();
  forgetFiles();
  editing = null;
  frame.editing.hidden = true;
  frame.input.value = drafts.get(chat) ?? "";
  fitInput();
  [loaded, unsent] = [[], new Set()];
  if (!(await loadLast(true))) return;
  if (!narrow.matches) frame.input.focus();
}

let loading = 0;

/** Показывает конец разговора заново; `down` — и прокручивает к нему. */
async function loadLast(down) {
  const { chat } = app;
  const mine = ++loading;
  page = { start: 0, busy: true, down };
  if (!chat) return false;
  const place = split(chat);
  const got = await please("history", { base: place.base, chat: place.chat, before: null });
  // Пока ждали, разговор сменился или его перечитывают ещё раз.
  if (!got || app.chat !== chat || mine !== loading) return false;
  const { messages: list } = frame;
  const above = list.scrollHeight - list.scrollTop;
  page = { start: got.value.start, busy: false };
  remember(got.value.files);
  [loaded, unsent] = [got.value.messages, new Set(got.value.waiting)];
  list.replaceChildren(...drawMessages(loaded));
  list.scrollTop = down ? list.scrollHeight : list.scrollHeight - above;
  return true;
}

async function loadOlder() {
  if (page.busy || page.start === 0) return;
  page.busy = true;
  const { chat } = app;
  const mine = ++loading;
  const place = split(chat);
  const got = await please("history", { base: place.base, chat: place.chat, before: page.start });
  if (!got || app.chat !== chat || mine !== loading) return;
  const height = frame.messages.scrollHeight;
  remember(got.value.files);
  loaded = [...got.value.messages, ...loaded];
  got.value.waiting.forEach((id) => unsent.add(id));
  frame.messages.prepend(...drawMessages(got.value.messages));
  frame.messages.scrollTop += frame.messages.scrollHeight - height;
  page = { start: got.value.start, busy: false };
}

export function view() {
  const seen = app.chat && app.visible && !document.hidden ? split(app.chat) : { base: "", chat: null };
  ask("view", { base: seen.base, chat: seen.chat }).catch(() => {});
}

function onMessage({ base, chat: inner, waiting, between, message }) {
  if (`${base}/${inner}` !== app.chat || !frame) return;
  const list = frame.messages;
  const near = list.scrollHeight - list.scrollTop - list.clientHeight < 120;
  // Встало не в конец или пришло, пока история грузится: место ему знает только история.
  if (page.busy || between) {
    loadLast(page.busy ? page.down : near);
    return;
  }
  if (waiting) unsent.add(message.id);
  const fresh = drawMessages([message], loaded.at(-1) ?? null);
  list.append(...fresh);
  fresh.forEach((one) => appear(one, { y: 10 }));
  loaded.push(message);
  if (near || message.from === baseOf(base)?.me.id) list.scrollTop = list.scrollHeight;
}

/** Рисует показанное заново, не сдвигая того, что человек читает. */
function redrawMessages() {
  const list = frame.messages;
  const { scrollHeight, scrollTop, clientHeight } = list;
  list.replaceChildren(...drawMessages(loaded));
  list.scrollTop = scrollHeight - scrollTop - clientHeight < 120 ? list.scrollHeight : scrollTop;
}

/** Сообщения удалили, или у них вышел срок. */
function onGone({ base, chat, ids }) {
  if (`${base}/${chat}` !== app.chat || !frame) return;
  if (ids.includes(editing?.id)) stopEditing();
  if (page.busy) return void loadLast(page.down);
  const left = loaded.filter((message) => !ids.includes(message.id));
  // Остальные были выше показанных: счёт оттуда сдвинулся.
  page.start = Math.max(0, page.start - (ids.length - (loaded.length - left.length)));
  loaded = left;
  if (left.length || !page.start) redrawMessages();
  else loadLast(true);
}

function onChanged({ base, chat, message }) {
  if (`${base}/${chat}` !== app.chat || !frame) return;
  if (page.busy) return void loadLast(page.down);
  const at = loaded.findIndex((known) => known.id === message.id);
  if (at < 0) return;
  loaded[at] = message;
  redrawMessages();
}

/** Первый из адресатов получил сообщение: ждать больше нечего. */
function onDelivered({ base, chat, id }) {
  if (`${base}/${chat}` !== app.chat || !frame) return;
  // Пока история только загружается, в ней ещё старое состояние.
  unsent.delete(id);
  if (page.busy) loadLast(page.down);
  else frame.messages.querySelector(`[data-waiting="${CSS.escape(id)}"]`)?.remove();
}

const dayOf = (at) => new Date(at).toDateString();
const clock = (at) => new Date(at).toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" });

/** Кто это в базе открытого разговора. */
function who(id) {
  const base = place(app.chat)?.base;
  if (id === base?.me.id) return base.me;
  const known = base?.chats.find((chat) => chat.id === id) ?? base?.servers.flatMap((server) => server.members).find((member) => member.id === id);
  return known ?? { id, name: tr("Бывший участник"), username: "" };
}

/** Аватарка у сообщения открывает карточку человека. */
function avatar(person) {
  const circle = face(person);
  if (person.base) circle.onclick = () => personCard(person);
  return circle;
}

function drawMessages(messages, previous = null) {
  const drawn = [];
  for (const message of messages) {
    const { from, at, body } = message;
    const newDay = !previous || dayOf(previous.at) !== dayOf(at);
    if (newDay) {
      drawn.push(h("div.day", new Date(at).toLocaleDateString(locale, { day: "numeric", month: "long", year: new Date(at).getFullYear() === new Date().getFullYear() ? undefined : "numeric" })));
    }
    const event = eventText(message);
    if (event) {
      drawn.push(h("div.event", `${event}, ${clock(at)}`));
    } else {
      const talk = previous && ["text", "file", "unreadable"].includes(previous.body.kind);
      const first = newDay || !talk || previous.from !== from || at - previous.at > 5 * 60 * 1000;
      const person = who(from);
      const odd = body.kind === "unreadable";
      const menu = (event) => messageMenu(event, message);
      drawn.push(h("article.message", { oncontextmenu: menu, data: { id: message.id }, class: `${first ? "first" : ""} ${from === place(app.chat)?.base.me.id ? "mine" : ""}`, title: first ? "" : clock(at) },
        first && avatar(person),
        h("div.cloud", first && h("header", h("strong.cut", { class: `t${tintOf(person)}` }, person.name), h("time", clock(at))), h("div.text", { class: odd ? "odd" : "" }, body.kind === "file" ? drawFile(person.base ?? place(app.chat).base.id, message.id, body.file) : odd ? tr("Сообщение не удалось расшифровать") : linked(body.text, (url) => please("open_link", { url })),
          message.edited && h("span.edited", { title: tr`Исправлено ${new Date(message.edited).toLocaleString(locale)}` }, tr("изменено")),
          unsent.has(message.id) && h("span.waiting", { title: tr("Уйдёт, когда собеседник будет в сети"), "aria-label": tr("Ещё не доставлено"), role: "img", data: { waiting: message.id } }, icon("clock")), h("time.stamp", { "aria-hidden": "true" }, clock(at)))),
        h("button.tool.acts", { type: "button", tabIndex: -1, title: tr("Что сделать с сообщением"), "aria-label": tr("Что сделать с сообщением"), onclick: menu }, icon("more"))));
    }
    previous = message;
  }
  return drawn;
}

// ------------------------------------------------------------------ правка и удаление

/** Какое сообщение правят: `draft` — что было набрано до этого. */
let editing = null;

const canEdit = ({ from, body }) => body.kind === "text" && from === place(app.chat)?.base.me.id;

function messageMenu(event, message) {
  // Ссылку и выделенный кусок удобнее копировать обычным меню.
  if (event.type === "contextmenu" && (event.target.closest("a") || !getSelection().isCollapsed)) return;
  const here = place(app.chat);
  const at = split(app.chat);
  const erase = async (name, title, about, yes) => {
    if (await confirmed(title, about, yes)) please(name, { base: at.base, chat: at.chat, id: message.id });
  };
  const everywhere = message.from === here.base.me.id || here.server?.mine;
  openMenu(event, clock(message.at), [
    message.body.kind === "text" && ["copy", tr("Скопировать текст"), () => copied(message.body.text)],
    canEdit(message) && ["edit", tr("Изменить"), () => startEditing(message)],
    everywhere && ["trash", tr("Удалить у всех"), () => erase("erase_message", tr("Удалить сообщение у всех?"), tr("Вернуть его нельзя. У кого P2Call старше 0.10, у того сообщение останется."), tr("Удалить у всех"))],
    ["trash", tr("Удалить у себя"), () => erase("hide_message", tr("Удалить сообщение у себя?"), tr("Оно исчезнет только на этом устройстве."), tr("Удалить у себя"))],
  ]);
}

function startEditing(message) {
  const { input } = frame;
  editing = { id: message.id, text: message.body.text, draft: editing ? editing.draft : input.value };
  frame.editing.replaceChildren(icon("edit"), h("span.grow.cut", tr("Правка: "), h("span.soft", message.body.text)), tool("close", tr("Отменить правку"), stopEditing));
  frame.editing.hidden = false;
  input.value = message.body.text;
  fitInput();
  input.focus();
  input.setSelectionRange(input.value.length, input.value.length);
}

function stopEditing() {
  if (!editing) return;
  frame.input.value = editing.draft;
  editing = null;
  frame.editing.hidden = true;
  fitInput();
}

async function finishEditing() {
  const { id, text: before } = editing;
  const text = frame.input.value.trim();
  const at = split(app.chat);
  if (!text) return notice(tr("Чтобы убрать сообщение совсем, удалите его"), true);
  if (text !== before && !(await please("edit_message", { base: at.base, chat: at.chat, id, text }))) return;
  if (editing?.id === id) stopEditing();
}

function eventText({ body, from }) {
  if (body.kind === "timer") {
    const { name } = who(from);
    return body.seconds ? tr`${name}: сообщения удаляются через ${term(body.seconds)}` : tr`${name}: автоудаление выключено`;
  }
  if (body.kind === "new_device") return tr("У собеседника новое устройство. Чтобы убедиться, что это правда он, сверьте код безопасности");
  if (body.kind !== "call") return null;
  if (body.seconds === null) return body.mine ? tr("Звонок без ответа") : tr("Пропущенный звонок");
  return tr`Разговор ${length(body.seconds)}`;
}

function length(seconds) {
  const [hours, minutes, rest] = [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, seconds % 60];
  const two = (number) => String(number).padStart(2, "0");
  return hours ? `${hours}:${two(minutes)}:${two(rest)}` : `${minutes}:${two(rest)}`;
}

function fitInput() {
  const { input } = frame;
  input.style.height = "auto";
  input.style.height = `${Math.min(input.scrollHeight + 2, 160)}px`;
}

let sending = Promise.resolve();

function send() {
  if (editing) return void finishEditing();
  const { chat } = app;
  const text = frame.input.value.trim();
  if (!text || !chat) return;
  frame.input.value = "";
  fitInput();
  const place = split(chat);
  // Сообщения уходят по одному, иначе короткое обогнало бы длинное.
  sending = sending.then(async () => {
    if ((await please("send", { base: place.base, chat: place.chat, text })) || !frame) return;
    // Не ушло — текст возвращается, чтобы его не пришлось набирать заново.
    if (app.chat === chat) {
      frame.input.value = [text, frame.input.value].filter(Boolean).join("\n");
      fitInput();
    } else drafts.set(chat, text);
  });
}

// ------------------------------------------------------------------ разговор

const tiles = new Map();
let big = null;
let hidden = false;

function stopTiles() {
  tiles.forEach((tile) => {
    tile.stop();
    // Забытая на странице плитка осталась бы там навсегда, рядом с новой такой же.
    tile.element.remove();
  });
  tiles.clear();
}

/** Чем занят разговор. Ждут и того, кто ещё не ответил, и того, кто вышел и может вернуться. */
const phaseOf = (call) => ({
  calling: tr("Звоним…"), connecting: tr("Соединяем…"), connected: tr("Идёт разговор"),
  waiting: call.since ? tr("Собеседник вышел, ждём…") : tr("Ждём ответа…"),
})[call.phase];

function renderCall() {
  const { call } = app.state;
  const here = place(app.chat);
  const mine = sameCall(here);
  const show = Boolean(call && (floating || mine || (!here && app.stageOpen) || (!here && !narrow.matches)));
  frame.stage.hidden = !show;
  frame.body.classList.toggle("calling", show);
  frame.body.classList.toggle("no-chat", show && (!here || hidden));
  frame.live.hidden = !call || show;
  tone(call?.phase === "calling" && !app.state.incoming ? "calling" : app.state.incoming && app.platform !== "android" && app.ringSound ? "ringing" : null);
  if (!call) {
    const away = app.state.elsewhere;
    frame.live.hidden = !away;
    frame.live.classList.toggle("away", Boolean(away));
    if (away) {
      const resume = async () => {
        const { base } = away;
        if (!(await please("resume", { base }))) return;
        if (away.user) await please("open_chat", { base, user: away.user });
        openChat(away.user ? dm({ base, id: away.user }) : ch(base, away.channel));
      };
      frame.live.replaceChildren(h("div.grow", h("strong", away.invite ? tr("Вас ждут в разговоре") : tr("Разговор на другом устройстве")), h("span.small.cut", away.title), badge(away.base)),
        h("button.button.main", { type: "button", onclick: resume }, away.invite ? tr("Присоединиться") : tr("Продолжить здесь")));
    }
    closeMenu();
    stopTiles();
    [big, hidden, app.stageOpen] = [null, false, false];
    fullScreen(false);
    keepFilm();
    return;
  }
  frame.live.classList.remove("away");
  const phase = phaseOf(call);
  if (!show) {
    fullScreen(false);
    stopTiles();
    keepFilm();
    const back = () => {
      if (place(callName(call))) return openChat(callName(call));
      openChat(null, false);
      app.stageOpen = true;
      render();
    };
    frame.live.replaceChildren(h("button.grow", { type: "button", onclick: back }, h("strong", phase), h("span.small.cut", call.title)), badge(call.base),
      tool(call.muted ? "micOff" : "mic", call.muted ? tr("Включить микрофон") : tr("Выключить микрофон"), () => please("mute", { on: !call.muted }), call.muted ? "off" : ""),
      tool("hangUp", tr("Выйти"), () => please("leave"), "off"));
    return;
  }
  renderTiles(call);
  keepFilm();
  const round = (name, label, onclick, extra) => h("button.round", { type: "button", title: label, "aria-label": label, class: extra, onclick }, icon(name));
  const focus = frame.controls.contains(document.activeElement) ? [...frame.controls.children].indexOf(document.activeElement) : -1;
  frame.controls.replaceChildren(
    h("span.clock", { data: { since: call.since ?? "" } }, call.since ? length(Math.max(0, Math.floor((Date.now() - call.since) / 1000))) : phase),
    round(call.muted ? "micOff" : "mic", call.muted ? tr("Включить микрофон") : tr("Выключить микрофон"), () => please("mute", { on: !call.muted }), call.muted ? "off" : ""),
    soundButton(call, round),
    round("camera", call.camera ? tr("Выключить камеру") : tr("Включить камеру"), () => toggleCamera(call), call.camera ? "on" : ""),
    // iPhone отдаёт приложению только его собственный экран.
    ...(app.platform === "ios" ? [] : [round("screen", call.stream ? tr("Остановить стрим") : tr("Начать стрим"), () => (call.stream ? please("stream", { request: null }) : startStream()), call.stream ? "on" : "")]),
    ...(here && !leaveFull ? [round("chat", hidden ? tr("Показать чат") : tr("Скрыть чат"), () => { hidden = !hidden; renderCall(); }, hidden ? "" : "on")] : []),
    round("full", leaveFull ? tr("Выйти из полного экрана") : tr("На весь экран"), () => fullScreen(!leaveFull), leaveFull ? "on" : ""),
    round("hangUp", tr("Выйти"), () => please("leave"), "end"),
  );
  if (focus >= 0) frame.controls.children[focus]?.focus();
  markSpeaking();
}

const ROUTES = { speaker: "voice", earpiece: "earpiece", wireless: "wireless", screen: "screen", headset: "ear" };

/** Выключает звук, а если ему есть куда идти, открывает список: динамики, наушники и «Выключить звук». */
function soundButton(call, round) {
  const label = call.deafened ? tr("Включить звук") : tr("Выключить звук");
  const toggle = () => please("deafen", { on: !call.deafened });
  const look = call.deafened ? "off" : "";
  if (app.routes.length < 2) return round(call.deafened ? "earOff" : "ear", label, toggle, look);
  const now = app.routes.find((one) => one.active) ?? app.routes[0];
  return round(call.deafened ? "earOff" : ROUTES[now.kind], tr`Звук: ${now.name}`, (event) => openMenu(event, tr("Куда идёт звук"), [
    ...app.routes.map((one) => [one === now ? "check" : ROUTES[one.kind], one.name, () => please("route", { id: one.id })]),
    [call.deafened ? "ear" : "earOff", label, toggle],
  ], true), look);
}

async function readRoutes() {
  if (app.platform !== "android") return;
  const routes = await ask("routes").catch(() => []);
  if (JSON.stringify(routes) === JSON.stringify(app.routes)) return;
  app.routes = routes;
  if (frame) renderCall();
}
document.addEventListener("devices", readRoutes);

/** Есть, пока сцена развёрнута на весь экран: возвращает всё как было. */
let leaveFull = null;

/** Разворачивает сцену на весь экран; `id` — плитка, которую показать одну. */
function fullScreen(on, id = null) {
  if (on && id) big = id;
  if (on === Boolean(leaveFull)) {
    if (on) renderCall();
    return;
  }
  const { stage } = frame;
  const canvas = tiles.get(big)?.canvas;
  const wide = !canvas || (canvas.videoWidth ?? canvas.width) >= (canvas.videoHeight ?? canvas.height);
  please("full", { on, wide });
  stage.classList.toggle("full", on);
  if (on) {
    const wake = hideWhenIdle(stage);
    leaveFull = () => {
      wake();
      leaveFull = null;
    };
  } else leaveFull();
  if (app.state.call) renderCall();
}

/** Приложение свёрнуто в окошко Android, и видно в нём только стрим. */
let floating = false;
let film = "0x0";
let gone = 0;

/** Стрим, который смотрят: развёрнутый, а если такого нет — первый. */
function filmTile() {
  const people = (app.state.stage === "main" && app.state.call?.people) || [];
  const watched = people.filter((one) => one.live && one.watching && !one.only_sound).map((one) => `${one.device}/screen`);
  return watched.includes(big) ? big : watched[0];
}

/** Говорит Android, что оставить в окошке, если приложение свернут. */
function keepFilm() {
  if (app.platform !== "android") return;
  const id = app.floats && filmTile();
  // Стрим мог лишь переподключаться: закрытое окошко назад само не вернётся.
  if (id || !floating) gone = 0;
  else if (Date.now() - (gone ||= Date.now()) < 5000 && app.state.call) return;
  const canvas = tiles.get(id)?.canvas;
  const [width, height] = [canvas?.videoWidth ?? canvas?.width, canvas?.videoHeight ?? canvas?.height];
  // Пока картинки нет, холст пустой страницы — это 300 на 150, а плеер — ноль.
  const known = canvas?.classList.contains("live") && width && height;
  const now = !id ? "0x0" : known ? `${width}x${height}` : film === "0x0" ? "16x9" : film;
  if (now === film) return;
  film = now;
  const [w, h] = now.split("x").map(Number);
  ask("keep_film", { width: w, height: h }).catch(() => (film = ""));
}

window.addEventListener("p2call-float", ({ detail }) => {
  floating = detail;
  document.documentElement.classList.toggle("floating", floating);
  closeMenu();
  if (frame) renderCall();
});
// О размере картинки и о конце стрима страница узнаёт не только из перемен в разговоре.
setInterval(keepFilm, 1000);

const popOut = (device, pinned) => please("pop_out", { device, pinned });
const canPopOut = () => !app.phone;

/** Меню стрима: громкость, полный экран и отдельное окно. */
function streamMenu(event, one, id) {
  const away = app.popped.has(one.device);
  openMenu(event, tr`Стрим: ${one.person.name}`, [
    volume(tr("Громкость стрима"), one.person, true),
    !away && ["full", leaveFull ? tr("Выйти из полного экрана") : tr("На весь экран"), () => fullScreen(!leaveFull, id)],
    canPopOut() && !away && ["popout", tr("В отдельном окне"), () => popOut(one.device, false)],
    canPopOut() && !away && ["pin", tr("Поверх всех окон"), () => { if (!app.canPin) cannotPin(); popOut(one.device, app.canPin); }],
    away && ["popout", tr("Вернуть в это окно"), () => please("pop_in", { device: one.device })],
    ["close", tr("Не смотреть"), () => please("watch", { device: one.device, on: false })],
  ]);
}

/** Меню стрима, в котором только звук: растягивать и закреплять нечего. */
function soundMenu(event, one) {
  openMenu(event, tr`Стрим: ${one.person.name}`, [
    volume(tr("Громкость стрима"), one.person, true),
    ["close", tr("Не слушать"), () => please("watch", { device: one.device, on: false })],
  ]);
}

function personMenu(event, one) {
  openMenu(event, one.person.name, [
    volume(tr("Громкость голоса"), one.person, false),
    ["people", tr("О человеке"), () => personCard(one.person, one.device)],
  ]);
}

async function toggleCamera(call) {
  if (call.camera) return please("camera", { device: null });
  const [found, known] = await Promise.all([please("video_sources"), please("settings")]);
  if (!found || !known) return;
  const { cameras, problem } = found.value;
  if (!cameras.length) return notice(problem ?? tr("Камера не найдена"), true);
  app.cameras = cameras;
  // Телефон каждый раз начинает с передней: внезапно показать комнату никто не хочет.
  const camera = (!app.phone && cameras.find((one) => one.id === known.value.camera)) || cameras[0];
  please("camera", { device: camera.id });
}

/** Другая камера: на телефоне передняя или основная, на компьютере — по списку. */
async function flipCamera(event, device) {
  const place = { clientX: event.clientX, clientY: event.clientY, currentTarget: event.currentTarget, preventDefault() {}, stopPropagation() {} };
  const found = await please("video_sources");
  if (!found) return;
  // Камеру могли подключить уже во время разговора.
  const { cameras } = found.value;
  app.cameras = cameras;
  if (cameras.length < 2) return notice(tr("Другой камеры нет"));
  if (!app.phone && cameras.length > 2) return cameraMenu(place, device);
  please("camera", { device: (device === cameras[0].id ? cameras[1] : cameras[0]).id });
}

const cameraMenu = (event, device) => openMenu(event, tr("Камера"), [
  ...(app.cameras ?? []).map((one) => [one.id === device ? "check" : "camera", one.name, () => please("camera", { device: one.id })]),
  ["close", tr("Выключить камеру"), () => please("camera", { device: null })],
]);

/** Что показать: люди, их камеры и стримы. Плитки с видео переживают перерисовку. */
function renderTiles(call) {
  const { me } = baseOf(call.base);
  const wanted = [];
  const mutedMark = (muted) => muted && icon("micOff");
  wanted.push({ id: "me", speaker: "me", video: call.camera ? "camera" : null, person: me, tag: [mutedMark(call.muted), tr("Вы")],
    ...(call.camera && { flip: (event) => flipCamera(event, call.camera), menu: (event) => cameraMenu(event, call.camera), menuLabel: tr("Выбрать камеру") }) });
  if (call.stream) {
    const viewers = call.viewers === 0 ? tr("никто не смотрит") : tr`зрителей: ${call.viewers}`;
    const { sending } = call;
    const speed = sending && tr`${sending.height}p, ${sending.fps} к/с`;
    const hosted = sending?.hosted && tr("через медиасервер");
    if (call.only_sound) {
      wanted.push({ id: "my-screen", video: null, note: [icon("voice"), tr("Вы передаёте звук")], tag: [[tr("Ваш стрим"), call.viewers === 0 ? tr("никто не слушает") : tr`слушателей: ${call.viewers}`].join(", ")],
        menu: (event) => openMenu(event, tr("Ваш стрим"), [["close", tr("Остановить стрим"), () => please("stream", { request: null })]]) });
    } else wanted.push({ id: "my-screen", video: "screen", pause: 25, note: [tr("Показываем ваш экран…")], tag: [[tr("Ваш стрим"), viewers, speed, hosted].filter(Boolean).join(", ")],
      menu: (event) => openMenu(event, tr("Ваш стрим"), [["full", leaveFull ? tr("Выйти из полного экрана") : tr("На весь экран"), () => fullScreen(!leaveFull, "my-screen")], ["close", tr("Остановить стрим"), () => please("stream", { request: null })]]) });
  }
  for (const one of call.people) {
    const status = one.linked ? null : one.failed ? tr("Напрямую соединиться не выходит, пробуем ещё") : tr("Соединяем…");
    wanted.push({ id: one.device, speaker: one.device, video: one.camera, person: one.person, tag: [mutedMark(one.muted), one.person.name], status, menu: (event) => personMenu(event, one) });
    if (one.live) {
      const watch = () => please("watch", { device: one.device, on: true });
      const away = app.popped.has(one.device);
      const id = `${one.device}/screen`;
      const start = (label) => h("button.button", { type: "button", onclick: (event) => { event.stopPropagation(); watch(); } }, label);
      if (one.only_sound) {
        const note = [icon("voice"), one.stream ? tr("Звук включён") : one.watching ? tr("Подключаем стрим…") : tr`${one.person.name} передаёт звук`, !one.watching && start(tr("Слушать"))].filter(Boolean);
        wanted.push({ id, video: null, note, tag: [tr`Стрим: ${one.person.name}`], menu: one.stream && ((event) => soundMenu(event, one)) });
        continue;
      }
      const back = h("button.button", { type: "button", onclick: (event) => { event.stopPropagation(); please("pop_in", { device: one.device }); } }, tr("Вернуть сюда"));
      const note = away ? [tr("Стрим в отдельном окне"), back] : one.watching ? [tr("Подключаем стрим…")] : [tr`${one.person.name} показывает экран`, start(tr("Смотреть"))];
      wanted.push({ id, video: away ? null : one.stream, note, tag: [tr`Стрим: ${one.person.name}`], stream: one.stream && one, menu: one.stream && ((event) => streamMenu(event, one, id)) });
    }
  }
  if (call.phase === "calling" || call.phase === "waiting") wanted.push({ id: "callee", person: call.user, tag: [call.user.name], status: phaseOf(call) });

  const ids = new Set(wanted.map((tile) => tile.id));
  for (const [id, tile] of tiles) {
    if (ids.has(id)) continue;
    tile.stop();
    tile.element.remove();
    tiles.delete(id);
  }
  if (big && !ids.has(big)) big = null;
  const shown = (floating && filmTile()) || big;
  wanted.forEach((want, index) => {
    let tile = tiles.get(want.id);
    if (!tile) {
      const element = h("div.tile", { tabIndex: 0, role: "group", oncontextmenu: (event) => tiles.get(want.id)?.menu?.(event), ondblclick: () => { if (tiles.get(want.id)?.canvas) fullScreen(!leaveFull, want.id); }, onclick: () => { big = big === want.id ? null : want.id; renderCall(); }, onkeydown: (event) => { if (event.target === element && event.key === "Enter") element.click(); } });
      if (want.speaker) element.dataset.speaker = want.speaker;
      tile = { element, video: null, stop: () => {} };
      tiles.set(want.id, tile);
    }
    const { element } = tile;
    const arrived = !element.isConnected;
    tile.menu = want.menu;
    if (tile.video !== want.video || (want.video && !tile.canvas)) {
      tile.stop();
      tile.canvas?.remove();
      tile.video = want.video;
      tile.canvas = want.video ? screenFor(want.video) : null;
      if (tile.canvas) {
        element.prepend(tile.canvas);
        tile.stop = playVideo(tile.canvas, want.video, want.pause);
      } else tile.stop = () => {};
    }
    [...element.children].filter((child) => child !== tile.canvas).forEach((child) => child.remove());
    if (!want.video) {
      element.append(h("div.note", want.person && face(want.person), want.status && h("span", want.status), (want.note ?? []).map((part) => (part instanceof Node ? part : h("span", part)))));
    }
    const act = (name, label, onclick) => tool(name, label, (event) => { event.stopPropagation(); onclick(event); });
    const extra = want.menu && h("div.row",
      want.stream && !app.popped.has(want.stream.device) && [
        canPopOut() && act("popout", tr("В отдельном окне"), () => popOut(want.stream.device, false)),
        act("full", leaveFull ? tr("Выйти из полного экрана") : tr("На весь экран"), () => fullScreen(!leaveFull, want.id)),
      ],
      want.flip && act("flip", tr("Другая камера"), want.flip),
      act("more", want.menuLabel ?? (want.stream ? tr("Громкость и окно стрима") : want.speaker ? tr("Громкость и человек") : tr("Стрим")), (event) => want.menu(event)));
    element.append(h("div.tag", want.tag.map((part) => (typeof part === "string" ? h("span.cut", part) : part))));
    if (extra) {
      extra.classList.add("corner");
      element.append(extra);
    }
    element.setAttribute("aria-label", want.tag.filter((part) => typeof part === "string").join(" "));
    element.classList.toggle("big", shown === want.id);
    if (frame.tiles.children[index] !== element) frame.tiles.insertBefore(element, frame.tiles.children[index] ?? null);
    if (arrived) appear(element, { y: 0, time: 200 });
  });
  frame.tiles.classList.toggle("focused", Boolean(shown));
}

function markSpeaking() {
  document.querySelectorAll("[data-speaker]").forEach((element) => element.classList.toggle("speaking", app.speaking.has(element.dataset.speaker)));
}

setInterval(() => {
  const element = document.querySelector(".clock");
  const since = Number(element?.dataset.since);
  if (since) element.textContent = length(Math.max(0, Math.floor((Date.now() - since) / 1000)));
}, 1000);

// ------------------------------------------------------------------ звонок

let ringing = null;

function ring(person) {
  const id = person && dm(person);
  if ((ringing?.id ?? null) === id) return;
  ringing?.dialog.close();
  ringing = null;
  if (!person) return;
  const answer = (name) => async () => {
    if ((await please(name)) && name === "accept") {
      if (person.base !== OPEN || !baseOf(OPEN).chats.some((chat) => chat.id === person.id)) await please("open_chat", { base: person.base, user: person.id });
      openChat(id);
    }
  };
  const dialog = h("dialog.ring", { "aria-label": tr("Входящий звонок"), oncancel: (event) => event.preventDefault() },
    h("div.inner", h("p.soft", tr("Входящий звонок")), face(person), h("h1", person.name), h("p.soft", handle(person)), badge(person.base),
      h("div.actions", h("button.button.danger", { type: "button", onclick: answer("decline") }, icon("hangUp"), tr("Отклонить")),
        h("button.button.main", { type: "button", onclick: answer("accept") }, icon("phone"), tr("Ответить")))));
  dialog.addEventListener("close", () => dialog.remove());
  document.body.append(dialog);
  dialog.showModal();
  ringing = { id, dialog };
}

/** Гудки и звонок без звуковых файлов. На Android о звонке звенит само уведомление. */
let toneNow = null;
let sound = null;
let melody = null;

const TONES = {
  calling: { length: 4, volume: 0.06, notes: [[425, 0, 1]] },
  ringing: { length: 2.4, volume: 0.2, notes: [523, 659, 784, 659, 784, 1047].map((note, index) => [note, index * 0.2, 0.19]) },
};

/** Мелодия готовится целиком и крутится сама: таймеры спрятанного окна система притормаживает. */
function record({ length, volume, notes }) {
  const rate = sound.sampleRate;
  const buffer = sound.createBuffer(1, Math.round(length * rate), rate);
  const wave = buffer.getChannelData(0);
  for (const [frequency, from, long] of notes) {
    const start = Math.round(from * rate);
    const count = Math.round(long * rate);
    for (let index = 0; index < count; index++) {
      const edge = Math.min(1, index / (0.02 * rate), (count - index) / (0.06 * rate));
      wave[start + index] += Math.sin((2 * Math.PI * frequency * index) / rate) * edge * volume;
    }
  }
  return buffer;
}

function tone(kind) {
  if (toneNow === kind) return;
  toneNow = kind;
  melody?.stop();
  melody = null;
  if (!kind) {
    sound?.suspend();
    return;
  }
  try {
    sound ??= new AudioContext();
    sound.resume();
    melody = sound.createBufferSource();
    Object.assign(melody, { buffer: record(TONES[kind]), loop: true });
    melody.connect(sound.destination);
    melody.start();
  } catch (error) {
    console.error(error);
    melody = null;
  }
}

document.addEventListener("nav", markSpeaking);
document.addEventListener("dressed", repaint);

// ------------------------------------------------------------------ события

const handlers = {
  state(state) {
    const opened = app.state.covered && !state.covered;
    adopt(state);
    if (state.covered) closeMenu();
    // Закрытой странице говорили не всё.
    if (opened) readSettings().then(() => { render(); takeInvite(); });
    render();
    document.dispatchEvent(new Event("state"));
    continueInvite();
    askAboutMeets();
  },
  message: onMessage,
  delivered: onDelivered,
  gone: onGone,
  refilled: ({ base, chat }) => { if (`${base}/${chat}` === app.chat && frame) loadLast(true); },
  changed: onChanged,
  file: onFile,
  speaking(devices) {
    app.speaking = new Set(devices);
    markSpeaking();
  },
  level: (level) => document.dispatchEvent(new CustomEvent("level", { detail: level })),
  notice: ({ error, text }) => notice(text, error),
  devices_changed: () => document.dispatchEvent(new Event("devices")),
  update(update) {
    app.update = update;
    document.dispatchEvent(new Event("update"));
    if (frame) renderList();
  },
};

// Кнопка «назад» телефона: сначала закрывает окошко, потом возвращает к списку.
window.addEventListener("p2call-back", (event) => {
  const dialog = [...document.querySelectorAll("dialog[open]:not(.ring)")].at(-1);
  if (dialog) dialog.close();
  else if (leaveFull) fullScreen(false);
  else if (frame?.root.classList.contains("inside-chat") && narrow.matches) goBack();
  else if (!frame || !goHome()) return;
  event.preventDefault();
});

function requested(chat) {
  if (chat && app.state.stage === "main" && place(chat)) openChat(chat);
}

await tauri.event.listen("event", ({ payload }) => handlers[payload.event]?.(payload.data));
await tauri.event.listen("visible", ({ payload }) => {
  app.visible = payload;
  if (payload) view();
});
await tauri.event.listen("popped", ({ payload }) => {
  app.popped = new Set(payload);
  if (frame) renderCall();
});
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && leaveFull && !document.querySelector("dialog[open]")) fullScreen(false);
});
await tauri.event.listen("dropped", ({ payload }) => onDropped(payload, spot()));
await tauri.event.listen("open", ({ payload }) => requested(payload));
await tauri.event.listen("invite", () => ask("take_invite").then(invited));
document.addEventListener("visibilitychange", view);
/** Оверлей рисует не эта страница, но цвета у него те же, что у подписей в разговоре. */
function colorOverlay() {
  const scale = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
  const probe = h("i", { hidden: true });
  document.body.append(probe);
  const hex = (name) => {
    probe.style.color = `var(--${name})`;
    scale.fillStyle = getComputedStyle(probe).color;
    scale.fillRect(0, 0, 1, 1);
    return hexOf(scale);
  };
  let told = "";
  const tell = () => {
    const paint = { back: hex("plate"), text: hex("plate-text"), ring: hex("speaking"), icon: hex("tag-icon"), letter: hex("face-text"), faces: [0, 1, 2, 3, 4, 5, 6, 7].map((index) => hex(`face${index}`)) };
    if (told === (told = JSON.stringify(paint))) return;
    ask("paint", { paint }).catch(() => (told = ""));
  };
  document.addEventListener("dressed", tell);
}

const hexOf = (scale) => `#${[...scale.getImageData(0, 0, 1, 1).data].slice(0, 3).map((part) => part.toString(16).padStart(2, "0")).join("")}`;

/** Android: полосы системы того же цвета, что и приложение у верхнего и нижнего края. */
function colorBars() {
  const scale = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
  /** Что видно в этом месте: полупрозрачное складывается с тем, что под ним. */
  const colorAt = (y) => {
    const back = (element) => {
      // Затемнение вокруг окошка браузер выдаёт за само окошко.
      const { top, bottom } = element.getBoundingClientRect();
      const around = element.tagName === "DIALOG" && (y < top || y > bottom);
      return getComputedStyle(element, around ? "::backdrop" : null).backgroundColor;
    };
    const backs = document.elementsFromPoint(innerWidth * 0.6, y).map(back);
    scale.clearRect(0, 0, 1, 1);
    for (const color of [getComputedStyle(document.body).backgroundColor, ...backs.reverse()]) {
      scale.fillStyle = color;
      scale.fillRect(0, 0, 1, 1);
    }
    return hexOf(scale);
  };
  let told = "";
  let timer = 0;
  const look = () => {
    timer = 0;
    if (document.hidden) return;
    const [top, bottom] = [colorAt(1), colorAt(innerHeight - 2)];
    if (told === top + bottom) return;
    told = top + bottom;
    ask("bars", { top, bottom }).catch(() => (told = ""));
  };
  // Смотрим, когда страница уже перерисовалась, и один раз на все перемены подряд.
  const soon = () => { timer ||= setTimeout(look, 120); };
  new MutationObserver(soon).observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["class", "hidden", "open"] });
  document.addEventListener("dressed", soon);
  document.addEventListener("visibilitychange", soon);
  addEventListener("resize", soon);
  soon();
}

document.addEventListener("contextmenu", (event) => {
  if (!event.target.closest("input, textarea, .messages, .code")) event.preventDefault();
});

ability().then(({ on, delay, h265 }) => please("light", { on, delay, h265 }));
const start = await ask("start");
adopt(start.state);
Object.assign(app, { platform: start.platform, phone: ["android", "ios"].includes(start.platform), version: start.version, visible: start.visible, update: start.update, popped: new Set(start.popped), canPin: start.can_pin });
if (app.phone) colorBars();
colorOverlay();
const readSettings = () => ask("settings").then((options) => { app.ringSound = options.ring_sound; app.floats = options.float_streams; dress(options.design); adoptNav(options.nav); }, () => {});
await readSettings();
render();
readRoutes();
requested(start.chat);
const takeInvite = () => ask("take_invite").then(invited, () => {});
takeInvite();
askAboutMeets();
// Пока человек что-то делает, приложение не закроется паролем само.
let touched = 0;
const awake = () => {
  if (!app.state.locked || app.state.stage === "locked" || Date.now() - touched < 10_000) return;
  touched = Date.now();
  ask("awake").catch(() => {});
};
for (const name of ["pointerdown", "pointermove", "wheel", "keydown"]) document.addEventListener(name, awake, { capture: true, passive: true });
