// Всё, что слева: полоса разделов, список выбранного раздела и поиск.

import { appear, h, icon, tool } from "./dom.js";
import { crest, face } from "./faces.js";
import { baseCard, newBase, newChannel, newGroup, newPassword, newPerson, inviteCard, newServer, personCard, serverCard, signIn, lockForm } from "./dialogs.js";
import { ask, please } from "./link.js";
import { appearance } from "./look.js";
import { OPEN, begin, drawOpen, openCard } from "./open.js";
import { openMenu } from "./tiles.js";
import { app, badge, baseOf, ch, channelItems, dm, handle, hue, openChat, place, view } from "./app.js";
import { locale, tr } from "./words.js";

export const HOME = "home";

/** Что показано слева: личные или один сервер, «база/номер». */
let section = HOME;
/** Последний открытый разговор каждого раздела: к нему и возвращаемся. */
const last = new Map();
let parts = null;

// ------------------------------------------------------------------ что запомнено

const nav = { folded: new Set(), pinned: [], quiet: new Set() };

export function adoptNav(saved) {
  nav.folded = new Set(saved?.folded);
  nav.pinned = [...(saved?.pinned ?? [])];
  nav.quiet = new Set(saved?.quiet);
}

function keep() {
  ask("set_nav", { nav: { folded: [...nav.folded], pinned: nav.pinned, quiet: [...nav.quiet] } }).catch((error) => console.warn(error));
  renderNav();
}

/** Напоминания, от которых отказались насовсем. */
export const isQuiet = (about) => nav.quiet.has(about);
export const quietCount = () => nav.quiet.size;
function hush(about, quiet) {
  if (quiet) nav.quiet.add(about);
  else if (!nav.quiet.delete(about)) return;
  keep();
  document.dispatchEvent(new Event("roomy"));
}
export const neverMind = (about) => h("button.never", { type: "button", data: { key: `never/${about}` }, onclick: () => hush(about, true) }, tr("Больше не напоминать"));
/** Причина прошла: в следующий раз о ней снова скажем. */
export const remindAgain = (about) => hush(about, false);
export function remindAll() {
  nav.quiet.clear();
  later.clear();
  keep();
  document.dispatchEvent(new Event("roomy"));
}

const isPinned = (chat) => nav.pinned.includes(chat);
function pin(chat) {
  nav.pinned = isPinned(chat) ? nav.pinned.filter((one) => one !== chat) : [...nav.pinned, chat];
  keep();
}

/** `closed` — свёрнута ли строка, пока её не трогали. */
const isFolded = (key, closed = false) => nav.folded.has(key) !== closed;
function fold(key) {
  const before = new Set([...document.querySelectorAll(".list .item[data-key]")].map((row) => row.dataset.key));
  if (!nav.folded.delete(key)) nav.folded.add(key);
  keep();
  // Мягко появляются только те строки, которых не было.
  document.querySelectorAll(".list .item[data-key]").forEach((row) => before.has(row.dataset.key) || appear(row, { y: -4 }));
}

// ------------------------------------------------------------------ разделы

const nameOf = (server) => `${server.base}/${server.id}`;
const servers = () => app.state.bases.flatMap((base) => (base.signed ? base.servers : []));
const current = () => servers().find((server) => nameOf(server) === section);
const many = () => app.state.bases.length > 1;
const sum = (things) => things.reduce((all, one) => all + (one.unread ?? 0), 0);

function sectionOf(chat) {
  const server = place(chat)?.server;
  return server ? nameOf(server) : HOME;
}

/** Разговор открыли: раздел слева идёт за ним. Закреплённое видно и среди личных. */
export function follow(chat) {
  if (!chat) return;
  if (!(section === HOME && isPinned(chat))) section = sectionOf(chat);
  last.set(section, chat);
}

function goTo(next) {
  if (section === next) return;
  section = next;
  parts.list.scrollTop = 0;
  const server = current();
  // Где ещё не были, там открываем первый чат: пустой экран никому не нужен.
  const first = server?.channels.find((channel) => channel.kind === "text") ?? server?.channels[0];
  const chat = place(last.get(next)) ? last.get(next) : first && ch(server.base, first.id);
  // На телефоне человек пришёл к списку, а не в разговор.
  if (chat && !matchMedia("(max-width: 720px)").matches) openChat(chat);
  else renderNav();
  appear(parts.list, { x: -6, y: 0 });
}

/** «Назад» на телефоне: из поиска — к списку, из сервера — к личным. */
export function goHome() {
  if (stopSearch()) return true;
  if (section === HOME) return false;
  goTo(HOME);
  return true;
}

// ------------------------------------------------------------------ строки

