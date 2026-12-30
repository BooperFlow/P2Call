// Окошки: люди, серверы, шифрование и стрим.

import { appear, h, icon, tool } from "./dom.js";
import { crestPart, face, lookPart, showFace } from "./faces.js";
import { appearance } from "./look.js";
import { volume } from "./tiles.js";
import { app, ask, badge, baseOf, connection, copied, credentials, dm, handle, notice, openChat, please } from "./app.js";
import { OPEN, backUp, forgetFriend, openCard, restore } from "./open.js";
import { locale, tr } from "./words.js";

export function open(title, parts, { wide = false, onclose } = {}) {
  const dialog = h("dialog", { class: wide ? "wide" : "", "aria-label": title, onclick: (event) => { if (event.target === dialog) dialog.close(); } });
  dialog.append(h("div.inner", h("div.top", h("h2", title), tool("close", tr("Закрыть"), () => dialog.close())), parts));
  dialog.addEventListener("close", () => {
    dialog.remove();
    onclose?.();
  });
  document.body.append(dialog);
  dialog.showModal();
  return dialog;
}

/** Форма в окошке: закрывается, когда всё удалось. */
export function form(title, parts, submit, onsubmit) {
  const problem = h("p.bad", { role: "alert", hidden: true });
  const button = h("button.button.main", { type: "submit" }, submit);
  const dialog = open(title, h("form.stack", {
    onsubmit: async (event) => {
      event.preventDefault();
      button.disabled = true;
      problem.hidden = true;
      try {
        await onsubmit();
        dialog.close();
      } catch (error) {
        problem.textContent = String(error);
        problem.hidden = false;
      }
      button.disabled = false;
    },
  }, parts, problem, h("div.actions", button)));
  // Вписывать нечего — значит, Enter сразу подтверждает.
  if (![...dialog.querySelectorAll("input:not([type=checkbox], [type=range]), textarea")].some((field) => field.checkVisibility())) button.focus();
  return dialog;
}

export const text = (options) => h("input", { type: "text", autocomplete: "off", spellcheck: false, required: true, ...options });
export const button = (label, onclick, extra = "") => h("button.button", { type: "button", class: extra, onclick }, label);

export function confirmed(title, about, yes, kind = "danger") {
  return new Promise((resolve) => {
    let answer = false;
    const agree = button(yes, () => { answer = true; dialog.close(); }, kind);
    const dialog = open(title, [h("p.soft", about), h("div.actions", button(tr("Отмена"), () => dialog.close()), agree)], { onclose: () => resolve(answer) });
    // Опасное по Enter не делаем.
    if (kind === "main") agree.focus();
  });
}

// ------------------------------------------------------------------ люди

/** Свой код: его передают там, где базе ничего не подменить. */
function friendCode(id) {
  const { friend_code: code } = baseOf(id);
  return code && h("div.stack", h("p.soft.small", tr("Ваш код. Отправьте его другу в другом приложении или покажите при встрече:")), h("div.code.small", code),
    h("div.actions", button(tr("Скопировать мой код"), () => copied(code, true))));
}

export function newPerson({ id: base }) {
  const login = text({ autocapitalize: "off", maxLength: 80 });
  form(tr("Написать человеку"), [h("label.field", tr("Логин или код друга"), login),
    h("p.soft.small", tr("С кодом надёжнее: в нём отпечаток ключа, и владелец базы не сможет подставить вместо друга себя.")), friendCode(base)], tr("Найти"), async () => openChat(dm({ base, id: await ask("add_contact", { base, login: login.value }) })));
}

/** `device` — если человек сейчас в разговоре. */
export async function personCard(person, device) {
  const { base } = person;
  const { me, chats } = baseOf(base);
  if (person.id === me.id) return base === OPEN ? openCard() : baseCard(base);
  const chat = chats.find((known) => known.id === person.id);
  const got = device && (await please("settings"));
  const act = (work) => async () => {
    dialog.close();
    await work();
  };
  const talk = act(async () => {
    if ((base === OPEN && chat) || (await please("open_chat", { base, user: person.id }))) openChat(dm(person));
  });
  const forget = act(async () => {
    if (await confirmed(tr`Удалить переписку с ${person.name}?`, tr("Она исчезнет с этого устройства. У собеседника останется."), tr("Удалить"))) please("remove_contact", { base, user: person.id });
  });
  const blocked = Boolean(chat?.blocked);
  const dialog = open(person.name, [
    h("div.row", showFace(person, "large"), h("div.grow", h("div.soft.cut", handle(person)), person.look?.about && h("div.about", person.look.about)), badge(base)),
    got && [volume(tr("Громкость голоса"), person, false, got.value), volume(tr("Громкость стрима"), person, true, got.value)],
    chat && !chat.asks && h("label.row", h("input", { type: "checkbox", checked: Boolean(chat.hidden), onchange: (event) => please("hide_address", { base, user: person.id, hidden: event.target.checked }) }),
      h("span.grow", tr("Прятать мой IP-адрес от этого человека"), h("div.soft.small", baseOf(base).detour ? tr("Соединяться будем только через медиасервер.") : tr("Нужен свой медиасервер: без него соединиться не получится.")))),
    h("div.actions",
      app.chat !== dm(person) && button(tr("Написать"), talk),
      chat && button(tr("Фон чата"), act(() => appearance(dm(person)))),
      button(tr("Проверить шифрование"), act(() => safety(person))),
      button(blocked ? tr("Разблокировать") : tr("Заблокировать"), act(() => please("set_blocked", { base, user: person.id, blocked: !blocked }))),
      chat && (base === OPEN ? button(tr("Удалить друга"), act(() => forgetFriend(person)), "danger") : button(tr("Удалить переписку"), forget, "danger"))),
  ]);
}

