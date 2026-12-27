// Всё, что слева: полоса разделов, список выбранного раздела и быстрый поиск.

import { appear, h, icon, tool } from "./dom.js";
import { crest, face } from "./faces.js";
import { baseCard, newBase, newChannel, newPassword, newPerson, inviteCard, newServer, personCard, serverCard, signIn, lockForm } from "./dialogs.js";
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

const nav = { folded: new Set(), pinned: [] };

export function adoptNav(saved) {
  nav.folded = new Set(saved?.folded);
  nav.pinned = [...(saved?.pinned ?? [])];
}

function keep() {
  ask("set_nav", { nav: { folded: [...nav.folded], pinned: nav.pinned } }).catch((error) => console.warn(error));
  renderNav();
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

/** «Назад» на телефоне: из сервера — к личным. */
export function goHome() {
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
  const stranger = base.trust === "changed" && h("section.stranger", { role: "alert" },
    h("p", tr("В вашем аккаунте есть устройство, которое вы ещё не подтвердили. Пока оно ничего не получает. Если оно ваше, сравните код: на обоих он должен быть одинаковым.")),
    base.code && h("div.code.small", base.code),
    h("div.actions", h("button.button", { type: "button", data: { key: `${base.id}/devices` }, onclick: () => baseCard(base.id) }, tr("Устройства")),
      h("button.button.main", { type: "button", data: { key: `${base.id}/mine` }, onclick: () => please("trust", { base: base.id, user: base.me.id, verified: true, code: base.code }) }, tr("Это я"))));
  const leaked = base.old_password && !stranger && !later.has(base.id) && h("section.stranger",
    h("p", tr("Пароль этого аккаунта мог увидеть владелец базы. Смените его: новый не покинет устройство.")),
    h("div.actions", h("button.button", { type: "button", data: { key: `${base.id}/later` }, onclick: (event) => { later.add(base.id); event.target.closest(".stranger").remove(); } }, tr("Позже")),
      h("button.button.main", { type: "button", data: { key: `${base.id}/password` }, onclick: () => newPassword(base.id) }, tr("Сменить пароль"))));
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
  return [stranger, leaked, helping,
    folding(`${base.id}/people`, tr("Личные"), free.map(friend), { amount: free.length || null, tools: tool("plus", tr("Написать человеку"), () => newPerson(base)) }),
    !base.chats.length && h("p.hint", tr("Добавьте человека по логину, чтобы написать ему или позвонить.")),
    !base.servers.length && h("section.group", h("button.item", { type: "button", data: { key: `${base.id}/server` }, onclick: () => newServer(base) }, icon("plus"), h("span.grow.cut", tr("Создать сервер или войти"))))].filter(Boolean);
}

function drawHome() {
  const { state } = app;
  const drawn = state.bases.map((base) => {
    const inside = () => (base.open ? drawOpen(base, { item, folding, many: many(), people: base.chats.filter((chat) => !isPinned(dm(chat))).map(friend) }) : base.signed ? drawBase(base)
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
  const bare = state.guard === "file" && !state.locked && !later.has("key") && h("section.stranger",
    h("p", tr("Ключ от вашей переписки лежит в обычном файле: в системе нет связки ключей. Закройте его паролем.")),
    h("div.actions", h("button.button", { type: "button", data: { key: "key/later" }, onclick: () => { later.add("key"); renderNav(); } }, tr("Позже")),
      h("button.button.main", { type: "button", data: { key: "key/lock" }, onclick: () => lockForm() }, tr("Поставить пароль на запуск"))));
  return [bare, pinned(), ...drawn.flat(), h("section.group",
    !baseOf(OPEN) && h("button.item", { type: "button", data: { key: "open" }, onclick: begin }, icon("people"), h("span.grow.cut", tr("Друзья без аккаунта"))),
    h("button.item", { type: "button", data: { key: "base" }, onclick: newBase }, icon("plus"), h("span.grow.cut", tr("Подключить базу"))))].filter(Boolean);
}

// ------------------------------------------------------------------ сервер

const serverMenu = (event, server) => openMenu(event, server.name, [
  ["people", tr("Пригласить людей"), () => inviteCard(server)],
  server.mine && ["plus", tr("Новый канал"), () => newChannel(server)],
  ["gear", server.mine ? tr("Настроить сервер") : tr("О сервере"), () => serverCard(server)],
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

function drawServer(server) {
  const name = nameOf(server);
  const plus = () => server.mine && tool("plus", tr("Новый канал"), () => newChannel(server));
  const channels = (kind, title) => {
    const own = server.channels.filter((channel) => (channel.kind === "voice") === (kind === "voice"));
    return own.length > 0 && folding(`${name}/${kind}`, title, own.flatMap((channel) => channelRows(server, channel)), { tools: plus() });
  };
  const guard = server.guard === "lost" || (server.mine && server.guard === "open" && !later.has(name));
  return [
    guard && h("section.stranger", h("p", server.guard === "lost" ? tr("На этом устройстве нет ключа сервера, поэтому названия и новые сообщения сюда не приходят.") : tr("Владелец базы видит названия этого сервера и может вписать в него человека.")),
      h("div.actions", server.guard === "open" && h("button.button", { type: "button", data: { key: `${name}/later` }, onclick: () => { later.add(name); renderNav(); } }, tr("Позже")),
        h("button.button.main", { type: "button", data: { key: `${name}/guard` }, onclick: () => serverCard(server) }, server.guard === "lost" ? tr("Что делать") : tr("Закрыть")))),
    channels("text", tr("Текстовые каналы")),
    channels("voice", tr("Голосовые каналы")),
    !server.channels.length && server.guard !== "lost" && h("p.hint", server.mine ? tr("Каналов пока нет. Создайте первый.") : tr("Каналов пока нет.")),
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
  const search = h("button.find", { type: "button", data: { key: "find" }, onclick: () => switcher() }, icon("find"), h("span.grow.cut", tr("Найти")), app.platform !== "android" && h("kbd", "Ctrl K"));
  refill(parts.top, server
    ? [h("button.fold.server", { type: "button", data: { key: "server" }, "aria-haspopup": "menu", onclick: (event) => serverMenu(event, server) }, h("span.grow.cut", server.name), icon("down")), badge(server.base), tool("invite", tr("Пригласить людей"), () => inviteCard(server)), tool("find", tr("Найти"), () => switcher())].filter(Boolean)
    : [search]);
  refill(parts.list, server ? drawServer(server) : drawHome());
  parts.beside.hidden = !server || !beside(server);
  if (!parts.beside.hidden) {
    parts.amount.textContent = server.members.length;
    refill(parts.members, members(server));
  }
  document.dispatchEvent(new Event("nav"));
}

// ------------------------------------------------------------------ быстрый поиск

const plain = (text) => text.toLocaleLowerCase(locale).replaceAll("ё", "е");

/** Насколько имя подходит: меньше — лучше, `null` — никак. */
function fits(names, wanted) {
  if (!wanted) return 0;
  const found = names.map((name) => plain(name ?? "")).map((name) => {
    if (name.startsWith(wanted)) return 0;
    const at = name.indexOf(wanted);
    return at < 0 ? null : /[\s_.-]/.test(name[at - 1]) ? 1 : 2;
  }).filter((one) => one !== null);
  return found.length ? Math.min(...found) : null;
}

function everything() {
  return app.state.bases.filter((base) => base.signed).flatMap((base) => [
    ...base.chats.map((chat) => ({ key: dm(chat), names: [chat.name, chat.username], unread: chat.unread, at: chat.last, look: face(chat, "small"), title: chat.name, about: chat.username ? handle(chat) : "", base: base.id, go: () => openChat(dm(chat)) })),
    ...base.servers.flatMap((server) => [
      { key: nameOf(server), names: [server.name], unread: 0, at: 0, look: crest(server, "small"), title: server.name, about: tr("Сервер"), base: base.id, go: () => { goTo(nameOf(server)); if (app.chat && matchMedia("(max-width: 720px)").matches) openChat(null, false); } },
      ...server.channels.map((channel) => ({ key: ch(base.id, channel.id), names: [channel.name], within: server.name, unread: channel.unread, at: 0, look: icon(channel.kind === "voice" ? "voice" : "hash"), title: channel.name, about: server.name, base: base.id, go: () => openChat(ch(base.id, channel.id)) })),
    ]),
  ]);
}

export function switcher() {
  if (document.querySelector("dialog[open]") || app.state?.stage !== "main") return;
  const all = everything();
  const list = h("div.found", { role: "listbox", id: "found", "aria-label": tr("Найдено") });
  let shown = [];
  let chosen = 0;
  const mark = () => {
    [...list.children].forEach((row, index) => row.setAttribute("aria-selected", String(index === chosen)));
    const row = list.children[chosen];
    row?.scrollIntoView({ block: "nearest" });
    input.setAttribute("aria-activedescendant", shown.length ? `found-${chosen}` : "");
  };
  const go = (one) => {
    dialog.close();
    one.go();
  };
  const draw = () => {
    const wanted = plain(input.value.trim().replace(/^[@#]/, ""));
    shown = all.map((one) => ({ ...one, rank: fits(one.names, wanted) ?? (fits([one.within], wanted) !== null ? 3 : null) })).filter((one) => one.rank !== null)
      .sort((one, two) => one.rank - two.rank || Boolean(two.unread) - Boolean(one.unread) || two.at - one.at || one.title.localeCompare(two.title, locale)).slice(0, 30);
    chosen = 0;
    list.replaceChildren(...(shown.length ? shown.map((one, index) => h("button.item", { type: "button", role: "option", id: `found-${index}`, tabIndex: -1, onclick: () => go(one) }, one.look, h("span.cut", one.title), h("span.soft.small.grow.cut", one.about), badge(one.base), count(one.unread))) : [h("p.hint", tr("Ничего не нашлось"))]));
    mark();
  };
  const input = h("input", { type: "text", placeholder: tr("Человек, канал или сервер"), "aria-label": tr("Кого или что найти"), role: "combobox", "aria-expanded": "true", "aria-controls": "found", autocomplete: "off", autocapitalize: "off", spellcheck: false, oninput: draw, onkeydown: (event) => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (step && shown.length) chosen = (chosen + step + shown.length) % shown.length;
    else if (event.key === "Enter" && !event.isComposing && shown[chosen]) return void (event.preventDefault(), go(shown[chosen]));
    else return;
    event.preventDefault();
    mark();
  } });
  const dialog = h("dialog.switcher", { "aria-label": tr("Быстрый поиск"), onclick: (event) => { if (event.target === dialog) dialog.close(); } }, h("div.inner", input, list));
  dialog.addEventListener("close", () => dialog.remove());
  document.body.append(dialog);
  draw();
  dialog.showModal();
  input.focus();
}

document.addEventListener("keydown", (event) => {
  if (!app.state || app.state.stage !== "main" || document.querySelector("dialog[open]")) return;
  if ((event.ctrlKey || event.metaKey) && !event.altKey && event.code === "KeyK") {
    event.preventDefault();
    switcher();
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