const count = (unread) => unread > 0 && h("span.count", { "aria-label": tr`Непрочитанных: ${unread}` }, unread > 99 ? "99+" : unread);

const item = (key, unread, onclick, ...inside) =>
  h("button.item", { type: "button", data: { key }, class: `${app.chat === key ? "open" : ""} ${unread ? "fresh" : ""}`, onclick }, inside, count(unread));

/** Строка, под которой прячутся другие. Непрочитанное и открытое видно и в свёрнутой. */
function folding(key, title, rows, { tools = [], closed = false, amount = null } = {}) {
  const folded = isFolded(key, closed);
  const kept = rows.flat().filter(Boolean).filter((row) => !folded || row.matches(".fresh, .open, .stay"));
  return h("section.group", { class: folded ? "folded" : "" },
    h("header", h("button.fold", { type: "button", data: { key: `fold/${key}` }, "aria-expanded": String(!folded), onclick: () => fold(key) }, icon("down"), h("span.cut", title), amount !== null && h("span.soft", amount)), tools),
    kept);
}

/** Прочитать, не открывая. */
async function read(chats) {
  for (const { base, chat } of chats) await please("view", { base, chat });
  view();
}

const reading = (chats) => chats.length > 0 && ["check", tr("Отметить прочитанным"), () => read(chats)];
const pinning = (chat) => [isPinned(chat) ? "close" : "pin", isPinned(chat) ? tr("Открепить") : tr("Закрепить наверху"), () => pin(chat)];

function friend(chat) {
  const key = dm(chat);
  const base = baseOf(chat.base);
  const here = base.servers.some((server) => server.here.includes(chat.id));
  const row = item(key, chat.unread, () => openChat(key), face(chat, `small ${here ? "here" : ""}`), h("span.grow.cut", chat.name), chat.trust === "changed" && icon("shield"));
  row.oncontextmenu = (event) => openMenu(event, chat.name, [
    pinning(key),
    reading(chat.unread ? [{ base: chat.base, chat: `dm:${chat.id}` }] : []),
    !chat.asks && !chat.blocked && ["phone", tr("Позвонить"), () => { openChat(key); please("call", { base: chat.base, user: chat.id }); }],
    ["brush", tr("Фон этого чата"), () => appearance(key)],
    ["people", tr("О человеке"), () => personCard(chat)],
  ]);
  return row;
}

/** Канал и те, кто в нём сидит. */
function channelRows(server, channel) {
  const key = ch(server.base, channel.id);
  const voice = channel.kind === "voice";
  const row = item(key, channel.unread, () => { openChat(key); if (voice) please("join", { base: server.base, server: server.id, channel: channel.id }); },
    icon(voice ? "voice" : "hash"), h("span.grow.cut", channel.name));
  row.oncontextmenu = (event) => openMenu(event, `#${channel.name}`, [
    pinning(key),
    reading(channel.unread ? [{ base: server.base, chat: `ch:${channel.id}` }] : []),
    voice && ["chat", tr("Открыть чат без разговора"), () => openChat(key)],
    ...channelItems(server, channel),
  ]);
  if (!voice) return [row];
  // Читать и писать можно, не входя в разговор.
  const line = h("div.with-chat", { class: `${app.chat === key ? "open" : ""} ${channel.unread ? "fresh" : ""}` }, row,
    tool("chat", tr`Чат канала «${channel.name}» без входа в разговор`, () => openChat(key)));
  if (!channel.people.length) return [line];
  // Где идёт разговор, видно и в свёрнутом списке.
  row.classList.add("busy");
  line.classList.add("stay");
  const { me } = baseOf(server.base);
  return [line, h("div.inside.stay", channel.people.map((sitting) => {
    const person = server.members.find((member) => member.id === sitting.user);
    const speaker = sitting.user === me.id ? "me" : sitting.device;
    return person && h("button.item", { type: "button", data: { speaker }, onclick: () => personCard(person, sitting.device) },
      face(person, "small"), h("span.grow.cut", person.name), sitting.live && [icon("screen"), h("span.small", tr("стрим"))]);
  }))];
}

/** Закреплённое из любых баз и серверов. */
function pinned() {
  const rows = nav.pinned.map((chat) => {
    const found = place(chat);
    if (!found) return null;
    const [row, inside] = found.person ? [friend(found.person)] : channelRows(found.server, found.channel);
    const mark = found.server ? h("span.soft.small.cut", found.server.name) : badge(found.base.id);
    if (mark) row.querySelector(".grow").after(mark);
    return [row, inside];
  });
  return rows.some(Boolean) && folding("pinned", tr("Закреплённые"), rows.flat());
}

// ------------------------------------------------------------------ личные

