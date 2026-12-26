// Окошки: люди, серверы, шифрование, стрим и настройки.

import { h, icon, languages, tool } from "./dom.js";
import { channels, equalizer } from "./equalizer.js";
import { crestPart, face, lookPart, showFace } from "./faces.js";
import { appearance, lookButton } from "./look.js";
import { volume } from "./tiles.js";
import { app, ask, badge, baseOf, connection, copied, credentials, dm, handle, notice, openChat, please } from "./app.js";
import { OPEN, forgetFriend, openCard } from "./open.js";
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
  return dialog;
}

export const text = (options) => h("input", { type: "text", autocomplete: "off", spellcheck: false, required: true, ...options });
export const button = (label, onclick, extra = "") => h("button.button", { type: "button", class: extra, onclick }, label);

export function confirmed(title, about, yes, kind = "danger") {
  return new Promise((resolve) => {
    let answer = false;
    const dialog = open(title, [h("p.soft", about), h("div.actions", button(tr("Отмена"), () => dialog.close()), button(yes, () => { answer = true; dialog.close(); }, kind))], { onclose: () => resolve(answer) });
  });
}

// ------------------------------------------------------------------ люди

/** Свой код: его передают там, где базе ничего не подменить. */
function friendCode(id) {
  const { friend_code: code } = baseOf(id);
  return code && h("div.stack", h("p.soft.small", tr("Ваш код. Отправьте его другу в другом приложении или покажите при встрече:")), h("div.code.small", code),
    h("div.actions", button(tr("Скопировать мой код"), () => copied(code))));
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
    if (base === OPEN || (await please("open_chat", { base, user: person.id }))) openChat(dm(person));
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
    h("div.actions", button(tr("Скопировать"), () => copied(code)),
      trust === "changed" && button(tr("Доверять без сверки"), mark(false, tr("Новый ключ принят"))),
      trust === "verified" ? button(tr("Снять отметку"), mark(false, tr("Отметка снята"))) : button(tr("Коды совпали"), mark(true, tr("Собеседник проверен")), "main")),
  ]);
}

// ------------------------------------------------------------------ серверы

export function newServer({ id: base }) {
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
  const part = h("div.stack", h("p.soft", tr("Передайте код. На сервер входят через «+» в полосе слева. Подойдёт он тем, у кого подключена эта же база.")), code,
    server.guard === "sealed" && h("p.soft.small", tr("В коде лежит и ключ сервера, которого база не знает. Отправляйте его там, где не прочтут чужие.")),
    h("div.actions", server.mine && button(tr("Сменить код"), async () => {
      const got = await please("renew_invite", { base: server.base, server: server.id });
      if (got) code.textContent = got.value;
    }), button(tr("Скопировать"), () => copied(code.textContent), "main")));
  return { part, code };
}