export async function safety(person) {
  const { base } = person;
  const got = await please("safety", { base, user: person.id });
  if (!got) return;
  const { code, trust, devices } = got.value;
  const mark = (verified, words) => async () => {
    if (await please("trust", { base, user: person.id, verified, code })) {
      dialog.close();
      notice(words);
    }
  };
  const state = {
    verified: tr("Вы сверили этот код. Если у собеседника появится новое устройство, приложение предупредит и ничего на него не отправит без вашего согласия."),
    changed: tr("У собеседника появилось новое устройство, и подтвердить его некому. Спросите о нём лично: если он ничего не менял, не соглашайтесь."),
    unchecked: tr("Сравните код голосом или при встрече. Если у вас обоих он одинаковый, между вами никто не встал."),
  }[trust];
  const dialog = open(tr`Шифрование с ${person.name}`, [
    h("p", state),
    h("div.code", code),
    h("p.soft.small", base === OPEN
      ? tr("Код меняется, только если у кого-то из вас появился новый ключ, а тогда и познакомиться нужно заново.")
      : tr`Устройств у собеседника: ${devices}. Код меняется, когда у кого-то из вас добавляется или исчезает устройство.`),
    h("div.actions", button(tr("Скопировать"), () => copied(code, true)),
      trust === "changed" && button(tr("Доверять без сверки"), mark(false, tr("Новый ключ принят"))),
      trust === "verified" ? button(tr("Снять отметку"), mark(false, tr("Отметка снята"))) : button(tr("Коды совпали"), mark(true, tr("Собеседник проверен")), "main")),
  ]);
}

// ------------------------------------------------------------------ серверы

/** Группа живёт без базы. `given` — ссылка, которой открыли приложение. */
export function newGroup(given = "") {
  const [link, title] = [text({ autocapitalize: "off", placeholder: "p2call:…", value: given, maxLength: 4000 }), text({ maxLength: 60, placeholder: tr("Например, Друзья") })];
  const dialog = form(tr("Группа без базы"), [
    h("p.soft", tr("Группа живёт только на устройствах участников: базы у неё нет. Участники увидят имена друг друга, а IP-адреса — если владелец не спрятал их за своим медиасервером.")),
    h("label.field", tr("Ссылка"), link),
  ], tr("Вступить"), () => ask("join_server", { base: OPEN, invite: link.value }));
  if (!given) {
    dialog.querySelector(".inner").append(h("section", h("h3", tr("Или создайте свою")), h("form.stack", {
      onsubmit: async (event) => {
        event.preventDefault();
        if (await please("create_server", { base: OPEN, title: title.value })) dialog.close();
      },
    }, h("label.field", tr("Название"), title), h("div.actions", h("button.button", { type: "submit" }, tr("Создать группу"))))));
  }
}

export function newServer({ id: base }) {
  if (base === OPEN) return newGroup();
  const [invite, title] = [text({ autocapitalize: "off", placeholder: tr("Код приглашения") }), text({ maxLength: 60, placeholder: tr("Например, Друзья") })];
  form(tr("Войти на сервер"), h("label.field", tr("Приглашение"), invite), tr("Войти"), () => ask("join_server", { base, invite: invite.value }))
    .querySelector(".inner").append(h("section", h("h3", tr("Или создайте свой")), h("form.stack", {
      onsubmit: async (event) => {
        event.preventDefault();
        const dialog = event.target.closest("dialog");
        if (await please("create_server", { base, title: title.value })) dialog.close();
      },
    }, h("label.field", tr("Название"), title), h("div.actions", h("button.button", { type: "submit" }, tr("Создать сервер"))))));
}

export function newChannel(server) {
  const title = text({ maxLength: 60 });
  const kind = h("select", h("option", { value: "text" }, tr("Только чат")), h("option", { value: "voice" }, tr("Голос, стримы и чат")));
  form(tr`Новый канал в «${server.name}»`, [h("label.field", tr("Название"), title), h("label.field", tr("Что в нём"), kind)], tr("Создать канал"),
    () => ask("create_channel", { base: server.base, server: server.id, title: title.value, kind: kind.value }));
}

