// Поддельное приложение: отвечает на просьбы страницы и записывает их.
(() => {
  const now = Date.now();
  const person = (id, name, more) => ({ id, username: id, name, ...more });
  const me = person("me", "Саша");
  const [anna, boris, vera] = [person("anna", "Анна"), person("boris", "Борис"), person("vera", "Вера с очень длинным именем, которое никуда не влезает")];
  const chat = (who, more = {}) => ({ ...who, blocked: false, asks: false, unreachable: false, hidden: false, trust: "unchecked", unread: 0, last: now, ...more });
  const query = new URLSearchParams(location.search);

  const state = {
    stage: query.get("stage") ?? "main",
    problem: query.get("stage") === "locked" && !query.has("password") ? "Связка ключей закрыта" : null,
    locked: query.has("password"),
    guard: query.has("bare") ? "file" : "system",
    bases: [{ id: "example.supabase.co", title: null, signed: true, online: true, me, trust: "unchecked", friend_code: "me#7K3QMZA-9XW2TB-4HNC5R-1DEFGH0", chats: [chat(anna, { unread: 3 }), chat(boris, { trust: "changed" }), chat(vera)],
    servers: [{
      id: "s1", name: "Друзья", guard: "sealed", outside: ["vera"], mine: true, owner: "me", invite: "abcd-efgh-jkmn", shown: true, here: ["anna"], members: [me, anna, boris, vera],
      channels: [
        { id: "general", name: "общий", kind: "text", unread: 0, people: [] },
        { id: "room", name: "Гостиная", kind: "voice", unread: 1, people: [{ device: "da", user: "anna", live: true }] },
      ],
    }] }],
    call: null,
    incoming: null,
    elsewhere: null,
  };
  const [base] = state.bases;
  if (query.has("crowd")) {
    const names = ["Алёна", "Богдан", "Варя", "Гриша", "Даша", "Егор", "Жанна", "Захар", "Ира", "Костя", "Лена", "Миша"];
    base.chats.push(...Array.from({ length: 36 }, (_, index) => chat(person(`p${index}`, `${names[index % 12]} ${index + 1}`), { last: now - index * 60000, unread: index === 30 ? 2 : 0 })));
    base.servers.push(...Array.from({ length: 14 }, (_, index) => ({ ...base.servers[0], id: `c${index}`, name: `Клуб ${index + 1}`, mine: false, owner: "anna", here: [], members: [me, ...base.chats.slice(0, 20)],
      channels: Array.from({ length: 8 }, (_, at) => ({ id: `c${index}-${at}`, name: `канал ${at + 1}`, kind: at < 5 ? "text" : "voice", unread: index === 9 && at === 3 ? 5 : 0, people: [] })) })));
  }
  if (query.has("guard")) base.servers[0].guard = query.get("guard");
  if (query.get("guard") === "lost") Object.assign(base.servers[0], { name: "", channels: [], mine: query.has("mine") });
  if (query.has("empty")) Object.assign(base, { chats: [], servers: [] });
  if (state.stage === "login") base.signed = false;
  if (state.stage === "connect") state.bases = [];
  const other = {
    id: "second.supabase.co", title: "Работа", signed: !query.get("bases")?.includes("out"), online: true, me: person("work", "Александра"),
    chats: [chat(person("anna", "Анна Петровна"), { unread: 1 })],
    servers: [{ id: "s1", name: "Отдел", mine: false, owner: "anna", invite: "work", shown: true, here: [], members: [person("work", "Александра"), person("anna", "Анна Петровна")], channels: [{ id: "room", name: "Планёрка", kind: "voice", unread: 0, people: [] }] }],
  };
  if (query.has("bases")) state.bases.push(other);
  const friend = person("f1", "Глеб", { username: "" });
  const qr = Array.from({ length: 41 }, (_, y) => Array.from({ length: 41 }, (_, x) => ((x * 7 + y * 13 + x * y) % 3 ? "0" : "1")).join(""));
  const open = {
    id: "~", title: null, signed: true, online: true, me: person("self", "Александра", { username: "" }), servers: [],
    chats: query.get("open") === "none" ? [] : [chat(friend)],
    open: { paused: false, link: null, meets: [], near: null, nodes: [{ address: "wss://one.example", ready: true }, { address: "wss://two.example", ready: false }], usual_nodes: true, backup: null, unsaved: query.get("open") !== "none" },
  };
  // Группа без базы: своя, чужая или та, о которой ещё никто не рассказал.
  if (query.has("group")) {
    const [mine, waits] = [query.get("group") === "mine", query.get("group") === "waits"];
    open.servers = [{
      id: "g1", name: "Тихий дом", guard: "sealed", outside: [], mine, owner: waits ? "" : mine ? "self" : "f1", invite: "p2call:AgAAAAFzzzz", shown: true, here: [],
      members: [open.me, ...(waits ? [] : [friend, person("n1", "Соседка", { username: "" })])],
      channels: waits ? [] : [{ id: "gt", name: "общий", kind: "text", unread: 0, people: [] }, { id: "gv", name: "Голосовой", kind: "voice", unread: 0, people: [] }],
    }];
  }
  if (query.has("open")) state.bases.push(open);
  if (query.has("alone")) state.bases = [open];

  const say = (from, text, minutes) => ({ id: crypto.randomUUID(), from, at: now - minutes * 60000, body: { kind: "text", text } });
  const history = {
    "dm:anna": [
      ...Array.from({ length: 80 }, (_, index) => say(index % 3 ? "anna" : "me", `Старое сообщение ${index}`, 3000 - index)),
      say("anna", "Привет! <b>Это не разметка</b>", 30),
      say("anna", "Глянь https://example.com/a?b=1.", 29),
      say("me", "Смотрю", 12),
      { id: "c1", from: "anna", at: now - 10 * 60000, body: { kind: "call", mine: false, seconds: null } },
      { id: "c2", from: "me", at: now - 5 * 60000, body: { kind: "call", mine: true, seconds: 3725 } },
    ],
  };
  history["dm:vera"] = [
    { id: "ph", from: "vera", at: now - 9 * 60000, body: { kind: "file", device: "dv", file: { name: "закат.png", size: 5400000, photo: [1600, 900] } } },
    { id: "pw", from: "vera", at: now - 8 * 60000, body: { kind: "file", device: "dv", file: { name: "ещё.png", size: 5400000, photo: [600, 1200] } } },
    { id: "f1", from: "vera", at: now - 7 * 60000, body: { kind: "file", device: "dv", file: { name: "проект с очень длинным именем, которое никуда не влезает.zip", size: 7.5e9 } } },
    { id: "f2", from: "me", at: now - 6 * 60000, body: { kind: "file", device: "me", file: { name: "смета.xlsx", size: 48000 } } },
    { id: "t1", from: "vera", at: now - 5 * 60000, body: { kind: "timer", seconds: 604800 } },
  ];
  const view = (phase, size, more) => ({ phase, size, done: 0, speed: 0, giving: null, saved: false, ...more });
  const files = { ph: view("here", 5400000), pw: view("loading", 5400000, { done: 2700000, speed: 900000 }), f1: view("offered", 7.5e9), f2: view("here", 48000, { saved: true }) };
  const processing = { equalizer: Array(10).fill(0), input_gain_db: 0, echo_cancellation: true, noise: "neural", high_pass_hz: 80, gate: false, gate_auto: true, gate_threshold_db: -45, even_volume: false, compressor: false, bass_db: 0, presence_db: 0, treble_db: 0 };
  let settings = {
    design: { theme: "system", accent: "mint", size: 100, dense: false, bubbles: false, wall: "", own: [] },
    audio: { input: null, output: null, output_volume: 1, processing, custom_presets: [], push_to_talk: false, channels: {}, output_equalizer: Array(10).fill(0) },
    camera: null, quality: "P720F30", stream_sound: true, light_streams: true, float_streams: true, encoder: "", hide_address: false, carry: true, strangers: null, lock_after: 0, hide_screen: false, notify: true, notify_text: false, ring_sound: true, ring_flash: true, tray: true, start_hidden: true, auto_update: true, background: true, volumes: {}, stream_volumes: {}, cues: { volume: 0.6, message: true, people: true, own: true, stream: true }, overlay: { on: false, corner: "top_left", talking: false }, nav: { folded: [], pinned: JSON.parse(query.get("pinned") ?? "[]"), quiet: [] },
  };
  const device = (id, name) => ({ id, name, is_default: true });
  const callWith = (more) => ({ base: base.id, user: null, server: "s1", channel: "room", title: "Гостиная", phase: "connected", since: now - 65000, muted: false, deafened: false, camera: null, stream: false, only_sound: false, viewers: 0, people: [], ...more });
  const inCall = (who, more = {}) => ({ device: `d${who.id[0]}`, person: who, linked: true, failed: false, muted: false, camera: null, live: false, only_sound: false, stream: null, watching: false, ...more });
  const change = (more) => { Object.assign(state, more); emit("event", { event: "state", data: structuredClone(state) }); };
  const plain = { at: 0, tint: null, about: "", face: false };
  const dressUp = (home, more) => change({ bases: state.bases.map((one) => (one.id === home ? { ...one, me: { ...one.me, look: { ...plain, ...one.me.look, ...more, at: Date.now() } } } : one)) });
  const changeOpen = (more) => change({ bases: state.bases.map((one) => (one.id === "~" ? { ...one, open: { ...one.open, ...more } } : one)) });
  const changeCall = (more) => change({ call: state.call && { ...state.call, ...more } });

  const PAGE = 50;
  const waiting = new Set();
  const look = { full: false, pinned: false };
  const answers = {
    start: () => ({ state, platform: query.get("os") ?? "linux", version: "0.1.0", visible: true, chat: query.get("chat"), update: { state: "none" }, popped: [], can_pin: query.get("os") === "windows" }),
    state: () => state,
    history: ({ base: home, chat, before }) => {
      if (home !== base.id) return { start: 0, waiting: [], messages: [say(home === "~" ? "f1" : "anna", "Отчёт готов?", 3)] };
      const all = history[chat] ?? [];
      const end = before ?? all.length;
      const start = Math.max(0, end - PAGE);
      return { start, waiting: [...waiting], messages: all.slice(start, end), files };
    },
    send: ({ base: home, chat, text }) => {
      if (text === "сбой") throw "Нет связи с сервером";
      const message = say("me", text, 0);
      (history[chat] ??= []).push(message);
      waiting.add(message.id);
      emit("event", { event: "message", data: { base: home, chat, waiting: true, message } });
    },
    edit_message: ({ base: home, chat, id, text }) => {
      if (text === "сбой") throw "Нет связи с сервером";
      const message = Object.assign(history[chat].find((one) => one.id === id), { body: { kind: "text", text }, edited: Date.now() });
      emit("event", { event: "changed", data: { base: home, chat, message } });
    },
    erase_message: ({ base: home, chat, id }) => {
      history[chat] = history[chat].filter((one) => one.id !== id);
      emit("event", { event: "gone", data: { base: home, chat, ids: [id] } });
    },
    hide_message: (args) => answers.erase_message(args),
    save_file: () => true,
    set_media: ({ base: home, address, user, always }) => {
      if (user === "чужой") throw "Медиасервер не подошёл: медиасервер не принял логин или пароль";
      const host = `${address.split("@").pop().replace("turn:", "")}:3478`;
      change({ bases: state.bases.map((one) => (one.id === home ? { ...one, media: { host, always, found: true } } : one)) });
    },
    always_media: ({ base: home, always }) => change({ bases: state.bases.map((one) => (one.id === home ? { ...one, media: { ...one.media, always } } : one)) }),
    drop_media: ({ base: home }) => change({ bases: state.bases.map((one) => (one.id === home ? { ...one, media: null } : one)) }),
    set_timer: ({ chat, seconds }) => change({ bases: state.bases.map((one, index) => (index ? one : { ...one, chats: one.chats.map((known) => (`dm:${known.id}` === chat ? { ...known, timer: seconds } : known)) })) }),
    add_contact: ({ login }) => {
      if (login !== "vera") throw "Такого человека нет";
      return "vera";
    },
    language: () => new URLSearchParams(location.search).get("lang") ?? "ru",
    set_language: () => {},
    settings: () => structuredClone(settings),
    set_design: ({ design }) => { settings.design = design; },
    add_wall: () => "11111111-2222-4333-8444-555555555555",
    rename_channel: ({ channel, title }) => { state.bases.flatMap((one) => one.servers).flatMap((server) => server.channels).find((one) => one.id === channel).name = title; change({}); },
    set_nav: ({ nav }) => { settings.nav = nav; },
    try_cue: () => null,
    crashes: () => window.mock.crashes ?? "",
    view: ({ base: home, chat }) => { const own = state.bases.find((one) => one.id === home); const known = own?.chats.find((one) => `dm:${one.id}` === chat) ?? own?.servers.flatMap((server) => server.channels).find((one) => `ch:${one.id}` === chat); if (known?.unread) { known.unread = 0; change({}); } },
    let_strangers: ({ on }) => { settings = { ...settings, strangers: on }; change({ bases: state.bases.map((one) => ({ ...one, asks_strangers: false })) }); },
    set_settings: (args) => { settings = args.settings; },
    mic_test: ({ on }) => void (window.mock.testing = on),
    overlay_allowed: ({ ask }) => (window.mock.allowed ||= ask || !query.has("no-overlay")),
    paint: () => null,
    overlay: () => ({ corner: "top_left", more: 0, paint: { back: "#10241f", text: "#ffffff", ring: "#5fd39a", icon: "#f2a59a", letter: "#10241f", faces: Array(8).fill("#8fd3a4") }, rows: [{ base: base.id, id: "me", name: "Саша", letter: "С", tint: 1, face: null, muted: false, live: false, speaking: false }] }),
    mic_channels: () => ({ device: "mic", mix: settings.audio.channels.mic ?? [], peaks: window.mock.testing ? [0.05, 0.8, 0.3, 0] : [0, 0, 0, 0], names: ["Вход 1", "Вход 2", "", ""], own: 2, open: Boolean(window.mock.testing) }),
    set_face: ({ base: home, data }) => dressUp(home, { face: Boolean(data) }),
    set_crest: ({ base: home, server, data }) => change({ bases: state.bases.map((one) => (one.id === home ? { ...one, servers: one.servers.map((known) => (known.id === server ? { ...known, face: data ? `m${data.length}` : null } : known)) } : one)) }),
    lend_media: ({ server, link, hide }) => change({ bases: state.bases.map((one) => (one.id === "~" ? { ...one, servers: one.servers.map((known) => (known.id === server ? { ...known, lent: link === null ? null : { hide, found: true } } : known)) } : one)) }),
    rename_server: ({ base: home, server, title }) => change({ bases: state.bases.map((one) => (one.id === home ? { ...one, servers: one.servers.map((known) => (known.id === server ? { ...known, name: title } : known)) } : one)) }),
    set_look: ({ base: home, tint, about }) => dressUp(home, { tint, about }),
    sound: () => ({
      presets: [{ value: processing, label: "Чистый голос", description: "Подходит почти всем" }, { value: { ...processing, noise: "maximum", gate: true }, label: "Шумное место", description: "Кафе, улица, вентилятор" }],
      noise: [{ value: "neural", label: "Нейросеть", description: "Убирает почти любой шум" }, { value: "maximum", label: "Максимум", description: "Для очень шумных мест" }],
      qualities: [{ value: "P720F30", label: "720p, 30 к/с" }, { value: "P1080F60", label: "1080p, 60 к/с" }],
    }),
    devices: () => window.mock.slow.then(() => ({ inputs: [device("mic", "Микрофон USB"), ...(query.has("asio") ? [device("asio:SSL", "SSL (ASIO)")] : [])], outputs: [device("out", "Наушники")] })),
    screens: () => ({ screens: window.mock.screens ?? [{ id: "", name: "Экран или окно" }, { id: "2", name: "Второй экран" }], sounds: window.mock.sounds }),
    sounds: () => window.mock.sounds,
    volume: () => null,
    window: () => ({ device: "da", can_pin: query.get("os") === "windows", ...look }),
    full: ({ on }) => { look.full = on; },
    pin: ({ on }) => { look.pinned = on; },
    pop_out: ({ device }) => emit("popped", [device]),
    pop_in: () => emit("popped", []),
    ring_screen: () => false,
    take_history: ({ base }) => window.mock.changeBase({ past: { asks: null, takes: { started: false, done: 0, total: 0 } } }),
    stop_history: () => window.mock.changeBase({ past: { asks: null, takes: null } }),
    give_history: () => window.mock.changeBase({ past: { asks: null, takes: null } }),
    routes: () => window.mock.routes,
    route: ({ id }) => { window.mock.routes = window.mock.routes.map((one) => ({ ...one, active: one.id === id })); emit("event", { event: "devices_changed" }); },
    own_devices: () => [{ id: "d1", key: "", created: now, seen: now, current: true }, { id: "d2", key: "", created: now, seen: now, current: false }],
    autostart: () => false,
    background: () => false,
    video_cards: () => window.mock.slow.then(() => window.mock.cards ?? [{ id: "cuda:0", name: "NVIDIA GeForce RTX 3060", compresses: true }, { id: "vaapi:0", name: "Intel", compresses: false }]),
    video_sources: () => ({ screens: [], cameras: window.mock.cameras ?? [{ id: "cam", name: "Камера" }], problem: null }),
    safety: () => ({ code: "12345 67890 12345 67890 12345 67890", devices: 1, trust: "changed" }),
    call: ({ user }) => change({ call: callWith({ user: base.chats.find((one) => one.id === user), server: null, channel: null, title: "Анна", phase: "calling", since: null }) }),
    join: () => change({ call: callWith({ people: [inCall(anna, { live: true }), inCall(boris, { linked: false, muted: true })] }) }),
    accept: () => change({ incoming: null, call: callWith({ user: anna, server: null, channel: null, title: "Анна", people: [inCall(anna)] }) }),
    resume: () => change({ elsewhere: null, call: callWith({ user: anna, server: null, channel: null, title: "Анна", people: [inCall(anna)] }) }),
    decline: () => change({ incoming: null }),
    leave: () => change({ call: null }),
    mute: ({ on }) => changeCall({ muted: on }),
    deafen: ({ on }) => changeCall({ deafened: on, muted: on }),
    camera: ({ device }) => changeCall({ camera: device }),
    stream: ({ request }) => changeCall({ stream: Boolean(request) }),
    watch: ({ on }) => changeCall({ people: state.call.people.map((one) => (one.device === "da" ? { ...one, watching: on, stream: on ? "v1" : null } : one)) }),
    base_code: () => "p2call1.test",
    rekey_server: ({ base: home, server }) => { state.bases.find((one) => one.id === home).servers.find((one) => one.id === server).guard = "sealed"; change({}); },
    renew_invite: ({ base: home, server }) => { state.bases.find((one) => one.id === home).servers.find((one) => one.id === server).invite = "new1-new2-new3"; change({}); return "new1-new2-new3"; },
    check_update: () => ({ state: "none" }),
    unlock_with: ({ password }) => {
      if (password !== "верный пароль") throw "Пароль не подходит";
      change({ stage: "main", covered: false, rings: false });
    },
    send_files: () => window.mock.odd ?? [],
    cover: () => change({ stage: "locked", covered: true }),
    lock_with: ({ new: password }) => change({ locked: Boolean(password) }),
    change_password: ({ base: home }) => { state.bases.find((one) => one.id === home).old_password = false; change({}); },
    sign_in: ({ base: home, password }) => {
      if (password !== "верный пароль") throw "Неверный логин или пароль";
      change({ stage: "main", bases: state.bases.map((one) => (one.id === home ? { ...one, signed: true } : one)) });
    },
    add_base: ({ code }) => {
      if (!code.startsWith("p2call1.")) throw "Это не код подключения";
      const fresh = state.bases.length ? { ...other, signed: false } : { ...base, signed: false };
      change({ stage: state.stage === "main" ? "main" : "login", bases: [...state.bases, fresh] });
      return fresh.id;
    },
    start_open: ({ name }) => {
      if (name === "сбой") throw "Имя — от 1 до 40 символов";
      const fresh = structuredClone(open);
      Object.assign(fresh, { chats: [], me: { ...open.me, name } });
      fresh.open.unsaved = false;
      change({ stage: "main", bases: [...state.bases, fresh] });
    },
    make_link: () => changeOpen({ link: { text: `p2call:${"aB3_".repeat(16)}`, qr, until: Date.now() + 600000 } }),
    drop_link: () => changeOpen({ link: null }),
    use_link: ({ link }) => {
      if (!link.startsWith("p2call:")) throw "Это не ссылка для знакомства в P2Call";
      changeOpen({ meets: [{ id: "m1", name: null, code: null, near: false, asks: false }] });
    },
    look_near: ({ on }) => changeOpen({ near: on ? window.mock.near ?? [] : null }),
    meet_near: () => changeOpen({ meets: [{ id: "m2", name: "Дина", code: "11111 22222 33333", near: true, asks: true }] }),
    answer_meet: () => changeOpen({ meets: [] }),
    take_key: () => changeOpen({ paused: false }),
    make_backup: () => { changeOpen({ backup: Date.now(), unsaved: false }); return "/home/user/Загрузки/P2Call-друзья-2026-12-25.p2call"; },
    restore_backup: ({ password }) => {
      if (password !== "верный пароль") throw "Пароль не подходит, или файл повреждён";
      change({ stage: "main", bases: [...state.bases.filter((one) => one.id !== "~"), structuredClone(open)] });
      return window.mock.restored ?? { friends: 1, messages: 0, missed: [] };
    },
    set_nodes: ({ nodes }) => changeOpen({ nodes: nodes.map((address) => ({ address, ready: false })) }),
    forget_open: () => change({ stage: state.bases.length > 1 ? "main" : "connect", bases: state.bases.filter((one) => one.id !== "~") }),
    take_invite: () => query.get("invite"),
    forget_base: ({ base: gone }) => change({ bases: state.bases.filter((one) => one.id !== gone) }),
  };

  if (query.has("watching")) state.call = callWith({ people: [inCall(anna, { live: true, watching: true, stream: "v1" })] });

  let number = 0;
  function frame(width, height) {
    const chroma = (width / 2) * (height / 2);
    const data = new Uint8Array(16 + width * height + chroma * 2);
    new Uint32Array(data.buffer, 0, 4).set([++number, width, height, 0]);
    // Чистый зелёный: по нему видно, что плоскости цвета не перепутаны.
    data.fill(145, 16, 16 + width * height).fill(54, 16 + width * height, 16 + width * height + chroma).fill(34, 16 + width * height + chroma);
    return data.buffer;
  }

  /** Пёстрая картинка, как настоящий снимок: небо, солнце, холмы. */
  async function scenery() {
    const canvas = Object.assign(document.createElement("canvas"), { width: 1200, height: 800 });
    const pen = canvas.getContext("2d");
    const sky = pen.createLinearGradient(0, 0, 0, 800);
    [[0, "#1d3b6f"], [0.55, "#f08a5d"], [1, "#ffe9b0"]].forEach(([at, color]) => sky.addColorStop(at, color));
    pen.fillStyle = sky;
    pen.fillRect(0, 0, 1200, 800);
    const spot = (color, x, y, size) => { pen.fillStyle = color; pen.beginPath(); pen.arc(x, y, size, 0, 7); pen.fill(); };
    spot("#fff3c4", 820, 330, 90);
    [["#5b3a6b", 200, 900, 420], ["#3c2a55", 760, 980, 460], ["#231a3a", 1150, 900, 300]].forEach((one) => spot(...one));
    return (await new Promise((resolve) => canvas.toBlob(resolve))).arrayBuffer();
  }

  async function picture() {
    const canvas = Object.assign(document.createElement("canvas"), { width: 160, height: 90 });
    const paint = canvas.getContext("2d");
    paint.fillStyle = "#e07a5f";
    paint.fillRect(0, 0, 160, 90);
    return (await new Promise((resolve) => canvas.toBlob(resolve))).arrayBuffer();
  }

  // Как в Windows: большие кадры приходят через общую память, и её надо возвращать.
  const shared = new URLSearchParams(location.search).has("shared") && { given: 0, released: 0 };
  if (shared) {
    const webview = {
      addEventListener: (_, listener) => (shared.arrive = listener),
      releaseBuffer: () => (shared.released += 1),
    };
    window.chrome = { webview };
  }

  const listeners = new Map();
  const emit = (name, payload) => listeners.get(name)?.forEach((listener) => listener({ payload }));
  window.mock = {
    // Медленная система: списки устройств и видеокарт ждут этого.
    slow: Promise.resolve(),
    // Чей звук можно отдать в стрим.
    sounds: [device("loop", "Весь звук"), { id: "app:Плеер", name: "Плеер", is_default: false }],
    routes: [{ id: "2:P", name: "Динамик телефона", kind: "speaker", active: true }, { id: "1:P", name: "Разговорный динамик (у уха)", kind: "earpiece", active: false }],
    calls: [], shared, state, change, changeOpen, base: base.id, changeBase: (more) => change({ bases: state.bases.map((one, index) => (index ? one : { ...one, ...more })) }), changeChat: (name, more) => change({ bases: state.bases.map((one, index) => (index ? one : { ...one, chats: one.chats.map((chat) => (chat.name === name ? { ...chat, ...more } : chat)) })) }), changeCall, emit, callWith, inCall, anna, say,
    event: (event, data) => emit("event", { event, data }),
    fromPhone: (who, text, minutes) => {
      const message = { ...say("me", text, minutes), late: true };
      const all = history[`dm:${who}`];
      const place = all.findIndex((one) => one.at > message.at);
      all.splice(place, 0, message);
      emit("event", { event: "message", data: { base: base.id, chat: `dm:${who}`, waiting: false, between: true, message } });
    },
    ready: () => Boolean(document.querySelector("#app")?.childElementCount),
  };
  /** Сжатый кадр с настоящими параметрами и мусором вместо картинки. */
  const brokenPacket = () => {
    const data = [0, 0, 0, 1, 103, 66, 192, 42, 140, 104, 7, 128, 34, 126, 88, 7, 132, 66, 53, 0, 0, 0, 1, 104, 206, 60, 128, 0, 0, 0, 1, 101, 255, 255, 255, 255];
    const answer = new Uint8Array(32 + data.length);
    [data.length, 1, 1920, 1080].forEach((value, field) => new DataView(answer.buffer).setUint32(field * 4, value, true));
    new DataView(answer.buffer).setFloat64(24, NaN, true);
    answer.set(data, 32);
    return answer.buffer;
  };
  window.__TAURI__ = {
    core: {
      async invoke(command, args, options) {
        if (command === "upload") return void (window.mock.uploads ??= []).push({ size: args.length, ...options.headers, name: decodeURIComponent(options.headers.name) });
        const { name, args: inner = {} } = args.ask ?? {};
        // Просьба записывается сразу, а ответ, как и в жизни, приходит чуть позже.
        if (name) window.mock.calls.push([name, inner]);
        if (name && name === window.mock.fail) throw "Не вышло";
        await new Promise((resume) => setTimeout(resume, command === "frame" ? 30 : 5));
        if (command === "photo" || command === "face" || command === "crest") return picture();
        if (command === "wall") return scenery();
        if (command === "packets") window.mock.packets = (window.mock.packets ?? 0) + 1;
        if (command === "packets" && window.mock.empty) return new Uint8Array([2]).buffer;
        if (command === "packets") return window.mock.broken ? brokenPacket() : new ArrayBuffer(0);
        if (command === "frame") {
          if (!shared || !args.letter) return frame(320, 180);
          shared.given += 1;
          shared.arrive({ additionalData: args.letter, getBuffer: () => frame(320, 180) });
          return new Uint8Array([1]).buffer;
        }
        return structuredClone((await answers[name]?.(inner)) ?? null);
      },
    },
    event: { listen: async (name, listener) => { listeners.set(name, [...(listeners.get(name) ?? []), listener]); return () => {}; } },
  };
})();