/** Кто может прочесть названия сервера и вписать в него человека. */
function hallPart(server) {
  const { base, id, mine, members } = server;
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
  const act = (title, about, yes, name) => async () => {
    dialog.close();
    if (await confirmed(title, about, yes)) please(name, { base, server: id });
  };
  const kick = async (person) => {
    if (await confirmed(tr`Исключить ${person.name}?`, tr("Приглашение сменится, и по старому коду вернуться не получится."), tr("Исключить"))) please("kick", { base, server: id, user: person.id });
  };
  const title = text({ maxLength: 60, value: server.name });
  const name = server.mine
    ? h("form.row", { onsubmit: async (event) => { event.preventDefault(); if (await please("rename_server", { base, server: id, title: title.value })) notice(tr("Сохранено")); } }, title, h("button.button", { type: "submit" }, tr("Сохранить")))
    : h("h3.cut", server.name);
  title.setAttribute("aria-label", tr("Название"));
  const picture = crestPart(server, { open, button });
  const invite = invitation(server);
  const hall = h("div", hallPart(server));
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
    invite.code.textContent = now.invite;
    draw(now);
  };
  draw(server);
  document.addEventListener("state", follow);
  const dialog = open(server.mine ? tr("Настройки сервера") : tr("О сервере"), [
    badge(base),
    h("div.portrait", picture.look, h("div.grow.stack", name, picture.acts)),
    server.mine && h("p.soft.small", tr("Картинка сжимается до 20 КБ и расходится между участниками напрямую. В базе хранится только её отпечаток.")),
    h("section", h("h3", tr("Приглашение")), invite.part),
    h("section", h("h3", tr("Защита")), hall, server.outside?.length > 0 && h("p.soft.small", tr("«Без ключа» — участник ещё не доказал, что ключ у него есть: у него старая версия или его вписала база. Сообщения каналов ему не уходят."))),
    h("section", amount, find, list),
    h("section", h("label.row", h("input", { type: "checkbox", checked: server.shown === true, onchange: (event) => please("show_address", { base, server: id, on: event.target.checked }) }),
      h("span.grow", tr("Показывать участникам мой IP-адрес"), h("div.soft.small", tr("Нужно для прямого соединения. Тем, с кем у вас есть личная переписка, он виден и так."))))),
    h("section", h("div.actions", server.mine
      ? button(tr("Удалить сервер"), act(tr`Удалить «${server.name}»?`, tr("Сервер и его каналы исчезнут у всех участников."), tr("Удалить сервер"), "delete_server"), "danger")
      : button(tr("Выйти с сервера"), act(tr`Выйти с «${server.name}»?`, tr("Вернуться можно будет по приглашению."), tr("Выйти"), "leave_server"), "danger"))),
  ], { onclose: () => document.removeEventListener("state", follow) });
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

function lockPart(android, close) {
  const { locked } = app.state;
  const change = (remove) => () => { close(); lockForm(remove); };
  return h("div.stack",
    h("p.soft", android
      ? tr("Можно закрыть приложение паролем: он понадобится после перезагрузки или остановки приложения. Пока его не ввели, звонки и сообщения не приходят.")
      : tr("Можно закрыть приложение паролем: он понадобится при каждом запуске. Пока его не ввели, звонки и сообщения не приходят.")),
    h("div.actions", button(locked ? tr("Сменить пароль на запуск") : tr("Поставить пароль на запуск"), change(false)),
      locked && button(tr("Снять пароль"), change(true)),
      locked && button(tr("Закрыть сейчас"), async () => { if (await please("cover")) close(); })));
}

/** Через сколько минут без дела закрыться. */
const PAUSES = [0, 1, 5, 15, 30, 60];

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
      h("div.actions", button(tr("Скопировать код подключения"), async () => { const got = await please("base_code", { base: id }); if (got) copied(got.value); }))),
    base.signed && base.friend_code && h("section", h("h3", tr("Код друга")), friendCode(id)),
    base.signed && h("section", h("h3", tr("Ваши устройства")), h("p.soft", tr("Отправленное с одного устройства появляется на всех, когда они на связи одновременно. Переписка до входа на новое устройство не переносится.")), own_devices, own_code),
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

export async function startStream() {
  if (starting) return;
  starting = true;
  const [found, known, sound] = await Promise.all([please("screens"), please("settings"), please("sound")]).finally(() => (starting = false));
  if (!found || !known || !sound) return;
  const options = known.value;
  const { screens } = found.value;
  if (!screens.length) return notice(app.platform === "linux" ? tr("Показ экрана работает только в сеансе Wayland: его выбирают на экране входа в систему") : tr("Показать экран не получится: система не дала ни одного источника"), true);
  const loopback = found.value.sound;
  let chosen = screens[0].id;
  const choices = h("div.choices", screens.map((screen) => h("button.choice", {
    type: "button", "aria-pressed": String(screen.id === chosen),
    onclick: (event) => {
      chosen = screen.id;
      [...choices.children].forEach((choice) => choice.setAttribute("aria-pressed", String(choice === event.currentTarget)));
    },
  }, screen.name)));
  const quality = h("select", sound.value.qualities.map((one) => h("option", { value: one.value, selected: one.value === options.quality }, one.label)));
  const audio = h("input", { type: "checkbox", checked: options.stream_sound });
  form(tr("Показать экран"), [
    choices,
    h("label.field", tr("Качество"), quality),
    loopback && h("label.check", audio, tr("Передавать звук компьютера")),
    h("p.soft.small", tr("Каждый зритель получает видео прямо от вас. Чем их больше, тем сильнее нагрузка на компьютер и интернет.")),
  ], tr("Начать стрим"), async () => {
    await ask("set_settings", { settings: { ...options, quality: quality.value, stream_sound: audio.checked } });
    await ask("stream", { request: { device: chosen, quality: quality.value, sound: loopback && audio.checked ? loopback.id : null } });
  });
}