export function renameChannel(server, channel) {
  const title = text({ maxLength: 60, value: channel.name });
  form(tr("Переименовать канал"), h("label.field", tr("Название"), title), tr("Сохранить"), () => ask("rename_channel", { base: server.base, channel: channel.id, title: title.value }));
  title.select();
}

/** Код и как его передать. */
function invitation(server) {
  const code = h("div.code", server.invite);
  if (server.guard === "lost") return { part: h("p.soft", tr("Приглашать пока нечем: на этом устройстве нет ключа сервера.")), code };
  const group = server.base === OPEN;
  const part = h("div.stack", h("p.soft", group ? tr("Передайте ссылку тем, кого зовёте. Имя в разделе «Без аккаунта» им понадобится, а база нет. В ссылке ключ группы, поэтому отправляйте её там, где не прочтут чужие.") : tr("Передайте код. На сервер входят через «+» в полосе слева. Подойдёт он тем, у кого подключена эта же база.")), code,
    !group && server.guard === "sealed" && h("p.soft.small", tr("В коде лежит и ключ сервера, которого база не знает. Отправляйте его там, где не прочтут чужие.")),
    h("div.actions", server.mine && button(group ? tr("Сменить ссылку") : tr("Сменить код"), async () => {
      const got = await please("renew_invite", { base: server.base, server: server.id });
      if (got) code.textContent = got.value;
    }), button(tr("Скопировать"), () => copied(code.textContent, true), "main")));
  return { part, code };
}

/** Кто может прочесть названия сервера и вписать в него человека. */
function hallPart(server) {
  const { base, id, mine, members } = server;
  if (base === OPEN) return h("p.soft", tr("Названия, сообщения и список участников знают только сами участники. Публичные узлы, через которые вы находите друг друга, видят лишь зашифрованные сигналы."));
  // Ключ получат все, кто числится в сервере, а вписать туда человека могла и сама база.
  const names = members.map((one) => (one.username ? `${one.name} (@${one.username})` : one.name)).join(", ");
  const renew = (title, about, yes) => async (event) => {
    const { target } = event;
    target.disabled = true;
    if ((await confirmed(title, about, yes, "main")) && (await please("rekey_server", { base, server: id }))) notice(tr("Сервер закрыт новым ключом"));
    target.disabled = false;
  };
  const words = {
    sealed: [tr("Названия закрыты ключом, который знают только участники. Владелец базы их не прочтёт и никого сюда не впишет.")],
    open: mine
      ? [tr("Владелец базы видит названия этого сервера и может вписать в него кого угодно. Закройте сервер ключом: его получат только нынешние участники."),
        button(tr("Закрыть ключом"), renew(tr("Закрыть сервер ключом?"), tr("Всем участникам нужна версия 0.11.0 или новее: со старой они перестанут видеть названия и новые сообщения в каналах.") + " " + tr`Ключ получат: ${names}. Если кого-то не знаете, сначала исключите этого человека.`, tr("Закрыть")), "main")]
      : [tr("Владелец базы видит названия этого сервера и может вписать в него кого угодно. Закрыть сервер ключом может его владелец.")],
    lost: mine
      ? [tr("На этом устройстве нет ключа сервера. Подтвердите это устройство на другом своём, и ключ придёт сам. Если другого нет, выпустите новый ключ."),
        button(tr("Выпустить новый ключ"), renew(tr("Выпустить новый ключ?"), tr("Участникам нужно будет войти по новому приглашению."), tr("Выпустить")))]
      : [tr("На этом устройстве нет ключа сервера. Попросите у владельца новое приглашение и войдите по нему через «+».")],
  }[server.guard ?? "open"];
  return h("div.stack", h("p.soft", words[0]), words[1] && h("div.actions", words[1]));
}

export const inviteCard = (server) => open(tr`Пригласить в «${server.name}»`, invitation(server).part);

