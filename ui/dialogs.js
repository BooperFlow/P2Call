// Окошки: люди, серверы, шифрование, стрим и настройки.

import { h, icon, tool } from "./dom.js";
import { channels, equalizer } from "./equalizer.js";
import { crestPart, face, lookPart, showFace } from "./faces.js";
import { appearance, lookButton } from "./look.js";
import { volume } from "./tiles.js";
import { app, ask, badge, baseOf, connection, copied, credentials, dm, handle, notice, openChat, please } from "./app.js";
import { OPEN, forgetFriend, openCard } from "./open.js";

export function open(title, parts, { wide = false, onclose } = {}) {
  const dialog = h("dialog", { class: wide ? "wide" : "", "aria-label": title, onclick: (event) => { if (event.target === dialog) dialog.close(); } });
  dialog.append(h("div.inner", h("div.top", h("h2", title), tool("close", "Закрыть", () => dialog.close())), parts));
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
    const dialog = open(title, [h("p.soft", about), h("div.actions", button("Отмена", () => dialog.close()), button(yes, () => { answer = true; dialog.close(); }, kind))], { onclose: () => resolve(answer) });
  });
}

// ------------------------------------------------------------------ люди

export function newPerson({ id: base }) {
  const login = text({ autocapitalize: "off", maxLength: 25 });
  form("Написать человеку", h("label.field", "Логин", login), "Найти", async () => openChat(dm({ base, id: await ask("add_contact", { base, login: login.value }) })));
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
    if (await confirmed(`Удалить переписку с ${person.name}?`, "Она исчезнет с этого устройства. У собеседника останется.", "Удалить")) please("remove_contact", { base, user: person.id });
  });
  const blocked = Boolean(chat?.blocked);
  const dialog = open(person.name, [
    h("div.row", showFace(person, "large"), h("div.grow", h("div.soft.cut", handle(person)), person.look?.about && h("div.about", person.look.about)), badge(base)),
    got && [volume("Громкость голоса", person, false, got.value), volume("Громкость стрима", person, true, got.value)],
    chat && !chat.asks && h("label.row", h("input", { type: "checkbox", checked: Boolean(chat.hidden), onchange: (event) => please("hide_address", { base, user: person.id, hidden: event.target.checked }) }),
      h("span.grow", "Прятать мой IP-адрес от этого человека", h("div.soft.small", baseOf(base).detour ? "Соединяться будем только через медиасервер." : "Нужен свой медиасервер: без него соединиться не получится."))),
    h("div.actions",
      app.chat !== dm(person) && button("Написать", talk),
      chat && button("Фон чата", act(() => appearance(dm(person)))),
      button("Проверить шифрование", act(() => safety(person))),
      button(blocked ? "Разблокировать" : "Заблокировать", act(() => please("set_blocked", { base, user: person.id, blocked: !blocked }))),
      chat && (base === OPEN ? button("Удалить друга", act(() => forgetFriend(person)), "danger") : button("Удалить переписку", forget, "danger"))),
  ]);
}

export async function safety(person) {
  const { base } = person;
  const got = await please("safety", { base, user: person.id });
  if (!got) return;
  const { code, trust, devices } = got.value;
  const mark = (verified, words) => async () => {
    if (await please("trust", { base, user: person.id, verified })) {
      dialog.close();
      notice(words);
    }
  };
  const state = {
    verified: "Вы сверили этот код. Если у собеседника появится новое устройство, приложение остановит переписку и предупредит вас.",
    changed: "После сверки у собеседника появилось новое устройство. Спросите о нём лично: если он ничего не менял, не продолжайте разговор.",
    unchecked: "Сравните код голосом или при встрече. Если у вас обоих он одинаковый, между вами никто не встал.",
  }[trust];
  const dialog = open(`Шифрование с ${person.name}`, [
    h("p", state),
    h("div.code", code),
    h("p.soft.small", base === OPEN
      ? "Код меняется, только если у кого-то из вас появился новый ключ, а тогда и познакомиться нужно заново."
      : `Устройств у собеседника: ${devices}. Код меняется, когда у кого-то из вас добавляется или исчезает устройство.`),
    h("div.actions", button("Скопировать", () => copied(code)),
      trust === "changed" && button("Доверять без сверки", mark(false, "Новый ключ принят")),
      trust === "verified" ? button("Снять отметку", mark(false, "Отметка снята")) : button("Коды совпали", mark(true, "Собеседник проверен"), "main")),
  ]);
}