// ------------------------------------------------------------------ настройки

let opening = false;

export async function settings() {
  const android = app.platform === "android";
  // Второе нажатие, пока окошко готовится, открыло бы ещё одно.
  if (opening) return;
  opening = true;
  const [known, sound] = await Promise.all([please("settings"), please("sound")]).finally(() => (opening = false));
  if (!known || !sound) return;
  const options = known.value;
  const { presets, noise } = sound.value;
  let saving = Promise.resolve();
  const save = () => (saving = saving.then(() => please("set_settings", { settings: options })));
  const { audio } = options;

  const check = (label, about, value, onchange) => h("label.check", h("input", { type: "checkbox", checked: value, onchange: (event) => onchange(event.target.checked) }), h("span", h("span", label), about && h("div.soft.small", about)));
  const flag = (label, about, host, name) => check(label, about, host[name], (on) => { host[name] = on; save(); });
  const pick = (label, list, value, onchange) => h("label.field", label, h("select", { onchange: (event) => onchange(event.target.value) }, list.map(([id, title]) => h("option", { value: id, selected: id === value }, title))));
  /** Часть окошка, которую система готовит не сразу: окошко её не ждёт. */
  const later = (asking, waiting, draw) => {
    const host = h("div.stack", { "aria-busy": "true" }, waiting);
    asking.then((got) => { host.replaceChildren(...[draw(got?.value)].flat().filter(Boolean)); host.removeAttribute("aria-busy"); });
    return host;
  };
  const wait = (label) => h("label.field", label, h("select", { disabled: true }, h("option", tr("Ищем…"))));
  const device = (label, list, name) => {
    const chosen = audio[name] ?? "";
    // Выбранное могли отключить: показываем это, а не чужое имя.
    const gone = chosen && !list.some((one) => one.id === chosen) ? [[chosen, tr("Выбранное раньше — сейчас не подключено")]] : [];
    return pick(label, [["", tr("Как в системе")], ...list.map((one) => [one.id, one.name]), ...gone], chosen, (id) => { audio[name] = id || null; save(); });
  };
  const range = (label, host, name, { min, max, step, unit, scale = 1 }) => {
    const shown = h("span");
    const input = h("input", { type: "range", min, max, step, oninput: () => show(), onchange: () => { host[name] = input.value / scale; markPreset(); save(); } });
    input.value = host[name] * scale;
    const show = () => (shown.textContent = `${input.value}${unit}`);
    show();
    return h("label.field", h("span.row", h("span.grow", label), shown), input);
  };

  /** Короткие звуки действий. Громкость слышно сразу, как только ползунок отпустили. */
  function cueSettings() {
    const { cues } = options;
    const shown = h("span");
    const show = () => (shown.textContent = Number(loud.value) ? `${loud.value}%` : tr("выключены"));
    const loud = h("input", { type: "range", min: 0, max: 100, step: 5, oninput: () => show(), onchange: async () => { cues.volume = loud.value / 100; await save(); please("try_cue"); } });
    loud.value = Math.round(cues.volume * 100);
    show();
    return [h("label.field", h("span.row", h("span.grow", tr("Громкость звуков")), shown), loud),
      flag(tr("Новое сообщение"), tr("Когда этот разговор не открыт"), cues, "message"),
      flag(tr("Кто-то вошёл в разговор или вышел"), null, cues, "people"),
      flag(tr("Свой микрофон и звук"), tr("Когда вы их включаете и выключаете"), cues, "own"),
      flag(tr("Стримы"), tr("Когда стрим начался или закончился"), cues, "stream"),
      android && h("p.soft.small", tr("На телефоне эти звуки слышны во время разговора. О сообщениях звучат уведомления Android."))];
  }

  /** Чем сжимать видео. Обычно решает приложение, а здесь можно решить самому. */
  function encoder(cards, value) {
    const able = cards.filter((card) => card.compresses);
    const list = [["", tr("Решает приложение")], ...able.map((card) => [card.id, tr`Видеокарта ${card.name}`]), ["software", tr("Процессор")]];
    // Видеокарту могли вынуть, а выбор остался.
    if (!list.some(([id]) => id === value)) value = "";
    const why = able.length
      ? tr("Приложение начинает с видеокарты и переходит на процессор, если она не успевает.")
      : cards.length
        ? tr`Видеокарта ${cards[0].name} есть, но её драйвер не умеет сжимать видео, поэтому работает процессор.${app.platform === "linux" && /intel/i.test(cards[0].name) ? tr(" В Debian и Ubuntu это исправляет пакет intel-media-va-driver-non-free.") : tr(" Попробуйте обновить драйвер.")}`
        : tr("Подходящей видеокарты не нашлось, поэтому работает процессор.");
    return [pick(tr("Чем сжимать видео"), list, value, (id) => { options.encoder = id; save(); }), h("p.soft.small", why)];
  }

  // Пресет — это просто набор значений, поэтому узнаём его по ним.
  const same = (one, two) => Object.keys(one).every((name) => (Array.isArray(one[name]) ? one[name].every((value, index) => value === two[name]?.[index]) : typeof one[name] === "number" ? Math.abs(one[name] - two[name]) < 0.01 : one[name] === two[name]));
  const presetList = h("div.choices", presets.map((preset) => h("button.choice", { type: "button", onclick: () => { audio.processing = { ...preset.value }; save(); drawFine(); } }, h("div", preset.label), h("div.soft.small", preset.description))));
  const markPreset = () => presets.forEach((preset, index) => presetList.children[index].setAttribute("aria-pressed", String(same(preset.value, audio.processing))));
  const fine = h("div.stack");
  function drawFine() {
    const chain = audio.processing;
    const mark = (label, about, name) => check(label, about, chain[name], (on) => { chain[name] = on; markPreset(); save(); });
    const about = h("div.soft.small", noise.find((one) => one.value === chain.noise)?.description);
    fine.replaceChildren(
      pick(tr("Шумоподавление"), noise.map((one) => [one.value, one.label]), chain.noise, (value) => {
        chain.noise = value;
        about.textContent = noise.find((one) => one.value === value).description;
        markPreset();
        save();
      }), about,
      mark(tr("Подавление эха"), tr("Нужно, если звук идёт из колонок"), "echo_cancellation"),
      mark(tr("Молчать между фразами"), tr("Микрофон открывается, только когда вы говорите"), "gate"),
      mark(tr("Выравнивать громкость"), null, "auto_gain"),
      range(tr("Усиление микрофона"), chain, "input_gain_db", { min: -20, max: 20, step: 1, unit: tr(" дБ") }));
    markPreset();
    voiceTone.fill();
  }
  const voiceTone = equalizer(tr("Эквалайзер микрофона"), () => audio.processing.equalizer, (gains) => { audio.processing.equalizer = gains; markPreset(); save(); });
  const heardTone = equalizer(tr("Эквалайзер наушников"), () => audio.output_equalizer, (gains) => { audio.output_equalizer = gains; save(); });
  const mixing = channels(() => audio.channels ?? {}, (device, mix) => { audio.channels = { ...audio.channels }; if (mix) audio.channels[device] = mix; else delete audio.channels[device]; save(); });
  const mixer = !android && h("details", { ontoggle: () => (mixer.open ? mixing.start() : mixing.stop()) }, h("summary", tr("Каналы звуковой карты")), h("div.stack", { class: "deep" }, mixing.host));
  drawFine();

  let testing = false;
  let closed = false;
  const bar = h("i");
  const onLevel = ({ detail }) => (bar.style.transform = `scaleX(${testing ? Math.min(1, detail.output) : 0})`);
  const test = button(tr("Послушать себя"), async () => {
    if (!(await please("mic_test", { on: !testing }))) return;
    testing = !testing;
    // Настройки могли закрыть, пока микрофон включался.
    if (closed && testing) return void please("mic_test", { on: false });
    test.textContent = testing ? tr("Остановить проверку") : tr("Послушать себя");
  });
  document.addEventListener("level", onLevel);

  const update = h("div.stack");
  const drawUpdate = () => {
    const { state, version } = app.update;
    const words = { none: tr("Установлена последняя версия или проверки ещё не было"), available: tr`Вышла версия ${version}`, downloading: tr`Скачиваем версию ${version}…`, ready: tr`Версия ${version} скачана`, installing: tr("Устанавливаем…") }[state];
    update.replaceChildren(h("p.soft", `P2Call ${app.version}. ${words}.`), h("div.actions", ["available", "ready"].includes(state)
      ? button(tr("Обновить и перезапустить"), () => please("install_update"), "main")
      : button(tr("Проверить обновления"), async () => {
        const got = await please("check_update");
        if (got?.value.state === "none") notice(tr("У вас последняя версия"));
      })));
  };
  drawUpdate();
  document.addEventListener("update", drawUpdate);

  const guard = { system: android ? tr("Ключ хранилища защищён системой Android.") : tr("Ключ хранилища лежит в системной связке ключей."), file: tr("Системная связка ключей недоступна, поэтому ключ хранилища лежит в файле рядом с данными. Прочитать его может любой, у кого есть доступ к вашей учётной записи на этом компьютере.") }[app.state.guard];
  const bases = h("div.choices", app.state.bases.map((base) => h("button.item", { type: "button", onclick: () => { dialog.close(); base.open ? openCard() : baseCard(base.id); } },
    base.signed ? face(base.me) : icon("people"),
    h("div.grow", h("div.cut", base.signed ? base.me.name : tr("Вход не выполнен")), badge(base.id) || h("div.soft.small.cut", base.name)), icon("gear"))));

  // Записи о вылетах никуда сами не уходят: их можно прочитать и переслать самому.
  const crashes = h("section", { hidden: true });
  please("crashes").then((got) => {
    const report = got?.value?.trim().split("\n").slice(-10).map((line) => line.replace(/^\d+/, (time) => new Date(time * 1000).toLocaleString(locale))).join("\n");
    if (!report) return;
    crashes.hidden = false;
    crashes.append(h("h3", tr("Вылеты")), h("p.soft", tr("Приложение закрывалось само. Перешлите эту запись тому, кто чинит P2Call: в ней только коды ошибок и названия библиотек, личного нет.")),
      h("details", h("summary", tr("Показать запись")), h("p.code.small", report)),
      h("div.actions", button(tr("Скопировать"), () => copied(report)), button(tr("Забыть"), async () => { if (await please("forget_crashes")) crashes.hidden = true; })));
  });
  const starts = !android && check(tr("Запускать вместе с системой"), null, false, (on) => please("autostart", { on }));
  if (starts) {
    const box = starts.querySelector("input");
    box.disabled = true;
    please("autostart", { on: null }).then((got) => { box.checked = Boolean(got?.value); box.disabled = false; });
  }
  const dialog = open(tr("Настройки"), [
    h("div.stack", h("h3", tr("Аккаунты и базы")), bases, h("div.actions", button(tr("Подключить ещё одну базу"), () => { dialog.close(); newBase(); }))),
    h("section", h("h3", tr("Оформление")), lookButton(() => dialog.close()), languages()),
    h("section", h("h3", tr("Микрофон")), !android && later(please("devices"), [wait(tr("Микрофон")), wait(tr("Наушники или колонки"))], (devices) => [device(tr("Микрофон"), devices?.inputs ?? [], "input"), device(tr("Наушники или колонки"), devices?.outputs ?? [], "output")]),
      range(tr("Общая громкость"), audio, "output_volume", { min: 0, max: 200, step: 5, unit: "%", scale: 100 }),
      presetList, h("details", h("summary", tr("Настроить самому")), h("div.stack", { class: "deep" }, fine)),
      h("details", h("summary", tr("Эквалайзер микрофона")), h("div.stack", { class: "deep" }, voiceTone.part)),
      h("details", h("summary", tr("Эквалайзер наушников")), h("div.stack", { class: "deep" }, heardTone.part)),
      mixer,
      h("div.meter", { "aria-hidden": "true" }, bar), h("div.actions", test)),
    !android && h("section", h("h3", tr("Стримы")), later(please("video_cards"), wait(tr("Чем сжимать видео")), (cards) => encoder(cards ?? [], options.encoder ?? ""))),
    h("section", h("h3", tr("Звуки")), cueSettings()),
    h("section", h("h3", tr("Уведомления")), flag(tr("Сообщать о новых сообщениях"), null, options, "notify"), flag(tr("Показывать текст сообщения"), tr("Его увидит каждый, кто смотрит на ваш экран"), options, "notify_text"),
      android
        ? later(please("ring_screen", { ask: false }), null, (rings) => rings === false && [h("p.soft", tr("Android не даёт показывать входящий звонок на весь экран: на заблокированном телефоне вы увидите только уведомление.")), h("div.actions", button(tr("Разрешить звонок на весь экран"), () => please("ring_screen", { ask: true })))])
        : [check(tr("Звенеть, когда вам звонят"), null, options.ring_sound, (on) => { options.ring_sound = app.ringSound = on; save(); }), flag(tr("Подсвечивать приложение, когда вам звонят"), tr("Кнопка в панели задач и значок у часов мигают, пока вы не ответите"), options, "ring_flash")]),
    h("section", h("h3", android ? tr("Работа в фоне") : tr("Запуск")), android
      ? [flag(tr("Оставаться на связи"), tr("Без этого звонки приходят, только пока приложение открыто"), options, "background"), later(please("background", { ask: false }), null, (allowed) => allowed === false && button(tr("Разрешить работу в фоне"), () => please("background", { ask: true })))]
      : [starts, flag(tr("Сразу прятаться в трей"), null, options, "start_hidden"), flag(tr("При закрытии окна оставаться на связи"), null, options, "tray")]),
    h("section", h("h3", tr("Обновления")), update, flag(tr("Скачивать обновления самому"), null, options, "auto_update")),
    crashes,
    h("section", h("h3", tr("Безопасность")), h("p.soft", guard), lockPart(android, () => dialog.close()),
      app.state.locked && [pick(tr("Закрывать паролем, когда меня нет"), PAUSES.map((minutes) => [String(minutes), minutes ? tr`Через ${minutes} мин.` : tr("Никогда")]), String(options.lock_after), (value) => { options.lock_after = Number(value); save(); }),
        h("p.soft.small", tr("Звонки и сообщения всё равно придут, но без имён и текста."))],
      app.platform !== "linux" && flag(tr("Запретить снимки экрана"), android ? tr("В списке недавних приложений тоже будет пусто") : tr("На снимке и в чужой записи экрана вместо окна будет пустота"), options, "hide_screen"),
      flag(tr("Никому не показывать мой IP-адрес"), tr("Соединяться будем только через медиасервер. В базах, где его нет, и с друзьями без аккаунта связи не будет. Идущий разговор не изменится."), options, "hide_address"),
      flag(tr("Доставлять сообщения через других"), tr("Если собеседника нет в сети, запечатанная копия полежит у общих знакомых, а вы так же поможете им. Прочитать её они не могут, но видят, кто кому пишет."), options, "carry"),
      flag(tr("И через незнакомых участников базы"), tr("Они увидят ваш IP-адрес, но не узнают ни имени, ни логина, ни того, кто кому пишет. Без этого незнакомые помогают, только если в базе есть медиасервер."), options, "strangers"),
      h("p.soft", tr("При прямом соединении собеседники видят IP-адреса друг друга. Прямо соединяемся только со знакомыми и с участниками серверов, где вы это разрешили."))),
  ], {
    wide: true,
    onclose: () => {
      document.removeEventListener("level", onLevel);
      document.removeEventListener("update", drawUpdate);
      closed = true;
      mixing.stop();
      if (testing) please("mic_test", { on: false });
    },
  });
}