export function serverCard(server) {
  const { base, id } = server;
  const group = base === OPEN;
  const act = (title, about, yes, name) => async () => {
    dialog.close();
    if (await confirmed(title, about, yes)) please(name, { base, server: id });
  };
  const kick = async (person) => {
    if (await confirmed(tr`Исключить ${person.name}?`, group ? [tr("Ключ группы и ссылка сменятся, и по старой вернуться не получится."), server.lent && tr("Ссылку на медиасервер группы участник уже знает: выпустите в P2Call Media новую и замените её здесь.")].filter(Boolean).join(" ") : tr("Приглашение сменится, и по старому коду вернуться не получится."), tr("Исключить"))) please("kick", { base, server: id, user: person.id });
  };
  const title = text({ maxLength: 60, value: server.name });
  const name = server.mine
    ? h("form.row", { onsubmit: async (event) => { event.preventDefault(); if (await please("rename_server", { base, server: id, title: title.value })) notice(tr("Сохранено")); } }, title, h("button.button", { type: "submit" }, tr("Сохранить")))
    : h("h3.cut", server.name);
  title.setAttribute("aria-label", tr("Название"));
  const picture = crestPart(server, { open, button });
  const invite = invitation(server);
  const hall = h("div", hallPart(server));
  const lent = h("section", group ? lentPart(server) : []);
  const amount = h("h3");
  const list = h("div.choices");
  const find = h("input", { type: "text", placeholder: tr("Найти участника"), "aria-label": tr("Найти участника"), autocomplete: "off", spellcheck: false, oninput: () => draw(server) });
  const draw = (now) => {
    server = now;
    const wanted = find.value.trim().toLocaleLowerCase(locale);
    const own = baseOf(base).me.id;
    const here = (person) => person.id === own || now.here.includes(person.id);
    const people = now.members.filter((person) => `${person.name} ${person.username}`.toLocaleLowerCase(locale).includes(wanted))
      .sort((one, two) => here(two) - here(one) || one.name.localeCompare(two.name, locale));
    amount.textContent = tr`Участники: ${now.members.length}, в сети ${now.members.filter(here).length}`;
    find.hidden = now.members.length < 9;
    list.replaceChildren(...(people.length ? people.map((person) => h("div.row",
      h("button.item.grow", { type: "button", onclick: () => { dialog.close(); personCard(person); } }, face(person, `small ${here(person) ? "here" : ""}`), h("span.grow.cut", person.name), person.id === now.owner ? h("span.soft.small", tr("владелец")) : now.outside?.includes(person.id) && h("span.soft.small", tr("без ключа"))),
      now.mine && person.id !== now.owner && tool("close", tr`Исключить ${person.name}`, () => kick(person)))) : [h("p.hint", tr("Никого не нашлось"))]));
  };
  const follow = () => {
    const now = baseOf(base)?.servers.find((known) => known.id === id);
    if (!now) return dialog.close();
    // Свежее имя подставляем, только если его сейчас не правят.
    if (now.name !== server.name && title.value === server.name) title.value = now.name;
    if (now.face !== server.face) picture.draw(now);
    if (now.guard !== server.guard) hall.replaceChildren(hallPart(now));
    if (group && !same(now.lent, server.lent)) lent.replaceChildren(...lentPart(now));
    invite.code.textContent = now.invite;
    draw(now);
  };
  draw(server);
  document.addEventListener("state", follow);
  const dialog = open(group ? tr("О группе") : server.mine ? tr("Настройки сервера") : tr("О сервере"), [
    badge(base),
    h("div.portrait", picture.look, h("div.grow.stack", name, picture.acts)),
    server.mine && !group && h("p.soft.small", tr("Картинка сжимается до 20 КБ и расходится между участниками напрямую. В базе хранится только её отпечаток.")),
    h("section", h("h3", tr("Приглашение")), invite.part),
    group && h("section", h("label.row", h("input", { type: "checkbox", checked: server.past === true, disabled: !server.mine, onchange: (event) => please("share_past", { server: id, on: event.target.checked }) }),
      h("span.grow", tr("Новички видят прежние сообщения"), h("div.soft.small", tr("Их передаёт любой участник, который сейчас в сети."))))),
    group && lent,
    h("section", h("h3", tr("Защита")), hall, server.outside?.length > 0 && h("p.soft.small", tr("«Без ключа» — участник ещё не доказал, что ключ у него есть: у него старая версия или его вписала база. Сообщения каналов ему не уходят."))),
    h("section", amount, find, list),
    !group && h("section", h("label.row", h("input", { type: "checkbox", checked: server.shown === true, onchange: (event) => please("show_address", { base, server: id, on: event.target.checked }) }),
      h("span.grow", tr("Показывать участникам мой IP-адрес"), h("div.soft.small", tr("Нужно для прямого соединения. Тем, с кем у вас есть личная переписка, он виден и так."))))),
    h("section", h("div.actions", server.mine
      ? group
        ? button(tr("Удалить группу"), act(tr`Удалить «${server.name}»?`, tr("Группа и её каналы исчезнут у всех участников."), tr("Удалить группу"), "delete_server"), "danger")
        : button(tr("Удалить сервер"), act(tr`Удалить «${server.name}»?`, tr("Сервер и его каналы исчезнут у всех участников."), tr("Удалить сервер"), "delete_server"), "danger")
      : group
        ? button(tr("Выйти из группы"), act(tr`Выйти из «${server.name}»?`, tr("Вернуться можно будет по приглашению."), tr("Выйти"), "leave_server"), "danger")
        : button(tr("Выйти с сервера"), act(tr`Выйти с «${server.name}»?`, tr("Вернуться можно будет по приглашению."), tr("Выйти"), "leave_server"), "danger"))),
  ], { onclose: () => document.removeEventListener("state", follow) });
}