/** Базы, о пароле которых просили напомнить потом: до следующего запуска. */
const later = new Set();

function drawBase(base) {
  // Код зависит от самих устройств: о новом чужом скажем, даже если о прежнем просили молчать.
  const devices = `${base.id}/devices/${base.code}`;
  const stranger = base.trust === "changed" && !isQuiet(devices) && h("section.stranger", { role: "alert" },
    h("p", tr("В вашем аккаунте есть устройство, которое вы ещё не подтвердили. Пока оно ничего не получает. Если оно ваше, сравните код: на обоих он должен быть одинаковым.")),
    base.code && h("div.code.small", base.code),
    h("div.actions", h("button.button", { type: "button", data: { key: `${base.id}/devices` }, onclick: () => baseCard(base.id) }, tr("Устройства")),
      h("button.button.main", { type: "button", data: { key: `${base.id}/mine` }, onclick: () => please("trust", { base: base.id, user: base.me.id, verified: true, code: base.code }) }, tr("Это я"))), neverMind(devices));
  const { asks, takes } = base.past ?? {};
  const give = (yes) => () => please("give_history", { base: base.id, device: asks, yes });
  const past = asks ? h("section.stranger", { role: "alert" },
    h("p", tr("Ваше другое устройство просит прежнюю переписку. Отправить её? Она пойдёт напрямую, база её не увидит.")),
    h("div.actions", h("button.button", { type: "button", data: { key: `${base.id}/keep` }, onclick: give(false) }, tr("Нет")),
      h("button.button.main", { type: "button", data: { key: `${base.id}/give` }, onclick: give(true) }, tr("Отправить"))))
    : takes && h("section.stranger", { role: "status" },
      h("p", takes.started ? tr`Переносим переписку: разговоров ${takes.done} из ${takes.total}. Не закрывайте P2Call на обоих устройствах.` : tr("Откройте P2Call на прежнем устройстве и разрешите отправить переписку.")),
      h("div.actions", h("button.button", { type: "button", data: { key: `${base.id}/stop` }, onclick: () => please("stop_history", { base: base.id }) }, tr("Отмена"))));
  const leaked = base.old_password && !stranger && !later.has(base.id) && !isQuiet(`${base.id}/password`) && h("section.stranger",
    h("p", tr("Пароль этого аккаунта мог увидеть владелец базы. Смените его: новый не покинет устройство.")),
    h("div.actions", h("button.button", { type: "button", data: { key: `${base.id}/later` }, onclick: (event) => { later.add(base.id); event.target.closest(".stranger").remove(); } }, tr("Позже")),
      h("button.button.main", { type: "button", data: { key: `${base.id}/password` }, onclick: () => newPassword(base.id) }, tr("Сменить пароль"))), neverMind(`${base.id}/password`));
  // Полоса уходит сразу; если ответ не сохранился, вопрос вернётся.
  const answer = (on) => async (event) => {
    const box = event.target.closest(".stranger");
    box.hidden = true;
    if (!(await please("let_strangers", { on }))) box.hidden = false;
  };
  // Одна просьба за раз.
  const helping = base.asks_strangers && !stranger && !leaked && h("section.stranger",
    h("p", tr("Передавать сообщения через незнакомых участников базы? Так они доходят, даже если общих друзей нет. Помощники увидят ваш IP-адрес, но не имя и не логин.")),
    h("div.actions", h("button.button", { type: "button", data: { key: `${base.id}/no-strangers` }, onclick: answer(false) }, tr("Нет")),
      h("button.button.main", { type: "button", data: { key: `${base.id}/strangers` }, onclick: answer(true) }, tr("Передавать"))));
  const free = base.chats.filter((chat) => !isPinned(dm(chat)));
  return [stranger, past, leaked, helping,
    folding(`${base.id}/people`, tr("Личные"), free.map(friend), { amount: free.length || null, tools: tool("plus", tr("Написать человеку"), () => newPerson(base)) }),
    !base.chats.length && h("p.hint", tr("Добавьте человека по логину, чтобы написать ему или позвонить.")),
    !base.servers.length && h("section.group", h("button.item", { type: "button", data: { key: `${base.id}/server` }, onclick: () => newServer(base) }, icon("plus"), h("span.grow.cut", tr("Создать сервер или войти"))))].filter(Boolean);
}

