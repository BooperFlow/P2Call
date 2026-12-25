// Поддельное приложение: отвечает на просьбы страницы и записывает их.
(() => {
  const now = Date.now();
  const person = (id, name) => ({ id, username: id, name });
  const me = person("me", "Саша");
  const [anna, boris, vera] = [person("anna", "Анна"), person("boris", "Борис"), person("vera", "Вера с очень длинным именем, которое никуда не влезает")];
  const chat = (who, more = {}) => ({ ...who, blocked: false, trust: "unchecked", unread: 0, last: now, ...more });
  const query = new URLSearchParams(location.search);

  const state = {
    stage: query.get("stage") ?? "main",
    problem: query.get("stage") === "locked" ? "Связка ключей закрыта" : null,
    host: "example.supabase.co",
    guard: "system",
    online: true,
    me,
    chats: [chat(anna, { unread: 3 }), chat(boris, { trust: "changed" }), chat(vera)],
    servers: [{
      id: "s1", name: "Друзья", mine: true, owner: "me", invite: "abcd-efgh-jkmn", here: ["anna"], members: [me, anna, boris, vera],
      channels: [
        { id: "general", name: "общий", kind: "text", unread: 0, people: [] },
        { id: "room", name: "Гостиная", kind: "voice", unread: 1, people: [{ device: "da", user: "anna", live: true }] },
      ],
    }],
    call: null,
    incoming: null,
    elsewhere: null,
  };
  if (query.has("empty")) Object.assign(state, { chats: [], servers: [] });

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
  const processing = { input_gain_db: 0, echo_cancellation: true, noise: "neural", high_pass_hz: 80, gate: false, gate_auto: true, gate_threshold_db: -45, auto_gain: true, compressor: false, bass_db: 0, presence_db: 0, treble_db: 0 };
  let settings = {
    audio: { input: null, output: null, output_volume: 1, processing, custom_presets: [], push_to_talk: false },
    camera: null, quality: "P720F30", stream_sound: true, notify: true, notify_text: false, tray: true, start_hidden: true, auto_update: true, background: true, volumes: {}, stream_volumes: {},
  };
  const device = (id, name) => ({ id, name, is_default: true });
  const callWith = (more) => ({ user: null, server: "s1", channel: "room", title: "Гостиная", phase: "connected", since: now - 65000, muted: false, deafened: false, camera: false, stream: false, viewers: 0, people: [], ...more });
  const inCall = (who, more = {}) => ({ device: `d${who.id[0]}`, person: who, linked: true, failed: false, muted: false, camera: null, live: false, stream: null, watching: false, ...more });
  const change = (more) => { Object.assign(state, more); emit("event", { event: "state", data: structuredClone(state) }); };
  const changeCall = (more) => change({ call: state.call && { ...state.call, ...more } });

  const PAGE = 50;
  const answers = {
    start: () => ({ state, platform: query.get("os") ?? "linux", version: "0.1.0", visible: true, chat: query.get("chat"), update: { state: "none" } }),
    history: ({ chat, before }) => {
      const all = history[chat] ?? [];
      const end = before ?? all.length;
      const start = Math.max(0, end - PAGE);
      return { start, messages: all.slice(start, end) };
    },
    send: ({ chat, text }) => {
      if (text === "сбой") throw "Нет связи с сервером";
      const message = say("me", text, 0);
      (history[chat] ??= []).push(message);
      emit("event", { event: "message", data: { chat, message } });
    },
    add_contact: ({ login }) => {
      if (login !== "vera") throw "Такого человека нет";
      return "vera";
    },
    settings: () => structuredClone(settings),
    set_settings: (args) => { settings = args.settings; },
    sound: () => ({
      devices: { inputs: [device("mic", "Микрофон USB")], outputs: [device("out", "Наушники")], loopbacks: [device("loop", "Звук системы")] },
      presets: [{ value: processing, label: "Чистый голос", description: "Подходит почти всем" }, { value: { ...processing, noise: "maximum", gate: true }, label: "Шумное место", description: "Кафе, улица, вентилятор" }],
      noise: [{ value: "neural", label: "Нейросеть", description: "Убирает почти любой шум" }, { value: "maximum", label: "Максимум", description: "Для очень шумных мест" }],
      qualities: [{ value: "P720F30", label: "720p, 30 к/с" }, { value: "P1080F60", label: "1080p, 60 к/с" }],
    }),
    own_devices: () => [{ id: "d1", key: "", created: now, seen: now, current: true }, { id: "d2", key: "", created: now, seen: now, current: false }],
    autostart: () => false,
    background: () => false,
    video_sources: () => ({ screens: window.mock.screens ?? [{ id: "", name: "Экран или окно" }, { id: "2", name: "Второй экран" }], cameras: [{ id: "cam", name: "Камера" }], problem: null }),
    safety: () => ({ code: "12345 67890 12345 67890 12345 67890", devices: 1, trust: "changed" }),
    call: ({ user }) => change({ call: callWith({ user: state.chats.find((one) => one.id === user), server: null, channel: null, title: "Анна", phase: "calling", since: null }) }),
    join: () => change({ call: callWith({ people: [inCall(anna, { live: true }), inCall(boris, { linked: false, muted: true })] }) }),
    accept: () => change({ incoming: null, call: callWith({ user: anna, server: null, channel: null, title: "Анна", people: [inCall(anna)] }) }),
    resume: () => change({ elsewhere: null, call: callWith({ user: anna, server: null, channel: null, title: "Анна", people: [inCall(anna)] }) }),
    decline: () => change({ incoming: null }),
    leave: () => change({ call: null }),
    mute: ({ on }) => changeCall({ muted: on }),
    deafen: ({ on }) => changeCall({ deafened: on, muted: on }),
    camera: ({ device }) => changeCall({ camera: Boolean(device) }),
    stream: ({ request }) => changeCall({ stream: Boolean(request) }),
    watch: ({ on }) => changeCall({ people: state.call.people.map((one) => (one.device === "da" ? { ...one, watching: on, stream: on ? "v1" : null } : one)) }),
    server_code: () => "p2call1.test",
    renew_invite: () => "new1-new2-new3",
    check_update: () => ({ state: "none" }),
    sign_in: ({ password }) => { if (password !== "верный пароль") throw "Неверный логин или пароль"; change({ stage: "main" }); },
    set_server: ({ code }) => { if (!code.startsWith("p2call1.")) throw "Это не код подключения"; change({ stage: "login" }); },
  };

  let number = 0;
  function frame(width, height) {
    const chroma = (width / 2) * (height / 2);
    const data = new Uint8Array(16 + width * height + chroma * 2);
    new Uint32Array(data.buffer, 0, 4).set([++number, width, height, 0]);
    // Чистый зелёный: по нему видно, что плоскости цвета не перепутаны.
    data.fill(145, 16, 16 + width * height).fill(54, 16 + width * height, 16 + width * height + chroma).fill(34, 16 + width * height + chroma);
    return data.buffer;
  }

  const listeners = new Map();
  const emit = (name, payload) => listeners.get(name)?.forEach((listener) => listener({ payload }));
  window.mock = {
    calls: [], state, change, changeCall, emit, callWith, inCall, anna, say,
    event: (event, data) => emit("event", { event, data }),
    ready: () => Boolean(document.querySelector("#app")?.childElementCount),
  };
  window.__TAURI__ = {
    core: {
      async invoke(command, args) {
        await new Promise((resume) => setTimeout(resume, 5));
        if (command === "frame") return frame(320, 180);
        const { name, args: inner = {} } = args.ask;
        window.mock.calls.push([name, inner]);
        return structuredClone(answers[name]?.(inner) ?? null);
      },
    },
    event: { listen: async (name, listener) => { listeners.set(name, [...(listeners.get(name) ?? []), listener]); return () => {}; } },
  };
})();