const same = (one, two) => JSON.stringify(one ?? null) === JSON.stringify(two ?? null);

const HIDE = () => [tr("Прятать IP-адреса участников друг от друга"), h("div.soft.small", tr("Всё пойдёт через сервер, и без него связи не будет."))];

/** Медиасервер, который владелец дал группе без базы. */
function lentPart({ id, mine, lent }) {
  const title = h("h3", tr("Медиасервер группы"));
  const about = h("p.soft.small", tr("Сообщения тем, кого нет в сети, ждут на нём до недели. Прочесть их он не может."));
  if (!lent) {
    return mine ? [title, about, h("div.actions", button(tr("Подключить"), () => lendMedia(id)))] : [];
  }
  const state = h("p", lent.found ? tr("Сервер на связи") : tr("Сервер не отвечает"));
  if (!mine) return [title, state, about, h("p.soft.small", lent.hide ? tr("IP-адреса участников друг от друга спрятаны.") : tr("Участники видят IP-адреса друг друга."))];
  const hide = h("input", { type: "checkbox", checked: lent.hide, onchange: () => please("lend_media", { server: id, link: "", hide: hide.checked }) });
  return [title, state, about, h("label.row", hide, h("span.grow", HIDE())), h("div.actions",
    button(tr("Другая ссылка"), () => lendMedia(id, lent.hide)),
    button(tr("Отключить"), async () => {
      if (await confirmed(tr("Отключить медиасервер группы?"), tr("Участники снова будут соединяться напрямую и увидят IP-адреса друг друга, а сообщения будут ждать у отправителя."), tr("Отключить"))) please("lend_media", { server: id, link: null, hide: false });
    }))];
}

function lendMedia(server, hidden = true) {
  const link = text({ autocapitalize: "off", maxLength: 500, placeholder: tr("turn:логин:пароль@адрес") });
  const hide = h("input", { type: "checkbox", checked: hidden });
  form(tr("Медиасервер группы"), [
    h("p.soft", tr("Нужна программа P2Call Media 0.5.0 или новее. Заведите в ней для группы отдельную ссылку: её получат все участники, а с ней и право пользоваться сервером.")),
    h("label.field", tr("Ссылка"), link),
    h("label.check", hide, h("span", HIDE())),
  ], tr("Подключить"), () => ask("lend_media", { server, link: link.value, hide: hide.checked }));
}

// ------------------------------------------------------------------ базы

export function newBase() {
  const { fields, submit } = connection();
  form(tr("Ещё одна база"), [h("p.soft", tr("Вставьте код, который дал её владелец. У каждой базы свой аккаунт, свои знакомые и серверы, и работают они одновременно.")), fields], tr("Подключиться"), async () => {
    const id = await submit();
    const base = baseOf(id);
    if (base?.signed) notice(tr("Эта база уже подключена"));
    else signIn(base ?? { id, name: id });
  });
}

export function signIn(base, fresh = false) {
  const { about, fields, submit } = credentials(fresh);
  const dialog = form(fresh ? tr("Новый аккаунт") : tr("Вход"), [h("p.soft", tr`База: ${base.name}`), about && h("p.soft", about), fields], fresh ? tr("Создать аккаунт") : tr("Войти"), () => submit(base.id));
  dialog.querySelector(".actions").prepend(button(fresh ? tr("У меня уже есть аккаунт") : tr("Создать аккаунт"), () => {
    dialog.close();
    signIn(base, !fresh);
  }));
}

// ------------------------------------------------------------------ медиасервер

const ALWAYS = tr("Пускать всё только через него");

function newMedia(base) {
  const address = text({ autocapitalize: "off", maxLength: 500, placeholder: tr("turn:логин:пароль@адрес") });
  const login = text({ autocapitalize: "off", maxLength: 200, required: false });
  const password = h("input", { type: "password", autocomplete: "off", maxLength: 200 });
  const always = h("input", { type: "checkbox" });
  // В готовой ссылке логин и пароль уже есть.
  const more = h("div.stack", { hidden: true }, h("label.field", tr("Логин"), login), h("label.field", tr("Пароль"), password));
  address.addEventListener("input", () => (more.hidden = !address.value.trim() || address.value.includes("@")));
  form(tr("Медиасервер"), [
    h("p.soft", tr("Подойдёт любой сервер TURN. Как поднять свой, написано в инструкции P2Call на GitHub.")),
    h("label.field", tr("Ссылка или адрес"), address), more,
    h("label.check", always, h("span", ALWAYS, h("div.soft.small", tr("Собеседники не увидят ваш IP-адрес, но без сервера связи не будет")))),
  ], tr("Подключить"), () => ask("set_media", { base, address: address.value, user: login.value, password: password.value, always: always.checked }));
}