function drawHome() {
  const { state } = app;
  const drawn = state.bases.map((base) => {
    const inside = () => (base.open ? drawOpen(base, { item, folding, isQuiet, neverMind, many: many(), people: base.chats.filter((chat) => !isPinned(dm(chat))).map(friend) }) : base.signed ? drawBase(base)
      : [h("section.group", h("button.item", { type: "button", data: { key: `${base.id}/enter` }, onclick: () => signIn(base) }, icon("people"), h("span.grow.cut", tr("Войти в аккаунт"))))]);
    if (!many()) return inside();
    const key = `base/${base.id}`;
    const folded = isFolded(key);
    return h("section.base", { "aria-label": base.name, class: hue(base.id) },
      h("header", h("button.fold.grow", { type: "button", data: { key: `fold/${key}` }, "aria-expanded": String(!folded), onclick: () => fold(key) }, icon("down"),
        h("span.stack-tight", badge(base.id), base.signed && h("span.small.cut", { class: base.online ? "soft" : "warm" }, base.online ? (base.open ? base.me.name : handle(base.me)) : tr("Нет связи, подключаемся…")))),
        base.open ? tool("more", tr("Без аккаунта"), openCard) : tool("more", tr`База ${base.name}`, () => baseCard(base.id))),
      folded ? base.chats.filter((chat) => chat.unread || app.chat === dm(chat)).map(friend) : inside());
  });
  const bare = state.guard === "file" && !state.locked && !later.has("key") && !isQuiet("key") && h("section.stranger",
    h("p", tr("Ключ от вашей переписки лежит в обычном файле: в системе нет связки ключей. Закройте его паролем.")),
    h("div.actions", h("button.button", { type: "button", data: { key: "key/later" }, onclick: () => { later.add("key"); renderNav(); } }, tr("Позже")),
      h("button.button.main", { type: "button", data: { key: "key/lock" }, onclick: () => lockForm() }, tr("Поставить пароль на запуск"))), neverMind("key"));
  return [bare, pinned(), ...drawn.flat(), h("section.group",
    !baseOf(OPEN) && h("button.item", { type: "button", data: { key: "open" }, onclick: begin }, icon("people"), h("span.grow.cut", tr("Друзья без аккаунта"))),
    h("button.item", { type: "button", data: { key: "base" }, onclick: newBase }, icon("plus"), h("span.grow.cut", tr("Подключить базу"))))].filter(Boolean);
}

// ------------------------------------------------------------------ сервер

const serverMenu = (event, server) => openMenu(event, server.name, [
  ["people", tr("Пригласить людей"), () => inviteCard(server)],
  server.mine && ["plus", tr("Новый канал"), () => newChannel(server)],
  ["gear", server.base === OPEN ? tr("О группе") : server.mine ? tr("Настроить сервер") : tr("О сервере"), () => serverCard(server)],
  reading(server.channels.filter((channel) => channel.unread).map((channel) => ({ base: server.base, chat: `ch:${channel.id}` }))),
]);

/** Участники: кто в сети, а кто нет. */
function members(server) {
  const name = nameOf(server);
  const { me } = baseOf(server.base);
  const here = (member) => member.id === me.id || server.here.includes(member.id);
  const all = [...server.members].sort((one, two) => one.name.localeCompare(two.name, locale));
  const row = (member) => {
    const known = baseOf(server.base).chats.find((chat) => chat.id === member.id);
    const line = h("button.item", { type: "button", data: { key: `${name}/member/${member.id}` }, onclick: () => personCard(member) },
      face(member, `small ${here(member) ? "here" : ""}`), h("span.grow.cut", member.name), member.id === me.id ? h("span.soft.small", tr("вы")) : member.id === server.owner && h("span.soft.small", tr("владелец")));
    if (known) line.oncontextmenu = (event) => openMenu(event, member.name, [["chat", tr("Написать"), () => openChat(dm(known))], pinning(dm(known)), ["people", tr("О человеке"), () => personCard(member)]]);
    return line;
  };
  const group = (key, title, list, closed) => list.length > 0 && folding(`${name}/${key}`, title, list.map(row), { closed, amount: list.length });
  return [group("here", tr("В сети"), all.filter(here), false), group("away", tr("Не в сети"), all.filter((member) => !here(member)), true)].filter(Boolean);
}

/** На широком экране участники стоят справа от чата, на узком — под каналами. */
const roomy = matchMedia("(min-width: 1080px)");
for (const size of [roomy, matchMedia("(min-width: 1500px)")]) size.addEventListener("change", () => app.state?.stage === "main" && document.dispatchEvent(new Event("roomy")));
const BESIDE = "members/beside";
/** В разговоре место нужнее собеседникам и стриму. */
const vast = matchMedia("(min-width: 1500px)");
const hasRoom = () => (app.state.call ? vast : roomy).matches;
const beside = (server) => hasRoom() && !isFolded(BESIDE) && nameOf(place(app.chat)?.server ?? {}) === nameOf(server);

