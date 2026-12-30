// Настройки: разделы слева, выбранный — справа. На телефоне сначала список, потом сам раздел.

import { h, icon, languages, tool } from "./dom.js";
import { baseCard, button, lockForm, newBase, open } from "./dialogs.js";
import { channels, equalizer } from "./equalizer.js";
import { face } from "./faces.js";
import { brush } from "./brush.js";
import { looks } from "./look.js";
import { app, badge, copied, notice, please } from "./app.js";
import { quietCount, remindAll } from "./nav.js";
import { openCard } from "./open.js";
import { locale, tr } from "./words.js";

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

const narrow = matchMedia("(max-width: 720px)");
let opening = false;
/** Раздел, на котором остановились в прошлый раз. */
let last = "accounts";

/** `at` — раздел, который открыть сразу. */
export async function settings(at) {
  const android = app.platform === "android";
  const { phone } = app;
  const iphone = phone && !android;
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

  const check = (label, about, value, onchange) => h("label.check", h("span.grow", h("span", label), about && h("div.soft.small", about)), h("input.switch", { type: "checkbox", checked: value, onchange: (event) => onchange(event.target.checked) }));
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
  const cards = (list) => list.some(({ id }) => id.startsWith("asio:")) && h("p.soft.small", tr("Через ASIO карта работает напрямую: видны все её входы, а задержка меньше. Если карту заняла программа для записи, выберите обычное устройство."));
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
  const presetList = h("div.choices.pair", presets.map((preset) => h("button.choice", { type: "button", onclick: () => { audio.processing = { ...preset.value }; save(); drawFine(); } }, h("div", preset.label), h("div.soft.small", preset.description))));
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
      mark(tr("Выравнивать громкость"), null, "even_volume"),
      range(tr("Усиление микрофона"), chain, "input_gain_db", { min: -20, max: 20, step: 1, unit: tr(" дБ") }));
    markPreset();
    voiceTone.fill();
  }
  const voiceTone = equalizer(tr("Эквалайзер микрофона"), () => audio.processing.equalizer, (gains) => { audio.processing.equalizer = gains; markPreset(); save(); });
  const heardTone = equalizer(tr("Эквалайзер наушников"), () => audio.output_equalizer, (gains) => { audio.output_equalizer = gains; save(); });
  const mixing = channels(() => audio.channels ?? {}, (device, mix) => { audio.channels = { ...audio.channels }; if (mix) audio.channels[device] = mix; else delete audio.channels[device]; save(); });
  drawFine();

  let testing = false;
  let closed = false;
  // Проверка нужна и там, где микрофон выбирают, и там, где сводят его каналы.
  const tests = [];
  const onLevel = ({ detail }) => tests.forEach(({ bar }) => (bar.style.transform = `scaleX(${testing ? Math.min(1, detail.output) : 0})`));
  const tester = () => {
    const bar = h("i");
    const test = button(tr("Послушать себя"), async () => {
      if (!(await please("mic_test", { on: !testing }))) return;
      testing = !testing;
      // Настройки могли закрыть, пока микрофон включался.
      if (closed && testing) return void please("mic_test", { on: false });
      tests.forEach((one) => (one.test.textContent = testing ? tr("Остановить проверку") : tr("Послушать себя")));
    });
    tests.push({ bar, test });
    return h("div.row", test, h("div.meter.grow", { "aria-hidden": "true" }, bar));
  };
  document.addEventListener("level", onLevel);

  const update = h("div.stack");
  const drawUpdate = () => {
    const { state, version } = app.update;
    const words = { none: tr("Установлена последняя версия или проверки ещё не было"), available: tr`Вышла версия ${version}`, downloading: tr`Скачиваем версию ${version}…`, ready: tr`Версия ${version} скачана`, installing: tr("Устанавливаем…") }[state];
    update.replaceChildren(h("p.soft", `P2Call ${app.version}. ${words}.`), h("div.actions", ["available", "ready"].includes(state)
      ? button(app.platform === "ios" ? tr("Открыть страницу выпуска") : tr("Обновить и перезапустить"), () => please("install_update"), "main")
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
  const starts = !phone && check(tr("Запускать вместе с системой"), null, false, (on) => please("autostart", { on }));
  if (starts) {
    const box = starts.querySelector("input");
    box.disabled = true;
    please("autostart", { on: null }).then((got) => { box.checked = Boolean(got?.value); box.disabled = false; });
  }
  const carry = [
    flag(tr("Доставлять сообщения через других"), tr("Если собеседника нет в сети, запечатанная копия полежит у общих знакомых, а вы так же поможете им. Прочитать её они не могут, но видят, кто кому пишет."), options, "carry"),
    flag(tr("И через незнакомых участников базы"), tr("Они увидят ваш IP-адрес, но не узнают ни имени, ни логина, ни того, кто кому пишет. Без этого незнакомые помогают, только если в базе есть медиасервер."), options, "strangers"),
  ];
  // Второе без первого ничего не делает.
  const carried = () => (carry[1].querySelector("input").disabled = !options.carry);
  carry[0].addEventListener("change", carried);
  carried();
  const part = (title, ...parts) => h("section", title && h("h3", title), parts);
  const close = () => dialog.close();
  // Красят само приложение, поэтому настройки уходят с дороги, а потом возвращаются.
  const outfit = looks(options.design, () => { close(); brush(() => document.querySelector("dialog[open]") || settings("look")); });

  const noOverlay = h("div");
  const allowOverlay = (got) => noOverlay.replaceChildren(...(got?.value !== false ? [] : android
    ? [h("p.soft", tr("Android пока не разрешает P2Call показывать что-либо поверх других приложений.")), h("div.actions", button(tr("Разрешить"), () => please("overlay_allowed", { ask: true }).then(allowOverlay)))]
    : [h("p.soft", tr("В этой системе оверлей показать нельзя: для него нужен X11 или XWayland."))]));
  please("overlay_allowed", { ask: false }).then(allowOverlay);

  const pages = [
    ["accounts", "people", tr("Аккаунты"), [part(null, bases, h("div.actions", button(tr("Подключить ещё одну базу"), () => { close(); newBase(); })))]],
    ["look", "brush", tr("Оформление"), [outfit.host, part(tr("Язык"), languages())]],
    ["mic", "mic", tr("Микрофон"), [
      part(null, !phone && later(please("devices"), wait(tr("Микрофон")), (devices) => h("div.stack", device(tr("Микрофон"), devices?.inputs ?? [], "input"), cards(devices?.inputs ?? []))),
        tester()),
      part(tr("Обработка голоса"), presetList, fine)]],
    ["sound", "ear", tr("Звук"), [
      part(null, !phone && later(please("devices"), wait(tr("Наушники или колонки")), (devices) => device(tr("Наушники или колонки"), devices?.outputs ?? [], "output")),
        range(tr("Общая громкость"), audio, "output_volume", { min: 0, max: 200, step: 5, unit: "%", scale: 100 })),
      part(tr("Звуки действий"), cueSettings())]],
    ["tone", "tone", tr("Эквалайзер"), [part(tr("Эквалайзер микрофона"), voiceTone.part), part(tr("Эквалайзер наушников"), heardTone.part), !phone && part(tr("Каналы звуковой карты"), tester(), mixing.host)]],
    ["stream", "screen", tr("Стримы"), [
      !phone && part(tr("Свой стрим"),
        pick(tr("Качество"), sound.value.qualities.map((one) => [one.value, one.label]), options.quality, (value) => { options.quality = value; save(); }),
        later(please("video_cards"), wait(tr("Чем сжимать видео")), (cards) => encoder(cards ?? [], options.encoder ?? "")),
        flag(tr("Передавать звук компьютера"), null, options, "stream_sound")),
      part(tr("Чужие стримы"),
        flag(tr("Лёгкий просмотр стримов"), tr("Видео распаковывает видеокарта, как на сайтах. Выключите, если картинка идёт с ошибками."), options, "light_streams"),
        android && check(tr("Стрим в окошке"), tr("Сверните P2Call, и стрим продолжится в маленьком окне поверх других приложений"), options.float_streams, (on) => { options.float_streams = app.floats = on; save(); }))]],
    !iphone && ["overlay", "pin", tr("Оверлей"), [
      part(null, h("p.soft", tr("Кто в разговоре и кто говорит — поверх игр и других программ. Нажатия проходят сквозь него, а пока открыт P2Call, он прячется.")),
        check(tr("Показывать оверлей"), null, options.overlay.on, (on) => { options.overlay.on = on; save(); if (on && android) please("overlay_allowed", { ask: true }).then(allowOverlay); }), noOverlay),
      part(tr("Вид"),
        pick(tr("Где показывать"), [["top_left", tr("Слева вверху")], ["top_right", tr("Справа вверху")], ["bottom_left", tr("Слева внизу")], ["bottom_right", tr("Справа внизу")]], options.overlay.corner, (value) => { options.overlay.corner = value; save(); }),
        flag(tr("Только те, кто говорит"), null, options.overlay, "talking"),
        app.platform === "windows" && h("p.soft.small", tr("Если в игре оверлея не видно, переключите её в окно без рамки.")))]],
    ["notify", "bell", tr("Уведомления"), [
      part(tr("Сообщения"), flag(tr("Сообщать о новых сообщениях"), null, options, "notify"), flag(tr("Показывать текст сообщения"), tr("Его увидит каждый, кто смотрит на ваш экран"), options, "notify_text")),
      android
        ? later(please("ring_screen", { ask: false }), null, (rings) => rings === false && part(tr("Звонки"), h("p.soft", tr("Android не даёт показывать входящий звонок на весь экран: на заблокированном телефоне вы увидите только уведомление.")), h("div.actions", button(tr("Разрешить звонок на весь экран"), () => please("ring_screen", { ask: true })))))
        : part(tr("Звонки"), check(tr("Звенеть, когда вам звонят"), null, options.ring_sound, (on) => { options.ring_sound = app.ringSound = on; save(); }), !iphone && flag(tr("Подсвечивать приложение, когда вам звонят"), tr("Кнопка в панели задач и значок у часов мигают, пока вы не ответите"), options, "ring_flash"))]],
    ["network", "base", tr("Связь"), [
      part(tr("IP-адрес"), flag(tr("Никому не показывать мой IP-адрес"), tr("Соединяться будем только через медиасервер. В базах, где его нет, и с друзьями без аккаунта связи не будет. Идущий разговор не изменится."), options, "hide_address"),
        h("p.soft.small", tr("При прямом соединении собеседники видят IP-адреса друг друга. Прямо соединяемся только со знакомыми и с участниками серверов, где вы это разрешили."))),
      part(tr("Доставка сообщений"), carry)]],
    ["safety", "shield", tr("Безопасность"), [
      part(tr("Пароль на запуск"), lockPart(android, close),
        app.state.locked && [pick(tr("Закрывать паролем, когда меня нет"), PAUSES.map((minutes) => [String(minutes), minutes ? tr`Через ${minutes} мин.` : tr("Никогда")]), String(options.lock_after), (value) => { options.lock_after = Number(value); save(); }),
          h("p.soft.small", tr("Звонки и сообщения всё равно придут, но без имён и текста."))]),
      !iphone && app.platform !== "linux" && part(tr("Экран"), flag(tr("Запретить снимки экрана"), android ? tr("В списке недавних приложений тоже будет пусто") : tr("На снимке и в чужой записи экрана вместо окна будет пустота"), options, "hide_screen")),
      part(tr("Ключ хранилища"), h("p.soft", guard))]],
    ["app", "gear", tr("Приложение"), [
      part(phone ? tr("Работа в фоне") : tr("Запуск"), iphone
        ? h("p.soft", tr("iPhone усыпляет приложение вскоре после того, как его свернули. Звонки и сообщения приходят, пока P2Call открыт, а начатый разговор продолжается и в фоне."))
        : android
        ? [flag(tr("Оставаться на связи"), tr("Без этого звонки приходят, только пока приложение открыто"), options, "background"), later(please("background", { ask: false }), null, (allowed) => allowed === false && button(tr("Разрешить работу в фоне"), () => please("background", { ask: true })))]
        : [starts, flag(tr("Сразу прятаться в трей"), null, options, "start_hidden"), flag(tr("При закрытии окна оставаться на связи"), null, options, "tray")]),
      part(tr("Обновления"), update, flag(app.platform === "ios" ? tr("Проверять обновления") : tr("Скачивать обновления самому"), null, options, "auto_update")),
      quietCount() > 0 && part(tr("Напоминания"), h("p.soft", tr("Часть напоминаний вы скрыли.")), h("div.actions", button(tr("Показывать снова"), (event) => { remindAll(); event.target.closest("section").remove(); }))),
      crashes]],
  ].filter(Boolean).map(([id, picture, title, parts]) => ({ id, title, page: h("div.page", { data: { page: id }, hidden: true }, h("h2", title), parts),
    row: h("button.item", { type: "button", data: { to: id }, onclick: () => show(id) }, icon(picture), h("span.grow.cut", title), icon("back")) }));

  const back = tool("back", tr("Назад"), () => show(null), "return");
  const nav = h("nav.sections", { "aria-label": tr("Разделы настроек") }, pages.map((one) => one.row));
  const holder = h("div.pages", pages.map((one) => one.page));
  const host = h("div.settings", nav, holder);
  /** На узком экране `null` — это список разделов; на широком он виден всегда. */
  function show(id) {
    const from = pages.find((one) => !one.page.hidden);
    const now = pages.find((one) => one.id === id);
    if (now) last = id;
    // На широком экране без раздела было бы пусто, поэтому прежний остаётся.
    for (const one of now ? pages : []) {
      one.page.hidden = one !== now;
      one.row.classList.toggle("open", one === now);
      one.row.ariaCurrent = one === now ? "page" : null;
    }
    dialog.classList.toggle("deeper", Boolean(now));
    heading.textContent = now && narrow.matches ? now.title : tr("Настройки");
    if (now !== from) outfit.back();
    if (now && now !== from) holder.scrollTop = 0;
    (now?.id ?? from?.id) === "tone" && now && !phone ? mixing.start() : mixing.stop();
    // Клавиатура и чтец с экрана остаются там, где человек нажал.
    if (narrow.matches) (now ? back : from?.row)?.focus();
  }

  const dialog = open(tr("Настройки"), host, {
    wide: true,
    onclose: () => {
      document.removeEventListener("level", onLevel);
      document.removeEventListener("update", drawUpdate);
      narrow.removeEventListener("change", turned);
      window.removeEventListener("p2call-back", stepBack, true);
      closed = true;
      mixing.stop();
      outfit.stop();
      if (testing) please("mic_test", { on: false });
    },
  });
  dialog.classList.add("roomy");
  dialog.querySelector(".top").prepend(back);
  const heading = dialog.querySelector(".top h2");
  const turned = () => show(pages.find((one) => !one.page.hidden)?.id ?? pages[0].id);
  narrow.addEventListener("change", turned);
  // Кнопка «назад» телефона сначала возвращает к списку разделов.
  const stepBack = (event) => {
    if ([...document.querySelectorAll("dialog[open]")].at(-1) !== dialog) return;
    const inside = narrow.matches && dialog.classList.contains("deeper");
    if (!outfit.back() && !(inside && (show(null), true))) return;
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  window.addEventListener("p2call-back", stepBack, true);
  if (at || !narrow.matches) show([at, last].find((id) => pages.some((one) => one.id === id)) ?? pages[0].id);
}