// ------------------------------------------------------------------ серверы

export function newServer({ id: base }) {
  const [invite, title] = [text({ autocapitalize: "off", placeholder: "Код приглашения" }), text({ maxLength: 60, placeholder: "Например, Друзья" })];
  form("Войти на сервер", h("label.field", "Приглашение", invite), "Войти", () => ask("join_server", { base, invite: invite.value }))
    .querySelector(".inner").append(h("section", h("h3", "Или создайте свой"), h("form.stack", {
      onsubmit: async (event) => {
        event.preventDefault();
        const dialog = event.target.closest("dialog");
        if (await please("create_server", { base, title: title.value })) dialog.close();
      },
    }, h("label.field", "Название", title), h("div.actions", h("button.button", { type: "submit" }, "Создать сервер")))));
}

export function newChannel(server) {
  const title = text({ maxLength: 60 });
  const kind = h("select", h("option", { value: "text" }, "Только чат"), h("option", { value: "voice" }, "Голос, стримы и чат"));
  form(`Новый канал в «${server.name}»`, [h("label.field", "Название", title), h("label.field", "Что в нём", kind)], "Создать канал",
    () => ask("create_channel", { base: server.base, server: server.id, title: title.value, kind: kind.value }));
}

export function renameChannel(server, channel) {
  const title = text({ maxLength: 60, value: channel.name });
  form("Переименовать канал", h("label.field", "Название", title), "Сохранить", () => ask("rename_channel", { base: server.base, channel: channel.id, title: title.value }));
  title.select();
}

/** Код и как его передать. */
function invitation(server) {
  const code = h("div.code", server.invite);
  const part = h("div.stack", h("p.soft", "Передайте код. На сервер входят через «+» в полосе слева. Подойдёт он тем, у кого подключена эта же база."), code,
    h("div.actions", server.mine && button("Сменить код", async () => {
      const got = await please("renew_invite", { base: server.base, server: server.id });
      if (got) code.textContent = got.value;
    }), button("Скопировать", () => copied(code.textContent), "main")));
  return { part, code };
}

export const inviteCard = (server) => open(`Пригласить в «${server.name}»`, invitation(server).part);