/** Кнопка в шапке канала: показать участников или убрать. */
export function membersTool(server) {
  if (!hasRoom()) return null;
  const shown = beside(server);
  const button = tool("people", shown ? tr("Скрыть участников") : tr("Показать участников"), () => { fold(BESIDE); document.dispatchEvent(new Event("roomy")); }, shown ? "lit" : "");
  button.setAttribute("aria-pressed", String(shown));
  return button;
}

/** Вступили по ссылке, но о группе пока никто не рассказал. */
const waits = (server) => server.base === OPEN && !server.owner;

function drawServer(server) {
  const name = nameOf(server);
  const plus = () => server.mine && tool("plus", tr("Новый канал"), () => newChannel(server));
  const channels = (kind, title) => {
    const own = server.channels.filter((channel) => (channel.kind === "voice") === (kind === "voice"));
    return own.length > 0 && folding(`${name}/${kind}`, title, own.flatMap((channel) => channelRows(server, channel)), { tools: plus() });
  };
  const about = `${name}/guard/${server.guard}`;
  const guard = !isQuiet(about) && (server.guard === "lost" || (server.mine && server.guard === "open" && !later.has(name)));
  return [
    guard && h("section.stranger", h("p", server.guard === "lost" ? tr("На этом устройстве нет ключа сервера, поэтому названия и новые сообщения сюда не приходят.") : tr("Владелец базы видит названия этого сервера и может вписать в него человека.")),
      h("div.actions", server.guard === "open" && h("button.button", { type: "button", data: { key: `${name}/later` }, onclick: () => { later.add(name); renderNav(); } }, tr("Позже")),
        h("button.button.main", { type: "button", data: { key: `${name}/guard` }, onclick: () => serverCard(server) }, server.guard === "lost" ? tr("Что делать") : tr("Закрыть"))), neverMind(about)),
    channels("text", tr("Текстовые каналы")),
    channels("voice", tr("Голосовые каналы")),
    !server.channels.length && server.guard !== "lost" && h("p.hint", server.mine ? tr("Каналов пока нет. Создайте первый.") : waits(server) ? tr("Ждём, пока в сети появится кто-нибудь из участников: от него придут каналы и список людей.") : tr("Каналов пока нет.")),
    server.mine && !server.channels.length && h("button.item", { type: "button", data: { key: `${name}/new` }, onclick: () => newChannel(server) }, icon("plus"), h("span.grow.cut", tr("Новый канал"))),
    ...(beside(server) ? [] : members(server)),
  ].filter(Boolean);
}

// ------------------------------------------------------------------ полоса разделов

function spot(key, label, unread, onclick, look, extra = "") {
  return h("button.spot", { type: "button", data: { key: `rail/${key}` }, title: label, "aria-label": unread ? tr`${label}, непрочитанных: ${unread}` : label, "aria-current": section === key ? "true" : null, class: `${extra} ${unread ? "fresh" : ""}`, onclick }, look, count(unread));
}

function drawRail() {
  const chats = app.state.bases.flatMap((base) => (base.signed ? base.chats : []));
  const { call } = app.state;
  // Кто написал, пока открыт сервер, виден сразу.
  const calling = section === HOME ? [] : chats.filter((chat) => chat.unread).slice(0, 5);
  const groups = app.state.bases.filter((base) => base.signed && base.servers.length).map((base) => h("div.spots", { class: many() ? hue(base.id) : "", role: "group", "aria-label": tr`Серверы: ${base.name}` },
    base.servers.map((server) => {
      const mine = call?.base === base.id && call.server === server.id;
      const talking = mine || server.channels.some((channel) => channel.people.length);
      const one = spot(nameOf(server), many() ? `${server.name}, ${base.name}` : server.name, sum(server.channels), () => goTo(nameOf(server)),
        [crest(server), talking && h("span.talking", { class: mine ? "mine" : "" }, icon("voice"))]);
      one.oncontextmenu = (event) => serverMenu(event, server);
      return one;
    })));
  const adding = (event) => openMenu(event, tr("Добавить"), [
    baseOf(OPEN) && ["people", tr("Группа без базы"), () => newGroup()],
    ...app.state.bases.filter((base) => base.signed && !base.open).map((base) => ["plus", many() ? tr`Сервер в базе «${base.name}»` : tr("Создать сервер или войти"), () => newServer(base)]),
    !baseOf(OPEN) && ["people", tr("Друзья без аккаунта"), begin],
    ["base", tr("Подключить базу"), newBase],
  ]);
  // «Личные» стоят в шапке, на одной линии с поиском, и не уезжают вместе с серверами.
  return [[spot(HOME, tr("Личные"), sum(chats), () => goTo(HOME), icon("chat"), "home")], [
    ...calling.map((chat) => spot(dm(chat), chat.name, chat.unread, () => openChat(dm(chat)), face(chat), "person")),
    ...groups,
    h("button.spot.add", { type: "button", data: { key: "rail/add" }, title: tr("Добавить"), "aria-label": tr("Добавить сервер или базу"), onclick: adding }, icon("plus")),
  ]];
}