/** Часть окна базы: у каждой базы медиасервер свой, поэтому рядом работают и прямые соединения. */
export function mediaPart(base, close) {
  const media = baseOf(base)?.media;
  const about = tr("Он нужен, только когда напрямую соединиться не выходит. Содержимого он не видит: разговоры, сообщения и файлы зашифрованы.");
  if (!media) return h("section", h("h3", tr("Медиасервер")), h("p.soft", about), h("div.actions", button(tr("Подключить медиасервер"), () => { close(); newMedia(base); })));
  const always = h("input", { type: "checkbox", checked: media.always, onchange: async () => { if (!(await please("always_media", { base, always: always.checked }))) always.checked = !always.checked; } });
  return h("section", h("h3", tr("Медиасервер")),
    h("div.row", h("span.grow.cut", media.host), h("span.small", { class: media.found ? "soft" : "warm" }, media.found ? tr("Адрес найден") : tr("Адрес не находится"))),
    h("label.check", always, h("span", ALWAYS, h("div.soft.small", media.always ? tr("Прямых соединений в этой базе нет") : tr("Сейчас он помогает, только если напрямую не вышло")))),
    h("div.actions", button(tr("Отключить медиасервер"), async () => { close(); if (await please("drop_media", { base })) notice(tr("Медиасервер отключён")); })));
}

export function newPassword(id) {
  const base = baseOf(id);
  const secret = (autocomplete) => text({ type: "password", autocomplete });
  const [old, fresh, again] = [secret("current-password"), secret("new-password"), secret("new-password")];
  form(tr("Сменить пароль"), [
    h("p.soft", tr("Забытый пароль восстановить нельзя, поэтому сохраните его. На других устройствах придётся войти заново, и там нужна версия 0.11.0 или новее.")),
    !base.old_password && h("label.field", tr("Прежний пароль"), old),
    h("label.field", tr("Новый пароль"), fresh), h("label.field", tr("Пароль ещё раз"), again),
  ], tr("Сменить пароль"), async () => {
    if (fresh.value !== again.value) throw tr("Пароли не совпадают");
    await ask("change_password", { base: id, old: old.value, new: fresh.value });
    notice(tr("Пароль сменён"));
  });
}

/** Пароль на запуск приложения: поставить, сменить или снять. */
export function lockForm(remove = false) {
  const { locked } = app.state;
  const secret = (autocomplete) => text({ type: "password", autocomplete });
  const [old, fresh, again] = [secret("current-password"), secret("new-password"), secret("new-password")];
  form(remove ? tr("Снять пароль") : tr("Пароль на запуск"), [
    !remove && h("p.soft", tr("Забытый пароль восстановить нельзя: переписка и ключи на этом устройстве останутся закрытыми навсегда.")),
    locked && h("label.field", tr("Прежний пароль"), old),
    !remove && [h("label.field", tr("Новый пароль"), fresh), h("label.field", tr("Пароль ещё раз"), again)],
  ], remove ? tr("Снять пароль") : tr("Сохранить"), async () => {
    if (!remove && fresh.value !== again.value) throw tr("Пароли не совпадают");
    await ask("lock_with", { old: old.value, new: remove ? "" : fresh.value });
    notice(tr("Сохранено"));
  });
}

