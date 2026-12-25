// Окошки: люди, серверы, шифрование, стрим и настройки.

import { face, h, icon, tool } from "./dom.js";
import { app, ask, copied, notice, openChat, please } from "./app.js";

function open(title, parts, { wide = false, onclose } = {}) {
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
function form(title, parts, submit, onsubmit) {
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

const text = (options) => h("input", { type: "text", autocomplete: "off", spellcheck: false, required: true, ...options });
const button = (label, onclick, extra = "") => h("button.button", { type: "button", class: extra, onclick }, label);

export function confirmed(title, about, yes) {
  return new Promise((resolve) => {
    let answer = false;
    const dialog = open(title, [h("p.soft", about), h("div.actions", button("Отмена", () => dialog.close()), button(yes, () => { answer = true; dialog.close(); }, "danger"))], { onclose: () => resolve(answer) });
  });
}

// ------------------------------------------------------------------ люди

export function newPerson() {
  const login = text({ autocapitalize: "off", maxLength: 25 });
  form("Написать человеку", h("label.field", "Логин", login), "Найти", async () => openChat(`dm:${await ask("add_contact", { login: login.value })}`));
}

/** `device` — если человек сейчас в разговоре. */
export async function personCard(person, device) {
  const { me, chats } = app.state;
  if (person.id === me.id) return settings();
  const chat = chats.find((known) => known.id === person.id);
  const got = await please("settings");
  if (!got) return;
  const options = got.value;
  const volume = (label, name) => {
    const range = h("input", { type: "range", min: 0, max: 200, step: 5, value: Math.round((options[name][person.id] ?? 1) * 100) });
    const shown = h("span", `${range.value}%`);
    range.addEventListener("input", () => (shown.textContent = `${range.value}%`));
    range.addEventListener("change", () => {
      options[name][person.id] = range.value / 100;
      please("set_settings", { settings: options });
    });
    return h("label.field", h("span.row", h("span.grow", label), shown), range);
  };
  const act = (work) => async () => {
    dialog.close();
    await work();
  };
  const talk = act(async () => {
    if (await please("open_chat", { user: person.id })) openChat(`dm:${person.id}`);
  });
  const forget = act(async () => {
    if (await confirmed(`Удалить переписку с ${person.name}?`, "Она исчезнет с этого устройства. У собеседника останется.", "Удалить")) please("remove_contact", { user: person.id });
  });
  const blocked = Boolean(chat?.blocked);
  const dialog = open(person.name, [
    h("div.row", face(person), h("span.soft", `@${person.username}`)),
    device && [volume("Громкость голоса", "volumes"), volume("Громкость стрима", "stream_volumes")],
    h("div.actions",
      app.chat !== `dm:${person.id}` && button("Написать", talk),
      button("Проверить шифрование", act(() => safety(person))),
      button(blocked ? "Разблокировать" : "Заблокировать", act(() => please("set_blocked", { user: person.id, blocked: !blocked }))),
      chat && button("Удалить переписку", forget, "danger")),
  ]);
}

export async function safety(person) {
  const got = await please("safety", { user: person.id });
  if (!got) return;
  const { code, trust, devices } = got.value;
  const mark = (verified, words) => async () => {
    if (await please("trust", { user: person.id, verified })) {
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
    h("p.soft.small", `Устройств у собеседника: ${devices}. Код меняется, когда у кого-то из вас добавляется или исчезает устройство.`),
    h("div.actions", button("Скопировать", () => copied(code)),
      trust === "changed" && button("Доверять без сверки", mark(false, "Новый ключ принят")),
      trust === "verified" ? button("Снять отметку", mark(false, "Отметка снята")) : button("Коды совпали", mark(true, "Собеседник проверен"), "main")),
  ]);
}

// ------------------------------------------------------------------ серверы

export function newServer() {
  const [invite, title] = [text({ autocapitalize: "off", placeholder: "Код приглашения" }), text({ maxLength: 60, placeholder: "Например, Друзья" })];
  form("Войти на сервер", h("label.field", "Приглашение", invite), "Войти", () => ask("join_server", { invite: invite.value }))
    .querySelector(".inner").append(h("section", h("h3", "Или создайте свой"), h("form.stack", {
      onsubmit: async (event) => {
        event.preventDefault();
        const dialog = event.target.closest("dialog");
        if (await please("create_server", { title: title.value })) dialog.close();
      },
    }, h("label.field", "Название", title), h("div.actions", h("button.button", { type: "submit" }, "Создать сервер")))));
}

export function newChannel(server) {
  const title = text({ maxLength: 60 });
  const kind = h("select", h("option", { value: "text" }, "Только чат"), h("option", { value: "voice" }, "Голос, стримы и чат"));
  form(`Новый канал в «${server.name}»`, [h("label.field", "Название", title), h("label.field", "Что в нём", kind)], "Создать канал",
    () => ask("create_channel", { server: server.id, title: title.value, kind: kind.value }));
}

export function serverCard(id) {
  const server = app.state.servers.find((known) => known.id === id);
  if (!server) return;
  const act = (title, about, yes, name) => async () => {
    dialog.close();
    if (await confirmed(title, about, yes)) please(name, { server: id });
  };
  const invite = h("div.code", server.invite);
  const kick = async (person) => {
    dialog.close();
    if (await confirmed(`Исключить ${person.name}?`, "Приглашение сменится, и по старому коду вернуться не получится.", "Исключить")) please("kick", { server: id, user: person.id });
  };
  const rename = () => {
    dialog.close();
    const title = text({ maxLength: 60, value: server.name });
    form("Переименовать сервер", h("label.field", "Название", title), "Сохранить", () => ask("rename_server", { server: id, title: title.value }));
  };
  const dialog = open(server.name, [
    h("div.stack", h("h3", "Приглашение"), invite,
      h("div.actions", server.mine && button("Сменить код", async () => {
        const got = await please("renew_invite", { server: id });
        if (got) invite.textContent = got.value;
      }), button("Скопировать", () => copied(invite.textContent), "main"))),
    h("section", h("h3", `Участники: ${server.members.length}`),
      h("div.choices", server.members.map((person) => h("div.row",
        h("button.item.grow", { type: "button", onclick: () => { dialog.close(); personCard(person); } }, face(person, `small ${server.here.includes(person.id) ? "here" : ""}`), h("span.grow.cut", person.name), person.id === server.owner && h("span.soft.small", "владелец")),
        server.mine && person.id !== server.owner && tool("close", `Исключить ${person.name}`, () => kick(person)))))),
    h("section", h("div.actions", server.mine
      ? [button("Переименовать", rename), button("Удалить сервер", act(`Удалить «${server.name}»?`, "Сервер и его каналы исчезнут у всех участников.", "Удалить сервер", "delete_server"), "danger")]
      : button("Выйти с сервера", act(`Выйти с «${server.name}»?`, "Вернуться можно будет по приглашению.", "Выйти", "leave_server"), "danger"))),
  ]);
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
  const [known, sound, own, start, allowed] = await Promise.all([please("settings"), please("sound"), ask("own_devices").catch(() => []), please("autostart", { on: null }), please("background", { ask: false })]);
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

  // Пресет — это просто набор значений, поэтому узнаём его по ним.
  const same = (one, two) => Object.keys(one).every((name) => (typeof one[name] === "number" ? Math.abs(one[name] - two[name]) < 0.01 : one[name] === two[name]));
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
  }
  drawFine();

  let testing = false;
  const bar = h("i");
  const onLevel = ({ detail }) => (bar.style.transform = `scaleX(${testing ? Math.min(1, detail.output) : 0})`);
  const test = button("Послушать себя", async () => {
    if (!(await please("mic_test", { on: !testing }))) return;
    testing = !testing;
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

  const name = text({ value: app.state.me.name, maxLength: 40 });
  const guard = { system: android ? "Ключ хранилища защищён системой Android." : "Ключ хранилища лежит в системной связке ключей.", file: "Системная связка ключей недоступна, поэтому ключ хранилища лежит в файле рядом с данными. Прочитать его может любой, у кого есть доступ к вашей учётной записи на этом компьютере." }[app.state.guard];
  const leave = async () => {
    dialog.close();
    if (await confirmed("Выйти из аккаунта?", "Переписка и ключи останутся на этом устройстве, зашифрованные.", "Выйти")) please("sign_out");
  };
  const remove = async () => {
    dialog.close();
    if (await confirmed("Удалить аккаунт навсегда?", "Исчезнут профиль, ваши серверы и переписка на этом устройстве. Вернуть их будет нельзя.", "Удалить аккаунт")) please("delete_account");
  };
  const own_devices = h("div.choices");
  const when = (at) => new Date(at).toLocaleDateString("ru", { day: "numeric", month: "long" });
  const drawDevices = (list) => own_devices.replaceChildren(...list.map((one) => h("div.row", h("div.grow", one.current ? "Это устройство" : "Другое устройство", h("div.soft.small", `Добавлено ${when(one.created)}, заходило ${when(one.seen)}`)),
    !one.current && button("Отвязать", async () => {
      if (await please("remove_device", { device: one.id })) drawDevices(list.filter((other) => other !== one));
    }))));
  drawDevices(own);

  const dialog = open("Настройки", [
    h("form.stack", { onsubmit: async (event) => { event.preventDefault(); if (await please("set_name", { name: name.value })) notice("Имя сохранено"); } },
      h("label.field", "Как вас зовут", h("div.row", name, h("button.button", { type: "submit" }, "Сохранить")))),
    h("section", h("h3", "Микрофон"), !android && [device("Микрофон", devices.inputs, "input"), device("Наушники или колонки", devices.outputs, "output")],
      range("Общая громкость", audio, "output_volume", { min: 0, max: 200, step: 5, unit: "%", scale: 100 }),
      presetList, h("details", h("summary", "Настроить самому"), h("div.stack", { class: "deep" }, fine)),
      h("div.meter", { "aria-hidden": "true" }, bar), h("div.actions", test)),
    h("section", h("h3", "Уведомления"), flag("Сообщать о новых сообщениях", null, options, "notify"), flag("Показывать текст сообщения", "Его увидит каждый, кто смотрит на ваш экран", options, "notify_text")),
    h("section", h("h3", android ? "Работа в фоне" : "Запуск"), android
      ? [flag("Оставаться на связи", "Без этого звонки приходят, только пока приложение открыто", options, "background"), allowed?.value === false && button("Разрешить работу в фоне", () => please("background", { ask: true }))]
      : [check("Запускать вместе с системой", null, start?.value, (on) => please("autostart", { on })), flag("Сразу прятаться в трей", null, options, "start_hidden"), flag("При закрытии окна оставаться на связи", null, options, "tray")]),
    h("section", h("h3", "Обновления"), update, flag("Скачивать обновления самому", null, options, "auto_update")),
    h("section", h("h3", "Сервер"), h("p.soft", `Подключено к ${app.state.host}. Код подключения нужен каждому, кого вы зовёте в P2Call. Давайте его только своим: с ним можно завести аккаунт на вашем сервере.`),
      h("div.actions", button("Скопировать код подключения", async () => { const got = await please("server_code"); if (got) copied(got.value); }))),
    h("section", h("h3", "Безопасность"), h("p.soft", guard), h("p.soft", "Во время звонка собеседники видят IP-адреса друг друга: соединение прямое."), own_devices),
    h("section", h("div.actions", button("Удалить аккаунт", remove, "danger"), button("Выйти", leave))),
  ], {
    wide: true,
    onclose: () => {
      document.removeEventListener("level", onLevel);
      document.removeEventListener("update", drawUpdate);
      if (testing) please("mic_test", { on: false });
    },
  });
}