export function serverCard(server) {
  const { base, id } = server;
  const act = (title, about, yes, name) => async () => {
    dialog.close();
    if (await confirmed(title, about, yes)) please(name, { base, server: id });
  };
  const kick = async (person) => {
    if (await confirmed(`Исключить ${person.name}?`, "Приглашение сменится, и по старому коду вернуться не получится.", "Исключить")) please("kick", { base, server: id, user: person.id });
  };
  const title = text({ maxLength: 60, value: server.name });
  const name = server.mine
    ? h("form.row", { onsubmit: async (event) => { event.preventDefault(); if (await please("rename_server", { base, server: id, title: title.value })) notice("Сохранено"); } }, title, h("button.button", { type: "submit" }, "Сохранить"))
    : h("h3.cut", server.name);
  title.setAttribute("aria-label", "Название");
  const picture = crestPart(server, { open, button });
  const invite = invitation(server);
  const amount = h("h3");
  const list = h("div.choices");
  const find = h("input", { type: "text", placeholder: "Найти участника", "aria-label": "Найти участника", autocomplete: "off", spellcheck: false, oninput: () => draw(server) });
  const draw = (now) => {
    server = now;
    const wanted = find.value.trim().toLocaleLowerCase("ru");
    const own = baseOf(base).me.id;
    const here = (person) => person.id === own || now.here.includes(person.id);
    const people = now.members.filter((person) => `${person.name} ${person.username}`.toLocaleLowerCase("ru").includes(wanted))
      .sort((one, two) => here(two) - here(one) || one.name.localeCompare(two.name, "ru"));
    amount.textContent = `Участники: ${now.members.length}, в сети ${now.members.filter(here).length}`;
    find.hidden = now.members.length < 9;
    list.replaceChildren(...(people.length ? people.map((person) => h("div.row",
      h("button.item.grow", { type: "button", onclick: () => { dialog.close(); personCard(person); } }, face(person, `small ${here(person) ? "here" : ""}`), h("span.grow.cut", person.name), person.id === now.owner && h("span.soft.small", "владелец")),
      now.mine && person.id !== now.owner && tool("close", `Исключить ${person.name}`, () => kick(person)))) : [h("p.hint", "Никого не нашлось")]));
  };
  const follow = () => {
    const now = baseOf(base)?.servers.find((known) => known.id === id);
    if (!now) return dialog.close();
    // Свежее имя подставляем, только если его сейчас не правят.
    if (now.name !== server.name && title.value === server.name) title.value = now.name;
    if (now.face !== server.face) picture.draw(now);
    invite.code.textContent = now.invite;
    draw(now);
  };
  draw(server);
  document.addEventListener("state", follow);
  const dialog = open(server.mine ? "Настройки сервера" : "О сервере", [
    badge(base),
    h("div.portrait", picture.look, h("div.grow.stack", name, picture.acts)),
    server.mine && h("p.soft.small", "Картинка сжимается до 20 КБ и расходится между участниками напрямую. В базе хранится только её отпечаток."),
    h("section", h("h3", "Приглашение"), invite.part),
    h("section", amount, find, list),
    h("section", h("label.row", h("input", { type: "checkbox", checked: server.shown === true, onchange: (event) => please("show_address", { base, server: id, on: event.target.checked }) }),
      h("span.grow", "Показывать участникам мой IP-адрес", h("div.soft.small", "Нужно для прямого соединения. Тем, с кем у вас есть личная переписка, он виден и так.")))),
    h("section", h("div.actions", server.mine
      ? button("Удалить сервер", act(`Удалить «${server.name}»?`, "Сервер и его каналы исчезнут у всех участников.", "Удалить сервер", "delete_server"), "danger")
      : button("Выйти с сервера", act(`Выйти с «${server.name}»?`, "Вернуться можно будет по приглашению.", "Выйти", "leave_server"), "danger"))),
  ], { onclose: () => document.removeEventListener("state", follow) });
}

// ------------------------------------------------------------------ базы

export function newBase() {
  const { fields, submit } = connection();
  form("Ещё одна база", [h("p.soft", "Вставьте код, который дал её владелец. У каждой базы свой аккаунт, свои знакомые и серверы, и работают они одновременно."), fields], "Подключиться", async () => {
    const id = await submit();
    const base = baseOf(id);
    if (base?.signed) notice("Эта база уже подключена");
    else signIn(base ?? { id, name: id });
  });
}

export function signIn(base, fresh = false) {
  const { about, fields, submit } = credentials(fresh);
  const dialog = form(fresh ? "Новый аккаунт" : "Вход", [h("p.soft", `База: ${base.name}`), about && h("p.soft", about), fields], fresh ? "Создать аккаунт" : "Войти", () => submit(base.id));
  dialog.querySelector(".actions").prepend(button(fresh ? "У меня уже есть аккаунт" : "Создать аккаунт", () => {
    dialog.close();
    signIn(base, !fresh);
  }));
}

// ------------------------------------------------------------------ медиасервер

const ALWAYS = "Пускать всё только через него";