/** Свой аккаунт в базе и сама база. */
export function baseCard(id) {
  const base = baseOf(id);
  if (!base) return;
  const saving = (field, name, args) => ({ onsubmit: async (event) => { event.preventDefault(); if (await please(name, args(field.value))) notice(tr("Сохранено")); } });
  const name = text({ value: base.me.name, maxLength: 40 });
  const title = text({ value: base.title ?? "", maxLength: 40, required: false, placeholder: base.id });
  const save = () => h("button.button", { type: "submit" }, tr("Сохранить"));
  const act = (title, about, yes, what) => async () => {
    dialog.close();
    if (await confirmed(title, about, yes)) please(what, { base: id });
  };
  const own_devices = h("div.choices");
  const own_code = h("div.stack", { hidden: true });
  const drawCode = ({ code, devices }) => {
    own_code.hidden = devices < 2;
    own_code.replaceChildren(h("p.soft.small", tr("Код ваших устройств. На каждом из них он должен быть одинаковым: значит, лишних в списке нет.")), h("div.code", code));
  };
  const when = (at) => new Date(at).toLocaleDateString(locale, { day: "numeric", month: "long" });
  const drawDevices = (list) => own_devices.replaceChildren(...list.map((one) => h("div.row", h("div.grow", one.current ? tr("Это устройство") : tr("Другое устройство"), h("div.soft.small", tr`Добавлено ${when(one.created)}, заходило ${when(one.seen)}`)),
    !one.current && button(tr("Отвязать"), async () => {
      if (await please("remove_device", { base: id, device: one.id })) drawDevices(list.filter((other) => other !== one));
    }))));
  // Карточка открывается сразу: при плохой связи ответа ждать долго.
  own_devices.replaceChildren(h("p.soft.small", tr("Загружаем…")));
  if (base.signed) ask("own_devices", { base: id }).then((list) => { drawDevices(list); ask("safety", { base: id, user: base.me.id }).then(drawCode, () => {}); }, () => own_devices.replaceChildren(h("p.soft.small", tr("Список сейчас не загрузился: нет связи с сервером"))));

  const looks = base.signed && lookPart(id, () => baseOf(id)?.me, { open, button, text });
  const dialog = open(base.name, [
    looks?.part,
    base.signed && h("form.stack", saving(name, "set_name", (value) => ({ base: id, name: value })), h("label.field", tr("Как вас зовут"), h("div.row", name, save()))),
    h("form.stack", saving(title, "rename_base", (value) => ({ base: id, title: value })), h("label.field", tr("Название базы, его видите только вы"), h("div.row", title, save()))),
    h("section", h("h3", tr("Код подключения")), h("p.soft", tr("Он нужен каждому, кого вы зовёте в эту базу. Давайте его только своим: с ним можно завести в ней аккаунт.")),
      h("div.actions", button(tr("Скопировать код подключения"), async () => { const got = await please("base_code", { base: id }); if (got) copied(got.value, true); }))),
    base.signed && base.friend_code && h("section", h("h3", tr("Код друга")), friendCode(id)),
    base.signed && h("section", h("h3", tr("Ваши устройства")), h("p.soft", tr("Отправленное с одного устройства появляется на всех, когда они на связи одновременно.")), own_devices, own_code),
    base.signed && h("section", h("h3", tr("Перенос переписки")), h("p.soft", tr("Новое устройство может забрать прежнюю переписку у старого. Откройте P2Call на обоих, нажмите кнопку на новом и согласитесь на старом. Фото приедут следом.")),
      h("div.actions", button(tr("Забрать переписку"), async () => { if (await please("take_history", { base: id })) dialog.close(); }, "main")),
      h("p.soft", tr("Старого устройства рядом нет или связь плохая — перенесите файлом под паролем.")),
      h("div.actions", button(tr("Открыть файл"), () => { dialog.close(); restore(); }), button(tr("Сохранить в файл"), () => { dialog.close(); backUp(true); }))),
    base.signed && h("section", h("h3", tr("Пароль")), h("p.soft", base.old_password
      ? tr("Этот пароль база получала как есть, и её владелец мог его увидеть. Смените его: новый не покинет устройство.")
      : tr("Пароль не покидает это устройство: база знает только вычисленный из него ключ.")),
      h("div.actions", button(tr("Сменить пароль"), () => { dialog.close(); newPassword(id); }, base.old_password ? "main" : ""))),
    base.signed && mediaPart(id, () => dialog.close()),
    h("section", h("div.actions",
      base.signed && button(tr("Удалить аккаунт"), act(tr("Удалить аккаунт навсегда?"), tr`Из базы «${base.name}» исчезнут профиль и ваши серверы, а с этого устройства — переписка в ней. Вернуть их будет нельзя.`, tr("Удалить аккаунт"), "delete_account"), "danger"),
      button(tr("Отключить базу"), act(tr`Отключить «${base.name}»?`, tr("Она исчезнет из списка на этом устройстве. Аккаунт, переписка и ключи сохранятся на случай, если вы подключите её снова."), tr("Отключить"), "forget_base")),
      base.signed
        ? button(tr("Выйти"), act(tr("Выйти из аккаунта?"), tr("Переписка и ключи останутся на этом устройстве, зашифрованные."), tr("Выйти"), "sign_out"))
        : button(tr("Войти"), () => { dialog.close(); signIn(base); }, "main"))),
  ], { onclose: () => looks?.stop?.() });
}

// ------------------------------------------------------------------ стрим

let starting = false;

