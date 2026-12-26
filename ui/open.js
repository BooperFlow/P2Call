// Жизнь без аккаунта: друзья по ссылке и рядом, резервная копия, свои узлы.

import { h, icon, tool } from "./dom.js";
import { lookPart } from "./faces.js";
import { app, ask, baseOf, copied, field, notice, please } from "./app.js";
import { button, confirmed, form, mediaPart, open, text } from "./dialogs.js";

/** Под этим именем жизнь без аккаунта стоит среди баз. */
export const OPEN = "~";
const WARNING = "Друзья хранятся только на этом устройстве. Без резервной копии потеря устройства означает потерю всех друзей.";

const life = () => baseOf(OPEN)?.open;

/** Перерисовывает часть окошка при каждой перемене, пока окошко открыто. */
function follow(dialog, draw) {
  document.addEventListener("state", draw);
  dialog.addEventListener("close", () => document.removeEventListener("state", draw));
  draw();
}

// ------------------------------------------------------------------ начало

const nameField = () => field("Как вас зовут", { maxLength: 40, autocapitalize: "words" });
const valueOf = (label) => label.querySelector("input").value;

/** Поля первого экрана «Без аккаунта». */
export function beginning(back) {
  const name = nameField();
  return {
    title: "Без аккаунта",
    about: "Нужно только имя: его увидят друзья. Ключ появится сам и останется на этом устройстве, зашифрованный.",
    fields: name,
    submit: () => ask("start_open", { name: valueOf(name) }),
    rest: [
      h("button.button", { type: "button", onclick: restore }, "Восстановить из копии"),
      h("button.button", { type: "button", onclick: back }, "Назад"),
      h("p.soft.small", WARNING),
    ],
  };
}

/** То же самое для тех, у кого уже есть база. */
export function begin() {
  const name = nameField();
  const known = app.state.bases.map((base) => base.me).find((me) => me.name && me.name !== me.username);
  if (known) name.querySelector("input").value = known.name;
  const dialog = form("Друзья без аккаунта", [
    h("p.soft", "Им не нужна база: они не узнают ни её адреса, ни вашего логина. С ними работают звонки, камера, стримы и чат."),
    name,
    h("p.soft.small", WARNING),
  ], "Начать", () => ask("start_open", { name: valueOf(name) }));
  dialog.querySelector(".actions").prepend(button("Восстановить из копии", () => { dialog.close(); restore(); }));
}

// ------------------------------------------------------------------ список

/** Друзья в списке слева. `item` рисует строку, `folding` — строку, под которой прячутся другие,
 *  `people` — уже готовые друзья. */
export function drawOpen(base, { item, folding, many, people }) {
  const { paused, meets, unsaved, backup } = base.open;
  if (paused) {
    return [h("section.group", !many && h("header", h("h2.grow", "Друзья без аккаунта"), tool("more", "Без аккаунта", openCard)), h("div.card", h("p", "Ваш ключ сейчас работает на другом устройстве, поэтому здесь друзья остановлены."),
      button("Продолжить здесь", () => please("take_key"), "main"))),
    h("section.group", people)];
  }
  const meet = (one) => (one.asks
    ? item(`${OPEN}/meet/${one.id}`, 1, () => meetCard(one.id), icon("people"), h("span.grow.cut", `Добавить: ${one.name}?`))
    : item(`${OPEN}/meet/${one.id}`, 0, () => meetCard(one.id), icon("clock"), h("span.grow.cut.soft", one.name ? `Ждём, что решит ${one.name}` : "Ждём ответа друга")));
  return [folding(`${OPEN}/people`, many ? "Друзья" : "Друзья без аккаунта", [...meets.map(meet), ...people], {
    amount: people.length || null,
    tools: [tool("plus", "Добавить друга", () => addFriend()), !many && tool("more", "Без аккаунта", openCard)],
  }),
  h("section.group",
    !base.chats.length && !meets.length && h("p.hint", "Отправьте другу одноразовую ссылку или найдите его рядом."),
    unsaved && base.chats.length > 0 && h("button.item.warm", { type: "button", data: { key: `${OPEN}/backup` }, onclick: backUp }, icon("shield"),
      h("span.grow.small", backup ? "Обновите резервную копию: друзья изменились" : "Сделайте резервную копию: друзья хранятся только здесь")))];
}

// ------------------------------------------------------------------ знакомство

