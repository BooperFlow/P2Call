// Окошки: люди, серверы, шифрование, стрим и настройки.

import { ACCENTS, SIZES, THEMES, WALLS, contrast, dress, isPalette, readTheme, themeCode } from "./design.js";
import { h, icon, tool } from "./dom.js";
import { channels, equalizer } from "./equalizer.js";
import { face, lookPart } from "./faces.js";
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

/** Редактор темы: приложение перекрашивается сразу, а «Отмена» возвращает всё назад.
 *  `done` получает готовую тему или `null`, если её удалили. */
function themeEditor(from, done, undo) {
  const now = getComputedStyle(document.documentElement);
  const color = (name) => now.getPropertyValue(`--${name}`).trim();
  const made = { id: from?.id ?? `own-${crypto.randomUUID()}`, name: from?.name ?? "Моя тема", ground: from?.ground ?? color("ground"), text: from?.text ?? color("text"), accent: from?.accent ?? color("mint") };
  const name = text({ value: made.name, maxLength: 30, oninput: () => (made.name = name.value.trim() || "Моя тема") });
  const warning = h("p.warm.small", { role: "status" });
  const show = () => {
    dress({ ...app.design, theme: made.id, own: [made] });
    const poor = [contrast(made.text, made.ground) < 4.5 && "Буквы плохо видно на таком фоне", contrast(made.accent, made.ground) < 3 && "Кнопки и отметки сливаются с фоном"].filter(Boolean);
    warning.textContent = poor.length ? `${poor.join(". ")}.` : "";
    warning.hidden = !poor.length;
  };
  const inputs = [["ground", "Фон"], ["text", "Буквы"], ["accent", "Кнопки и отметки"]].map(([key, label]) => {
    const input = h("input", { type: "color", value: made[key], "aria-label": label, oninput: () => { made[key] = input.value; show(); } });
    return { key, input, row: h("label.row.color", h("span.grow", label), input) };
  });
  const code = text({ required: false, placeholder: "p2theme:…", oninput: () => {
    const got = readTheme(code.value);
    if (!got) return;
    Object.assign(made, got);
    name.value = made.name;
    inputs.forEach(({ key, input }) => (input.value = made[key]));
    show();
  } });
  let kept = false;
  const finish = (result) => { kept = true; dialog.close(); done(result); };
  const dialog = open(from ? "Изменить тему" : "Новая тема", [
    h("p.soft", "Выберите три цвета, остальные приложение подберёт само. Менять их видно сразу."),
    h("label.field", "Название", name), inputs.map(({ row }) => row), warning,
    h("label.field", "Или вставьте тему друга", code),
    h("div.actions", from && button("Удалить", () => finish(null), "danger"), button("Отмена", () => dialog.close()), button("Сохранить", () => finish(made), "main")),
  ], { onclose: () => kept || undo() });
  show();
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
    h("div.row", face(person, "large"), h("div.grow", h("div.soft.cut", handle(person)), person.look?.about && h("div.about", person.look.about)), badge(base)),
    got && [volume("Громкость голоса", person, false, got.value), volume("Громкость стрима", person, true, got.value)],
    chat && !chat.asks && h("label.row", h("input", { type: "checkbox", checked: Boolean(chat.hidden), onchange: (event) => please("hide_address", { base, user: person.id, hidden: event.target.checked }) }),
      h("span.grow", "Прятать мой IP-адрес от этого человека", h("div.soft.small", baseOf(base).detour ? "Соединяться будем только через медиасервер." : "Нужен свой медиасервер: без него соединиться не получится."))),
    h("div.actions",
      app.chat !== dm(person) && button("Написать", talk),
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

export function serverCard(server) {
  const { base, id } = server;
  const act = (title, about, yes, name) => async () => {
    dialog.close();
    if (await confirmed(title, about, yes)) please(name, { base, server: id });
  };
  const invite = h("div.code", server.invite);
  const kick = async (person) => {
    dialog.close();
    if (await confirmed(`Исключить ${person.name}?`, "Приглашение сменится, и по старому коду вернуться не получится.", "Исключить")) please("kick", { base, server: id, user: person.id });
  };
  const rename = () => {
    dialog.close();
    const title = text({ maxLength: 60, value: server.name });
    form("Переименовать сервер", h("label.field", "Название", title), "Сохранить", () => ask("rename_server", { base, server: id, title: title.value }));
  };
  const dialog = open(server.name, [
    badge(base),
    h("div.stack", h("h3", "Приглашение"), invite,
      h("div.actions", server.mine && button("Сменить код", async () => {
        const got = await please("renew_invite", { base, server: id });
        if (got) invite.textContent = got.value;
      }), button("Скопировать", () => copied(invite.textContent), "main"))),
    h("section", h("h3", `Участники: ${server.members.length}`),
      h("div.choices", server.members.map((person) => h("div.row",
        h("button.item.grow", { type: "button", onclick: () => { dialog.close(); personCard(person); } }, face(person, `small ${server.here.includes(person.id) ? "here" : ""}`), h("span.grow.cut", person.name), person.id === server.owner && h("span.soft.small", "владелец")),
        server.mine && person.id !== server.owner && tool("close", `Исключить ${person.name}`, () => kick(person)))))),
    h("section", h("label.row", h("input", { type: "checkbox", checked: server.shown === true, onchange: (event) => please("show_address", { base, server: id, on: event.target.checked }) }),
      h("span.grow", "Показывать участникам мой IP-адрес", h("div.soft.small", "Нужно для прямого соединения. Тем, с кем у вас есть личная переписка, он виден и так.")))),
    h("section", h("div.actions", server.mine
      ? [button("Переименовать", rename), button("Удалить сервер", act(`Удалить «${server.name}»?`, "Сервер и его каналы исчезнут у всех участников.", "Удалить сервер", "delete_server"), "danger")]
      : button("Выйти с сервера", act(`Выйти с «${server.name}»?`, "Вернуться можно будет по приглашению.", "Выйти", "leave_server"), "danger"))),
  ]);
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
    h("div.row", h("span.grow.cut", media.host), h("span.small", { class: media.found ? "soft" : "warm" }, media.found ? "Подключён" : "Адрес не находится")),
    h("label.check", always, h("span", ALWAYS, h("div.soft.small", media.always ? "Прямых соединений в этой базе нет" : "Сейчас он помогает, только если напрямую не вышло"))),
    h("div.actions", button("Отключить медиасервер", async () => { close(); if (await please("drop_media", { base })) notice("Медиасервер отключён"); })));
}

/** Свой аккаунт в базе и сама база. */
export async function baseCard(id) {
  const base = baseOf(id);
  if (!base) return;
  const own = base.signed ? await ask("own_devices", { base: id }).catch(() => []) : [];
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
  drawDevices(own);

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

export async function startStream() {
  const [found, known, sound] = await Promise.all([please("video_sources"), please("settings"), please("sound")]);
  if (!found || !known || !sound) return;
  const options = known.value;
  const { screens } = found.value;
  if (!screens.length) return notice(app.platform === "linux" ? "Показ экрана работает только в сеансе Wayland: его выбирают на экране входа в систему" : "Показать экран не получится: система не дала ни одного источника", true);
  const loopback = sound.value.devices.loopbacks.find((device) => device.is_default) ?? sound.value.devices.loopbacks[0];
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

export async function settings() {
  const android = app.platform === "android";
  const [known, sound, start, allowed, rings, cards] = await Promise.all([please("settings"), please("sound"), please("autostart", { on: null }), please("background", { ask: false }), please("ring_screen", { ask: false }), android ? null : please("video_cards")]);
  if (!known || !sound) return;
  const options = known.value;
  const { devices, presets, noise } = sound.value;
  let saving = Promise.resolve();
  const save = () => (saving = saving.then(() => please("set_settings", { settings: options })));
  const { audio } = options;

  const check = (label, about, value, onchange) => h("label.check", h("input", { type: "checkbox", checked: value, onchange: (event) => onchange(event.target.checked) }), h("span", h("span", label), about && h("div.soft.small", about)));
  const flag = (label, about, host, name) => check(label, about, host[name], (on) => { host[name] = on; save(); });
  const pick = (label, list, value, onchange) => h("label.field", label, h("select", { onchange: (event) => onchange(event.target.value) }, list.map(([id, title]) => h("option", { value: id, selected: id === value }, title))));
  const device = (label, list, name) => pick(label, [["", "Как в системе"], ...list.map((one) => [one.id, one.name])], audio[name] ?? "", (id) => { audio[name] = id || null; save(); });
  const range = (label, host, name, { min, max, step, unit, scale = 1 }) => {
    const shown = h("span");
    const input = h("input", { type: "range", min, max, step, oninput: () => show(), onchange: () => { host[name] = input.value / scale; markPreset(); save(); } });
    input.value = host[name] * scale;
    const show = () => (shown.textContent = `${input.value}${unit}`);
    show();
    return h("label.field", h("span.row", h("span.grow", label), shown), input);
  };

  /** Как выглядит приложение: видно сразу, хранится на этом устройстве. */
  function design() {
    const look = options.design;
    const change = (more) => { Object.assign(look, more); app.design = look; dress(look); save(); };
    app.design = look;
    const group = (label, kind, list, name, draw) => {
      const host = h(kind, { role: "radiogroup", "aria-label": label });
      const mark = () => [...host.children].forEach((one, index) => one.setAttribute("aria-checked", String(list[index][0] === look[name])));
      host.append(...list.map((one) => Object.assign(draw(one), { onclick: () => { change({ [name]: one[0] }); mark(); } })));
      mark();
      return host;
    };
    const tile = ([, title]) => h("button.choice", { type: "button", role: "radio" }, title);
    const dot = ([, title, color]) => {
      const one = h("button.swatch", { type: "button", role: "radio", "aria-label": title, title });
      one.style.setProperty("--dot", color);
      return one;
    };
    const shown = h("span", `${look.size}%`);
    // Буквы под пальцем не прыгают: размер меняется, когда ползунок отпустили.
    const size = h("input", { type: "range", min: SIZES[0], max: SIZES[1], step: 5, oninput: () => (shown.textContent = `${size.value}%`), onchange: () => change({ size: Number(size.value) }) });
    size.value = look.size;
    const themes = h("div.stack");
    const drawThemes = () => {
      const own = (look.own ?? []).filter(isPalette);
      const chosen = own.find((one) => one.id === look.theme);
      const host = group("Тема", "div.themes", [...THEMES, ...own.map((one) => [one.id, one.name, one])], "theme", ([id, title, palette]) => {
        const one = tile([id, title]);
        if (palette) Object.assign(one.style, { background: palette.ground, color: palette.text, borderColor: palette.accent });
        return one;
      });
      // У своей темы цвет кнопок свой, поэтому выбирать его отдельно незачем.
      host.addEventListener("click", drawThemes);
      const edit = (from) => themeEditor(from, (made) => {
        look.own = [...(look.own ?? []).filter((one) => one.id !== made?.id && one.id !== from?.id), made].filter(Boolean);
        change({ theme: made?.id ?? "system" });
        drawThemes();
      }, () => dress(look));
      themes.replaceChildren(host,
        ...(chosen ? [] : [h("div.field", h("div.soft.small", "Цвет"), group("Цвет", "div.swatches", ACCENTS, "accent", dot))]),
        h("div.actions", chosen && button("Скопировать тему", () => copied(themeCode(chosen))), chosen && button("Изменить тему", () => edit(chosen)), button("Создать тему", () => edit(null))));
    };
    drawThemes();
    return [themes,
      h("label.field", h("span.row", h("span.grow", "Размер букв"), shown), size),
      pick("Рисунок в переписке", WALLS, look.wall, (wall) => change({ wall })),
      check("Сообщения облачками", null, look.bubbles, (bubbles) => change({ bubbles })),
      check("Плотнее", "На экран помещается больше сообщений и людей", look.dense, (dense) => change({ dense }))];
  }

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

  const dialog = open("Настройки", [
    h("div.stack", h("h3", "Аккаунты и базы"), bases, h("div.actions", button("Подключить ещё одну базу", () => { dialog.close(); newBase(); }))),
    h("section", h("h3", "Оформление"), design()),
    h("section", h("h3", "Микрофон"), !android && [device("Микрофон", devices.inputs, "input"), device("Наушники или колонки", devices.outputs, "output")],
      range("Общая громкость", audio, "output_volume", { min: 0, max: 200, step: 5, unit: "%", scale: 100 }),
      presetList, h("details", h("summary", "Настроить самому"), h("div.stack", { class: "deep" }, fine)),
      h("details", h("summary", "Эквалайзер микрофона"), h("div.stack", { class: "deep" }, voiceTone.part)),
      h("details", h("summary", "Эквалайзер наушников"), h("div.stack", { class: "deep" }, heardTone.part)),
      mixer,
      h("div.meter", { "aria-hidden": "true" }, bar), h("div.actions", test)),
    !android && h("section", h("h3", "Стримы"), encoder(cards?.value ?? [], options.encoder ?? "")),
    h("section", h("h3", "Звуки"), cueSettings()),
    h("section", h("h3", "Уведомления"), flag("Сообщать о новых сообщениях", null, options, "notify"), flag("Показывать текст сообщения", "Его увидит каждый, кто смотрит на ваш экран", options, "notify_text"),
      android
        ? rings?.value === false && [h("p.soft", "Android не даёт показывать входящий звонок на весь экран: на заблокированном телефоне вы увидите только уведомление."), h("div.actions", button("Разрешить звонок на весь экран", () => please("ring_screen", { ask: true })))]
        : [check("Звенеть, когда вам звонят", null, options.ring_sound, (on) => { options.ring_sound = app.ringSound = on; save(); }), flag("Подсвечивать приложение, когда вам звонят", "Кнопка в панели задач и значок у часов мигают, пока вы не ответите", options, "ring_flash")]),
    h("section", h("h3", android ? "Работа в фоне" : "Запуск"), android
      ? [flag("Оставаться на связи", "Без этого звонки приходят, только пока приложение открыто", options, "background"), allowed?.value === false && button("Разрешить работу в фоне", () => please("background", { ask: true }))]
      : [check("Запускать вместе с системой", null, start?.value, (on) => please("autostart", { on })), flag("Сразу прятаться в трей", null, options, "start_hidden"), flag("При закрытии окна оставаться на связи", null, options, "tray")]),
    h("section", h("h3", "Обновления"), update, flag("Скачивать обновления самому", null, options, "auto_update")),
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