function newMedia(base) {
  const address = text({ autocapitalize: "off", maxLength: 500, placeholder: "turn:логин:пароль@адрес" });
  const login = text({ autocapitalize: "off", maxLength: 200, required: false });
  const password = h("input", { type: "password", autocomplete: "off", maxLength: 200 });
  const always = h("input", { type: "checkbox" });
  // В готовой ссылке логин и пароль уже есть.
  const more = h("div.stack", { hidden: true }, h("label.field", "Логин", login), h("label.field", "Пароль", password));
  address.addEventListener("input", () => (more.hidden = !address.value.trim() || address.value.includes("@")));
  form("Медиасервер", [
    h("p.soft", "Подойдёт любой сервер TURN. Как поднять свой, написано в инструкции P2Call на GitHub."),
    h("label.field", "Ссылка или адрес", address), more,
    h("label.check", always, h("span", ALWAYS, h("div.soft.small", "Собеседники не увидят ваш IP-адрес, но без сервера связи не будет"))),
  ], "Подключить", () => ask("set_media", { base, address: address.value, user: login.value, password: password.value, always: always.checked }));
}

/** Часть окна базы: у каждой базы медиасервер свой, поэтому рядом работают и прямые соединения. */
export function mediaPart(base, close) {
  const media = baseOf(base)?.media;
  const about = "Он нужен, только когда напрямую соединиться не выходит. Содержимого он не видит: разговоры, сообщения и файлы зашифрованы.";
  if (!media) return h("section", h("h3", "Медиасервер"), h("p.soft", about), h("div.actions", button("Подключить медиасервер", () => { close(); newMedia(base); })));
  const always = h("input", { type: "checkbox", checked: media.always, onchange: async () => { if (!(await please("always_media", { base, always: always.checked }))) always.checked = !always.checked; } });
  return h("section", h("h3", "Медиасервер"),
    h("div.row", h("span.grow.cut", media.host), h("span.small", { class: media.found ? "soft" : "warm" }, media.found ? "Адрес найден" : "Адрес не находится")),
    h("label.check", always, h("span", ALWAYS, h("div.soft.small", media.always ? "Прямых соединений в этой базе нет" : "Сейчас он помогает, только если напрямую не вышло"))),
    h("div.actions", button("Отключить медиасервер", async () => { close(); if (await please("drop_media", { base })) notice("Медиасервер отключён"); })));
}