/** Чёрное на белом в любой теме: иначе камеры код не читают. */
function code(rows) {
  const edge = 4;
  const cell = 6;
  const size = (rows.length + edge * 2) * cell;
  const canvas = h("canvas.qr", { width: size, height: size, role: "img", "aria-label": "QR-код со ссылкой" });
  const pen = canvas.getContext("2d");
  pen.fillStyle = "#ffffff";
  pen.fillRect(0, 0, size, size);
  pen.fillStyle = "#000000";
  rows.forEach((row, y) => [...row].forEach((mark, x) => mark === "1" && pen.fillRect((x + edge) * cell, (y + edge) * cell, cell, cell)));
  return canvas;
}

export function addFriend(given = "") {
  if (!life()) return notice("Сначала выберите имя в разделе «Без аккаунта»", true);
  document.querySelectorAll("dialog.friend").forEach((dialog) => dialog.close());
  const mine = h("div.stack");
  const link = text({ autocapitalize: "off", placeholder: "p2call:…", value: given, maxLength: 4000 });
  const problem = h("p.bad", { role: "alert", hidden: true });
  const use = async (value) => {
    problem.hidden = true;
    try {
      await ask("use_link", { link: value });
      dialog.close();
      notice("Ждём, пока друг подтвердит");
    } catch (error) {
      problem.textContent = String(error);
      problem.hidden = false;
    }
  };
  const invite = h("section", h("h3", "Позвать друга"), mine);
  const come = h("section", h("h3", "Прийти по ссылке друга"), h("form.stack", { onsubmit: (event) => { event.preventDefault(); use(link.value); } },
    h("label.field", "Ссылка", link), problem,
    h("div.actions", app.platform === "android" && button("Сканировать QR-код", () => scan((found) => { link.value = found; use(found); })), h("button.button", { type: "submit" }, "Добавить"))));
  const dialog = open("Добавить друга", [
    given ? [come, invite] : [invite, come],
    h("section", h("h3", "Друг рядом"), h("p.soft", "Если вы в одной сети, ссылка не нужна, и интернет тоже."),
      h("div.actions", button("Найти рядом", () => { dialog.close(); nearby(); }))),
  ]);
  dialog.classList.add("friend");

  const left = h("p.soft.small");
  const tick = () => {
    const now = life()?.link;
    const seconds = now ? Math.max(0, Math.round((now.until - Date.now()) / 1000)) : 0;
    left.textContent = `Ссылка сработает один раз. Действует ещё ${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}. Без вашего согласия по ней никого не добавят.`;
  };
  const timer = setInterval(tick, 1000);
  dialog.addEventListener("close", () => clearInterval(timer));
  let shown;
  follow(dialog, () => {
    const now = life()?.link ?? null;
    if (shown === (now?.text ?? "")) return;
    shown = now?.text ?? "";
    tick();
    mine.replaceChildren(...(now
      ? [code(now.qr), h("div.code.small", now.text), left, h("div.actions", button("Отозвать", () => please("drop_link")), button("Скопировать", () => copied(now.text), "main"))]
      : [h("p.soft", "Одноразовая ссылка на десять минут. Отправьте её другу или покажите QR-код."), h("div.actions", button("Создать ссылку", () => please("make_link"), "main"))]));
  });
}

/** Решение о знакомстве. Окошко закроется само, если решать стало нечего. */
export function meetCard(id) {
  const known = () => life()?.meets.find((one) => one.id === id);
  const one = known();
  if (!one) return;
  document.querySelectorAll("dialog.friend").forEach((dialog) => dialog.close());
  const decide = (yes) => async () => {
    dialog.close();
    await please("answer_meet", { id, yes });
  };
  const dialog = open(one.asks ? `Добавить: ${one.name}?` : "Знакомство", one.asks
    ? [
      h("p", one.near ? "Этот человек сейчас рядом, в вашей сети. Имя выбрано им самим." : "Этот человек пришёл по вашей ссылке. Имя выбрано им самим."),
      h("p.soft", "Сравните код голосом или при встрече: у вас обоих он должен быть один и тот же. Если коды разные, между вами кто-то встал."),
      h("div.code", one.code),
      h("p.soft.small", "Друг сможет звонить и писать вам. Связь прямая, поэтому вы увидите IP-адреса друг друга."),
      h("div.actions", button("Не добавлять", decide(false)), button("Добавить", decide(true), "main")),
    ]
    : [
      h("p.soft", one.name ? `Ждём, что ответит ${one.name}.` : "Друг ещё не ответил. Ему нужно быть в сети."),
      one.code && h("div.code", one.code),
      h("div.actions", !one.name && button("Отменить", decide(false)), button("Подождать", () => dialog.close(), "main")),
    ]);
  dialog.classList.add("friend");
  follow(dialog, () => {
    const now = known();
    if (!now || now.asks !== one.asks || now.name !== one.name) dialog.close();
  });
}