// ------------------------------------------------------------------ рисование

export function buildNav() {
  parts = {
    home: h("div.rail-top"),
    spots: h("div.rail-list"),
    top: h("header.nav-top"),
    list: h("nav.list", { "aria-label": tr("Разговоры") }),
  };
  parts.input = h("input", { type: "text", placeholder: tr("Найти"), "aria-label": tr("Кого или что найти"), role: "combobox", "aria-expanded": "false", "aria-controls": "found", autocomplete: "off", autocapitalize: "off", spellcheck: false, enterKeyHint: "go", oninput: typed, onkeydown: chooseByKey, onblur: () => setTimeout(leaveField) });
  // Нажатие на крестик не должно забирать курсор: поле остаётся готовым к новому слову.
  parts.clear = h("button.wipe", { type: "button", "aria-label": tr("Закрыть поиск"), title: tr("Закрыть поиск"), onpointerdown: (event) => event.preventDefault(), onclick: () => stopSearch() }, icon("close"));
  parts.find = h("label.find", icon("find"), parts.input, !app.phone && h("kbd", app.platform === "macos" ? "⌘ K" : "Ctrl K"), parts.clear);
  parts.amount = h("span.soft");
  parts.members = h("div.list");
  parts.beside = h("aside.beside", { "aria-label": tr("Участники") }, h("header", h("h3", tr("Участники")), parts.amount), parts.members);
  parts.root = h("div.nav", h("nav.rail", { "aria-label": tr("Разделы") }, parts.home, parts.spots), h("div.column", parts.top, parts.list));
  return [parts.root, parts.beside];
}

/** Перерисовывает, не сбивая прокрутку и выбранную с клавиатуры кнопку. */
function refill(host, inside) {
  const top = host.scrollTop;
  const focus = host.contains(document.activeElement) ? document.activeElement.dataset.key : null;
  host.replaceChildren(...inside);
  host.scrollTop = top;
  if (focus) host.querySelector(`[data-key="${CSS.escape(focus)}"]`)?.focus({ preventScroll: true });
}

export function renderNav() {
  if (!parts || app.state.stage !== "main") return;
  const server = current();
  if (!server) section = HOME;
  const [home, spots] = drawRail();
  refill(parts.home, home);
  refill(parts.spots, spots);
  drawTop(server);
  if (search.wanted) drawFound(true);
  else refill(parts.list, server ? drawServer(server) : drawHome());
  parts.beside.hidden = !server || !beside(server);
  if (!parts.beside.hidden) {
    parts.amount.textContent = server.members.length;
    refill(parts.members, members(server));
  }
  document.dispatchEvent(new Event("nav"));
}

/** Шапка списка: имя сервера с кнопками или поле поиска. Само поле всегда одно и то же, чтобы курсор и
 *  недописанное слово переживали перерисовку. */
function drawTop(server) {
  parts.clear.hidden = !search.open && !search.wanted;
  parts.find.classList.toggle("busy", !parts.clear.hidden);
  if (!server || search.open) {
    if (parts.find.parentNode !== parts.top) parts.top.replaceChildren(parts.find);
    return;
  }
  refill(parts.top, [h("button.fold.server", { type: "button", data: { key: "server" }, "aria-haspopup": "menu", onclick: (event) => serverMenu(event, server) }, h("span.grow.cut", server.name), icon("down")), badge(server.base), tool("invite", tr("Пригласить людей"), () => inviteCard(server)), tool("find", tr("Найти"), startSearch)].filter(Boolean));
}

// ------------------------------------------------------------------ поиск

const plain = (text) => text.toLocaleLowerCase(locale).replaceAll("ё", "е");

/** `open` — поле заняло место имени сервера; `wanted` — что ищут; `top` — где был список до поиска. */
const search = { open: false, wanted: "", top: 0, shown: [], chosen: 0 };

const LATIN = "`qwertyuiop[]asdfghjkl;'zxcvbnm,.";
const CYRILLIC = "ёйцукенгшщзхъфывапролджэячсмитьбю";
/** То же, набранное не в той раскладке: «fyyf» вместо «анна». */
const otherLayout = (text) => [...text].map((one) => {
  const [from, to] = LATIN.includes(one) ? [LATIN, CYRILLIC] : [CYRILLIC, LATIN];
  return to[from.indexOf(one)] ?? one;
}).join("");