/** Свой аккаунт в базе и сама база. */
export function baseCard(id) {
  const base = baseOf(id);
  if (!base) return;
  const saving = (field, name, args) => ({ onsubmit: async (event) => { event.preventDefault(); if (await please(name, args(field.value))) notice("Сохранено"); } });
  const name = text({ value: base.me.name, maxLength: 40 });
  const title = text({ value: base.title ?? "", maxLength: 40, required: false, placeholder: base.id });
  const save = () => h("button.button", { type: "submit" }, "Сохранить");
  const act = (title, about, yes, what) => async () => {
    dialog.close();
    if (await confirmed(title, about, yes)) please(what, { base: id });
  };
  const own_devices = h("div.choices");
  const when = (at) => new Date(at).toLocaleDateString("ru", { day: "numeric", month: "long" });
  const drawDevices = (list) => own_devices.replaceChildren(...list.map((one) => h("div.row", h("div.grow", one.current ? "Это устройство" : "Другое устройство", h("div.soft.small", `Добавлено ${when(one.created)}, заходило ${when(one.seen)}`)),
    !one.current && button("Отвязать", async () => {
      if (await please("remove_device", { base: id, device: one.id })) drawDevices(list.filter((other) => other !== one));
    }))));
  // Карточка открывается сразу: при плохой связи ответа ждать долго.
  own_devices.replaceChildren(h("p.soft.small", "Загружаем…"));
  if (base.signed) ask("own_devices", { base: id }).then(drawDevices, () => own_devices.replaceChildren(h("p.soft.small", "Список сейчас не загрузился: нет связи с сервером")));

  const looks = base.signed && lookPart(id, () => baseOf(id)?.me, { open, button, text });
  const dialog = open(base.name, [
    looks?.part,
    base.signed && h("form.stack", saving(name, "set_name", (value) => ({ base: id, name: value })), h("label.field", "Как вас зовут", h("div.row", name, save()))),
    h("form.stack", saving(title, "rename_base", (value) => ({ base: id, title: value })), h("label.field", "Название базы, его видите только вы", h("div.row", title, save()))),
    h("section", h("h3", "Код подключения"), h("p.soft", "Он нужен каждому, кого вы зовёте в эту базу. Давайте его только своим: с ним можно завести в ней аккаунт."),
      h("div.actions", button("Скопировать код подключения", async () => { const got = await please("base_code", { base: id }); if (got) copied(got.value); }))),
    base.signed && h("section", h("h3", "Ваши устройства"), h("p.soft", "Отправленное с одного устройства появляется на всех, когда они на связи одновременно. Переписка до входа на новое устройство не переносится."), own_devices),
    base.signed && mediaPart(id, () => dialog.close()),
    h("section", h("div.actions",
      base.signed && button("Удалить аккаунт", act("Удалить аккаунт навсегда?", `Из базы «${base.name}» исчезнут профиль и ваши серверы, а с этого устройства — переписка в ней. Вернуть их будет нельзя.`, "Удалить аккаунт", "delete_account"), "danger"),
      button("Отключить базу", act(`Отключить «${base.name}»?`, "Она исчезнет из списка на этом устройстве. Аккаунт, переписка и ключи сохранятся на случай, если вы подключите её снова.", "Отключить", "forget_base")),
      base.signed
        ? button("Выйти", act("Выйти из аккаунта?", "Переписка и ключи останутся на этом устройстве, зашифрованные.", "Выйти", "sign_out"))
        : button("Войти", () => { dialog.close(); signIn(base); }, "main"))),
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
  if (!screens.length) return notice(app.platform === "linux" ? "Показ экрана работает только в сеансе Wayland: его выбирают на экране входа в систему" : "Показать экран не получится: система не дала ни одного источника", true);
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
  form("Показать экран", [
    choices,
    h("label.field", "Качество", quality),
    loopback && h("label.check", audio, "Передавать звук компьютера"),
    h("p.soft.small", "Каждый зритель получает видео прямо от вас. Чем их больше, тем сильнее нагрузка на компьютер и интернет."),
  ], "Начать стрим", async () => {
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
  const wait = (label) => h("label.field", label, h("select", { disabled: true }, h("option", "Ищем…")));
  const device = (label, list, name) => {
    const chosen = audio[name] ?? "";
    // Выбранное могли отключить: показываем это, а не чужое имя.
    const gone = chosen && !list.some((one) => one.id === chosen) ? [[chosen, "Выбранное раньше — сейчас не подключено"]] : [];
    return pick(label, [["", "Как в системе"], ...list.map((one) => [one.id, one.name]), ...gone], chosen, (id) => { audio[name] = id || null; save(); });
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
    const show = () => (shown.textContent = Number(loud.value) ? `${loud.value}%` : "выключены");
    const loud = h("input", { type: "range", min: 0, max: 100, step: 5, oninput: () => show(), onchange: async () => { cues.volume = loud.value / 100; await save(); please("try_cue"); } });
    loud.value = Math.round(cues.volume * 100);
    show();
    return [h("label.field", h("span.row", h("span.grow", "Громкость звуков"), shown), loud),
      flag("Новое сообщение", "Когда этот разговор не открыт", cues, "message"),
      flag("Кто-то вошёл в разговор или вышел", null, cues, "people"),
      flag("Свой микрофон и звук", "Когда вы их включаете и выключаете", cues, "own"),
      flag("Стримы", "Когда стрим начался или закончился", cues, "stream"),
      android && h("p.soft.small", "На телефоне эти звуки слышны во время разговора. О сообщениях звучат уведомления Android.")];
  }

  /** Чем сжимать видео. Обычно решает приложение, а здесь можно решить самому. */
  function encoder(cards, value) {
    const able = cards.filter((card) => card.compresses);
    const list = [["", "Решает приложение"], ...able.map((card) => [card.id, `Видеокарта ${card.name}`]), ["software", "Процессор"]];
    // Видеокарту могли вынуть, а выбор остался.
    if (!list.some(([id]) => id === value)) value = "";
    const why = able.length
      ? "Приложение начинает с видеокарты и переходит на процессор, если она не успевает."
      : cards.length
        ? `Видеокарта ${cards[0].name} есть, но её драйвер не умеет сжимать видео, поэтому работает процессор.${app.platform === "linux" && /intel/i.test(cards[0].name) ? " В Debian и Ubuntu это исправляет пакет intel-media-va-driver-non-free." : " Попробуйте обновить драйвер."}`
        : "Подходящей видеокарты не нашлось, поэтому работает процессор.";
    return [pick("Чем сжимать видео", list, value, (id) => { options.encoder = id; save(); }), h("p.soft.small", why)];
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
      pick("Шумоподавление", noise.map((one) => [one.value, one.label]), chain.noise, (value) => {
        chain.noise = value;
        about.textContent = noise.find((one) => one.value === value).description;
        markPreset();
        save();
      }), about,
      mark("Подавление эха", "Нужно, если звук идёт из колонок", "echo_cancellation"),
      mark("Молчать между фразами", "Микрофон открывается, только когда вы говорите", "gate"),
      mark("Выравнивать громкость", null, "auto_gain"),
      range("Усиление микрофона", chain, "input_gain_db", { min: -20, max: 20, step: 1, unit: " дБ" }));
    markPreset();
    voiceTone.fill();
  }
  const voiceTone = equalizer("Эквалайзер микрофона", () => audio.processing.equalizer, (gains) => { audio.processing.equalizer = gains; markPreset(); save(); });
  const heardTone = equalizer("Эквалайзер наушников", () => audio.output_equalizer, (gains) => { audio.output_equalizer = gains; save(); });
  const mixing = channels(() => audio.channels ?? {}, (device, mix) => { audio.channels = { ...audio.channels }; if (mix) audio.channels[device] = mix; else delete audio.channels[device]; save(); });
  const mixer = !android && h("details", { ontoggle: () => (mixer.open ? mixing.start() : mixing.stop()) }, h("summary", "Каналы звуковой карты"), h("div.stack", { class: "deep" }, mixing.host));
  drawFine();

  let testing = false;
  let closed = false;
  const bar = h("i");
  const onLevel = ({ detail }) => (bar.style.transform = `scaleX(${testing ? Math.min(1, detail.output) : 0})`);
  const test = button("Послушать себя", async () => {
    if (!(await please("mic_test", { on: !testing }))) return;
    testing = !testing;
    // Настройки могли закрыть, пока микрофон включался.
    if (closed && testing) return void please("mic_test", { on: false });
    test.textContent = testing ? "Остановить проверку" : "Послушать себя";
  });
  document.addEventListener("level", onLevel);

  const update = h("div.stack");
  const drawUpdate = () => {
    const { state, version } = app.update;
    const words = { none: "Установлена последняя версия или проверки ещё не было", available: `Вышла версия ${version}`, downloading: `Скачиваем версию ${version}…`, ready: `Версия ${version} скачана`, installing: "Устанавливаем…" }[state];
    update.replaceChildren(h("p.soft", `P2Call ${app.version}. ${words}.`), h("div.actions", ["available", "ready"].includes(state)
      ? button("Обновить и перезапустить", () => please("install_update"), "main")
      : button("Проверить обновления", async () => {
        const got = await please("check_update");
        if (got?.value.state === "none") notice("У вас последняя версия");
      })));
  };
  drawUpdate();
  document.addEventListener("update", drawUpdate);

  const guard = { system: android ? "Ключ хранилища защищён системой Android." : "Ключ хранилища лежит в системной связке ключей.", file: "Системная связка ключей недоступна, поэтому ключ хранилища лежит в файле рядом с данными. Прочитать его может любой, у кого есть доступ к вашей учётной записи на этом компьютере." }[app.state.guard];
  const bases = h("div.choices", app.state.bases.map((base) => h("button.item", { type: "button", onclick: () => { dialog.close(); base.open ? openCard() : baseCard(base.id); } },
    base.signed ? face(base.me) : icon("people"),
    h("div.grow", h("div.cut", base.signed ? base.me.name : "Вход не выполнен"), badge(base.id) || h("div.soft.small.cut", base.name)), icon("gear"))));

  // Записи о вылетах никуда сами не уходят: их можно прочитать и переслать самому.
  const crashes = h("section", { hidden: true });
  please("crashes").then((got) => {
    const report = got?.value?.trim().split("\n").slice(-10).map((line) => line.replace(/^\d+/, (time) => new Date(time * 1000).toLocaleString("ru"))).join("\n");
    if (!report) return;
    crashes.hidden = false;
    crashes.append(h("h3", "Вылеты"), h("p.soft", "Приложение закрывалось само. Перешлите эту запись тому, кто чинит P2Call: в ней только коды ошибок и названия библиотек, личного нет."),
      h("details", h("summary", "Показать запись"), h("p.code.small", report)),
      h("div.actions", button("Скопировать", () => copied(report)), button("Забыть", async () => { if (await please("forget_crashes")) crashes.hidden = true; })));
  });
  const starts = !android && check("Запускать вместе с системой", null, false, (on) => please("autostart", { on }));
  if (starts) {
    const box = starts.querySelector("input");
    box.disabled = true;
    please("autostart", { on: null }).then((got) => { box.checked = Boolean(got?.value); box.disabled = false; });
  }
  const dialog = open("Настройки", [
    h("div.stack", h("h3", "Аккаунты и базы"), bases, h("div.actions", button("Подключить ещё одну базу", () => { dialog.close(); newBase(); }))),
    h("section", h("h3", "Оформление"), lookButton(() => dialog.close())),
    h("section", h("h3", "Микрофон"), !android && later(please("devices"), [wait("Микрофон"), wait("Наушники или колонки")], (devices) => [device("Микрофон", devices?.inputs ?? [], "input"), device("Наушники или колонки", devices?.outputs ?? [], "output")]),
      range("Общая громкость", audio, "output_volume", { min: 0, max: 200, step: 5, unit: "%", scale: 100 }),
      presetList, h("details", h("summary", "Настроить самому"), h("div.stack", { class: "deep" }, fine)),
      h("details", h("summary", "Эквалайзер микрофона"), h("div.stack", { class: "deep" }, voiceTone.part)),
      h("details", h("summary", "Эквалайзер наушников"), h("div.stack", { class: "deep" }, heardTone.part)),
      mixer,
      h("div.meter", { "aria-hidden": "true" }, bar), h("div.actions", test)),
    !android && h("section", h("h3", "Стримы"), later(please("video_cards"), wait("Чем сжимать видео"), (cards) => encoder(cards ?? [], options.encoder ?? ""))),
    h("section", h("h3", "Звуки"), cueSettings()),
    h("section", h("h3", "Уведомления"), flag("Сообщать о новых сообщениях", null, options, "notify"), flag("Показывать текст сообщения", "Его увидит каждый, кто смотрит на ваш экран", options, "notify_text"),
      android
        ? later(please("ring_screen", { ask: false }), null, (rings) => rings === false && [h("p.soft", "Android не даёт показывать входящий звонок на весь экран: на заблокированном телефоне вы увидите только уведомление."), h("div.actions", button("Разрешить звонок на весь экран", () => please("ring_screen", { ask: true })))])
        : [check("Звенеть, когда вам звонят", null, options.ring_sound, (on) => { options.ring_sound = app.ringSound = on; save(); }), flag("Подсвечивать приложение, когда вам звонят", "Кнопка в панели задач и значок у часов мигают, пока вы не ответите", options, "ring_flash")]),
    h("section", h("h3", android ? "Работа в фоне" : "Запуск"), android
      ? [flag("Оставаться на связи", "Без этого звонки приходят, только пока приложение открыто", options, "background"), later(please("background", { ask: false }), null, (allowed) => allowed === false && button("Разрешить работу в фоне", () => please("background", { ask: true })))]
      : [starts, flag("Сразу прятаться в трей", null, options, "start_hidden"), flag("При закрытии окна оставаться на связи", null, options, "tray")]),
    h("section", h("h3", "Обновления"), update, flag("Скачивать обновления самому", null, options, "auto_update")),
    crashes,
    h("section", h("h3", "Безопасность"), h("p.soft", guard), h("p.soft", "Во время звонка собеседники видят IP-адреса друг друга: соединение прямое.")),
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