const asked = new Set();

/** О каждом знакомстве спрашивает сам, но один раз: дальше оно ждёт в списке. */
export function askAboutMeets() {
  for (const one of life()?.meets ?? []) {
    if (!one.asks || asked.has(one.id)) continue;
    asked.add(one.id);
    meetCard(one.id);
  }
}

function nearby() {
  const list = h("div.choices");
  const look = () => ask("look_near", { on: !document.hidden }).catch((error) => { notice(String(error), true); dialog.close(); });
  const dialog = open("Рядом", [
    h("p.soft", "Пока открыт этот экран, люди в вашей сети видят ваше имя. Пусть друг тоже откроет «Рядом»."),
    list,
  ], { onclose: () => { clearInterval(timer); please("look_near", { on: false }); } });
  dialog.classList.add("friend");
  look();
  const timer = setInterval(look, 2500);
  follow(dialog, () => {
    const near = life()?.near ?? [];
    list.replaceChildren(...(near.length
      ? near.map((one) => h("button.item", { type: "button", onclick: async () => { if (await please("meet_near", { id: one.id })) notice(`Знакомимся: ${one.name}`); } }, icon("people"), h("span.grow.cut", one.name), h("span.soft.small", "Познакомиться")))
      : [h("p.hint", { role: "status" }, "Пока никого не видно…")]));
  });
}

/** Мост с приложением на Android передаёт только текст. */
function packed(bytes) {
  let raw = "";
  for (let at = 0; at < bytes.length; at += 8192) raw += String.fromCharCode(...bytes.subarray(at, at + 8192));
  return btoa(raw);
}

/** Камера телефона: кадры уходят в приложение, а оно ищет на них QR-код. */
async function scan(done) {
  let stream;
  try {
    stream = await navigator.mediaDevices.getUserMedia({ video: { facingMode: "environment", width: { ideal: 1280 } } });
  } catch {
    return notice("Без доступа к камере код не прочитать. Вставьте ссылку вручную", true);
  }
  const video = h("video.scan", { muted: true, playsInline: true, srcObject: stream });
  const dialog = open("Наведите на QR-код", [video], { onclose: () => stream.getTracks().forEach((track) => track.stop()) });
  await video.play().catch(() => {});
  const canvas = h("canvas");
  const pen = canvas.getContext("2d", { willReadFrequently: true });
  while (dialog.isConnected) {
    const scale = Math.min(1, 600 / Math.max(video.videoWidth, video.videoHeight, 1));
    const [width, height] = [Math.floor(video.videoWidth * scale), Math.floor(video.videoHeight * scale)];
    if (width && height) {
      Object.assign(canvas, { width, height });
      pen.drawImage(video, 0, 0, width, height);
      const { data } = pen.getImageData(0, 0, width, height);
      const light = new Uint8Array(width * height);
      for (let at = 0; at < light.length; at++) light[at] = (data[at * 4] * 77 + data[at * 4 + 1] * 151 + data[at * 4 + 2] * 28) >> 8;
      const found = await ask("scan", { width, light: packed(light) }).catch(() => null);
      if (found && dialog.isConnected) {
        dialog.close();
        return done(found);
      }
    }
    await new Promise((resume) => setTimeout(resume, 120));
  }
}

// ------------------------------------------------------------------ копия

export function backUp() {
  const [password, again] = [text({ type: "password", autocomplete: "new-password" }), text({ type: "password", autocomplete: "new-password" })];
  form("Резервная копия", [
    h("p", WARNING),
    h("p.soft", "В файле будут ваш ключ и друзья, без переписки. Он зашифрован паролем: забытый пароль восстановить нельзя."),
    h("label.field", "Пароль для копии", password), h("label.field", "Пароль ещё раз", again),
  ], "Сохранить копию", async () => {
    if (password.value !== again.value) throw "Пароли не совпадают";
    const day = new Date();
    const two = (number) => String(number).padStart(2, "0");
    const saved = await ask("make_backup", { password: password.value, day: `${day.getFullYear()}-${two(day.getMonth() + 1)}-${two(day.getDate())}` });
    if (!saved) throw "Файл не сохранён";
    notice(`Копия сохранена: ${saved}`);
  });
}