/** Насколько слово подходит к имени: 0 — начало имени, 1 — начало слова, 2 — середина, `null` — никак. */
function fits(name, word) {
  let best = null;
  for (let at = name.indexOf(word); at >= 0; at = name.indexOf(word, at + 1)) {
    const rank = at === 0 ? 0 : /[\s_.\-#@]/.test(name[at - 1]) ? 1 : 2;
    best = Math.min(best ?? 2, rank);
  }
  return best;
}

/** Подойти должно каждое слово. Канал находится и по имени своего сервера, но хуже, чем по своему. */
function rankOf({ names, within }, words) {
  let all = 0;
  let own = false;
  for (const word of words) {
    const ranks = names.map((name) => fits(plain(name ?? ""), word)).filter((rank) => rank !== null);
    if (ranks.length) own = true;
    else if (!within || fits(plain(within), word) === null) return null;
    all += ranks.length ? Math.min(...ranks) : 3;
  }
  return own ? all : null;
}

/** Всё, что можно найти, по группам. */
function everything() {
  const bases = app.state.bases.filter((base) => base.signed);
  const known = new Set(bases.flatMap((base) => base.chats.map(dm)));
  const met = new Set();
  return [
    { title: tr("Люди"), rows: bases.flatMap((base) => base.chats.map((chat) => ({
      key: dm(chat), names: [chat.name, chat.username], unread: chat.unread, at: chat.last, look: () => face(chat, `small ${base.servers.some((server) => server.here.includes(chat.id)) ? "here" : ""}`), title: chat.name, about: chat.username ? handle(chat) : "", base: base.id, go: () => openChat(dm(chat)),
    }))) },
    { title: tr("Серверы"), rows: bases.flatMap((base) => base.servers.map((server) => ({
      key: nameOf(server), names: [server.name], unread: sum(server.channels), look: () => crest(server, "small"), title: server.name, about: "", base: base.id, go: () => { goTo(nameOf(server)); if (app.chat && matchMedia("(max-width: 720px)").matches) openChat(null, false); },
    }))) },
    { title: tr("Каналы"), rows: bases.flatMap((base) => base.servers.flatMap((server) => server.channels.map((channel) => ({
      key: ch(base.id, channel.id), names: [channel.name], within: server.name, near: nameOf(server) === section, unread: channel.unread, look: () => icon(channel.kind === "voice" ? "voice" : "hash"), title: channel.name, about: server.name, base: base.id, go: () => openChat(ch(base.id, channel.id)),
    })))) },
    // Те, с кем переписки ещё не было.
    { title: tr("Участники серверов"), rows: bases.flatMap((base) => base.servers.flatMap((server) => server.members.map((member) => ({ server, member, key: dm({ base: base.id, id: member.id }) })))
      .filter(({ member, key }) => member.id !== base.me.id && !known.has(key) && !met.has(key) && met.add(key))
      .map(({ server, member, key }) => ({ key, names: [member.name, member.username], look: () => face(member, `small ${server.here.includes(member.id) ? "here" : ""}`), title: member.name, about: server.name, base: base.id, go: () => personCard(member) }))) },
  ];
}

const MOST = 20;

function lookFor(text) {
  const words = plain(text).replace(/^[@#]/, "").split(/\s+/).filter(Boolean);
  if (!words.length) return [];
  return everything().map(({ title, rows }) => {
    const fit = rows.map((one) => ({ ...one, rank: rankOf(one, words) })).filter((one) => one.rank !== null)
      .sort((one, two) => one.rank - two.rank || Boolean(two.near) - Boolean(one.near) || Boolean(two.unread) - Boolean(one.unread) || (two.at ?? 0) - (one.at ?? 0) || one.title.localeCompare(two.title, locale, { numeric: true }));
    return { title, words, amount: fit.length, rows: fit.slice(0, MOST) };
    // Группа с лучшей находкой стоит первой: Enter откроет именно её.
  }).filter((group) => group.amount).sort((one, two) => one.rows[0].rank - two.rows[0].rank);
}

/** Имя, в котором найденное выделено. */
function marked(title, words) {
  const text = plain(title);
  const lit = new Set();
  if (text.length === title.length) for (const word of words) {
    const at = text.indexOf(word);
    for (let i = at; at >= 0 && i < at + word.length; i++) lit.add(i);
  }
  const pieces = [];
  for (let i = 0; i < title.length;) {
    const from = i;
    while (i < title.length && lit.has(i) === lit.has(from)) i++;
    pieces.push(lit.has(from) ? h("mark", title.slice(from, i)) : title.slice(from, i));
  }
  return pieces;
}

/** `same` — изменилось не слово, а сами разговоры: выбранное и прокрутка остаются. */
function drawFound(same = false) {
  let groups = lookFor(search.wanted);
  if (!groups.length) groups = lookFor(otherLayout(plain(search.wanted)));
  const before = same && search.shown[search.chosen]?.key;
  const { scrollTop } = parts.list;
  search.shown = groups.flatMap((group) => group.rows);
  search.chosen = Math.max(0, search.shown.findIndex((one) => one.key === before));
  let index = 0;
  const row = (one, words) => {
    const id = index++;
    return h("button.item", { type: "button", role: "option", id: `found-${id}`, tabIndex: -1, onpointerdown: (event) => event.preventDefault(), onclick: () => take(one) },
      one.look(), h("span.cut", marked(one.title, words)), h("span.soft.small.grow.cut", one.about), many() && badge(one.base), count(one.unread));
  };
  const own = app.state.bases.find((base) => base.signed && !base.open);
  parts.list.replaceChildren(h("div.found", { id: "found", role: "listbox", "aria-label": tr("Найдено") },
    groups.map(({ title, words, amount, rows }) => h("section.group", { role: "group", "aria-label": title },
      h("header", h("h3", title), h("span.soft.small", amount > rows.length ? tr`${rows.length} из ${amount}` : amount)), rows.map((one) => row(one, words)))),
    !groups.length && h("p.hint", { role: "status" }, tr("Ничего не нашлось")),
    !groups.length && own && h("button.item", { type: "button", onclick: () => { stopSearch(); newPerson(own); } }, icon("plus"), h("span.grow.cut", tr("Написать человеку")))));
  parts.list.scrollTop = same ? scrollTop : 0;
  mark(!same);
}

function mark(show = true) {
  parts.list.querySelectorAll("[role=option]").forEach((row, index) => {
    row.setAttribute("aria-selected", String(index === search.chosen));
    if (show && index === search.chosen) row.scrollIntoView({ block: "nearest" });
  });
  parts.input.setAttribute("aria-expanded", String(Boolean(search.wanted)));
  parts.input.setAttribute("aria-activedescendant", search.shown.length ? `found-${search.chosen}` : "");
}

function take(one) {
  stopSearch();
  one.go();
}

function typed() {
  const wanted = parts.input.value.trim();
  if (wanted === search.wanted) return;
  if (!search.wanted) search.top = parts.list.scrollTop;
  search.wanted = wanted;
  if (wanted) {
    drawTop(current());
    drawFound();
  } else {
    renderNav();
    parts.list.scrollTop = search.top;
  }
}

function chooseByKey(event) {
  if (event.isComposing) return;
  const { shown } = search;
  const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
  if (step && shown.length && !event.altKey) {
    search.chosen = (search.chosen + step + shown.length) % shown.length;
    mark();
  } else if (event.key === "Enter" && shown[search.chosen]) take(shown[search.chosen]);
  else if (event.key === "Escape") stopSearch();
  else return;
  event.preventDefault();
  event.stopPropagation();
}

/** Ушли из пустого поля: имя сервера возвращается. Список не трогаем, иначе пропало бы нажатие на строку. */
function leaveField() {
  if (!search.open || search.wanted || document.activeElement === parts.input) return;
  search.open = false;
  drawTop(current());
}

function startSearch() {
  if (!parts || app.state?.stage !== "main") return;
  // На узком экране список спрятан за разговором.
  if (app.chat && matchMedia("(max-width: 720px)").matches) openChat(null, false);
  search.open = true;
  drawTop(current());
  parts.input.focus();
  parts.input.select();
}

function stopSearch() {
  const { open, wanted, top } = search;
  if (!open && !wanted) return false;
  Object.assign(search, { open: false, wanted: "", shown: [], chosen: 0 });
  parts.input.value = "";
  parts.input.blur();
  mark();
  renderNav();
  if (wanted) parts.list.scrollTop = top;
  return true;
}

document.addEventListener("keydown", (event) => {
  if (!app.state || app.state.stage !== "main" || document.querySelector("dialog[open]")) return;
  if ((event.ctrlKey || event.metaKey) && !event.altKey && event.code === "KeyK") {
    event.preventDefault();
    startSearch();
  } else if (event.altKey && !event.ctrlKey && ["ArrowUp", "ArrowDown"].includes(event.key) && parts) {
    // Соседний разговор, как в списке.
    const rows = [...parts.list.querySelectorAll(".item[data-key]")].filter((row) => place(row.dataset.key));
    if (!rows.length) return;
    event.preventDefault();
    const step = event.key === "ArrowDown" ? 1 : -1;
    const now = rows.findIndex((row) => row.dataset.key === app.chat);
    openChat(rows[now < 0 ? (step > 0 ? 0 : rows.length - 1) : (now + step + rows.length) % rows.length].dataset.key);
  }
});