/** Чей звук отдавать: всего компьютера или одной программы. Пока окошко открыто, список свежий. */
function soundChoice(sounds, chosen) {
  const whole = () => (app.platform === "android" ? tr("Звук всех приложений") : tr("Весь звук компьютера"));
  let list = sounds;
  let search = "";
  const title = (one) => (one.is_default ? whole() : one.name);
  const select = h("select", { onchange: () => { chosen = select.value; } });
  const rows = h("div.choices.many", { role: "radiogroup", "aria-label": tr("Чей звук передавать") });
  const find = h("input", { type: "text", placeholder: tr("Найти приложение"), "aria-label": tr("Найти приложение"), autocomplete: "off", spellcheck: false, oninput: () => { search = find.value.trim().toLowerCase(); draw(); } });
  const alone = h("p.soft.small", tr("Включите в программе музыку или видео, и она появится в этом списке."));
  function draw() {
    // Выбранная программа могла замолчать, но выбор остаётся: зазвучит — услышат.
    select.replaceChildren(...[["", tr("Без звука")], ...list.map((one) => [one.id, title(one)])].map(([value, label]) => h("option", { value, selected: value === chosen }, label)));
    rows.replaceChildren(...list.filter((one) => one.is_default || !search || one.name.toLowerCase().includes(search)).map((one) => h("button.choice", { type: "button", role: "radio", "aria-checked": String(one.id === chosen), onclick: () => { chosen = one.id; draw(); } }, title(one))));
    find.hidden = list.length < 12;
    alone.hidden = list.length > 1;
  }
  const fresh = (next) => {
    const kept = list.find((one) => one.id === chosen);
    const all = kept && !next.some((one) => one.id === chosen) ? [...next, kept] : next;
    if (JSON.stringify(all) === JSON.stringify(list) || document.activeElement === select) return;
    list = all;
    draw();
  };
  draw();
  return { select, rows: [find, rows, alone], fresh, get: () => chosen, set: (id) => { chosen = id; draw(); } };
}

export async function startStream() {
  if (starting) return;
  starting = true;
  const [found, known, sound] = await Promise.all([please("screens"), please("settings"), please("sound")]).finally(() => (starting = false));
  if (!found || !known || !sound) return;
  const options = known.value;
  const { screens, sounds } = found.value;
  const blind = app.platform === "linux" ? tr("Показ экрана работает только в сеансе Wayland: его выбирают на экране входа в систему") : tr("Показать экран не получится: система не дала ни одного источника");
  if (!screens.length && !sounds.length) return notice(blind, true);
  let chosen = screens[0]?.id;
  const choices = h("div.choices.many", screens.map((screen) => h("button.choice", {
    type: "button", "aria-pressed": String(screen.id === chosen),
    onclick: (event) => {
      chosen = screen.id;
      [...choices.children].forEach((choice) => choice.setAttribute("aria-pressed", String(choice === event.currentTarget)));
    },
  }, screen.name)));
  const quality = h("select", sound.value.qualities.map((one) => h("option", { value: one.value, selected: one.value === options.quality }, one.label)));
  const heard = soundChoice(sounds, options.stream_sound ? sounds[0]?.id ?? "" : "");
  let silent = !screens.length;
  const picture = h("div.stack", choices, h("label.field", tr("Качество"), quality), sounds.length > 0 && h("label.field", tr("Звук"), heard.select),
    sounds.length > 0 && app.platform === "android" && h("p.soft.small", tr("Браузеры и некоторые другие приложения запрещают отдавать свой звук: вместо него зрители услышат тишину.")),
    h("p.soft.small", tr("Каждый зритель получает видео прямо от вас. Чем их больше, тем сильнее нагрузка на компьютер и интернет.")));
  const audio = h("div.stack", heard.rows, h("p.soft.small", app.platform === "android"
    ? tr("Android спросит разрешение на запись экрана: без него звук не отдать. Картинку никто не увидит. Некоторые приложения записывать свой звук запрещают.")
    : tr("Картинку никто не увидит. Голоса из разговора в стрим не попадают.")));
  const modes = h("div.choices.modes", { role: "radiogroup", "aria-label": tr("Что показывать") }, [[false, "screen", tr("Экран")], [true, "voice", tr("Только звук")]].map(([only, picture, title]) =>
    h("button.choice", { type: "button", role: "radio", data: { only: String(only) }, onclick: () => turn(only) }, icon(picture), title)));
  function turn(only) {
    const other = only ? audio : picture;
    if (other.hidden) appear(other);
    silent = only;
    [picture.hidden, audio.hidden] = [only, !only];
    [...modes.children].forEach((one) => one.setAttribute("aria-checked", String(one.dataset.only === String(only))));
    if (only && !heard.get()) heard.set(sounds[0].id);
  }
  turn(silent);
  const dialog = form(tr("Начать стрим"), [
    screens.length > 0 && sounds.length > 0 ? modes : !screens.length && h("p.soft", blind),
    picture, audio,
  ], tr("Начать стрим"), async () => {
    const id = heard.get() || null;
    if (!silent) await ask("set_settings", { settings: { ...options, quality: quality.value, stream_sound: Boolean(id) } });
    await ask("stream", { request: { device: silent ? null : chosen, quality: quality.value, sound: id } });
  });
  // На телефоне в списке все приложения, а не только те, что звучат, и меняться ему незачем.
  if (app.platform === "android" || !sounds.length) return;
  const timer = setInterval(() => ask("sounds").then(heard.fresh, () => {}), 2000);
  dialog.addEventListener("close", () => clearInterval(timer));
}