export function restore() {
  const file = h("input", { type: "file", required: true });
  const password = text({ type: "password", autocomplete: "off" });
  form("Восстановить из копии", [
    h("label.field", "Файл копии", file), h("label.field", "Пароль от неё", password),
    h("p.soft.small", "Ключ заработает здесь. Если прежнее устройство ещё включено, на нём он остановится: одному ключу нельзя работать в двух местах."),
  ], "Восстановить", async () => {
    const [chosen] = file.files;
    if (!chosen || chosen.size > 4e6) throw "Это не резервная копия P2Call";
    const count = await ask("restore_backup", { file: packed(new Uint8Array(await chosen.arrayBuffer())), password: password.value });
    notice(`Готово. Друзей в копии: ${count}`);
  });
}

// ------------------------------------------------------------------ настройки

export function openCard() {
  const base = baseOf(OPEN);
  if (!base) return;
  const { open: now } = base;
  const name = text({ value: base.me.name, maxLength: 40 });
  const nodes = h("textarea", { rows: 5, value: now.nodes.map((node) => node.address).join("\n"), spellcheck: false, autocapitalize: "off", "aria-label": "Адреса узлов, по одному в строке" });
  const status = h("div.choices");
  const list = () => nodes.value.split("\n").map((line) => line.trim()).filter(Boolean);
  const setNodes = async (wanted) => {
    if (!(await please("set_nodes", { nodes: wanted }))) return;
    nodes.value = life().nodes.map((node) => node.address).join("\n");
    notice("Сохранено");
  };
  const forget = async () => {
    dialog.close();
    const about = now.unsaved || !now.backup ? "Свежей копии у вас нет: друзей придётся добавлять заново." : "Вернуть друзей можно будет только из резервной копии.";
    if (await confirmed("Удалить ключ и друзей?", `С этого устройства исчезнут ключ, друзья и переписка с ними. ${about}`, "Удалить")) please("forget_open");
  };
  const when = now.backup && new Date(now.backup).toLocaleDateString("ru", { day: "numeric", month: "long" });
  const looks = lookPart(OPEN, () => baseOf(OPEN)?.me, { open, button, text });
  const dialog = open("Без аккаунта", [
    looks.part,
    h("form.stack", { onsubmit: async (event) => { event.preventDefault(); if (await please("set_name", { base: OPEN, name: name.value })) notice("Сохранено"); } },
      h("label.field", "Как вас зовут", h("div.row", name, h("button.button", { type: "submit" }, "Сохранить")))),
    h("section", h("h3", "Резервная копия"), h("p", WARNING), h("p.soft", when ? `Последняя копия: ${when}.${now.unsaved ? " С тех пор друзья изменились." : ""}` : "Копии ещё нет."),
      h("div.actions", button("Восстановить из копии", () => { dialog.close(); restore(); }), button("Сделать копию", () => { dialog.close(); backUp(); }, "main"))),
    h("section", h("h3", "Публичные узлы"),
      h("p.soft", "Через них друзья находят друг друга. Узлы видят ваш IP-адрес и зашифрованные сигналы, но не имена, ключи и сообщения. Хватит и одного работающего, но лучше несколько."),
      status, h("details.stack", h("summary", "Изменить список"), nodes,
        h("div.actions", button("Вернуть обычные", () => setNodes([])), button("Сохранить узлы", () => setNodes(list()), "main")))),
    mediaPart(OPEN, () => dialog.close()),
    h("section", h("div.actions", button("Удалить ключ и друзей", forget, "danger"))),
  ], { onclose: looks.stop });
  follow(dialog, () => status.replaceChildren(...(life()?.nodes ?? []).map((node) =>
    h("div.row", h("span.grow.cut", node.address.replace("wss://", "")), h("span.small", { class: node.ready ? "soft" : "warm" }, node.ready ? "На связи" : "Не отвечает")))));
}

/** Приложение открыли ссылкой друга. */
export function invited(link) {
  if (!link) return;
  if (life()) return addFriend(link);
  notice("Чтобы прийти по ссылке друга, сначала выберите имя в разделе «Без аккаунта»");
  waitingLink = link;
}

let waitingLink = "";

/** Имя выбрано: пора вернуться к ссылке, с которой всё началось. */
export function continueInvite() {
  if (!waitingLink || !life()) return;
  const link = waitingLink;
  waitingLink = "";
  addFriend(link);
}

/** Удалить друга: место встречи исчезает, и дозвониться он больше не сможет. */
export async function forgetFriend(person) {
  if (await confirmed(`Удалить ${person.name}?`, "Написать и позвонить вам этот человек больше не сможет, а переписка с этого устройства исчезнет. Чтобы вернуть друга, нужно будет познакомиться заново.", "Удалить друга")) please("remove_contact", { base: OPEN, user: person.id });
}
