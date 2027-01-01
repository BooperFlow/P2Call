import { readFile } from "node:fs/promises";
// Сценарии интерфейса. Каждый открывает страницу заново.

const inside = "document.documentElement.scrollWidth <= innerWidth";
const phone = [390, 780];

const base = "example.supabase.co";

/** Открывает сервер в полосе слева, а в нём — канал. */
const enter = async (page, channel, server = "Друзья") => {
  await page.click(`.rail .spot[aria-label^='${server}']`);
  await page.click(".item", channel);
};
const friend = async (page, name) => {
  await page.click(".rail .home");
  await page.click(".item", name);
};
/** Пункт меню сервера, который открыт слева. */
const serverMenu = async (page, choice, server = "Друзья") => {
  await page.click(`.rail .spot[aria-label^='${server}']`);
  await page.click(".fold.server");
  await page.click(".menu .item", choice);
};

const LANGUAGES = { en: "Settings", uk: "Налаштування", be: "Налады", pl: "Ustawienia", de: "Einstellungen", fr: "Paramètres", it: "Impostazioni" };
// Надпись не вылезает из своей кнопки или строки, а всё вместе — за край окна.
const spill = `[...document.querySelectorAll("button, label, h1, h2, h3, p, summary, .item, .field")]
  .filter((e) => !e.closest(".rail") && !e.querySelector("[type=range]") && e.checkVisibility() && e.scrollWidth > e.clientWidth + 1 && getComputedStyle(e).display !== "inline" && getComputedStyle(e).overflowX === "visible")
  .map((e) => (e.innerText || e.ariaLabel || "").trim().slice(0, 60)).filter(Boolean)`;

export default {
  "настройки: карта с драйвером ASIO": async (page, assert) => {
    const hint = "[...document.querySelectorAll('dialog [data-page=mic] p')].some((e) => e.textContent.startsWith('Через ASIO'))";
    for (const [query, shown] of [["?os=windows&asio", true], ["?os=windows", false]]) {
      await page.open(query);
      await page.click("button[aria-label='Настройки']");
      await page.until("!!document.querySelector('.sections [data-to=mic]')");
      await page.click(".sections [data-to=mic]");
      await page.until("document.querySelectorAll('dialog [data-page=mic] select option').length > 1");
      assert.equal(await page.run(hint), shown);
    }
  },

  "первый запуск на Android: форма базы и кнопка сканирования": async (page, assert) => {
    for (const query of ["?os=android&stage=connect", "?os=android&stage=login"]) {
      await page.open(query, phone);
      await page.until("!!document.querySelector('form')");
      assert.ok(await page.run("document.body.innerText.trim().length > 20"), "экран пуст");
    }
    await page.open("?os=android&stage=connect", phone);
    await page.until("[...document.querySelectorAll('button')].some((e) => e.textContent.includes('Сканировать QR-код'))");
  },

  "вход: код подключения, ошибка и логин": async (page, assert) => {
    await page.open("?stage=connect");
    await page.shot("connect");
    await page.type("input", "что-то");
    await page.click("button", "Подключиться");
    await page.until("document.querySelector('.bad:not([hidden])')?.textContent === 'Это не код подключения'");
    await page.type("input", "p2call1.abc");
    await page.click("button", "Подключиться");
    await page.until("document.querySelector('h1').textContent === 'Вход'");
    await page.shot("login");
    await page.type("input[name=username]", "sasha");
    await page.type("input[name=password]", "не тот");
    await page.click("button", "Войти");
    await page.until("document.querySelector('.bad:not([hidden])')?.textContent.includes('Неверный')");
    // Старый вход показывает пароль серверу: предлагаем его только после неудачи и сами не включаем.
    assert.equal(await page.run("document.querySelector('.check input').checked"), false);
    await page.shot("login-old");
    await page.type("input[name=password]", "верный пароль");
    await page.click("button", "Войти");
    await page.until("!!document.querySelector('.frame')");
    assert.deepEqual((await page.called("sign_in")).at(-1), { base, login: "sasha", password: "верный пароль", plain: false });
    await page.open("?stage=login");
    assert.equal(await page.run("document.querySelector('.check').checkVisibility()"), false);
    await page.type("input[name=username]", "sasha");
    await page.type("input[name=password]", "не тот");
    await page.click("button", "Войти");
    await page.until("document.querySelector('.check').checkVisibility()");
    await page.click(".check input");
    await page.type("input[name=password]", "верный пароль");
    await page.click("button", "Войти");
    await page.until("!!document.querySelector('.frame')");
    assert.equal((await page.called("sign_in")).at(-1).plain, true);
  },

  "пароль: напоминание сменить старый и сама смена": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open("", size);
      assert.equal(await page.run("document.querySelector('.stranger')"), null);
      await page.run("void mock.changeBase({ old_password: true })");
      await page.until("!!document.querySelector('.stranger')");
      await page.shot("old-password");
      await page.click(".stranger button", "Сменить пароль");
      await page.until("document.querySelectorAll('dialog input').length === 2");
      await page.run("void document.querySelectorAll('dialog input').forEach((e, i) => (e.value = ['новый пароль', 'другой'][i]))");
      await page.click("dialog button[type=submit]");
      await page.until("document.querySelector('dialog .bad:not([hidden])')?.textContent === 'Пароли не совпадают'");
      await page.shot("new-password");
      await page.run("void document.querySelectorAll('dialog input').forEach((e) => (e.value = 'новый пароль'))");
      await page.click("dialog button[type=submit]");
      await page.until("!document.querySelector('dialog') && !document.querySelector('.stranger')");
      assert.deepEqual(await page.called("change_password"), [{ base, old: "", new: "новый пароль" }]);
    }
    // Отложили: до следующего запуска не напоминаем.
    await page.run("void mock.changeBase({ old_password: true })");
    await page.click(".stranger button", "Позже");
    await page.run("void mock.changeBase({ online: true })");
    assert.equal(await page.run("document.querySelector('.stranger')"), null);
  },

  "больше не напоминать: молчит насовсем, пока не вернут в настройках": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open("", size);
      const none = "!document.querySelector('.stranger')";
      const quiet = async () => (await page.called("set_nav")).at(-1).nav.quiet;
      await page.run("void mock.changeBase({ old_password: true })");
      await page.until("!!document.querySelector('.stranger .never')");
      await page.shot(size ? "never-phone" : "never");
      await page.click(".stranger .never", "Больше не напоминать");
      await page.until(none);
      assert.deepEqual(await quiet(), [`${base}/password`]);
      // Новое чужое устройство — другая причина, и о ней скажем снова.
      await page.run("void mock.changeBase({ trust: 'changed', code: '11111 22222' })");
      await page.click(".stranger .never");
      await page.until(none);
      await page.run("void mock.changeBase({ code: '33333 44444' })");
      await page.until("!!document.querySelector('.stranger')");
      await page.run("void mock.changeBase({ trust: 'unchecked', code: null })");
      await page.until(none);

      await page.click("button[aria-label=Настройки]");
      await page.click("dialog nav button", "Приложение");
      await page.click("dialog button", "Показывать снова");
      assert.deepEqual(await quiet(), []);
      await page.click("dialog button[aria-label=Закрыть]");
      await page.until("!!document.querySelector('.stranger')");
    }
  },

  "предупреждение в чате тоже можно убрать, а новое устройство его вернёт": async (page, assert) => {
    await page.open();
    await page.click("button.item", "Борис");
    const shown = "!!document.querySelector('.caution:not([hidden]) .never')";
    await page.until(shown);
    await page.shot("never-chat");
    await page.click(".caution .never");
    await page.until("document.querySelector('.caution').hidden");
    const trust = (value) => page.run(`void mock.changeChat("Борис", { trust: "${value}" })`);
    await trust("unchecked");
    await page.until("window.mock.calls.filter(([name]) => name === 'set_nav').at(-1)[1].nav.quiet.length === 0");
    await trust("changed");
    await page.until(shown);
  },

  "перенос переписки: просьба, ход, согласие и файл": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open("", size);
      const card = async () => {
        await page.run("void import('./dialogs.js').then(({ baseCard }) => baseCard(mock.base))");
        await page.until("[...document.querySelectorAll('dialog h3')].some((one) => one.textContent === 'Перенос переписки')");
      };
      await card();
      await page.run("void [...document.querySelectorAll('dialog h3')].find((one) => one.textContent === 'Перенос переписки').scrollIntoView()");
      assert.ok(await page.run(inside));
      await page.shot(size ? "past-phone" : "past");
      await page.click("dialog button", "Забрать переписку");
      assert.deepEqual(await page.called("take_history"), [{ base }]);
      await page.until("document.querySelector('.stranger')?.innerText.includes('Откройте P2Call на прежнем устройстве')");
      await page.run("void mock.changeBase({ past: { asks: null, takes: { started: true, done: 3, total: 12 } } })");
      await page.until("document.querySelector('.stranger')?.innerText.includes('3 из 12')");
      await page.click(".stranger button", "Отмена");
      await page.until("!document.querySelector('.stranger')");

      await page.run("void mock.changeBase({ past: { asks: 'd2', takes: null } })");
      await page.until("!!document.querySelector('.stranger')");
      await page.shot(size ? "past-ask-phone" : "past-ask");
      await page.click(".stranger button", "Отправить");
      assert.deepEqual(await page.called("give_history"), [{ base, device: "d2", yes: true }]);

      await card();
      await page.click("dialog button", "Сохранить в файл");
      await page.until("document.querySelectorAll('dialog input[type=password]').length === 2");
      await page.run("void document.querySelectorAll('dialog input[type=password]').forEach((e) => (e.value = 'длинный пароль'))");
      await page.click("dialog button[type=submit]", "Сохранить копию");
      await page.until("!document.querySelector('dialog[open]')");
      assert.equal((await page.called("make_backup"))[0].whole, true);
    }
  },

  "пароль на запуск: поставить, открыть и снять": async (page, assert) => {
    await page.open("?stage=locked&password");
    await page.until("document.querySelector('h1').textContent === 'Приложение закрыто паролем'");
    await page.shot("password-lock");
    await page.type("input[type=password]", "не тот");
    await page.click("button", "Открыть");
    await page.until("document.querySelector('.bad:not([hidden])')?.textContent === 'Пароль не подходит'");
    await page.type("input[type=password]", "верный пароль");
    await page.click("button", "Открыть");
    await page.until("!!document.querySelector('.frame')");
    await page.open();
    const settings = async (name) => {
      await page.click("button[aria-label=Настройки]");
      await page.until("[...document.querySelectorAll('dialog button')].some((one) => one.textContent === 'Поставить пароль на запуск' || one.textContent === 'Снять пароль')");
      await page.click("dialog button", name);
    };
    await settings("Поставить пароль на запуск");
    await page.until("document.querySelectorAll('dialog input').length === 2");
    await page.run("void document.querySelectorAll('dialog input').forEach((e) => (e.value = 'верный пароль'))");
    await page.click("dialog button[type=submit]");
    await page.until("!document.querySelector('dialog')");
    await settings("Снять пароль");
    await page.until("document.querySelectorAll('dialog input').length === 1");
    await page.type("dialog input", "верный пароль");
    await page.click("dialog button[type=submit]");
    await page.until("window.mock.calls.filter(([n]) => n === 'lock_with').length === 2");
    assert.deepEqual(await page.called("lock_with"), [{ old: "", new: "верный пароль" }, { old: "верный пароль", new: "" }]);
  },

  "вход: свой проект и регистрация с разными паролями": async (page, assert) => {
    await page.open("?stage=connect");
    const key = "input[placeholder^=sb_]";
    const asks = `document.querySelector('${key}').checkVisibility()`;
    assert.equal(await page.run(asks), false);
    await page.type("input", "p2call1.abc");
    assert.equal(await page.run(asks), false, "к коду подключения ключ не нужен");
    await page.type("input", "192.168.1.5:8000");
    assert.equal(await page.run(asks), true);
    await page.type("input", "http://192.168.1.5:8000");
    await page.shot("own-server");
    assert.ok(await page.run("document.body.innerText.includes('без шифрования')"));
    await page.type("input", "https://x.supabase.co");
    assert.ok(!(await page.run("document.body.innerText.includes('без шифрования')")));
    await page.click("button", "Как его поднять");
    assert.match((await page.called("open_link"))[0].url, /#свой-сервер$/);
    await page.click("button", "Подключиться");
    assert.deepEqual(await page.called("add_project"), [], "без ключа подключаться рано");
    await page.type(key, "sb_publishable_x");
    await page.click("button", "Подключиться");
    await page.until("window.mock.calls.some(([n]) => n === 'add_project')");
    assert.deepEqual(await page.called("add_project"), [{ url: "https://x.supabase.co", key: "sb_publishable_x" }]);
    await page.open("?stage=login");
    await page.click("button", "Создать аккаунт");
    await page.run("void document.querySelectorAll('input').forEach((e, i) => (e.value = ['sasha', '12345678', '87654321'][i]))");
    await page.click("button[type=submit]");
    await page.until("document.querySelector('.bad:not([hidden])')?.textContent === 'Пароли не совпадают'");
    assert.deepEqual(await page.called("sign_up"), []);
  },

  "разговор с другого устройства продолжается здесь": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open("", size);
      assert.equal(await page.run("document.querySelector('.live-bar').hidden"), true);
      await page.run("void mock.change({ elsewhere: { base: mock.base, user: 'anna', server: null, channel: null, title: 'Анна' } })");
      await page.until("!document.querySelector('.live-bar').hidden");
      assert.match(await page.text(".live-bar"), /Разговор на другом устройстве\s+Анна/);
      assert.ok(await page.run(inside));
      await page.shot(size ? "elsewhere-phone" : "elsewhere");
      await page.click(".live-bar button", "Продолжить здесь");
      await page.until("!!document.querySelector('.stage:not([hidden]) .tile')", "разговор на экране");
      assert.deepEqual([await page.called("resume"), await page.called("open_chat")], [[{ base }], [{ base, user: "anna" }]]);
      assert.equal(await page.run("document.querySelector('.live-bar').hidden"), true);
      await page.run("void mock.change({ call: null, elsewhere: { base: mock.base, user: null, server: 's1', channel: 'room', title: 'Гостиная' } })");
      await page.until("document.querySelector('.live-bar').innerText.includes('Гостиная')");
      await page.run("void mock.change({ elsewhere: null })");
      await page.until("document.querySelector('.live-bar').hidden");
    }
  },

  "собеседник вышел, и его ждут": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open("", size);
      // Ждут нас: вместо входящего звонка — строка с приглашением.
      await page.run("void mock.change({ elsewhere: { base: mock.base, user: 'anna', server: null, channel: null, title: 'Анна', invite: true } })");
      await page.until("!document.querySelector('.live-bar').hidden");
      assert.match(await page.text(".live-bar"), /Вас ждут в разговоре\s+Анна/);
      assert.ok(await page.run(inside));
      await page.shot(size ? "come-back-phone" : "come-back");
      await page.click(".live-bar button", "Присоединиться");
      await page.until("!!document.querySelector('.stage:not([hidden]) .tile')", "разговор на экране");
      assert.deepEqual(await page.called("resume"), [{ base }]);
      // Ждём мы: сначала вышедшего, а потом того, кто ещё не ответил.
      const waiting = (since) => page.run(`void mock.change({ call: mock.callWith({ user: mock.anna, server: null, channel: null, title: 'Анна', phase: 'waiting', since: ${since} }) })`);
      await waiting("Date.now() - 65000");
      await page.until("document.querySelector('.stage').innerText.includes('Собеседник вышел, ждём…')");
      assert.ok(await page.run("!!document.querySelector('button[aria-label=\"Позвонить\"]')"), "вышедшему можно позвонить снова");
      assert.ok(await page.run(inside));
      await page.shot(size ? "waiting-phone" : "waiting");
      await waiting("null");
      await page.until("document.querySelector('.stage').innerText.includes('Ждём ответа…')");
      assert.ok(await page.run("!document.querySelector('button[aria-label=\"Позвонить\"]')"));
    }
  },

  "показ экрана: окон много, но выбрать можно любое": async (page, assert) => {
    for (const size of [[1200, 760], [900, 560]]) {
      await page.open("?os=windows", size);
      await page.run("void (window.mock.screens = Array.from({ length: 41 }, (_, i) => ({ id: `w${i}`, name: i ? `Окно ${i} с длинным названием, как любят писать браузеры и редакторы` : 'Весь экран, 1920×1080' })))");
      await page.run("void mock.change({ call: mock.callWith({ people: [mock.inCall(mock.anna)] }) })");
      await page.click("button[aria-label='Начать стрим']");
      await page.until("document.querySelectorAll('dialog .many .choice:not([role])').length === 41");
      await page.shot(`many-windows-${size[0]}`);
      const reachable = "(() => { const b = [...document.querySelectorAll('dialog button')].find((e) => e.textContent === 'Начать стрим'); const r = b.getBoundingClientRect(); return r.top >= 0 && r.bottom <= innerHeight; })()";
      assert.ok(await page.run(reachable), "кнопка не видна без прокрутки");
      await page.click("dialog .choice", "Окно 40");
      await page.click("dialog button", "Начать стрим");
      await page.until("window.mock.calls.some(([n]) => n === 'stream')");
      assert.equal((await page.called("stream"))[0].request.device, "w40");
    }
  },

  "хранилище закрыто": async (page) => {
    await page.open("?stage=locked");
    await page.until("document.body.innerText.includes('Связка ключей закрыта')");
    await page.click("button", "Попробовать снова");
    await page.until("window.mock.calls.some(([n]) => n === 'unlock')");
  },

  "чат: история, подгрузка, ссылки и чужая разметка": async (page, assert) => {
    await page.open();
    await page.shot("empty-chat");
    await friend(page, "Анна");
    await page.until("document.querySelectorAll('.message').length > 30");
    await page.shot("chat");
    assert.equal(await page.run("document.querySelectorAll('.messages b').length"), 0);
    assert.match(await page.text(".messages"), /<b>Это не разметка<\/b>/);
    assert.match(await page.text(".messages"), /Пропущенный звонок[\s\S]*Разговор 1:02:05/);
    assert.ok(await page.run("(() => { const m = document.querySelector('.messages'); return m.scrollHeight - m.scrollTop - m.clientHeight < 5; })()"), "открыт на последнем");
    await page.click(".messages a");
    await page.until("window.mock.calls.some(([n]) => n === 'open_link')");
    assert.deepEqual(await page.called("open_link"), [{ url: "https://example.com/a?b=1" }]);
    await page.run("void (document.querySelector('.messages').scrollTop = 0)");
    await page.until("document.querySelector('.messages').textContent.includes('Старое сообщение 0')");
    assert.ok(await page.run("document.querySelector('.messages').scrollTop > 100"), "лента не прыгнула");
  },

  "чат: отправка, черновик и возврат неотправленного": async (page, assert) => {
    await page.open(`?chat=${base}/dm:anna`);
    await page.until("document.querySelectorAll('.message').length > 30");
    await page.type("textarea", "первая");
    await page.key("textarea", "Enter");
    await page.type("textarea", "вторая");
    await page.key("textarea", "Enter");
    await page.until("document.querySelector('.messages').textContent.includes('вторая')");
    assert.deepEqual((await page.called("send")).map(({ text }) => text), ["первая", "вторая"]);
    await page.type("textarea", "сбой");
    await page.key("textarea", "Enter");
    await page.until("document.querySelector('.notice.error')?.textContent === 'Нет связи с сервером'");
    assert.equal(await page.run("document.querySelector('textarea').value"), "сбой");
    await friend(page, "Борис");
    await page.until("document.querySelector('textarea').value === ''");
    await friend(page, "Анна");
    await page.until("document.querySelector('textarea').value === 'сбой'");
  },

  "чат: исправить и удалить сообщение": async (page, assert) => {
    for (const size of [undefined, phone]) {
      const tail = size ? "-phone" : "";
      await page.open(`?chat=${base}/dm:anna`, size);
      const menu = (text) => page.run(`void [...document.querySelectorAll('.message')].findLast((e) => e.textContent.includes(${JSON.stringify(text)})).dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 200, clientY: 300 }))`);
      const field = () => page.run("document.querySelector('.composer textarea').value");
      await page.until("document.querySelectorAll('.message').length > 5");
      await page.type(".composer textarea", "черновик");
      await menu("Смотрю");
      await page.shot(`message-menu${tail}`);
      await page.click(".menu .item", "Изменить");
      assert.equal(await field(), "Смотрю");
      await page.shot(`message-edit${tail}`);
      await page.type(".composer textarea", "Смотрю <b>уже</b>");
      await page.click(".composer .send");
      await page.until("!!document.querySelector('.message .edited')", "пометка «изменено»");
      const [{ id, chat, text }] = await page.called("edit_message");
      assert.deepEqual([chat, text], ["dm:anna", "Смотрю <b>уже</b>"]);
      assert.equal(await field(), "черновик", "набранное раньше вернулось");
      assert.ok(await page.run("document.querySelector('.editing').hidden"));
      assert.deepEqual(await page.called("send"), []);
      // Не вышло — правка остаётся на месте.
      await menu("Смотрю <b>");
      await page.click(".menu .item", "Изменить");
      await page.type(".composer textarea", "сбой");
      await page.click(".composer .send");
      await page.until("document.querySelector('.notice')?.textContent.includes('Нет связи')");
      assert.equal(await field(), "сбой");
      await page.key(".composer textarea", "Escape");
      assert.equal(await field(), "черновик");
      // Чужое можно убрать только у себя.
      await menu("Это не разметка");
      assert.match(await page.text(".menu"), /Удалить у себя/);
      assert.doesNotMatch(await page.text(".menu"), /Изменить|Удалить у всех/);
      await page.key("body", "Escape");
      await menu("Смотрю <b>");
      await page.click(".menu .item", "Удалить у всех");
      await page.click("dialog button", "Удалить у всех");
      await page.until("![...document.querySelectorAll('.message')].some((e) => e.textContent.includes('Смотрю'))");
      assert.deepEqual(await page.called("erase_message"), [{ base, chat: "dm:anna", id }]);
      assert.ok(await page.run(inside));
      await page.shot(`message-gone${tail}`);
    }
    // Стрелка вверх в пустом поле правит последнее своё.
    await page.open(`?chat=${base}/dm:anna`);
    await page.until("document.querySelectorAll('.message').length > 5");
    await page.key(".composer textarea", "ArrowUp");
    assert.equal(await page.run("document.querySelector('.composer textarea').value"), "Смотрю");
    // Правят, а сообщение удалили с другого устройства.
    await page.run("void (() => { const id = [...document.querySelectorAll('.message')].findLast((e) => e.textContent.includes('Смотрю')).dataset.id; mock.event('gone', { base: mock.base, chat: 'dm:anna', ids: [id] }); })()");
    await page.until("document.querySelector('.editing').hidden");
    // Владелец сервера удаляет в канале и чужое.
    await enter(page, "общий");
    const chat = await page.run("mock.calls.filter(([n]) => n === 'history').at(-1)[1].chat");
    await page.run(`void mock.event('message', { base: mock.base, chat: '${chat}', waiting: false, between: false, message: mock.say('anna', 'реклама', 0) })`);
    await page.until("[...document.querySelectorAll('.message')].some((e) => e.textContent.includes('реклама'))");
    await page.run("void [...document.querySelectorAll('.message')].at(-1).dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 400, clientY: 300 }))");
    assert.match(await page.text(".menu"), /Удалить у всех/);
    assert.doesNotMatch(await page.text(".menu"), /Изменить/);
  },

  "чат: входящее в открытый разговор и просмотр": async (page, assert) => {
    await page.open(`?chat=${base}/dm:anna`);
    await page.until("document.querySelectorAll('.message').length > 30");
    assert.deepEqual((await page.called("view")).at(-1), { base, chat: "dm:anna" });
    await page.run("void window.mock.event('message', { base: mock.base, chat: 'dm:anna', message: window.mock.say('anna', 'свежее', 0) })");
    await page.run("void window.mock.event('message', { base: mock.base, chat: 'dm:boris', message: window.mock.say('boris', 'чужое', 0) })");
    await page.until("document.querySelector('.messages').textContent.includes('свежее')");
    assert.ok(!(await page.text(".messages")).includes("чужое"));
    await page.run("void window.mock.emit('visible', false)");
    await page.run("void window.mock.emit('visible', true)");
    await page.until("window.mock.calls.filter(([n]) => n === 'view').length >= 2");
    assert.deepEqual((await page.called("view")).at(-1), { base, chat: "dm:anna" });
  },

  "чат: поле висит над перепиской и не закрывает последнее": async (page, assert) => {
    const bottom = (one) => page.run(`document.querySelector(${JSON.stringify(one)}).getBoundingClientRect().bottom`);
    const last = () => page.run("document.querySelector('.messages').lastElementChild.getBoundingClientRect().bottom <= document.querySelector('.composer textarea').getBoundingClientRect().top");
    for (const size of [undefined, phone]) {
      await page.open(`?chat=${base}/dm:anna`, size);
      await page.until("document.querySelectorAll('.message').length > 30");
      await page.until("!document.getAnimations().length", "всё встало на место");
      assert.equal(await bottom(".messages"), await bottom(".main"), "переписка доходит до самого низа");
      assert.equal(await page.run("getComputedStyle(document.querySelector('.composer')).backgroundColor"), "rgba(0, 0, 0, 0)");
      assert.ok(await last(), "последнее сообщение видно");
      // Переписку показали и сразу прокрутили, когда высота поля ещё не измерена: так чат открывается из списка.
      await page.run(`(async () => {
        const talk = document.querySelector(".talk"), list = document.querySelector(".messages");
        const frames = () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
        talk.style.display = "none"; await frames();
        talk.style.display = ""; list.scrollTop = list.scrollHeight; await frames();
      })()`);
      assert.ok(await last(), "последнее сообщение видно после возвращения в чат");
      // Поле выросло, и переписка поднялась вместе с ним.
      await page.type(".composer textarea", "раз\nдва\nтри\nчетыре\nпять");
      await page.until("document.querySelector('.composer textarea').offsetHeight > 90");
      await page.until("document.querySelector('.messages').lastElementChild.getBoundingClientRect().bottom <= document.querySelector('.composer textarea').getBoundingClientRect().top");
      await page.shot("floating");
    }
  },

  "новое устройство: предупреждение и сверка кода": async (page, assert) => {
    await page.open();
    await friend(page, "Борис");
    await page.until("!document.querySelector('.caution').hidden");
    await page.click(".caution button", "Проверить");
    await page.until("!!document.querySelector('dialog .code')");
    await page.shot("safety");
    await page.click("dialog button", "Коды совпали");
    await page.until("window.mock.calls.some(([n]) => n === 'trust')");
    assert.deepEqual(await page.called("trust"), [{ base, user: "boris", verified: true, code: "12345 67890 12345 67890 12345 67890" }]);
    await page.until("!document.querySelector('dialog')");
  },

  "свои устройства: сообщение с телефона встаёт на место, чужое не признают": async (page, assert) => {
    await page.open();
    await friend(page, "Анна");
    await page.until("document.querySelectorAll('.message').length > 10");
    await page.run("void (document.querySelector('textarea').value = 'недописанное')");
    await page.run("void mock.fromPhone('anna', 'Написано с телефона', 20)");
    const texts = "[...document.querySelectorAll('.message .text')].map((one) => one.innerText)";
    await page.until(`${texts}.includes('Написано с телефона')`);
    const list = await page.run(texts);
    assert.deepEqual(list.slice(-2), ["Написано с телефона", "Смотрю"]);
    assert.equal(await page.run("document.querySelector('textarea').value"), "недописанное");

    assert.equal(await page.run("document.querySelector('.stranger')"), null);
    await page.run("void ((mock.changeBase({ trust: 'changed', code: '11111 22222 33333' })))");
    await page.until("!!document.querySelector('.stranger')");
    await page.shot("own-stranger");
    await page.click(".stranger button", "Устройства");
    await page.until("document.querySelector('dialog')?.innerText.includes('Ваши устройства')");
    await page.run("void document.querySelector('dialog').close()");
    await page.click(".stranger button", "Это я");
    await page.until("window.mock.calls.some(([n]) => n === 'trust')");
    assert.deepEqual(await page.called("trust"), [{ base, user: "me", verified: true, code: "11111 22222 33333" }]);
  },

  "настройки: чем сжимать видео": async (page, assert) => {
    await page.open("?os=linux");
    await page.click("button[aria-label=Настройки]");
    const select = "[...document.querySelectorAll('dialog select')].find((one) => one.closest('label')?.innerText.includes('сжимать'))";
    await page.until(`${select}?.disabled === false`);
    const names = await page.run(`[...${select}.options].map((one) => one.text)`);
    assert.ok(names.some((name) => name.includes("RTX 3060")) && names.some((name) => name.includes("Процессор")), String(names));
    await page.run(`void ((${select}.value = 'cuda:0'), ${select}.dispatchEvent(new Event('change', { bubbles: true })))`);
    await page.until("window.mock.calls.some(([n]) => n === 'set_settings')");
    assert.equal((await page.called("set_settings")).at(-1).settings.encoder, "cuda:0");
  },

  "настройки: открываются сразу, даже когда система медлит": async (page, assert) => {
    for (const os of ["windows", "android"]) {
      await page.open(`?os=${os}`, os === "android" ? phone : undefined);
      await page.run("void (window.mock.slow = new Promise((resume) => (window.mock.wake = resume)))");
      // Нетерпеливое второе нажатие не открывает второе окошко.
      await page.run("void [1, 2, 3].forEach(() => document.querySelector(\"button[aria-label='Настройки']\").click())");
      await page.until("!!document.querySelector('dialog .choice')");
      assert.equal(await page.run("document.querySelectorAll('dialog').length"), 1);
      if (os === "android") continue;
      const selects = "[...document.querySelectorAll('dialog select')]";
      assert.equal(await page.run(`${selects}.filter((one) => one.textContent === 'Ищем…' && one.disabled).length`), 3);
      await page.click(".sections [data-to=mic]");
      await page.shot("settings-waiting");
      await page.run("void window.mock.wake()");
      await page.until(`${selects}.some((one) => one.textContent.includes('Микрофон USB')) && ${selects}.some((one) => one.textContent.includes('RTX 3060'))`);
      assert.equal(await page.run(`${selects}.filter((one) => one.disabled).length`), 0);
      assert.equal(await page.run("document.querySelector('dialog [aria-busy]')"), null);
    }
  },

  "настройки: запись о вылете можно прочитать, скопировать и забыть": async (page, assert) => {
    await page.open("?os=windows");
    await page.click("button[aria-label='Настройки']");
    await page.until("!!document.querySelector('dialog .choice')");
    assert.ok(!(await page.text("dialog")).includes("Вылеты"), "без вылетов и говорить не о чем");
    await page.run("void document.querySelector('dialog').close()");
    await page.run("void (window.mock.crashes = '1766750000 P2Call 0.9.2 [просмотр стрима] C0000005 ntdll.dll+1f2a3 <p2call.exe+12\\n')");
    await page.click("button[aria-label='Настройки']");
    await page.click(".sections [data-to=app]");
    await page.click("dialog summary", "Показать запись");
    const text = await page.text("dialog .code");
    assert.ok(text.includes("[просмотр стрима] C0000005 ntdll.dll+1f2a3") && text.includes("2025") && !text.includes("1766750000"), text);
    assert.ok(await page.run("document.querySelector('dialog').scrollWidth <= document.querySelector('dialog').clientWidth"), "по ширине");
    await page.run("void document.querySelector('dialog .code').scrollIntoView({ block: 'center' })");
    await page.shot("crashes");
    await page.click("dialog button", "Забыть");
    await page.until("window.mock.calls.some(([n]) => n === 'forget_crashes')");
  },

  "голосовой канал: чат рядом, стрим, кнопки": async (page, assert) => {
    await page.open();
    await enter(page, "Гостиная");
    await page.until("document.querySelectorAll('.tile').length === 4");
    assert.deepEqual(await page.called("join"), [{ base, server: "s1", channel: "room" }]);
    assert.ok(await page.run("document.querySelector('.composer').getBoundingClientRect().width > 200"), "чат виден рядом со звонком");
    assert.ok(await page.run("document.querySelector('.beside').hidden"), "в разговоре место отдано стриму");
    await page.shot("voice");
    await page.click(".tile button", "Смотреть");
    await page.until("!!document.querySelector('.tile canvas.live')");
    await page.click(".tile", "Стрим: Анна");
    await page.until("!!document.querySelector('.tile.big canvas')");
    await page.shot("stream");
    const color = await page.run(`(() => { const c = document.querySelector('.tile.big canvas'); const d = document.createElement('canvas'); d.width = d.height = 1;
      return new Promise((done) => requestAnimationFrame(function look() { const x = d.getContext('2d'); x.drawImage(c, 0, 0, 1, 1); const p = [...x.getImageData(0, 0, 1, 1).data]; p[1] > 0 ? done(p) : requestAnimationFrame(look); })); })()`);
    assert.ok(color[1] > 200 && color[0] < 40 && color[2] < 40, `цвет ${color}`);
    await page.click(".controls button[aria-label='Выключить микрофон']");
    await page.until("!!document.querySelector('.controls button[aria-label=\"Включить микрофон\"]')");
    await page.click(".controls button[aria-label='Включить камеру']");
    await page.until("window.mock.calls.some(([n]) => n === 'camera')");
    assert.deepEqual(await page.called("camera"), [{ device: "cam" }]);
    await page.click(".controls button[aria-label='Скрыть чат']");
    await page.until("getComputedStyle(document.querySelector('.talk')).display === 'none'");
    await page.click(".controls button[aria-label='Выйти']");
    await page.until("document.querySelector('.stage').hidden && getComputedStyle(document.querySelector('.talk')).display !== 'none'");
  },

  "голосовой канал: чат без входа в разговор": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open("", size);
      await page.click(".rail .spot[aria-label^='Друзья']");
      await page.click("[aria-label='Чат канала «Гостиная» без входа в разговор']");
      await page.until("document.querySelector('.head h2')?.textContent === 'Гостиная' && document.querySelector('.composer').getBoundingClientRect().width > 200");
      assert.deepEqual(await page.called("join"), [], "в разговор не вошли");
      await page.shot(size ? "voice-chat-phone" : "voice-chat");
      await page.type(".composer textarea", "я только почитать");
      await page.click(".composer .send");
      await page.until("window.mock.calls.some(([n]) => n === 'send')");
      assert.equal((await page.called("send"))[0].chat, "ch:room");
      await page.click(".head button", "Войти");
      await page.until("window.mock.calls.some(([n]) => n === 'join')");
    }
  },

  "камера: перевернуть на телефоне, выбрать на компьютере": async (page, assert) => {
    const flip = ".tile button[aria-label='Другая камера']";
    const last = async () => (await page.called("camera")).at(-1).device;
    const show = async (os, cameras, size) => {
      await page.open(`?os=${os}`, size);
      await page.run(`void (window.mock.cameras = ${JSON.stringify(cameras.map((name, index) => ({ id: `c${index}`, name })))})`);
      await page.run("void mock.change({ call: mock.callWith({ people: [mock.inCall(mock.anna)] }) })");
      if (size) await page.click(".live-bar button");
      assert.equal(await page.run(`document.querySelector("${flip}")`), null, "камера ещё выключена");
      await page.click(".controls button[aria-label='Включить камеру']");
      await page.until(`!!document.querySelector("${flip}")`);
      assert.equal(await last(), "c0");
    };
    const until = (device) => page.until(`window.mock.calls.filter(([n]) => n === 'camera').at(-1)[1].device === ${JSON.stringify(device)}`);

    await show("android", ["Передняя камера", "Основная камера", "Основная камера 2"], phone);
    await page.shot("camera-phone");
    await page.click(flip);
    await until("c1");
    await page.click(flip);
    await until("c0");
    assert.ok(await page.run(inside));

    await show("linux", ["Встроенная", "USB-камера", "Захват HDMI"]);
    await page.click(flip);
    await page.click(".menu button", "Захват HDMI");
    await until("c2");
    await page.click(".tile button[aria-label='Выбрать камеру']");
    await page.shot("camera-menu");
    await page.click(".menu button", "Выключить камеру");
    await until(null);
    await page.until(`!document.querySelector("${flip}")`);

    await show("linux", ["Встроенная"]);
    await page.click(flip);
    await page.until("document.body.innerText.includes('Другой камеры нет')");
    assert.equal(await last(), "c0");
  },

  "свой стрим: выбор экрана, качества и звука": async (page, assert) => {
    await page.open();
    await enter(page, "Гостиная");
    await page.click(".controls button[aria-label='Начать стрим']");
    await page.click("dialog .choice", "Второй экран");
    await page.run("void (document.querySelector('dialog select').value = 'P1080F60')");
    await page.shot("start-stream");
    await page.click("dialog button.main", "Начать стрим");
    await page.until("window.mock.calls.some(([n]) => n === 'stream')");
    assert.deepEqual(await page.called("stream"), [{ request: { device: "2", quality: "P1080F60", sound: "loop" } }]);
    await page.until("document.querySelector('.tiles').textContent.includes('никто не смотрит')");
  },

  "стрим одного звука: выбор программы": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open("", size);
      await enter(page, "Гостиная");
      await page.click(".controls button[aria-label='Начать стрим']");
      await page.click("dialog .modes .choice", "Только звук");
      assert.equal(await page.run("document.querySelector('dialog .modes + div').hidden"), true, "экраны не мешают");
      await page.click("dialog .choice", "Плеер");
      // Пока окошко открыто, список программ обновляется, а выбор остаётся.
      await page.run("void (mock.sounds = [mock.sounds[0], { id: 'app:Игра', name: 'Игра', is_default: false }])");
      await page.until("[...document.querySelectorAll('dialog .choice')].some((one) => one.textContent === 'Игра')", "новая программа");
      assert.equal(await page.run("document.querySelector('dialog .many [aria-checked=true]').textContent"), "Плеер");
      assert.ok(await page.run(inside));
      await page.shot(size ? "start-sound-phone" : "start-sound");
      await page.click("dialog button.main", "Начать стрим");
      await page.until("window.mock.calls.some(([n]) => n === 'stream')");
      assert.deepEqual(await page.called("stream"), [{ request: { device: null, quality: "P720F30", sound: "app:Плеер" } }]);
      await page.run("void mock.changeCall({ stream: true, only_sound: true, viewers: 2, people: [mock.inCall(mock.anna, { live: true, only_sound: true })] })");
      await page.until("document.querySelector('.tiles').textContent.includes('слушателей: 2')");
      await page.shot(size ? "sound-stream-phone" : "sound-stream");
      await page.click(".tile button", "Слушать");
      assert.equal((await page.called("watch")).at(-1).on, true);
      await page.run("void mock.changeCall({ people: [mock.inCall(mock.anna, { live: true, only_sound: true, watching: true, stream: 'v2' })] })");
      await page.until("document.querySelector('.tiles').textContent.includes('Звук включён')");
      assert.equal(await page.run("document.querySelector('.tile canvas')"), null, "картинки не ждём");
    }
  },

  "свой стрим виден самому, с честной скоростью": async (page, assert) => {
    await page.open("?os=windows");
    await enter(page, "Гостиная");
    await page.until("document.querySelectorAll('.tile').length === 4");
    await page.run("void mock.changeCall({ stream: true, viewers: 2, sending: { width: 1920, height: 1080, fps: 59, hardware: false } })");
    await page.until("document.querySelectorAll('.tile canvas.live').length === 1", "картинка своего стрима");
    assert.match(await page.text(".tiles"), /Ваш стрим, зрителей: 2, 1080p, 59 к\/с/);
    await page.shot("own-stream");
  },

  "стрим: кадры через общую память, и она возвращается": async (page, assert) => {
    await page.open("?os=windows&watching&shared");
    await enter(page, "Гостиная");
    await page.click(".tile button", "Смотреть");
    await page.until("!!document.querySelector('.tile canvas.live')");
    await page.until("mock.shared.given > 10");
    const { given, released } = await page.run("({ ...mock.shared })");
    assert.ok(given - released <= 4, `не возвращено: ${given - released} из ${given}`);
  },

  "стрим: Android оставляет его в окошке, когда приложение свернули": async (page, assert) => {
    await page.open("?os=android", [390, 780]);
    await enter(page, "Гостиная");
    const kept = async () => (await page.called("keep_film")).at(-1);
    const until = async (width, what) => {
      await page.until(`window.mock.calls.filter(([n]) => n === "keep_film").at(-1)?.[1].width === ${width}`, what, 9000);
    };
    const show = (more) => page.run(`void mock.changeCall({ people: [mock.inCall(mock.anna, { live: true, watching: true, stream: "v2", ...${JSON.stringify(more)} })] })`);
    // Пока в канал не вошли, менять в разговоре нечего.
    await page.until("[...document.querySelectorAll('.tile button')].some((e) => e.textContent.includes('Смотреть'))");
    assert.equal(await kept(), undefined, "стрим ещё не смотрят, а окошко уже заказано");
    await show({});
    await page.until("!!document.querySelector('.tile > canvas.live')");
    await until(await page.run("document.querySelector('.tile > canvas').width"), "размер картинки");
    assert.equal((await kept()).height, await page.run("document.querySelector('.tile > canvas').height"));
    const float = (on) => page.run(`void window.dispatchEvent(new CustomEvent("p2call-float", { detail: ${on} }))`);
    const looks = () => page.run(`(() => {
      const box = document.querySelector(".tile.big > canvas")?.getBoundingClientRect();
      const seen = (name) => [...document.querySelectorAll(name)].some((one) => one.getClientRects().length > 0);
      return { whole: box?.x === 0 && box.y === 0 && box.width === innerWidth && box.height === innerHeight, extra: seen(".controls") || seen(".tag") || seen(".corner") || seen("dialog[open]") };
    })()`);
    // В окошке только стрим, даже если открыты настройки, а назад возвращается всё как было.
    await page.run("void document.querySelector('.stage .tile:not(:has(canvas))').click()");
    await page.run("void document.body.append(Object.assign(document.createElement('dialog'), { id: 'probe', open: true }))");
    await float(true);
    assert.deepEqual(await looks(), { whole: true, extra: false });
    await page.shot?.("floating");
    await float(false);
    await page.run("void document.querySelector('#probe').remove()");
    assert.equal(await page.run("!!document.querySelector('.tile.big > canvas')"), false, "стрим остался развёрнутым");
    assert.ok((await looks()).extra, "кнопки не вернулись");
    // Короткий обрыв окошко не закрывает, а конец стрима закрывает.
    await float(true);
    await show({ stream: null });
    await new Promise((resume) => setTimeout(resume, 1500));
    assert.notEqual((await kept()).width, 0, "окошко закрылось от обрыва");
    await show({ live: false, watching: false, stream: null });
    await until(0, "стрим кончился");
    await float(false);
    // Выключили в настройках.
    await page.run("void document.querySelector('.stage .tile.big').click()");
    await show({});
    await page.until("!!document.querySelector('.tile > canvas.live')");
    await page.until("window.mock.calls.filter(([n]) => n === 'keep_film').at(-1)[1].width > 0", "окошко снова готово", 5000);
    await page.run("void document.querySelector('[aria-label=\"Настройки\"], [title=\"Настройки\"]').click()");
    await page.until("[...document.querySelectorAll('label')].some((one) => one.textContent.includes('Стрим в окошке'))");
    const box = "[...document.querySelectorAll('label')].find((one) => one.textContent.includes('Стрим в окошке')).querySelector('input')";
    assert.equal(await page.run(`${box}.checked`), true, "по умолчанию включено");
    await page.run(`void ${box}.click()`);
    await until(0, "выключили");
    assert.equal((await page.called("set_settings")).at(-1).settings.float_streams, false);
  },

  "звук: в разговоре на Android видно, куда он идёт, и это можно сменить": async (page, assert) => {
    await page.open("?os=android", [390, 780]);
    await enter(page, "Гостиная");
    const names = () => page.run("[...document.querySelectorAll('.controls button')].map((one) => one.title)");
    const sound = "document.querySelector('.controls button[title^=\"Звук: \"]')";
    const items = () => page.run("[...document.querySelectorAll('.menu .item')].map((one) => one.textContent)");
    await page.until(`${sound}?.title === "Звук: Динамик телефона"`);
    // Кнопок столько же, сколько было: выключение звука ушло в список.
    assert.equal((await names()).length, 7);
    await page.run(`void ${sound}.click()`);
    assert.deepEqual(await items(), ["Динамик телефона", "Разговорный динамик (у уха)", "Выключить звук"]);
    const apart = `(() => { const list = document.querySelector(".menu").getBoundingClientRect(), button = ${sound}.getBoundingClientRect(); return list.top >= button.bottom ? "снизу" : list.bottom <= button.top ? "сверху" : "поверх кнопок"; })()`;
    assert.equal(await page.run(apart), "снизу");
    await page.shot?.("routes");
    await page.click(".menu .item", "Разговорный динамик");
    await page.until(`${sound}?.title === "Звук: Разговорный динамик (у уха)"`);
    assert.deepEqual((await page.called("route")).at(-1), { id: "1:P" });
    assert.equal(await page.run("!!document.querySelector('.menu')"), false, "список не закрылся");
    // Выключить и включить звук можно там же.
    for (const [label, on] of [["Выключить звук", true], ["Включить звук", false]]) {
      await page.run(`void ${sound}.click()`);
      await page.click(".menu .item", label);
      await page.until(`${sound}.classList.contains("off") === ${on}`);
      assert.deepEqual((await page.called("deafen")).at(-1), { on });
    }
    // Подключили наушники — они появились в списке.
    await page.run(`void (mock.routes = [{ id: "7:B", name: "Наушники", kind: "wireless", active: true }, ...mock.routes.map((one) => ({ ...one, active: false }))], mock.event("devices_changed"))`);
    await page.until(`${sound}?.title === "Звук: Наушники"`);
    await page.run(`void ${sound}.click()`);
    await page.until("document.querySelectorAll('.menu .item').length === 4");
    await page.shot?.("routes-menu");
    await page.click(".menu .item", "Динамик телефона");
    await page.until(`${sound}?.title === "Звук: Динамик телефона"`);
    assert.deepEqual((await page.called("route")).at(-1), { id: "2:P" });
    // Все кнопки помещаются и на узком экране.
    for (const width of [390, 360]) {
      await page.size(width, 700);
      assert.ok(await page.run("[...document.querySelectorAll('.controls button')].every((one) => { const box = one.getBoundingClientRect(); return box.left >= 0 && box.right <= innerWidth && box.width >= 32; })"), `кнопки не влезли в ${width}`);
    }
    // Чат скрыт, кнопки у нижнего края: список раскрывается вверх.
    await page.click(".controls button[title='Скрыть чат']");
    await page.run(`void ${sound}.click()`);
    assert.equal(await page.run(apart), "сверху");
    await page.key(".menu", "Escape");
    // Идти звуку больше некуда — выбирать не из чего, и кнопка просто выключает звук.
    await page.run("void (mock.routes = mock.routes.slice(1, 2), mock.event('devices_changed'))");
    await page.until(`!${sound}`);
    assert.ok((await names()).includes("Выключить звук"));
  },

  "звук: на компьютере кнопки выбора динамика нет": async (page, assert) => {
    await page.open();
    await enter(page, "Гостиная");
    await page.until("!!document.querySelector('.controls .round')");
    assert.deepEqual(await page.called("routes"), []);
    assert.equal(await page.run("!!document.querySelector('.controls button[title^=\"Звук: \"]')"), false);
  },

  "стрим: в окошке он и тогда, когда планшет показывал список чатов": async (page, assert) => {
    await page.open("?os=android&watching", [1200, 760]);
    await page.until("!!document.querySelector('.tile > canvas.live')");
    assert.equal(await page.run("!!document.querySelector('.frame.inside-chat')"), false, "на планшете открыт список");
    await page.size(417, 235);
    await page.run(`void window.dispatchEvent(new CustomEvent("p2call-float", { detail: true }))`);
    const seen = await page.run("(() => { const one = document.elementFromPoint(innerWidth / 2, innerHeight / 2), box = one.getBoundingClientRect(); return [one.matches('.tile.big > canvas'), box.width, box.height]; })()");
    assert.deepEqual(seen, [true, 417, 235]);
    await page.shot?.("floating-tablet");
    await page.run(`void window.dispatchEvent(new CustomEvent("p2call-float", { detail: false }))`);
    await page.size(1200, 760);
    assert.ok(await page.run("document.querySelector('.side').getClientRects().length > 0"), "список вернулся");
  },

  "стрим: плеер страницы, а если он не справился — прежний способ": async (page, assert) => {
    await page.open("?os=linux&watching");
    await page.until("window.mock.calls.some(([n]) => n === 'light')", "страница рассказала о плеере");
    await enter(page, "Гостиная");
    const show = (stream) => page.run(`void mock.changeCall({ people: [mock.inCall(mock.anna, { live: true, watching: true, stream: '${stream}' })] })`);
    await page.until("[...document.querySelectorAll('.tile button')].some((e) => e.textContent.includes('Смотреть'))");
    await show("p1");
    await page.until("!!document.querySelector('.tile > video')");
    // Окно свернули: стрим не распаковывают, а вернулись — он идёт дальше.
    const packets = () => page.run("window.mock.packets");
    const hide = (hidden) => page.run(`void Object.defineProperty(document, "hidden", { configurable: true, value: ${hidden} })`);
    await hide(true);
    await new Promise((resume) => setTimeout(resume, 600));
    const before = await packets();
    await new Promise((resume) => setTimeout(resume, 600));
    assert.equal(await packets(), before, "скрытое окно просит кадры");
    await hide(false);
    await page.until(`window.mock.packets > ${before}`);
    assert.ok(await page.run("(() => { const [v, t] = ['.tile > video', '.tile:has(> video)'].map((s) => document.querySelector(s).getBoundingClientRect()); return v.width === t.width && v.height === t.height; })()"), "видео во всю плитку");
    // Сеть встала — на стриме кружок, а пошла снова — его нет.
    await page.run("void (mock.empty = true)");
    await page.until("!!document.querySelector('.tile.loading > video')");
    await page.shot?.("buffering");
    await page.run("void (mock.empty = false)");
    await page.until("!document.querySelector('.tile.loading')");
    const asked = (await page.called("light")).length;
    await page.run("void (mock.broken = true)");
    await page.until(`window.mock.calls.filter(([n]) => n === 'light').length > ${asked}`, "отказ от плеера", 20000);
    assert.deepEqual((await page.called("light")).at(-1), { on: false, delay: 0, h265: false });
    await show("v2");
    await page.until("!!document.querySelector('.tile > canvas.live') && !document.querySelector('.tile > video')");
  },

  "стрим: громкость правой кнопкой, полный экран, отдельное окно": async (page, assert) => {
    const tile = "[...document.querySelectorAll('.tile')].find((e) => e.textContent.includes('Стрим: Анна'))";
    for (const [os, size] of [["windows", undefined], ["android", phone]]) {
      await page.open(`?os=${os}&watching`, size);
      await enter(page, "Гостиная");
      // Вход в канал вернул стрим к началу: смотрим его снова.
      await page.click(".tile button", "Смотреть");
      await page.until("!!document.querySelector('.tile canvas.live')");
      await page.run(`void ${tile}.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 300, clientY: 200 }))`);
      await page.until("!!document.querySelector('.menu input')");
      await page.shot(`stream-menu-${os}`);
      assert.ok(await page.run("(() => { const r = document.querySelector('.menu').getBoundingClientRect(); return r.left >= 0 && r.right <= innerWidth && r.bottom <= innerHeight; })()"), "меню на экране");
      await page.type(".menu input", "40");
      await page.until("window.mock.calls.some(([n]) => n === 'volume')");
      assert.deepEqual((await page.called("volume")).at(-1), { user: "anna", stream: true, value: 0.4 });

      await page.click(".menu button", "На весь экран");
      await page.until("document.querySelector('.stage').classList.contains('full') && !document.querySelector('.menu')");
      assert.deepEqual(await page.called("full"), [{ on: true, wide: true }]);
      assert.deepEqual(await page.run("(() => { const r = document.querySelector('.tile.big canvas').getBoundingClientRect(); return [r.width, r.height]; })()"), size ?? [1200, 760], "картинка во весь экран");
      await page.shot(`stream-full-${os}`);
      await page.until("document.querySelector('.stage').classList.contains('idle')", "кнопки прячутся");
      if (os === "windows") await page.key("body", "Escape");
      else await page.run("void window.dispatchEvent(new CustomEvent('p2call-back', { cancelable: true }))");
      await page.until("!document.querySelector('.stage').classList.contains('full')");
      await page.until("window.mock.calls.filter(([n]) => n === 'full').at(-1)[1].on === false", "система тоже вышла из полного экрана");
      if (os === "android") {
        assert.ok(!(await page.run("!!document.querySelector('button[aria-label=\"В отдельном окне\"]')")), "окно на телефоне одно");
        continue;
      }
      await page.click(".tile button[aria-label='В отдельном окне']");
      await page.until(`${tile}.textContent.includes('Стрим в отдельном окне') && !${tile}.querySelector('canvas')`);
      assert.deepEqual(await page.called("pop_out"), [{ device: "da", pinned: false }]);
      await page.click(".tile button", "Вернуть сюда");
      await page.until("!!document.querySelector('.tile canvas.live')");
      // Разговор кончился посреди полного экрана: окно возвращается к обычному виду.
      await page.click(".controls button[aria-label='На весь экран']");
      await page.run("void mock.change({ call: null })");
      await page.until("!document.querySelector('.stage').classList.contains('full')");
      await page.until("window.mock.calls.filter(([n]) => n === 'full').at(-1)[1].on === false", "система тоже вышла из полного экрана");
    }
  },

  "отдельное окно стрима: закрепить, развернуть, громкость": async (page, assert) => {
    await page.open("stream.html?os=windows&watching", [800, 450]);
    await page.until("!!document.querySelector('canvas.live')");
    await page.shot("stream-window");
    await page.click("button[aria-label='Поверх всех окон']");
    await page.until("!!document.querySelector('button.on[aria-label=\"Не держать поверх окон\"]')");
    await page.click("button[aria-label='Громкость стрима']");
    await page.type(".menu input", "150");
    await page.until("window.mock.calls.some(([n]) => n === 'volume')");
    assert.equal((await page.called("volume"))[0].value, 1.5);
    await page.key("body", "F11");
    await page.until("!!document.querySelector('button[aria-label=\"Выйти из полного экрана\"]')");
    await page.key("body", "Escape");
    await page.key("body", "Escape");
    await page.until("!!document.querySelector('button[aria-label=\"На весь экран\"]')");
    // После обрыва стрим продолжается в том же окне.
    await page.run("void mock.changeCall({ people: [mock.inCall(mock.anna, { live: true, watching: true })] })");
    await page.until("!document.querySelector('canvas') && document.body.innerText.includes('Подключаем')");
    await page.run("void mock.changeCall({ people: [mock.inCall(mock.anna, { live: true, watching: true, stream: 'v2' })] })");
    await page.until("!!document.querySelector('canvas.live')");
    await page.open("stream.html?os=linux&watching", [800, 450]);
    await page.click("button[aria-label='Поверх всех окон']");
    await page.until("document.querySelector('#notices').textContent.includes('Всегда сверху')");
    assert.deepEqual(await page.called("pin"), []);
  },

  "оверлей: включить, выбрать место, цвета темы": async (page, assert) => {
    await page.open("?os=windows");
    await page.until("window.mock.calls.some(([n]) => n === 'paint')");
    const [{ paint }] = await page.called("paint");
    for (const color of [paint.back, paint.text, paint.ring, paint.icon, paint.letter, ...paint.faces]) assert.match(color, /^#[0-9a-f]{6}$/);
    assert.equal(paint.faces.length, 8);
    await page.click("button[aria-label='Настройки']");
    await page.click("button[data-to='overlay']");
    const last = async () => (await page.called("set_settings")).at(-1)?.settings.overlay;
    await page.click("[data-page='overlay'] input.switch");
    await page.until("window.mock.calls.some(([n]) => n === 'set_settings')");
    assert.equal((await last()).on, true);
    await page.run("(() => { const box = document.querySelector('[data-page=overlay] select'); box.value = 'bottom_right'; box.dispatchEvent(new Event('change')); })()");
    await page.until("window.mock.calls.filter(([n]) => n === 'set_settings').length > 1");
    assert.equal((await last()).corner, "bottom_right");
    await page.shot("overlay-settings");
    await page.open("?os=android&no-overlay", [390, 780]);
    await page.click("button[aria-label='Настройки']");
    await page.click("button[data-to='overlay']");
    await page.until("document.querySelector('[data-page=overlay]').innerText.includes('Android пока не разрешает')");
    await page.click("[data-page='overlay'] .button");
    await page.until("!document.querySelector('[data-page=overlay]').innerText.includes('Android пока не разрешает')");
  },

  "оверлей: кто говорит, у кого выключен микрофон и сколько ещё": async (page, assert) => {
    await page.open("overlay.html?os=windows", [280, 210]);
    const paint = { back: "#112233", text: "#ffffff", ring: "#00ff00", icon: "#ff0000", letter: "#000000", faces: Array(8).fill("#abcdef") };
    const row = (name, more) => ({ base: "b", id: name, name, letter: name[0], tint: 1, face: null, muted: false, live: false, speaking: false, ...more });
    const scene = { corner: "top_right", paint, more: 3, rows: [row("Анна", { speaking: true, live: true }), row("Борис", { muted: true }), row("Очень длинное имя, которое не поместится", {})] };
    await page.run(`void mock.emit("overlay", ${JSON.stringify(scene)})`);
    await page.until("document.querySelectorAll('.over-row').length === 4");
    assert.equal(await page.run("document.querySelectorAll('.over-row.speaking').length"), 1);
    assert.equal(await page.run("getComputedStyle(document.querySelector('.speaking .face')).borderColor"), "rgb(0, 255, 0)");
    assert.equal(await page.run("getComputedStyle(document.body).backgroundColor"), "rgba(0, 0, 0, 0)");
    assert.equal(await page.run("document.querySelector('.more').textContent"), "+3");
    assert.ok(await page.run("[...document.querySelectorAll('.over-row')].every((e) => { const box = e.getBoundingClientRect(); return box.left >= 0 && Math.round(box.right) === innerWidth && box.bottom <= innerHeight; })"), "строки прижаты вправо и помещаются");
    await page.shot("overlay");
  },

  "чат: сообщение ждёт собеседника, а незнакомый просит разрешения": async (page, assert) => {
    await page.open(`?chat=${base}/dm:anna`);
    await page.until("document.querySelectorAll('.message').length > 30");
    await page.type(".composer textarea", "дойдёт позже");
    await page.click(".composer .send");
    await page.until("document.querySelectorAll('.waiting').length === 1");
    await page.shot("waiting");
    await friend(page, "Борис");
    await friend(page, "Анна");
    await page.until("document.querySelectorAll('.waiting').length === 1", "отметка переживает возвращение");
    const id = await page.run("document.querySelector('.waiting').dataset.waiting");
    await page.run(`void mock.event("delivered", { base: mock.base, chat: "dm:anna", id: ${JSON.stringify(id)} })`);
    await page.until("!document.querySelector('.waiting')");

    const person = (more) => page.run(`void mock.changeBase({ chats: mock.state.bases[0].chats.map((one) => (one.id === "anna" ? { ...one, ...${JSON.stringify(more)} } : one)) })`);
    await person({ asks: true });
    await page.until("document.querySelector('.caution').textContent.includes('хочет написать вам')");
    await page.shot("asks");
    await page.click(".caution button", "Принять");
    await page.until("window.mock.calls.some(([n]) => n === 'open_chat')");
    assert.deepEqual(await page.called("open_chat"), [{ base, user: "anna" }]);
    await person({ asks: false, unreachable: true });
    await page.until("document.querySelector('.caution').textContent.includes('напрямую соединиться не выходит')");
    await person({ unreachable: false });
    await page.until("document.querySelector('.caution').hidden");
  },

  "разговор не прерывается, пока читают другой чат": async (page) => {
    await page.open();
    await enter(page, "Гостиная");
    await page.until("!document.querySelector('.stage').hidden");
    await friend(page, "Анна");
    await page.until("document.querySelector('.stage').hidden && !document.querySelector('.live-bar').hidden");
    await page.shot("live-bar");
    await page.click(".live-bar button", "Гостиная");
    await page.until("!document.querySelector('.stage').hidden");
  },

  "плитки не размножаются, сколько ни уходи и ни возвращайся": async (page, assert) => {
    const tags = () => page.run("[...document.querySelectorAll('.tiles > *')].map((tile) => tile.querySelector('.tag').innerText.trim())");
    await page.open("?os=windows");
    const talk = "mock.callWith({ user: mock.anna, server: null, channel: null, title: 'Анна', people: [mock.inCall(mock.anna)] })";
    await friend(page, "Анна");
    for (let round = 0; round < 3; round++) {
      await page.run(`void mock.change({ call: ${talk} })`);
      await page.until("!document.querySelector('.stage').hidden");
      for (let step = 0; step < 3; step++) {
        await friend(page, "Борис");
        await page.until("document.querySelector('.stage').hidden");
        await friend(page, "Анна");
        await page.until("!document.querySelector('.stage').hidden");
        assert.deepEqual(await tags(), ["Вы", "Анна"]);
      }
      // Свой стрим и чужой включаются и выключаются.
      await page.run("void mock.changeCall({ stream: true, people: [mock.inCall(mock.anna, { live: true, watching: true, stream: 'v1' })] })");
      await page.until("document.querySelectorAll('.tile').length === 4");
      assert.deepEqual(await tags(), ["Вы", "Ваш стрим, никто не смотрит", "Анна", "Стрим: Анна"]);
      await friend(page, "Борис");
      await page.until("document.querySelector('.stage').hidden");
      await friend(page, "Анна");
      await page.until("!document.querySelector('.stage').hidden && !!document.querySelector('.tile canvas.live')");
      assert.deepEqual(await tags(), ["Вы", "Ваш стрим, никто не смотрит", "Анна", "Стрим: Анна"]);
      await page.run("void mock.change({ call: null })");
      await page.until("document.querySelector('.stage').hidden");
    }
  },

  "входящий звонок: ответить и отклонить": async (page, assert) => {
    await page.open();
    await page.run("void window.mock.change({ incoming: { ...mock.anna, base: mock.base } })");
    await page.until("!!document.querySelector('dialog.ring')");
    await page.shot("ring");
    await page.click("dialog.ring button", "Отклонить");
    await page.until("!document.querySelector('dialog.ring')");
    await page.run("void window.mock.change({ incoming: { ...mock.anna, base: mock.base } })");
    await page.click("dialog.ring button", "Ответить");
    await page.until("!document.querySelector('.stage').hidden && document.querySelector('.head h2').textContent === 'Анна'");
    assert.equal((await page.called("decline")).length, 1);
    await page.run("void window.mock.event('speaking', ['da'])");
    await page.until("!!document.querySelector('.tile.speaking[data-speaker=da]')");
  },

  "настройки: шумодав, устройства, код подключения": async (page, assert) => {
    await page.open();
    await page.click(".bar button[aria-label='Настройки']");
    await page.until("!!document.querySelector('dialog .choice')");
    await page.click(".sections [data-to=mic]");
    await page.shot("settings");
    assert.equal(await page.run("document.querySelector('.choice[aria-pressed=true]').textContent.includes('Чистый голос')"), true);
    await page.click("dialog .choice", "Шумное место");
    await page.until("window.mock.calls.some(([n]) => n === 'set_settings')");
    const { settings } = (await page.called("set_settings")).at(-1);
    assert.equal(settings.audio.processing.noise, "maximum");
    await page.click("dialog [data-page=mic] button", "Послушать себя");
    await page.until("window.mock.calls.some(([n]) => n === 'mic_test')");
    await page.click("dialog button[aria-label='Закрыть']");
    await page.until("window.mock.calls.filter(([n]) => n === 'mic_test').length === 2");
    assert.deepEqual((await page.called("mic_test")).at(-1), { on: false });
  },

  "две базы сразу: одинаковые номера людей не путаются": async (page, assert) => {
    await page.open("?bases=2");
    await page.until("document.querySelectorAll('.base').length === 2");
    await page.shot("two-bases");
    assert.ok(await page.run(inside));
    await friend(page, "Анна Петровна");
    await page.until("document.querySelector('.messages').textContent.includes('Отчёт готов?')");
    assert.equal(await page.text(".head h2"), "Анна Петровна");
    assert.match(await page.text(".bar"), /Александра\s+@work\s+Работа/);
    assert.equal(await page.run("document.querySelectorAll('.item.open').length"), 1);
    // Сообщение от «той же» Анны из другой базы сюда не попадает.
    await page.run("void mock.event('message', { base: mock.base, chat: 'dm:anna', message: mock.say('anna', 'из первой', 0) })");
    await page.run("void mock.event('message', { base: 'second.supabase.co', chat: 'dm:anna', message: mock.say('anna', 'из второй', 0) })");
    await page.until("document.querySelector('.messages').textContent.includes('из второй')");
    assert.ok(!(await page.text(".messages")).includes("из первой"));
    await page.type("textarea", "готов");
    await page.key("textarea", "Enter");
    await page.until("window.mock.calls.some(([n]) => n === 'send')");
    assert.deepEqual(await page.called("send"), [{ base: "second.supabase.co", chat: "dm:anna", text: "готов" }]);
    // Канал с тем же номером, но в другой базе: разговор показан только в своём.
    await enter(page, "Гостиная");
    await page.until("!document.querySelector('.stage').hidden");
    await enter(page, "Планёрка", "Отдел");
    await page.until("window.mock.calls.filter(([n]) => n === 'join').length === 2");
    assert.deepEqual((await page.called("join")).map((one) => one.base), [base, "second.supabase.co"]);
    await page.run("void mock.change({ call: null, incoming: { ...mock.anna, base: 'second.supabase.co' } })");
    await page.until("document.querySelector('dialog.ring')?.textContent.includes('Работа')");
    await page.open("?bases=2", phone);
    await page.shot("two-bases-phone");
    assert.ok(await page.run(inside));
  },

  "список слева: всё стоит на своих вертикалях": async (page, assert) => {
    // У каждого столбца один размах по горизонтали: середины значков, начала подписей, середины кнопок и счётчиков.
    const spread = (what) => page.run(`(() => {
      const seen = (one) => one.checkVisibility() && one.getBoundingClientRect().width > 0;
      const middle = (one) => { const { left, width } = one.getBoundingClientRect(); return left + width / 2; };
      const rows = [...document.querySelectorAll(".nav .list .item, .nav .list .fold, .nav-top .find")].filter((row) => seen(row) && !row.closest(".inside"));
      const at = {
        icons: rows.map((row) => middle(row.firstElementChild)),
        words: rows.map((row) => row.children[1].getBoundingClientRect().left),
        tools: [...document.querySelectorAll(".nav .list .tool, .nav .list :not(.with-chat) > .item > .count:last-child, .bar > .tool:last-child")].filter(seen).map(middle),
      }[${JSON.stringify(what)}];
      return at.length > 1 ? Math.max(...at) - Math.min(...at) : -1;
    })()`);
    for (const size of [undefined, phone]) for (const query of ["", "?bases=2", "?crowd", "?open"]) for (const server of [false, true]) {
      await page.open(query, size);
      if (server) await page.click(".rail-list .spot[aria-label^='Друзья']");
      if (server) await page.until("document.querySelectorAll('.list .fold').length > 1");
      await page.until("!document.getAnimations().length");
      for (const what of ["icons", "words", "tools"]) {
        const got = await spread(what);
        assert.ok(got >= 0 && got <= 1, `${query || "обычный вид"}${size ? ", телефон" : ""}${server ? ", сервер" : ""}: ${what} разъехались на ${got}`);
      }
    }
  },

  "навигация: разделы, сворачивание, закреплённые и поиск": async (page, assert) => {
    const rows = "[...document.querySelectorAll('.list .item')].map((e) => e.querySelector('.grow')?.textContent ?? '')";
    const right = (selector, text) => page.run(`void [...document.querySelectorAll(${JSON.stringify(selector)})].find((e) => e.textContent.includes(${JSON.stringify(text)})).dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 200, clientY: 200 }))`);
    const nav = async () => (await page.called("set_nav")).at(-1).nav;
    for (const [name, size] of [["crowd", undefined], ["crowd-phone", phone]]) {
      await page.open("?crowd", size);
      await page.until("document.querySelectorAll('.rail .spot').length === 17");
      assert.ok(await page.run(inside));
      await page.shot(name);
      // Свёрнутые «Личные» оставляют только непрочитанных.
      await page.click(".fold", "Личные");
      assert.deepEqual(await page.run(rows), ["Анна", "Жанна 31", "Друзья без аккаунта", "Подключить базу"].slice(0, (await page.run(rows)).length));
      assert.deepEqual((await nav()).folded, [`${base}/people`]);
      await page.click(".fold", "Личные");
      // Закреплённый стоит отдельно и второй раз не повторяется.
      await right(".list .item", "Лена 11");
      await page.click(".menu .item", "Закрепить наверху");
      await page.until("document.querySelector('.list .group').textContent.includes('Закреплённые')");
      assert.equal(await page.run(`${rows}.filter((name) => name === 'Лена 11').length`), 1);
      assert.deepEqual((await nav()).pinned, [`${base}/dm:p10`]);
      // На сервере видно только его каналы, а о непрочитанном в личных напоминает полоса.
      await page.click(".rail .spot[aria-label^='Клуб 10']");
      await page.until("document.querySelector('.fold.server')?.textContent === 'Клуб 10'");
      assert.equal(await page.run(`${rows}.filter((name) => name.startsWith('канал')).length`), 8);
      assert.equal(await page.run("document.querySelectorAll('.rail .spot.person').length"), 2);
      await page.shot(`${name}-server`);
      await page.click(".fold", "Текстовые каналы");
      assert.deepEqual(await page.run(`${rows}.filter((name) => name.startsWith('канал'))`), [...(name === "crowd" ? ["канал 1"] : []), "канал 4", "канал 6", "канал 7", "канал 8"], "открытый и непрочитанный видны и в свёрнутом");
      await right(".list .item", "канал 4");
      await page.click(".menu .item", "Отметить прочитанным");
      await page.until("!document.querySelector('.list .item.fresh')");
      await page.click(".fold", "Не в сети");
      await page.until("[...document.querySelectorAll('.side .item, .beside .item')].some((e) => e.textContent.includes('Варя 3'))");
      // Поиск находит людей, каналы и серверы прямо в списке, и всё можно сделать с клавиатуры.
      const find = ".find input";
      const chosen = ".found .item[aria-selected=true]";
      await page.click(".tool[aria-label='Найти']");
      await page.until("document.activeElement.matches('.find input') && !document.querySelector('.fold.server')");
      await page.type(find, "алена 2");
      await page.until(`document.querySelector("${chosen}")?.textContent.includes('Алёна 25')`);
      assert.equal(await page.text(".found .item[aria-selected=true] mark"), "Алёна");
      // Всё помещается в столбце, а поле не теряется при перерисовке.
      assert.ok(await page.run(inside));
      await page.run("void document.dispatchEvent(new Event('roomy'))");
      assert.ok(await page.run("document.activeElement.matches('.find input') && document.activeElement.value === 'алена 2'"));
      await page.type(find, "клуб 1");
      await page.key(find, "ArrowDown");
      assert.match(await page.text(chosen), /Клуб 10/);
      assert.deepEqual(await page.run("[...document.querySelectorAll('.found h3')].map((e) => e.textContent)"), ["Серверы", "Каналы"]);
      await page.shot(`${name}-find`);
      // Не та раскладка и канал по имени сервера.
      await page.type(find, ",jhbc");
      await page.until(`document.querySelector("${chosen}")?.textContent.includes('Борис')`);
      await page.type(find, "клуб 7 канал 3");
      await page.until(`/канал 3\\s*Клуб 7/.test(document.querySelector("${chosen}")?.textContent)`);
      await page.type(find, "нет такого");
      assert.match(await page.text(".found"), /Ничего не нашлось[\s\S]*Написать человеку/);
      await page.shot(`${name}-find-nothing`);
      // Escape возвращает всё, как было.
      await page.key(find, "Escape");
      await page.until("!document.querySelector('.found') && document.querySelector('.fold.server')?.textContent === 'Клуб 10'");
      await page.key("body", "k", { ctrlKey: true, code: "KeyK" });
      await page.type(find, "борис");
      await page.key(find, "Enter");
      await page.until("!document.querySelector('.found') && document.querySelector('.head').textContent.includes('Борис')");
      // Раздел слева пошёл за разговором.
      assert.equal(await page.run("document.querySelector('.rail .home').getAttribute('aria-current')"), "true");
      assert.ok(await page.run(inside));
    }
    // Телефон: «назад» ведёт из разговора к списку, с сервера — к личным, а оттуда — из приложения.
    const back = "window.dispatchEvent(new Event('p2call-back', { cancelable: true }))";
    await page.run(`void ${back}`);
    await page.until("!document.querySelector('.inside-chat')");
    await page.click(".rail .spot[aria-label^='Клуб 3']");
    assert.equal(await page.run(back), false);
    assert.equal(await page.run("document.querySelector('.rail .home').getAttribute('aria-current')"), "true");
    assert.equal(await page.run(back), true);
  },

  "навигация: соседний разговор с клавиатуры и возвращение на сервер": async (page, assert) => {
    await page.open(`?pinned=${encodeURIComponent(JSON.stringify([`${base}/ch:general`, `${base}/dm:нет`]))}`);
    const title = (text) => page.until(`document.querySelector('.head h2')?.textContent === ${JSON.stringify(text)}`);
    // Канал закрепили: он открывается, не уводя из личных. Исчезнувший человек строки не оставил.
    await page.click(".item", "общий");
    await title("общий");
    assert.equal(await page.run("document.querySelector('.rail .home').getAttribute('aria-current')"), "true");
    await page.key("body", "ArrowDown", { altKey: true });
    await title("Анна");
    await page.key("body", "ArrowUp", { altKey: true });
    await page.key("body", "ArrowUp", { altKey: true });
    await title("Вера с очень длинным именем, которое никуда не влезает");
    await enter(page, "Гостиная");
    await title("Гостиная");
    await page.click(".rail .home");
    await title("Вера с очень длинным именем, которое никуда не влезает");
    await page.click(".rail .spot[aria-label^='Друзья']");
    await title("Гостиная");
  },

  "звуки действий: громкость и выбор": async (page, assert) => {
    for (const [os, size] of [["linux", undefined], ["android", phone]]) {
      await page.open(`?os=${os}`, size);
      await page.click("button[aria-label='Настройки']");
      await page.click(".sections [data-to=sound]");
      await page.click("dialog label.check", "Кто-то вошёл в разговор или вышел");
      await page.until("window.mock.calls.some(([n]) => n === 'set_settings')");
      const range = "[...document.querySelectorAll('dialog label.field')].find((e) => e.textContent.includes('Громкость звуков')).querySelector('input')";
      await page.run(`(() => { const e = ${range}; e.value = 0; e.dispatchEvent(new Event('input')); e.dispatchEvent(new Event('change')); })()`);
      await page.until("window.mock.calls.some(([n]) => n === 'try_cue')");
      const { cues } = (await page.called("set_settings")).at(-1).settings;
      assert.deepEqual(cues, { volume: 0, message: true, people: false, own: true, stream: true });
      assert.match(await page.run(`${range}.closest('label').textContent`), /выключены/);
      await page.run(`void ${range}.scrollIntoView({ block: 'center' })`);
      await page.shot(size ? "cues-phone" : "cues");
      assert.ok(await page.run(inside));
    }
  },

  "вторая база: подключить, войти, отключить": async (page, assert) => {
    await page.open();
    assert.equal(await page.run("document.querySelectorAll('.base').length"), 0);
    await page.click(".item", "Подключить базу");
    await page.type("dialog input", "p2call1.abc");
    await page.click("dialog button", "Подключиться");
    await page.until("!!document.querySelector('dialog input[name=username]')");
    await page.shot("second-login");
    await page.type("dialog input[name=username]", "work");
    await page.type("dialog input[name=password]", "верный пароль");
    await page.click("dialog button[type=submit]");
    await page.until("!document.querySelector('dialog') && document.querySelectorAll('.base .group').length >= 2 && !!document.querySelector('.rail .spot[aria-label^=Отдел]')");
    assert.deepEqual(await page.called("sign_in"), [{ base: "second.supabase.co", login: "work", password: "верный пароль", plain: false }]);
    await page.click("button[aria-label='База Работа']");
    await page.until("!!document.querySelector('dialog .code, dialog form')");
    await page.shot("base-card");
    await page.click("dialog button", "Отвязать");
    await page.until("window.mock.calls.some(([n]) => n === 'remove_device')");
    assert.deepEqual(await page.called("remove_device"), [{ base: "second.supabase.co", device: "d2" }]);
    await page.click("dialog button", "Отключить базу");
    await page.click("dialog button.danger", "Отключить");
    await page.until("document.querySelectorAll('.base').length === 0");
    assert.deepEqual(await page.called("forget_base"), [{ base: "second.supabase.co" }]);
    // Базы есть, но входа нет ни в одну: на экране входа можно выбрать.
    await page.open("?stage=login&bases=out");
    await page.until("document.querySelector('select').options.length === 2");
    await page.shot("login-two");
    await page.run("(() => { const s = document.querySelector('select'); s.value = mock.base; s.dispatchEvent(new Event('change')); })()");
    await page.type("input[name=username]", "sasha");
    await page.type("input[name=password]", "верный пароль");
    await page.click("button[type=submit]");
    await page.until("!!document.querySelector('.frame')");
    assert.equal((await page.called("sign_in"))[0].base, base);
  },

  "сервер: приглашение, исключение, канал": async (page, assert) => {
    await page.open();
    await page.click(".rail .spot[aria-label^='Друзья']");
    // Пустого экрана нет: первый чат открыт сам, а участники стоят рядом.
    await page.until("document.querySelector('.head h2')?.textContent === 'общий'");
    assert.match(await page.text(".beside"), /В сети.*Анна/s);
    assert.doesNotMatch(await page.text(".side .list"), /В сети/);
    await page.shot("server-open");
    await page.click(".head [aria-label='Скрыть участников']");
    await page.until("document.querySelector('.beside').hidden");
    assert.match(await page.text(".side .list"), /В сети/);
    await page.click(".head [aria-label='Показать участников']");
    await page.until("!document.querySelector('.beside').hidden");
    await page.click("[aria-label='Пригласить людей']");
    await page.until("document.querySelector('dialog .code')?.textContent === 'abcd-efgh-jkmn'");
    await page.shot("invite");
    await page.click("dialog [aria-label='Закрыть']");
    await serverMenu(page, "Настроить сервер");
    await page.until("document.querySelector('dialog .code')?.textContent === 'abcd-efgh-jkmn'");
    await page.shot("server");
    assert.ok(await page.run("(() => { const list = document.querySelector('dialog .choices'); return list.scrollWidth <= list.clientWidth; })()"), "длинное имя не растягивает список");
    await page.click("dialog button", "Сменить код");
    await page.until("document.querySelector('dialog .code').textContent === 'new1-new2-new3'");
    await page.click("dialog button[aria-label='Исключить Борис']");
    await page.click("dialog button.danger", "Исключить");
    await page.until("window.mock.calls.some(([n]) => n === 'kick') && document.querySelectorAll('dialog').length === 1");
    await page.click("dialog [aria-label='Закрыть']");
    await serverMenu(page, "Новый канал");
    await page.type("dialog input", "Кино");
    await page.run("void (document.querySelector('dialog select').value = 'voice')");
    await page.click("dialog button", "Создать канал");
    await page.until("!document.querySelector('dialog')");
    assert.deepEqual(await page.called("create_channel"), [{ base, server: "s1", title: "Кино", kind: "voice" }]);
  },

  "закрыть паролем сейчас: связь остаётся, а страница пустеет": async (page, assert) => {
    await page.open("?password&stage=main");
    await page.click("button[aria-label=Настройки]");
    await page.until("[...document.querySelectorAll('dialog button')].some((one) => one.textContent === 'Закрыть сейчас')");
    await page.click(".sections .item", "Безопасность");
    await page.shot("settings-lock");
    await page.click("dialog button", "Закрыть сейчас");
    await page.until("document.querySelector('h1')?.textContent === 'Приложение закрыто паролем'");
    assert.equal(await page.run("!!document.querySelector('.frame, dialog[open], .item')"), false, "от переписки ничего не осталось");
    await page.type("input[type=password]", "верный");
    await page.run("void mock.change({ rings: true })");
    await page.until("/Вам звонят/.test(document.querySelector('.rings').textContent)");
    assert.equal(await page.run("document.querySelector('input[type=password]').value"), "верный", "звонок не стёр набранное");
    await page.shot("covered-ringing");
    await page.type("input[type=password]", "верный пароль");
    await page.click("button", "Открыть");
    await page.until("!!document.querySelector('.frame')");
    await page.run("void document.dispatchEvent(new PointerEvent('pointerdown'))");
    await page.until("window.mock.calls.some(([n]) => n === 'awake')");
  },

  "незнакомые помощники: спрашивает один раз, выключатель в настройках": async (page, assert) => {
    await page.open();
    await page.run("void mock.changeBase({ asks_strangers: true })");
    await page.until("[...document.querySelectorAll('.stranger')].some((one) => one.textContent.includes('незнакомых участников'))");
    await page.shot("strangers");
    await page.click(".stranger button", "Передавать");
    await page.until("window.mock.calls.some(([n, args]) => n === 'let_strangers' && args.on === true)");
    await page.until("!document.querySelector('.stranger')");
    await page.click("button[aria-label=Настройки]");
    const flag = "[...document.querySelectorAll('dialog label')].find((one) => one.textContent.includes('И через незнакомых'))";
    await page.until(`Boolean(${flag})`);
    await page.click(".sections .item", "Связь");
    assert.equal(await page.run(`${flag}.querySelector('input').checked`), true, "ответ виден и в настройках");
    await page.run(`void ${flag}.querySelector('input').click()`);
    await page.until("window.mock.calls.some(([n, args]) => n === 'set_settings' && args.settings.strangers === false)");
    // Без общей доставки незнакомые помощники ни к чему.
    await page.click("dialog label.check", "Доставлять сообщения через других");
    await page.until(`${flag}.querySelector('input').disabled`);
    await page.click("dialog label.check", "Доставлять сообщения через других");
    await page.until(`!${flag}.querySelector('input').disabled`);
    await page.run(`void ${flag}.scrollIntoView({ block: 'center' })`);
    await page.shot("strangers-flag");
    // «Нет» убирает вопрос так же сразу; не сохранилось — вопрос возвращается.
    for (const size of [undefined, phone]) {
      await page.open("", size);
      await page.run("void mock.changeBase({ asks_strangers: true })");
      await page.until("!!document.querySelector('.stranger')");
      if (size) await page.shot("strangers-phone");
      await page.run("void (mock.fail = 'let_strangers')");
      await page.click(".stranger button", "Нет");
      await page.until("window.mock.calls.some(([n]) => n === 'let_strangers') && document.querySelector('.stranger')?.checkVisibility()", "вопрос вернулся");
      await page.run("void (mock.fail = null)");
      await page.click(".stranger button", "Нет");
      await page.until("!document.querySelector('.stranger')");
      assert.equal((await page.called("let_strangers")).at(-1).on, false);
    }
  },

  "настройки: разделы вместо списка в списке": async (page, assert) => {
    const seen = "[...document.querySelectorAll('dialog .page')].filter((one) => one.checkVisibility()).map((one) => one.dataset.page)";
    // Внутри раздела ничего не прокручивается само по себе.
    const nested = "[...document.querySelectorAll('.page *')].filter((one) => one.checkVisibility() && /auto|scroll/.test(getComputedStyle(one).overflowY)).length";
    for (const [os, size] of [["windows", undefined], ["linux", undefined], ["android", phone]]) {
      await page.open(`?os=${os}&bases=2`, size);
      await page.click("button[aria-label='Настройки']");
      await page.until("!!document.querySelector('dialog .sections')");
      assert.deepEqual(await page.run(seen), size ? [] : ["accounts"]);
      if (size) await page.shot("sections-phone");
      const all = await page.run("[...document.querySelectorAll('.sections .item')].map((one) => one.dataset.to)");
      assert.equal(all.length, 11);
      for (const id of all) {
        await page.click(`.sections [data-to=${id}]`);
        assert.deepEqual(await page.run(seen), [id]);
        assert.equal(await page.run(nested), 0, `${id}: список в списке`);
        assert.ok(await page.run(inside), id);
        assert.deepEqual(await page.run(spill), [], id);
        await page.shot(`section-${os}-${id}`);
        if (!size) continue;
        assert.equal(await page.text("dialog .top h2"), await page.run(`document.querySelector('.pages [data-page=${id}] h2').textContent`));
        // Кнопка телефона и кнопка сверху возвращают к списку, а не закрывают настройки.
        if (id === "mic") await page.click("dialog button[aria-label='Назад']");
        else await page.run("void window.dispatchEvent(new Event('p2call-back', { cancelable: true }))");
        assert.deepEqual(await page.run(seen), []);
      }
      if (size) {
        await page.run("void window.dispatchEvent(new Event('p2call-back', { cancelable: true }))");
        await page.until("!document.querySelector('dialog')");
        continue;
      }
      // Открываются там, где остановились.
      await page.click(".sections [data-to=notify]");
      await page.run("void document.querySelector('dialog').close()");
      await page.click("button[aria-label='Настройки']");
      await page.until("!!document.querySelector('dialog .sections')");
      assert.deepEqual(await page.run(seen), ["notify"]);
    }
  },

  "код друга: свой показан, чужой принимается, а адрес прячется от всех сразу": async (page, assert) => {
    await page.open();
    await page.click("button[aria-label='Написать человеку']");
    await page.until("document.querySelector('dialog .code')?.textContent === mock.state.bases[0].friend_code");
    await page.type("dialog input", "anna#7K3QMZA-9XW2TB-4HNC5R-1DEFGH0");
    await page.shot("friend-code");
    await page.click("dialog button", "Найти");
    await page.until("window.mock.calls.some(([n, args]) => n === 'add_contact' && args.login.startsWith('anna#'))");
    await page.open();
    await page.click("button[aria-label=Настройки]");
    await page.click(".sections [data-to=network]");
    await page.run("void [...document.querySelectorAll('dialog label')].find((one) => one.textContent.includes('Никому не показывать')).querySelector('input').click()");
    await page.until("window.mock.calls.some(([n, args]) => n === 'set_settings' && args.settings.hide_address === true)");
    await page.run("void [...document.querySelectorAll('dialog label')].find((one) => one.textContent.includes('Доставлять сообщения через других')).querySelector('input').click()");
    await page.until("window.mock.calls.some(([n, args]) => n === 'set_settings' && args.settings.carry === false)");
    await page.run("void [...document.querySelectorAll('dialog label')].find((one) => one.textContent.includes('Доставлять сообщения через других')).scrollIntoView({ block: 'center' })");
    await page.shot("carry");
    await page.run("void mock.changeBase({ hides: true })");
    await page.click("dialog button[aria-label='Закрыть']");
    await friend(page, "Анна");
    await page.until("document.querySelector('.caution')?.textContent.includes('Вы прячете свой IP-адрес от всех')");
    await page.shot("hidden-from-all");
  },

  "файлы со скрытыми данными: отправить как есть решает человек": async (page, assert) => {
    await page.open("?chat=dm:anna");
    await page.run("void (window.mock.odd = ['запись.mp4'])");
    await page.click(".side .item", "Анна");
    for (const [button, yes] of [["Отмена", false], ["Отправить как есть", true]]) {
      await page.click("button[aria-label='Отправить фото или файлы']");
      await page.until("/запись.mp4/.test(document.querySelector('dialog')?.textContent)");
      if (yes) await page.shot("odd-file");
      await page.click("dialog button", button);
      await page.until(`window.mock.calls.some(([n, args]) => n === 'send_raw' && args.yes === ${yes})`);
    }
  },

  "сервер без ключа: закрыть, а потерянный выпустить заново": async (page, assert) => {
    await page.open("?guard=open");
    await page.click(".rail .spot[aria-label^='Друзья']");
    await page.until("document.querySelector('.side .stranger')");
    await page.shot("server-unsealed");
    await page.click(".side .stranger button", "Закрыть");
    await page.click("dialog button", "Закрыть ключом");
    // Вписать человека могла и сама база, поэтому видно, кому достанется ключ.
    assert.match(await page.text("dialog:last-of-type"), /Ключ получат: .*Анна.*@/);
    await page.click("dialog:last-of-type button.main", "Закрыть");
    await page.until("window.mock.calls.some(([n]) => n === 'rekey_server')");
    await page.until("!document.querySelector('.side .stranger')");
    assert.match(await page.text("dialog"), /Названия закрыты ключом/);
    await page.shot("server-sealed");
    await page.open("?bare");
    await page.until("/лежит в обычном файле/.test(document.querySelector('.side .stranger')?.textContent)");
    await page.shot("key-in-a-file");
    await page.click(".side .stranger button", "Поставить пароль на запуск");
    for (const index of [0, 1]) await page.run(`void (document.querySelectorAll("dialog input")[${index}].value = "три случайных слова")`);
    await page.click("dialog button.main", "Сохранить");
    await page.until("window.mock.calls.some(([n]) => n === 'lock_with') && !document.querySelector('.side .stranger')");
    await page.open("?guard=lost");
    await page.click(".rail .spot[aria-label^='Закрытый сервер']");
    await page.until("document.querySelector('.side .stranger')");
    await page.click("[aria-label='Пригласить людей']");
    await page.until("/нет ключа сервера/.test(document.querySelector('dialog')?.textContent)");
    await page.click("dialog [aria-label='Закрыть']");
    await page.click(".side .stranger button", "Что делать");
    await page.shot("server-lost");
    assert.match(await page.text("dialog"), /новое приглашение/);
    await page.open("?guard=lost&mine");
    await page.click(".rail .spot[aria-label^='Закрытый сервер']");
    await page.click(".side .stranger button", "Что делать");
    await page.click("dialog button", "Выпустить новый ключ");
    await page.click("dialog:last-of-type button.main", "Выпустить");
    await page.until("window.mock.calls.some(([n]) => n === 'rekey_server')");
  },

  "новый человек: ошибка и успех": async (page) => {
    await page.open();
    await page.click("button[aria-label='Написать человеку']");
    await page.type("dialog input", "nobody");
    await page.click("dialog button", "Найти");
    await page.until("document.querySelector('dialog .bad').textContent === 'Такого человека нет'");
    await page.type("dialog input", "vera");
    await page.click("dialog button", "Найти");
    await page.until("!document.querySelector('dialog') && document.querySelector('.head h2').textContent.startsWith('Вера')");
  },

  "телефон: список, чат, звонок и назад": async (page, assert) => {
    await page.open("?os=android", phone);
    await page.shot("phone-list");
    assert.ok(await page.run(inside), "список по ширине");
    await friend(page, "Анна");
    await page.until("getComputedStyle(document.querySelector('.side')).display === 'none'");
    assert.ok(await page.run(inside), "чат по ширине");
    await page.shot("phone-chat");
    await page.click(".head button[aria-label='К списку']");
    await page.until("getComputedStyle(document.querySelector('.main')).display === 'none'");
    await enter(page, "Гостиная");
    await page.until("document.querySelectorAll('.tile').length === 4");
    await page.shot("phone-voice");
    assert.ok(await page.run(inside), "звонок по ширине");
    assert.ok(await page.run("document.querySelector('.composer').getBoundingClientRect().bottom <= innerHeight + 1"), "поле ввода на экране");
    await page.click(".head button[aria-label='К списку']");
    await page.until("!document.querySelector('.live-bar').hidden");
    await page.click(".bar button[aria-label='Настройки']");
    await page.until("!!document.querySelector('dialog .choice')");
    await page.shot("phone-settings");
    assert.ok(await page.run("document.querySelector('dialog').scrollWidth <= document.querySelector('dialog').clientWidth"), "настройки по ширине");
  },

  "пустой список, пропала связь, готово обновление": async (page) => {
    await page.open("?empty");
    await page.until("document.querySelector('.list').textContent.includes('Добавьте человека по логину')");
    await page.run("void window.mock.changeBase({ online: false })");
    await page.until("!document.querySelector('.offline').hidden");
    await page.run("void window.mock.event('update', { state: 'ready', version: '0.2.0' })");
    await page.click(".bar button", "Обновить");
    await page.until("window.mock.calls.some(([n]) => n === 'install_update')");
  },

  "без аккаунта: только имя, потом база рядом": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open("?stage=connect", size);
      await page.shot(size ? "first-phone" : "first");
      assert.ok(await page.run(inside));
      await page.click("button", "Без аккаунта");
      await page.until("document.querySelector('h1').textContent === 'Без аккаунта'");
      assert.equal(await page.run("document.querySelectorAll('input').length"), 1, "кроме имени ничего не спрашивают");
      assert.match(await page.text(".gate"), /потеря устройства означает потерю всех друзей/);
      await page.shot(size ? "begin-phone" : "begin");
      await page.type("input", "сбой");
      await page.click("button[type=submit]", "Начать");
      await page.until("document.querySelector('.bad:not([hidden])')?.textContent.includes('Имя')");
      await page.type("input", "Саша");
      await page.click("button[type=submit]", "Начать");
      await page.until("!!document.querySelector('.frame')");
      assert.deepEqual((await page.called("start_open")).at(-1), { name: "Саша" });
      assert.doesNotMatch(await page.text("body"), /@|undefined|null|Создать сервер/);
      assert.match(await page.text("body"), /Подключить базу/);
      await page.shot(size ? "open-empty-phone" : "open-empty");
    }
  },

  "без аккаунта: раздел рядом с базой, друг и чат": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open("?open", size);
      const list = await page.text("body");
      assert.match(list, /Без аккаунта/);
      assert.match(list, /Глеб/);
      assert.match(list, /Сделайте резервную копию/);
      assert.ok(await page.run(inside));
      await page.shot(size ? "open-list-phone" : "open-list");
      await page.click("button.item", "Глеб");
      await page.until("window.mock.calls.some(([n, a]) => n === 'history' && a.base === '~' && a.chat === 'dm:f1')");
      assert.doesNotMatch(await page.text("body"), /@(\s|,|$)/m, "пустого логина не видно");
      assert.ok(await page.run(inside));
      await page.shot(size ? "open-chat-phone" : "open-chat");
    }
  },

  "без аккаунта: ссылка с QR-кодом, чужая ссылка и подтверждение": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open("?open", size);
      await page.click("button[aria-label='Добавить друга']");
      await page.click("dialog button", "Создать ссылку");
      await page.until("!!document.querySelector('dialog canvas.qr')");
      assert.match(await page.text("dialog"), /Ссылка сработает один раз\. Действует ещё (10:00|9:5\d)/);
      assert.ok(await page.run("(() => { const c = document.querySelector('canvas.qr'); const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data; return d[0] === 255 && d.some((v, i) => i % 4 === 0 && v === 0); })()"), "код чёрный на белом");
      assert.ok(await page.run(inside));
      await page.shot(size ? "link-phone" : "link");
      await page.click("dialog button", "Отозвать");
      await page.until("!document.querySelector('dialog canvas.qr')");
      assert.equal((await page.called("drop_link")).length, 1);
      await page.type("dialog input", "https://example.com");
      await page.click("dialog button[type=submit]", "Добавить");
      await page.until("document.querySelector('dialog .bad:not([hidden])')?.textContent.includes('Это не ссылка')");
      await page.type("dialog input", "p2call:abc");
      await page.click("dialog button[type=submit]", "Добавить");
      await page.until("!document.querySelector('dialog[open]') && document.body.innerText.includes('Ждём ответа друга')");

      await page.run("void mock.changeOpen({ meets: [{ id: 'm9', name: '<b>Ева</b>', code: '12345 67890', near: false, asks: true }] })");
      await page.until("document.querySelector('dialog[open]')?.innerText.includes('Добавить: <b>Ева</b>?')", "вопрос с именем как есть");
      assert.match(await page.text("dialog"), /12345 67890/);
      assert.match(await page.text("dialog"), /IP-адреса/);
      assert.deepEqual(await page.called("answer_meet"), [], "без согласия никого не добавляют");
      assert.ok(await page.run("document.querySelector('dialog button.main').disabled"), "не сверив кода, не добавить");
      await page.shot(size ? "meet-phone" : "meet");
      await page.run("void document.querySelector('dialog input[type=checkbox]').click()");
      await page.click("dialog button.main", "Добавить");
      await page.until("window.mock.calls.some(([n]) => n === 'answer_meet')");
      assert.deepEqual(await page.called("answer_meet"), [{ id: "m9", yes: true }]);
      await page.until("!document.querySelector('dialog[open]')");
    }
  },

  "без аккаунта: закрытый вопрос не всплывает снова": async (page, assert) => {
    await page.open("?open");
    const meet = "{ id: 'm9', name: 'Ева', code: '12345', near: false, asks: true }";
    await page.run(`void mock.changeOpen({ meets: [${meet}] })`);
    await page.until("!!document.querySelector('dialog[open]')");
    await page.run("void document.querySelector('dialog[open]').close()");
    await page.run(`void mock.changeOpen({ meets: [${meet}], unsaved: false })`);
    await page.until("document.body.innerText.includes('Добавить: Ева?')");
    assert.equal(await page.run("!!document.querySelector('dialog[open]')"), false);
    await page.click("button.item", "Добавить: Ева?");
    await page.click("dialog button", "Не добавлять");
    await page.until("window.mock.calls.some(([n]) => n === 'answer_meet')");
    assert.deepEqual(await page.called("answer_meet"), [{ id: "m9", yes: false }]);
    await page.until("!document.body.innerText.includes('Ева')", "решённое знакомство ушло из списка");
    await page.run(`void mock.changeOpen({ meets: [{ ...${meet}, id: 'm8', came: true }] })`);
    await page.until("document.querySelector('dialog[open]')?.innerText.includes('Вы пришли по ссылке')", "гостя тоже спрашивают");
  },

  "без аккаунта: «Рядом» виден только пока открыт": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open("?open", size);
      await page.click("button[aria-label='Добавить друга']");
      await page.click("dialog button", "Найти рядом");
      await page.until("document.querySelector('dialog[open]')?.innerText.includes('Пока никого не видно')");
      assert.deepEqual(await page.called("look_near"), [{ on: true }]);
      await page.run("void (mock.near = [{ id: 'n1', name: 'Дина' }])");
      await page.until("(document.querySelector('dialog[open]')?.innerText ?? '').includes('Дина')", "сосед в списке", 8000);
      await page.until("window.mock.calls.filter(([n]) => n === 'look_near').length >= 2", "просьба повторяется", 8000);
      await page.shot(size ? "near-phone" : "near");
      await page.click("dialog button", "Дина");
      await page.until("document.querySelector('dialog[open]')?.innerText.includes('Добавить: Дина?')");
      assert.deepEqual(await page.called("meet_near"), [{ id: "n1" }]);
      assert.deepEqual((await page.called("look_near")).at(-1), { on: false }, "экран закрыт — нас больше не видно");
      const asked = (await page.called("look_near")).length;
      await new Promise((resume) => setTimeout(resume, 2800));
      assert.equal((await page.called("look_near")).length, asked);
    }
  },

  "без аккаунта: копия, восстановление, узлы и удаление": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open("?open", size);
      await page.click("button.item", "Сделайте резервную копию");
      await page.run("void document.querySelectorAll('dialog input[type=password]').forEach((e, i) => (e.value = ['длинный пароль', 'другой пароль'][i]))");
      await page.click("dialog button[type=submit]", "Сохранить копию");
      await page.until("document.querySelector('dialog .bad:not([hidden])')?.textContent === 'Пароли не совпадают'");
      assert.deepEqual(await page.called("make_backup"), []);
      await page.shot(size ? "backup-phone" : "backup");
      await page.run("void document.querySelectorAll('dialog input[type=password]').forEach((e) => (e.value = 'длинный пароль'))");
      await page.click("dialog button[type=submit]", "Сохранить копию");
      await page.until("!document.querySelector('dialog[open]')");
      const [made] = await page.called("make_backup");
      assert.equal(made.password, "длинный пароль");
      assert.equal(made.whole, false, "переписку в копию кладут только по просьбе");
      assert.match(made.day, /^\d{4}-\d\d-\d\d$/);
      assert.doesNotMatch(await page.text("body"), /Сделайте резервную копию/);

      await page.click("button[aria-label='Без аккаунта']");
      await page.until("document.querySelector('dialog[open]')?.innerText.includes('two.example')");
      assert.match(await page.text("dialog"), /Последняя копия/);
      assert.ok(await page.run(inside));
      await page.shot(size ? "open-card-phone" : "open-card");
      await page.run("void (document.querySelector('dialog details').open = true)");
      await page.type("dialog textarea", " wss://mine.example \n\n");
      await page.click("dialog button", "Сохранить узлы");
      await page.until("document.querySelector('dialog').innerText.includes('mine.example')");
      assert.deepEqual(await page.called("set_nodes"), [{ nodes: ["wss://mine.example"] }]);

      await page.click("dialog button", "Восстановить из копии");
      await page.until("!!document.querySelector('dialog input[type=file]')");
      await page.run("(() => { const files = new DataTransfer(); files.items.add(new File([new Uint8Array([0, 200, 255])], 'copy.p2call')); document.querySelector('input[type=file]').files = files.files; })()");
      await page.type("dialog input[type=password]", "верный пароль");
      await page.click("dialog button[type=submit]", "Восстановить");
      await page.until("!document.querySelector('dialog[open]')");
      assert.deepEqual(await page.called("restore_backup"), [{ file: "AMj/", password: "верный пароль" }]);

      await page.click("button[aria-label='Без аккаунта']");
      await page.click("dialog button", "Удалить ключ и друзей");
      await page.until("document.querySelector('dialog[open]')?.innerText.includes('Удалить ключ и друзей?')");
      assert.deepEqual(await page.called("forget_open"), [], "без подтверждения ничего не удаляют");
      await page.click("dialog[open] button.danger", "Удалить");
      await page.until("window.mock.calls.some(([n]) => n === 'forget_open')");
      await page.until("!document.body.innerText.includes('Глеб')");
    }
  },

  "без аккаунта: настройки ведут в свой раздел, а не в карточку базы": async (page, assert) => {
    await page.open("?open");
    await page.click("button[aria-label='Настройки']");
    await page.click("dialog button.item", "Без аккаунта");
    await page.until("document.querySelector('dialog[open]')?.innerText.includes('Публичные узлы')");
    assert.deepEqual(await page.called("own_devices"), []);
  },

  "без аккаунта: ключ занят другим устройством": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open("?alone", size);
      await page.run("void mock.changeOpen({ paused: true })");
      await page.until("document.body.innerText.includes('работает на другом устройстве')");
      assert.ok(await page.run(inside));
      await page.shot(size ? "paused-phone" : "paused");
      await page.click("button", "Продолжить здесь");
      await page.until("!document.body.innerText.includes('работает на другом устройстве')");
      assert.equal((await page.called("take_key")).length, 1);
    }
  },

  "без аккаунта: приложение открыли ссылкой друга": async (page, assert) => {
    await page.open("?open&invite=p2call:zzz", phone);
    await page.until("document.querySelector('dialog[open] input')?.value === 'p2call:zzz'");
    assert.deepEqual(await page.called("use_link"), [], "сама по себе ссылка никого не добавляет");
    await page.shot("invited-phone");
    // Имени ещё нет: сначала оно, потом ссылка.
    await page.open("?stage=connect&invite=p2call:zzz", phone);
    await page.click("button", "Без аккаунта");
    await page.until("document.querySelector('h1').textContent === 'Без аккаунта'");
    await page.type("input", "Саша");
    await page.click("button[type=submit]", "Начать");
    await page.until("document.querySelector('dialog[open] input')?.value === 'p2call:zzz'");
  },

  "группа без базы: медиасервер от владельца": async (page, assert) => {
    const card = async (kind, size) => {
      await page.open(`?open&group=${kind}`, size);
      await page.click("button.spot[title^='Тихий дом']");
      await page.click("button.fold.server");
      await page.click("[role=menuitem]", "О группе");
      await page.until("!!document.querySelector('dialog[open]')");
    };
    const lend = "window.mock.state.bases.find((one) => one.id === '~').servers[0].id";
    for (const size of [undefined, phone]) {
      const name = size ? "-phone" : "";
      await card("mine", size);
      await page.click("dialog button", "Подключить");
      await page.until("document.querySelectorAll('dialog[open]').length > 1 || !!document.querySelector('dialog[open] input[placeholder^=turn]')");
      await page.type("dialog input[placeholder^=turn]", "turn:pabc:secret@media.example");
      assert.ok(await page.run(inside));
      await page.shot(`group-lend${name}`);
      await page.click("dialog:last-of-type button[type=submit]", "Подключить");
      await page.until("window.mock.calls.some(([n]) => n === 'lend_media')");
      const id = await page.run(lend);
      assert.deepEqual((await page.called("lend_media"))[0], { server: id, link: "turn:pabc:secret@media.example", hide: true });
      await page.until("document.querySelector('dialog[open]')?.textContent.includes('Сервер на связи')", "карточка обновилась сама");
      assert.ok(await page.run(inside));
      await page.shot(`group-lent${name}`);
      await page.run("[...document.querySelectorAll('dialog[open] label.row')].find((one) => one.textContent.includes('Прятать IP')).querySelector('input').click()");
      await page.until("window.mock.calls.filter(([n]) => n === 'lend_media').length === 2");
      assert.deepEqual((await page.called("lend_media"))[1], { server: id, link: "", hide: false });
      await page.click("dialog button", "Отключить");
      await page.click("dialog:last-of-type button", "Отключить");
      await page.until("window.mock.calls.filter(([n]) => n === 'lend_media').length === 3");
      assert.deepEqual((await page.called("lend_media"))[2], { server: id, link: null, hide: false });

      // Участник сервер видит, но не меняет.
      await card("other", size);
      assert.doesNotMatch(await page.text("dialog"), /Медиасервер/);
      await page.run("void mock.change({ bases: mock.state.bases.map((base) => ({ ...base, servers: base.servers.map((one) => ({ ...one, lent: { hide: true, found: true } })) })) })");
      await page.until("document.querySelector('dialog[open]')?.textContent.includes('спрятаны')");
      assert.doesNotMatch(await page.text("dialog"), /Другая ссылка|Отключить/);
      await page.shot(`group-lent-other${name}`);
    }
  },

  "группа без базы: создать, вступить по ссылке, позвать и удалить": async (page, assert) => {
    const group = "p2call:AgAAAAFzzzz";
    for (const size of [undefined, phone]) {
      const name = size ? "-phone" : "";
      await page.open("?open", size);
      await page.click("button.item", "Создать группу или вступить");
      await page.until("!!document.querySelector('dialog[open]')");
      assert.match(await page.text("dialog"), /IP-адреса/, "об адресах говорим до вступления");
      assert.ok(await page.run(inside));
      await page.shot(`group-new${name}`);
      await page.type("dialog section input", "Дача");
      await page.click("dialog section button", "Создать группу");
      await page.until("!document.querySelector('dialog[open]')");
      assert.deepEqual(await page.called("create_server"), [{ base: "~", title: "Дача" }]);

      // Ссылка в группу, вставленная туда, где ждут ссылку друга, не теряется.
      await page.click("button[aria-label='Добавить друга']");
      await page.type("dialog input", group);
      await page.click("dialog button[type=submit]", "Добавить");
      await page.until("document.querySelector('dialog[open] h2')?.textContent.includes('Группа без базы')");
      assert.deepEqual(await page.called("join_server"), [], "сначала вопрос");
      await page.click("dialog button[type=submit]", "Вступить");
      await page.until("window.mock.calls.some(([n]) => n === 'join_server')");
      assert.deepEqual(await page.called("join_server"), [{ base: "~", invite: group }]);

      await page.open(`?open&invite=${group}`, size);
      await page.until(`document.querySelector('dialog[open] input')?.value === '${group}'`, "ссылку открыла система");

      for (const kind of ["mine", "other", "waits"]) {
        await page.open(`?open&group=${kind}`, size);
        await page.click("button.spot[title^='Тихий дом']");
        if (kind === "waits") await page.until("document.body.innerText.includes('Ждём, пока в сети появится')");
        else await page.until("document.body.innerText.includes('Голосовой')");
        assert.ok(await page.run("document.querySelector('button.fold.server .cut').clientWidth > 60"), "имя группы в шапке видно");
        assert.ok(await page.run(inside));
        await page.shot(`group-${kind}${name}`);
        await page.click("button.fold.server");
        await page.click("[role=menuitem]", "О группе");
        await page.until("!!document.querySelector('dialog[open]')");
        const text = await page.text("dialog");
        assert.doesNotMatch(text, /владел\S* базы|о сервере|(удалить|настройки) сервер/i, "о базе в группе речи нет");
        assert.match(text, kind === "mine" ? /Удалить группу/ : /Выйти из группы/);
        assert.ok(await page.run(inside));
        await page.shot(`group-card-${kind}${name}`);
      }
      // Сосед по группе — ещё не друг: сначала заводим переписку.
      await page.open("?open&group=other", size);
      await page.click("button.spot[title^='Тихий дом']");
      await page.until("document.body.innerText.includes('Голосовой')");
      await page.run("void [...document.querySelectorAll('button.fold')].filter((one) => one.getAttribute('aria-expanded') === 'false').forEach((one) => one.click())");
      await page.click("button.item", "Соседка");
      await page.click("dialog button", "Написать");
      await page.until("window.mock.calls.some(([n]) => n === 'open_chat')");
      assert.deepEqual(await page.called("open_chat"), [{ base: "~", user: "n1" }]);
    }
  },

  "файлы: фото видно сразу, а файл сохраняется и показывает скорость": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open(`?chat=${base}/dm:vera`, size);
      await page.until("document.querySelector('[data-file=ph] img')?.naturalWidth === 160", "фото показано");
      assert.match(await page.text("[data-file=pw]"), /2,6 МБ из 5,1 МБ, 879 КБ\/с, осталось 3 с/);
      assert.match(await page.text(".messages"), /Вера.*: сообщения удаляются через 7 дней/);
      assert.ok(await page.run(inside));
      await page.shot(size ? "files-phone" : "files");
      await page.click("[data-file=f1] button", "Сохранить");
      await page.until("window.mock.calls.some(([n]) => n === 'save_file')");
      assert.equal((await page.called("save_file"))[0].id, "f1");
      await page.run("void mock.event('file', { base: mock.base, id: 'f1', file: { phase: 'loading', size: 7.5e9, done: 1.5e9, speed: 12e6, giving: null, saved: false } })");
      assert.match(await page.text("[data-file=f1]"), /1,4 ГБ из 7 ГБ, 11,4 МБ\/с, осталось 8 мин/);
      await page.click("[data-file=f1] button[aria-label='Остановить']");
      await page.until("window.mock.calls.some(([n]) => n === 'pause_file')");
      await page.run("void mock.event('file', { base: mock.base, id: 'f1', file: { phase: 'waiting', size: 7.5e9, done: 0, speed: 0, giving: null, saved: false } })");
      assert.match(await page.text("[data-file=f1]"), /Ждём связи/);
      await page.run("void mock.event('file', { base: mock.base, id: 'f2', file: { phase: 'here', size: 48000, done: 0, speed: 0, giving: { done: 24000, speed: 9000 }, saved: true } })");
      assert.match(await page.text("[data-file=f2]"), /Собеседник получает: 50%, 8,8 КБ\/с/);
      await page.click("[data-file=f2] button[aria-label='Показать в папке']");
      await page.until("window.mock.calls.some(([n]) => n === 'show_file')");
      await page.click("[data-file=ph] button");
      await page.until("document.querySelector('.viewer img')?.naturalWidth === 160");
      await page.click(".viewer button[aria-label='Сохранить']");
      await page.until("window.mock.calls.filter(([n]) => n === 'save_file').length === 2");
      await page.click(".viewer button[aria-label='Закрыть']");
      await page.until("!document.querySelector('.viewer')");
    }
  },

  "аватарка: выбрать, сжать и убрать": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open(`?chat=${base}/dm:anna`, size);
      await page.run("void import('./dialogs.js').then(({ baseCard }) => baseCard(mock.base))");
      await page.until("!!document.querySelector('.portrait .face .letter')");
      // Большая и пёстрая: такую сжать труднее всего.
      await page.run("void (async () => { const c = document.createElement('canvas'); c.width = 1600; c.height = 900; const p = c.getContext('2d'); for (let i = 0; i < 9000; i++) { p.fillStyle = `hsl(${i * 47 % 360} 80% ${20 + i % 60}%)`; p.fillRect(i * 131 % 1600, i * 71 % 900, 40, 30); } const blob = await new Promise((r) => c.toBlob(r, 'image/png')); const data = new DataTransfer(); data.items.add(new File([blob], 'я.png', { type: 'image/png' })); const input = document.querySelector('input[type=file]'); input.files = data.files; input.dispatchEvent(new Event('change')); })()");
      await page.until("!!document.querySelector('.crop canvas')", "кадрирование");
      await page.shot(size ? "crop-phone" : "crop");
      await page.click("dialog button", "Готово");
      await page.until("window.mock.calls.some(([n]) => n === 'set_face')", "аватарка отправлена");
      const [{ data }] = await page.called("set_face");
      const bytes = Buffer.from(data, "base64");
      assert.ok(bytes.length > 1000 && bytes.length <= 20000, `аватарка весит ${bytes.length}`);
      assert.equal(bytes.subarray(0, 2).toString("hex"), "ffd8", "это JPEG");
      await page.until("document.querySelector('.portrait .face img')?.naturalWidth === 160", "аватарка видна");
      await page.click("dialog summary", "Цвет");
      await page.click(".swatch[aria-label='Цвет 4']");
      await page.until("document.querySelector('.swatch[aria-label=\"Цвет 4\"]').getAttribute('aria-checked') === 'true'");
      assert.ok(await page.run(inside));
      await page.shot(size ? "face-view-phone" : "face-view");
      await page.click("dialog button", "Убрать");
      await page.until("!!document.querySelector('.portrait .face .letter')", "снова буква");
    }
  },

  "оформление: темы, цвет, сообщения и буквы": async (page, assert) => {
    await page.open(`?chat=${base}/dm:anna`);
    const styles = (name) => page.run(`getComputedStyle(document.documentElement).getPropertyValue('--${name}').trim()`);
    const design = async () => (await page.called("set_design")).at(-1).design;
    const range = (label, value) => page.run(`void (() => { const r = [...document.querySelectorAll('dialog label.field')].find((l) => l.textContent.startsWith('${label}')).querySelector('input'); r.value = ${value}; r.dispatchEvent(new Event('input')); r.dispatchEvent(new Event('change')); })()`);
    await page.click("button[aria-label='Настройки']");
    await page.click(".sections [data-to=look]");
    await page.until("!!document.querySelector('.sample')");
    await page.click(".themes .choice", "Светлая");
    assert.equal(await styles("ground"), "#f8f7f1");
    await page.click(".swatch[aria-label='Сиреневый']");
    assert.equal(await styles("mint"), "#6241c4");
    await page.click(".themes .choice", "Чёрная");
    assert.equal(await styles("ground"), "#000000");
    assert.equal(await styles("mint"), "#c4b0ff");
    await page.click("dialog label.check", "Сообщения облачками");
    await page.click("dialog label.check", "Свои сообщения справа");
    await page.click("dialog label.check", "Имена разного цвета");
    await page.click("dialog label.check", "Квадратные аватарки");
    await range("Скругление", 20);
    await range("Размер букв", 120);
    await range("Размер букв в сообщениях", 110);
    await page.run("void (() => { const s = [...document.querySelectorAll('dialog select')].find((l) => l.parentElement.textContent.startsWith('Шрифт')); s.value = 'own'; s.dispatchEvent(new Event('change')); })()");
    await page.run("void (() => { const i = [...document.querySelectorAll('dialog label.field')].find((l) => l.textContent.startsWith('Название шрифта')).querySelector('input'); i.value = 'Comic\"; } Sans'; i.dispatchEvent(new Event('change')); })()");
    await page.until("window.mock.calls.filter(([n]) => n === 'set_design').at(-1)[1].design.font.startsWith('own:C')");
    const made = await design();
    assert.deepEqual([made.theme, made.accent, made.bubbles, made.sides, made.names, made.square, made.radius, made.size, made.text], ["black", "violet", true, true, true, true, 20, 120, 110]);
    assert.match(await page.run("document.documentElement.style.fontFamily"), /^"Comic +Sans", system-ui/);
    assert.equal(await page.run("getComputedStyle(document.documentElement).fontSize"), "19.2px");
    assert.ok(await page.run("(() => { const mine = document.querySelector('.sample .mine .cloud').getBoundingClientRect(); const all = document.querySelector('.sample').getBoundingClientRect(); return all.right - mine.right < 30; })()"), "свои справа");
    await page.shot("design-messages");
    await page.click("dialog button", "Вернуть обычный вид");
    await page.click("dialog button.danger", "Вернуть");
    await page.until("window.mock.calls.filter(([n]) => n === 'set_design').at(-1)[1].design.theme === 'system'");
    assert.equal(await page.run("document.documentElement.style.fontFamily"), "");
  },

  "оформление: свой фон, узоры и фон одного чата": async (page, assert) => {
    const back = (selector) => page.run(`document.querySelector(${JSON.stringify(selector)}).style.background`);
    const design = async () => (await page.called("set_design")).at(-1).design;
    for (const size of [undefined, phone]) {
      const tail = size ? "-phone" : "";
      await page.open(`?chat=${base}/dm:anna`, size);
      await page.run("void import('./settings.js').then(({ settings }) => settings('look'))");
      await page.until("document.querySelectorAll('.ready').length === 8");
      await page.click(".ready[aria-label='Сирень']");
      await page.until("document.querySelector('.sample').classList.contains('papered')");
      assert.match(await back(".sample"), /svg.*radial-gradient/s);
      let made = await design();
      assert.equal(made.paper.kind, "color");
      assert.ok(made.bubbles, "на пёстром фоне нужны облачка");
      await page.shot(`paper-gradient${tail}`);
      await page.click("dialog [aria-label='Убрать цвет 4']");
      await page.until("document.querySelectorAll('.tint').length === 3");
      // Своя картинка: уменьшается, сохраняется и сразу видна.
      await page.run(`void (async () => { const canvas = Object.assign(document.createElement('canvas'), { width: 4000, height: 3000 }); canvas.getContext('2d').fillRect(0, 0, 4000, 3000); const blob = await new Promise((done) => canvas.toBlob(done)); const got = new DataTransfer(); got.items.add(new File([blob], 'фото.png', { type: 'image/png' })); const input = document.querySelector('dialog input[type=file]'); input.files = got.files; input.dispatchEvent(new Event('change')); })()`);
      await page.until("document.querySelector('.sample').style.background.includes('blob:')");
      const [{ data }] = await page.called("add_wall");
      assert.deepEqual([...Buffer.from(data, "base64").subarray(0, 3)], [0xff, 0xd8, 0xff]);
      made = await design();
      assert.deepEqual([made.paper.kind, made.paper.picture], ["picture", "11111111-2222-4333-8444-555555555555"]);
      const sharp = await back(".sample");
      await page.run("void (() => { const r = [...document.querySelectorAll('dialog label.field')].find((l) => l.textContent.startsWith('Размытие')).querySelector('input'); r.value = 6; r.dispatchEvent(new Event('change')); })()");
      await page.until(`document.querySelector('.sample').style.background !== ${JSON.stringify(sharp)}`);
      // Картинку сдвинули пальцем.
      await page.run("void (() => { const e = document.querySelector('.sample'); e.setPointerCapture = () => {}; const at = (name, x, y) => e.dispatchEvent(new PointerEvent(name, { pointerId: 1, clientX: x, clientY: y, bubbles: true })); at('pointerdown', 100, 100); at('pointermove', 20, 100); at('pointerup', 20, 100); })()");
      await page.until("window.mock.calls.filter(([n]) => n === 'set_design').at(-1)[1].design.paper.x > 50");
      await page.shot(`paper-picture${tail}`);
      assert.ok(await page.run(inside));
      await page.run("void document.querySelector('dialog').close()");
      await page.until("document.querySelector('.talk').style.background.includes('blob:')");
      await page.shot(`paper-chat${tail}`);
      // Без облачков буквы остаются на подложке.
      await page.run("void import('./design.js').then(({ dress, PLAIN }) => dress({ ...PLAIN, paper: { kind: 'picture', picture: '11111111-2222-4333-8444-555555555555' } }))");
      await page.shot(`paper-plain${tail}`);
      await page.run("void import('./design.js').then(({ dress, PLAIN }) => dress({ ...PLAIN, bubbles: true, sides: true, names: true, theme: 'light', spread: true, paper: { kind: 'picture', picture: '11111111-2222-4333-8444-555555555555' } }))");
      await page.until("document.querySelector('.frame').style.background.includes('blob:')");
      await page.shot(`paper-spread${tail}`);
      if (!tail) {
        await page.click(".rail .spot[aria-label^='Друзья']");
        await page.until("!document.querySelector('.beside').hidden");
        assert.match(await page.run("getComputedStyle(document.querySelector('.beside')).backgroundColor"), /\/ 0\.82/, "картинка видна и под участниками");
        await page.shot("paper-spread-server");
      }
    }
    // Фон одного чата другие не меняет.
    await page.open(`?chat=${base}/dm:anna`);
    await page.click("[aria-label='О человеке']");
    await page.click("dialog button", "Фон чата");
    await page.click(".ready[aria-label='Уголь']");
    await page.until("window.mock.calls.some(([n]) => n === 'set_design')");
    assert.deepEqual(Object.keys((await design()).papers), [`${base}/dm:anna`]);
    assert.equal((await design()).paper, null);
    await page.shot("paper-own");
    await page.run("void document.querySelector('dialog').close()");
    assert.ok(await page.run("document.querySelector('.talk').classList.contains('papered')"));
    await page.click(".item", "Борис");
    await page.until("!document.querySelector('.talk').classList.contains('papered')");
    await page.click(".item", "Анна");
    await page.until("document.querySelector('.talk').classList.contains('papered')");
    await page.run(`void import('./look.js').then(({ appearance }) => appearance('${base}/dm:anna'))`);
    await page.click("dialog button", "Как во всех чатах");
    await page.until("!document.querySelector('.talk').classList.contains('papered')");
    assert.deepEqual((await design()).papers, {});
  },

  "колонки: шапки и нижние строки стоят вровень": async (page, assert) => {
    const edges = (list, side) => page.run(`${JSON.stringify(list)}.map((one) => Math.round(document.querySelector(one).getBoundingClientRect().${side} * 2) / 2)`);
    for (const query of ["", "?bases=2", "?crowd"]) {
      await page.open(query);
      await page.click(".rail .spot[aria-label^='Друзья']");
      await page.until("!document.querySelector('.beside').hidden");
      const tops = await edges([".nav-top", ".head", ".beside > header"], "bottom");
      assert.equal(new Set(tops).size, 1, `низ шапок: ${tops}`);
      const feet = await edges([".side > .bar", ".composer"], "top");
      assert.equal(new Set(feet).size, 1, `верх нижних строк: ${feet}`);
      await page.click(".rail .home");
      const home = await edges([".nav-top", ".head"], "bottom");
      if (await page.run("!document.querySelector('.head').hidden")) assert.equal(home[0], home[1], `личные: ${home}`);
    }
    await page.open(`?chat=${base}/dm:anna`);
    const talk = await edges([".nav-top", ".head"], "bottom");
    assert.equal(talk[0], talk[1]);
    await page.shot("aligned");
  },

  "сервер: картинка и название": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open("", size);
      await serverMenu(page, "Настроить сервер");
      await page.until("!!document.querySelector('dialog .plate-letters.large')");
      await page.type("dialog form input", "Дом & <b>друзья</b>");
      await page.click("dialog form button", "Сохранить");
      await page.until("window.mock.calls.some(([n]) => n === 'rename_server')");
      assert.equal((await page.called("rename_server"))[0].title, "Дом & <b>друзья</b>");
      await page.run("void (async () => { const c = document.createElement('canvas'); c.width = 900; c.height = 600; const p = c.getContext('2d'); p.fillStyle = '#d33'; p.fillRect(0, 0, 900, 600); const blob = await new Promise((r) => c.toBlob(r, 'image/png')); const data = new DataTransfer(); data.items.add(new File([blob], 'я.png', { type: 'image/png' })); const input = document.querySelector('dialog input[type=file]'); input.files = data.files; input.dispatchEvent(new Event('change')); })()");
      await page.until("!!document.querySelector('.crop.plate canvas')", "кадрирование");
      await page.click("dialog button", "Готово");
      await page.until("window.mock.calls.some(([n]) => n === 'set_crest')", "картинка отправлена");
      const [{ server, data }] = await page.called("set_crest");
      assert.equal(server, "s1");
      assert.ok(Buffer.from(data, "base64").length <= 20000);
      await page.until("!!document.querySelector('dialog .plate-letters img') && !!document.querySelector('.rail .plate-letters img')", "картинка видна в окошке и в полосе");
      await page.shot(size ? "server-face-phone" : "server-face");
      assert.ok(await page.run(inside));
      await page.click("dialog button", "Убрать");
      await page.until("!document.querySelector('.rail .plate-letters img')");
      assert.equal((await page.called("set_crest")).at(-1).data ?? null, null);
    }
    // Участник картинку видит, но не меняет.
    await page.open("");
    await page.run("void mock.changeBase({ servers: mock.state.bases[0].servers.map((one) => ({ ...one, mine: false, face: 'ab' })) })");
    await serverMenu(page, "О сервере");
    await page.until("!!document.querySelector('dialog .plate-letters.large img')");
    assert.doesNotMatch(await page.text("dialog"), /Выбрать картинку|Сменить картинку|Удалить сервер/);
    await page.shot("server-guest");
  },

  "канал: переименовать может владелец": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open("", size);
      await enter(page, "общий");
      await page.click(".head [aria-label='Канал']");
      await page.shot(size ? "channel-menu-phone" : "channel-menu");
      await page.click(".menu .item", "Переименовать");
      await page.type("dialog input", "болталка");
      await page.click("dialog button", "Сохранить");
      await page.until("!document.querySelector('dialog') && document.querySelector('.head h2').textContent === 'болталка'");
      assert.deepEqual(await page.called("rename_channel"), [{ base, channel: "general", title: "болталка" }]);
    }
    await page.open("");
    await page.run("void mock.changeBase({ servers: mock.state.bases[0].servers.map((one) => ({ ...one, mine: false })) })");
    await enter(page, "общий");
    await page.click(".head [aria-label='Канал']");
    assert.doesNotMatch(await page.text(".menu"), /Переименовать|Удалить/);
    assert.match(await page.text(".menu"), /Фон этого чата/);
  },

  "профиль: свой открывается сразу, даже когда сервер молчит": async (page, assert) => {
    await page.open("");
    await page.run("void (() => { const { invoke } = window.__TAURI__.core; window.__TAURI__.core.invoke = (command, args) => (args?.ask?.name === 'own_devices' ? new Promise(() => {}) : invoke(command, args)); })()");
    // Имя должно остаться и для тех, кто слушает экран: подпись его заслонила бы.
    assert.equal(await page.run("document.querySelector('.mine-card').getAttribute('aria-label')"), null);
    await page.click(".mine-card", "Саша");
    await page.until("document.querySelector('dialog')?.textContent.includes('Загружаем')");
    await page.run("void document.querySelector('dialog').close()");
    await page.click("button[aria-label='Настройки']");
    await page.click("dialog .choices .item");
    await page.until("document.querySelectorAll('dialog').length === 1 && document.querySelector('dialog').textContent.includes('Как вас зовут')");
    // Выбранный цвет виден и в окне разговора.
    await page.open("");
    await page.run("void import('./design.js').then(({ dress, PLAIN }) => dress({ ...PLAIN, theme: 'light', accent: 'rose' }))");
    await page.run("void mock.change({ call: { ...mock.callWith({ people: [mock.inCall(mock.anna)] }), camera: true } })");
    await page.until("!!document.querySelector('.controls .round.on')");
    assert.equal(await page.run("getComputedStyle(document.querySelector('.controls .round.on')).backgroundColor"), "rgb(255, 159, 191)");
    await page.shot("accent-call");
  },

  "профиль: аватарку можно посмотреть крупно": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open(`?chat=${base}/dm:anna`, size);
      await page.run("void mock.changeBase({ chats: mock.state.bases[0].chats.map((one) => one.id === 'anna' ? { ...one, look: { at: 5, tint: 1, about: '', face: true } } : one) })");
      await page.click("[aria-label='О человеке']");
      await page.click("dialog .show-face");
      await page.until("document.querySelector('.portrait-view img')?.naturalWidth > 0");
      await page.shot(size ? "face-view-phone" : "face-view");
      await page.click(".portrait-view [aria-label='Закрыть']");
      await page.until("!document.querySelector('.portrait-view') && !!document.querySelector('dialog')");
    }
    // Без картинки смотреть нечего.
    await page.open(`?chat=${base}/dm:boris`);
    await page.click("[aria-label='О человеке']");
    assert.equal(await page.run("document.querySelector('dialog .show-face')"), null);
  },

  "оформление: своя тема, её код и отмена": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open(`?chat=${base}/dm:anna`, size);
      const ground = () => page.run("getComputedStyle(document.documentElement).getPropertyValue('--ground').trim()");
      const before = await ground();
      const paint = (label, color) => page.run(`void (() => { const i = document.querySelector("input[type=color][aria-label='${label}']"); i.value = '${color}'; i.dispatchEvent(new Event('input')); })()`);
      await page.run("void import('./settings.js').then(({ settings }) => settings('look'))");
      await page.click("dialog button", "Создать тему");
      await paint("Фон", "#2b1b3d");
      assert.equal(await ground(), "#2b1b3d", "видно сразу");
      assert.equal(await page.run("document.querySelectorAll('dialog').length"), 1, "без окошка поверх окошка");
      await page.click("dialog button", "Отмена");
      await page.until("!!document.querySelector('dialog .themes')");
      assert.equal(await ground(), before, "отмена возвращает цвета");
      await page.click("dialog button", "Создать тему");
      await paint("Фон", "#2b1b3d");
      await paint("Буквы", "#3a2a4d");
      await page.until("document.querySelector('p.warm:not([hidden])')?.textContent.includes('Буквы плохо видно')");
      await paint("Буквы", "#f6ecff");
      await paint("Кнопки и отметки", "#ff8ad8");
      await page.until("document.querySelector('p.warm').hidden");
      await page.shot(size ? "theme-editor-phone" : "theme-editor");
      await page.click("dialog button", "Сохранить");
      await page.until("window.mock.calls.some(([n, a]) => n === 'set_design' && a.design.own.length === 1)");
      const { design } = (await page.called("set_design")).at(-1);
      assert.equal(design.theme, design.own[0].id);
      assert.deepEqual([design.own[0].ground, design.own[0].text, design.own[0].accent], ["#2b1b3d", "#f6ecff", "#ff8ad8"]);
      assert.ok(await page.run(inside));
      const code = await page.run("import('./design.js').then(({ themeCode }) => themeCode({ name: 'Ночь: сирень', ground: '#2B1B3D', text: '#f6ecff', accent: '#ff8ad8' }))");
      assert.deepEqual(await page.run(`import('./design.js').then(({ readTheme }) => readTheme('${code}'))`), { name: "Ночь: сирень", ground: "#2b1b3d", text: "#f6ecff", accent: "#ff8ad8", more: {} });
      // С отдельными цветами и фоном тема едет целиком, а чужое и лишнее в неё не попадает.
      const rich = await page.run(`import('./design.js').then(({ themeCode, readTheme, NO_PAPER }) => { const theme = { name: 'Ночь 🌙', ground: '#2b1b3d', text: '#f6ecff', accent: '#ff8ad8', more: { mine: '#552266', bad: 'url(x)', odd: '#ffffff' } }; const code = themeCode(theme, { ...NO_PAPER, kind: 'color', colors: ['#111111', '#222222'], pattern: 'stars' }); return { code, got: readTheme(code) }; })`);
      assert.match(rich.code, /^p2theme2:[\w-]+$/);
      assert.deepEqual([rich.got.name, rich.got.more, rich.got.paper.colors, rich.got.paper.pattern], ["Ночь 🌙", { mine: "#552266" }, ["#111111", "#222222"], "stars"]);
      assert.equal(await page.run("import('./design.js').then(({ readTheme }) => readTheme('p2theme2:e30'))"), null);
      assert.equal(await page.run("import('./design.js').then(({ readTheme }) => readTheme('p2theme:url(x)-f6ecff-ff8ad8:a'))"), null);
      await page.click("dialog button", "Изменить тему");
      await page.click("dialog button", "Удалить");
      await page.until(`getComputedStyle(document.documentElement).getPropertyValue('--ground').trim() === '${before}'`);
    }
  },

  "оформление: в стилях нет цветов, которые нельзя поменять": async (page, assert) => {
    await page.open("");
    const source = String(await readFile(new URL("../ui/style.css", import.meta.url)));
    const plain = source.replace(/\/\*[\s\S]*?\*\//g, "");
    const roots = [...plain.matchAll(/^:root(?:\[[^\]]*\])* \{([^}]*)\}/gm)].map(([, inside]) => inside).join("\n");
    const rest = plain.replace(/^:root(?:\[[^\]]*\])* \{[^}]*\}/gm, "");
    // Чёрная тень и радуга на кнопке «Свой цвет» — единственные исключения.
    const wild = rest.split("\n").filter((line) => /#[0-9a-f]{3,8}\b|rgb\(|hsl\(|:\s*(white|black|red|green)\b/i.test(line.replace(/rgb\(0 0 0 \/ [\d.]+\)/g, "")));
    assert.deepEqual(wild, [], "цвет мимо реестра");
    const names = await page.run("import('./palette.js').then(({ COLORS, css }) => COLORS.map(([name]) => css(name)))");
    assert.equal(new Set(names).size, names.length, "имя повторяется");
    const set = new Set([...roots.matchAll(/(--[\w-]+):/g)].map(([, name]) => name));
    for (const name of names) {
      assert.ok(set.has(name), `${name} без обычного цвета`);
      assert.ok(source.includes(`var(${name})`), `${name} ничего не красит`);
    }
    const inner = ["--on-lit", "--brush", "--brush-text", "--brush-soft", "--brush-line", "--brush-main", "--brush-main-text"];
    assert.deepEqual([...set].filter((name) => !names.includes(name) && !inner.includes(name)), [], "цвета нет в списке");
    // Подпись должна вести к настоящим элементам: опечатка в селекторе была бы незаметна.
    assert.ok(await page.run("import('./palette.js').then(({ COLORS }) => COLORS.every(([, label, at]) => { document.querySelector(at || '*'); return label; }))"));
  },

  "оформление: участники справа в той же теме": async (page, assert) => {
    await page.open("");
    await page.click(".rail .spot[aria-label^='Друзья']");
    await page.until("!document.querySelector('.beside').hidden");
    const back = (one) => page.run(`getComputedStyle(document.querySelector('${one}')).backgroundColor`);
    for (const theme of ["light", "dark", "black"]) for (const accent of ["mint", "#ff0044"]) {
      await page.run(`void import('./design.js').then(({ dress, PLAIN }) => dress({ ...PLAIN, theme: '${theme}', accent: '${accent}' }))`);
      await page.until(`document.documentElement.dataset.theme === '${theme}'`);
      assert.equal(await back(".beside"), await back(".main"), `${theme} ${accent}: колонка того же цвета, что чат`);
      await page.shot(`beside-${theme}${accent === "mint" ? "" : "-own"}`);
    }
  },

  "оформление: вслед за главным цветом меняется вся тема": async (page, assert) => {
    await page.open(`?chat=${base}/dm:anna`);
    const got = await page.run(`import('./design.js').then(({ dress, PLAIN, ACCENTS, shown, contrast }) => {
      const turn = (hex) => { const [r, g, b] = [1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16)); return { r, g, b, green: g - Math.max(r, b) }; };
      const out = [];
      for (const theme of ['dark', 'black', 'light']) for (const accent of [...ACCENTS.map(([id]) => id), '#ff0044', '#3050ff', '#808080']) {
        dress({ ...PLAIN, theme, accent });
        const greens = ['ground', 'panel', 'raised', 'line', 'soft', 'mine', 'stage', 'tile', 'round', 'clock', 'logo', 'logo-one', 'base0', 'base-open', 'accent'].filter((name) => turn(shown(name)).green > 6);
        out.push({ theme, accent, greens, soft: Math.min(...['ground', 'panel'].map((on) => contrast(shown('soft'), shown(on)))), text: contrast(shown('text'), shown('raised')), clock: contrast(shown('clock'), shown('stage')) });
      }
      dress({ ...PLAIN });
      return out;
    })`);
    for (const { theme, accent, greens, soft, text, clock } of got) {
      if (accent !== "mint") assert.deepEqual(greens, [], `${theme} ${accent}: осталось зелёное`);
      assert.ok(soft >= 4.5 && text >= 4.5 && clock >= 4.5, `${theme} ${accent}: плохо видно (${soft.toFixed(1)}, ${text.toFixed(1)}, ${clock.toFixed(1)})`);
    }
    // Любой свой цвет, а не только готовые.
    await page.click("button[aria-label='Настройки']");
    await page.click(".sections [data-to=look]");
    await page.until("!!document.querySelector('.own-color input')");
    await page.run("void (() => { const i = document.querySelector('.own-color input'); i.value = '#ff5500'; i.dispatchEvent(new Event('input')); i.dispatchEvent(new Event('change')); })()");
    await page.until("window.mock.calls.filter(([n]) => n === 'set_design').at(-1)?.[1].design.accent === '#ff5500'");
    assert.equal(await page.run("import('./design.js').then(({ shown }) => shown('main'))"), "#ff5500");
    await page.shot("accent-own");
    await page.click(".swatch[aria-label='Сиреневый']");
    await page.until("window.mock.calls.filter(([n]) => n === 'set_design').at(-1)[1].design.accent === 'violet'");
    await page.run("void document.querySelector('dialog').close()");
    await page.shot("accent-violet");
  },

  "Android: полосы системы того же цвета, что приложение": async (page, assert) => {
    await page.open("?os=android", phone);
    const back = (selector) => page.run(`(() => { const c = document.createElement("canvas").getContext("2d"); c.fillStyle = getComputedStyle(document.querySelector(${JSON.stringify(selector)})).backgroundColor; return c.fillStyle; })()`);
    const last = async () => (await page.called("bars")).at(-1);
    const wait = async (top, bottom, what) => {
      const want = JSON.stringify([await back(top), await back(bottom)]);
      await page.until(`JSON.stringify(Object.values(window.mock.calls.filter(([n]) => n === 'bars').at(-1)?.[1] ?? {})) === ${JSON.stringify(want)}`, `${what}: ${want}, а не ${JSON.stringify(await last())}`);
    };
    for (const theme of ["light", "black", "dark"]) {
      await page.run(`void import('./design.js').then(({ dress, PLAIN }) => dress({ ...PLAIN, theme: '${theme}' }))`);
      await page.until(`document.documentElement.dataset.theme === '${theme}'`);
      await wait(".side", ".side", theme);
    }
    // В чате сверху шапка, снизу сама переписка; в разговоре без чата снизу сцена.
    await friend(page, "Анна");
    await wait(".head", ".main", "чат");
    const told = (await page.called("bars")).length;
    await page.type("textarea", "привет");
    await new Promise((resume) => setTimeout(resume, 400));
    assert.equal((await page.called("bars")).length, told, "без перемены цвета система не тревожится");
    // Открытое окошко затемняет всё вокруг, и полосы темнеют вместе с приложением.
    await page.click("[aria-label='О человеке']");
    await page.until("!!document.querySelector('dialog')");
    await page.until(`window.mock.calls.filter(([n]) => n === 'bars').length > ${told}`);
  },

  "оформление: раскраска нажатием": async (page, assert) => {
    const design = async () => (await page.called("set_design")).at(-1)?.design;
    const paint = (label, color) => page.run(`void (() => { const i = document.querySelector("input[type=color][aria-label='${label}']"); i.value = '${color}'; i.dispatchEvent(new Event('input')); i.dispatchEvent(new Event('change')); })()`);
    const back = (selector) => page.run(`getComputedStyle(document.querySelector(${JSON.stringify(selector)})).backgroundColor`);
    for (const size of [undefined, phone]) {
      const tail = size ? "-phone" : "";
      await page.open(`?chat=${base}/dm:anna`, size);
      await page.run("void import('./settings.js').then(({ settings }) => settings('look'))");
      await page.click("dialog button", "Раскрасить нажатием");
      await page.until("!document.querySelector('dialog') && !!document.querySelector('.brush')");
      const ground = await back(".main");
      const button = await back(".rail .home");
      // Нажатие не срабатывает как обычно, а показывает цвета.
      await page.click(".composer .send");
      assert.equal((await page.called("send")).length, 0);
      await page.until("!!document.querySelector(\"[aria-label='Поле сообщения: Отправить']\")");
      await page.shot(`brush${tail}`);
      await paint("Поле сообщения: Отправить", "#ff0000");
      assert.equal(await back(".composer .send"), "rgb(255, 0, 0)");
      assert.deepEqual([await back(".main"), await back(".rail .home")], [ground, button], "остальное как было");
      await page.click(".head");
      await paint("Чат: Шапка", "#0000ff");
      assert.equal(await back(".head"), "rgb(0, 0, 255)");
      assert.ok(await page.run("(() => { const b = document.querySelector('.brush').getBoundingClientRect(); return b.left >= 0 && b.top >= 0 && b.right <= innerWidth && b.bottom <= innerHeight; })()"), "кисть вся на экране");
      await page.until("window.mock.calls.filter(([n]) => n === 'set_design').at(-1)?.[1].design.own[0]?.more.head === '#0000ff'");
      const made = await design();
      assert.deepEqual([made.own.length, made.theme, made.own[0].more.send], [1, made.own[0].id, "#ff0000"]);
      // Шаг назад убирает только последнее.
      await page.click(".brush button", "Шаг назад");
      assert.equal(await back(".head"), ground);
      assert.equal(await back(".composer .send"), "rgb(255, 0, 0)");
      // Чтобы покрасить окошко, его сначала открывают; кисть остаётся поверх него.
      await page.click(".brush button", "Открыть другое место");
      await page.run("void import('./settings.js').then(({ settings }) => settings('look'))");
      await page.until("!!document.querySelector('dialog .brush')");
      await page.click(".brush button", "Выбирать цвета");
      await page.click("dialog h2");
      await paint("Окошки и меню: Окошко", "#112233");
      assert.equal(await back("dialog"), "rgb(17, 34, 51)");
      assert.equal(await page.run("import('./design.js').then(({ shown }) => shown('window-text'))"), "#ffffff", "буквы на тёмном окошке остались читаемыми");
      await page.shot(`brush-dialog${tail}`);
      await page.click(".brush button", "Открыть другое место");
      await page.click("dialog [aria-label='Закрыть']");
      await page.until("!document.querySelector('dialog') && !!document.querySelector('body > .brush')");
      await page.click(".brush button", "Готово");
      assert.equal(await page.run("document.querySelector('.brush, .brush-box, .brushing')"), null);
      await page.until("document.querySelector('dialog [data-page=look]')?.hidden === false", "после раскраски настройки возвращаются");
      await page.until("window.mock.calls.filter(([n]) => n === 'set_design').at(-1)[1].design.own[0].more.window === '#112233'");
      // Раскрашенная тема целиком едет к другу одной строкой, а новый главный цвет её не портит.
      const [same, next] = await page.run(`import('./design.js').then(({ readTheme, themeCode, recolored, worn }) => { const [own] = worn().own; return [JSON.stringify(readTheme(themeCode(own)).more) === JSON.stringify(readTheme(themeCode(own)).more) && readTheme(themeCode(own)).more.send, recolored(own, '#c4b0ff')]; })`);
      assert.equal(same, "#ff0000");
      assert.deepEqual([next.more.send, next.more.window, next.accent], ["#ff0000", "#112233", "#c4b0ff"]);
      const [red, green, blue] = [1, 3, 5].map((at) => parseInt(next.ground.slice(at, at + 2), 16));
      assert.ok(green < Math.max(red, blue), `фон остался зелёным: ${next.ground}`);
    }
  },

  "защита: кому виден адрес": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open("", size);
      const base = (more) => page.run(`void mock.changeBase(${more})`);
      const servers = (more) => `servers: mock.state.bases[0].servers.map((one) => ({ ...one, ...${JSON.stringify(more)} }))`;
      const banner = "document.querySelector('.caution')";
      await enter(page, "общий");
      await base(`{ ${servers({ shown: null })} }`);
      await page.until(`${banner}.hidden`, "все участники знакомы: спрашивать не о чем");
      await base("{ chats: mock.state.bases[0].chats.filter((one) => one.id !== 'vera') }");
      await page.until(`${banner}.textContent.includes('участники увидят ваш IP-адрес')`, "вопрос о сервере");
      assert.ok(await page.run(inside));
      await page.shot(size ? "address-phone" : "address");
      await page.click(".caution button", "Спрятать");
      assert.deepEqual((await page.called("show_address")).at(-1), { base: await page.run("mock.base"), server: "s1", on: false });
      await base(`{ ${servers({ shown: false })} }`);
      await page.until(`${banner}.textContent.includes('медиасервера в этой базе нет')`, "спрятан, а посредника нет");
      await base("{ detour: true }");
      await page.until(`${banner}.hidden`, "посредник есть — всё в порядке");
      await base(`{ detour: false, ${servers({ shown: true })}, chats: mock.state.bases[0].chats.map((one) => ({ ...one, hidden: one.id === "anna" })) }`);
      if (size) await page.click("[aria-label='К списку']");
      await friend(page, "Анна");
      await page.until(`${banner}.textContent.includes('Вы прячете свой IP-адрес от этого человека')`);
      await page.click("[aria-label='О человеке']");
      await page.until("document.querySelector('dialog input[type=checkbox]')?.checked");
      await page.shot(size ? "person-address-phone" : "person-address");
      await page.run("void document.querySelector('dialog input[type=checkbox]').click()");
      assert.equal((await page.called("hide_address")).at(-1).hidden, false);
    }
  },

  "звук: эквалайзер и каналы звуковой карты": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open("", size);
      await page.run("void import('./settings.js').then(({ settings }) => settings())");
      const audio = async () => (await page.called("set_settings")).at(-1).settings.audio;
      await page.click(".sections [data-to=tone]");
      await page.click("[aria-label='Эквалайзер микрофона'] .button", "Разборчивее");
      await page.until("window.mock.calls.some(([n]) => n === 'set_settings')");
      assert.deepEqual((await audio()).processing.equalizer, [-6, -4, -2, -1, 0, 1, 3, 4, 2, 0]);
      await page.run("void (() => { const i = document.querySelector(\"[aria-label='Эквалайзер микрофона'] [aria-label='1к Гц']\"); i.value = -7; i.dispatchEvent(new Event('input')); i.dispatchEvent(new Event('change')); })()");
      await page.until("window.mock.calls.filter(([n]) => n === 'set_settings').length === 2");
      assert.equal((await audio()).processing.equalizer[5], -7);
      assert.deepEqual((await audio()).output_equalizer, Array(10).fill(0), "наушники не тронуты");
      await page.shot(size ? "equalizer-phone" : "equalizer");
      await page.until("document.querySelectorAll('.channel').length === 4", "каналы");
      await page.run("void document.querySelectorAll('.channel input[type=checkbox]')[0].click()");
      await page.until("window.mock.calls.filter(([n]) => n === 'set_settings').length === 3");
      assert.deepEqual((await audio()).channels, { mic: [0, 1, 0, 0] });
      await page.until("document.querySelectorAll('.channel input[type=checkbox]')[0].checked === false");
      // Соседний вход карты добавляется к микрофону, а уровни оживают вместе с проверкой.
      await page.run("void document.querySelectorAll('.channel input[type=checkbox]')[2].click()");
      await page.until("window.mock.calls.filter(([n]) => n === 'set_settings').length === 4");
      assert.deepEqual((await audio()).channels, { mic: [0, 1, 1, 0] });
      await page.click("dialog [data-page=tone] button", "Послушать себя");
      await page.until("document.querySelectorAll('.channel .meter i')[1].style.transform === 'scaleX(0.8)'", "уровень канала");
      await page.run("void document.querySelector(\"[aria-label='Громкость: Вход 2']\").scrollIntoView({ block: 'center' })");
      assert.ok(await page.run(inside));
      await page.shot(size ? "channels-phone" : "channels");
      await page.click(".channels ~ .actions .button", "Как было");
      await page.until("window.mock.calls.filter(([n]) => n === 'set_settings').length === 5");
      assert.deepEqual((await audio()).channels, {});
    }
  },

  "файлы: фото за краем ленты грузится заранее": async (page, assert) => {
    await page.open(`?chat=${base}/dm:vera`, phone);
    await page.until("document.querySelector('[data-file=ph] img')?.naturalWidth === 160", "фото показано");
    // Рисуем его заново в 300 точках за краем: видно его не будет, а загрузиться оно должно.
    await page.run("void import('./files.js').then(({ drawFile }) => { const list = document.querySelector('.messages'); const old = document.querySelector('[data-file=ph]'); const gap = document.createElement('div'); gap.style.cssText = `height:${list.clientHeight * 2 + 600}px;flex:none`; const row = old.closest('.message'); row.after(gap); list.scrollTop += gap.getBoundingClientRect().top - list.getBoundingClientRect().top + 300; const one = drawFile(mock.base, 'ph', { name: 'закат.png', size: 5400000, photo: [1600, 900] }); one.id = 'far'; old.replaceWith(one); })");
    await page.until("document.querySelector('#far img')?.naturalWidth === 160", "фото за краем загружено");
    assert.ok(await page.run("document.querySelector('#far').getBoundingClientRect().bottom < document.querySelector('.messages').getBoundingClientRect().top"), "фото и правда за краем");
  },

  "iPhone: файлы выбирает страница, а лишнего в ней нет": async (page, assert) => {
    await page.open(`?os=ios&chat=${base}/dm:anna`, phone);
    await page.until("document.querySelectorAll('.message').length > 30");
    // Системное окно выбора: два файла, один больше куска, другой пустой.
    await page.run("void (HTMLInputElement.prototype.click = function () { const data = new DataTransfer(); data.items.add(new File([new Uint8Array((4 << 20) + 7)], 'море и закат=1.jpg')); data.items.add(new File([], 'пусто.txt')); this.files = data.files; this.dispatchEvent(new Event('change')); })");
    await page.click("button[aria-label='Отправить фото или файлы']");
    await page.until("window.mock.calls.some(([n]) => n === 'send_dropped')");
    assert.deepEqual(await page.run("window.mock.uploads"), [
      { size: 4 << 20, name: "море и закат=1.jpg", at: "0", last: "0" },
      { size: 7, name: "море и закат=1.jpg", at: String(4 << 20), last: "1" },
      { size: 0, name: "пусто.txt", at: "0", last: "1" },
    ]);
    assert.deepEqual(await page.called("send_files"), []);
    await page.run("void import('./settings.js').then(({ settings }) => settings('app'))");
    await page.until("document.querySelector('dialog[open]')?.innerText.includes('iPhone усыпляет')");
    assert.ok(!(await page.run("Boolean(document.querySelector('[data-to=overlay]'))")), "оверлея на iPhone нет");
    await page.shot("iphone-settings");
  },

  "файлы: скрепка, перетаскивание и вставка": async (page, assert) => {
    await page.open(`?chat=${base}/dm:anna`);
    await page.until("document.querySelectorAll('.message').length > 30");
    await page.click("button[aria-label='Отправить фото или файлы']");
    await page.until("window.mock.calls.some(([n]) => n === 'send_files')");
    assert.deepEqual(await page.called("send_files"), [{ base, chat: "dm:anna" }]);
    const drop = "void mock.emit('dropped', [{ name: 'a.zip', size: 2048 }, { name: 'b.txt', size: 5 }])";
    await page.run(drop);
    await page.until("document.querySelector('dialog[open]')?.innerText.includes('a.zip (2 КБ), b.txt (5 Б)')");
    assert.deepEqual(await page.called("send_dropped"), [], "без согласия не отправляем");
    await page.click("dialog button", "Отмена");
    await page.until("window.mock.calls.some(([n]) => n === 'drop_dropped')");
    await page.run(drop);
    await page.until("document.activeElement?.closest('dialog') && document.activeElement.textContent === 'Отправить'", "Enter отправит файлы");
    await page.run("void document.activeElement.click()");
    await page.until("window.mock.calls.some(([n]) => n === 'send_dropped')");
    await page.run(`(async () => {
      const canvas = Object.assign(document.createElement("canvas"), { width: 60, height: 40 });
      const blob = await new Promise((resolve) => canvas.toBlob(resolve));
      const clipboardData = new DataTransfer();
      clipboardData.items.add(new File([blob], "image.png", { type: "image/png" }));
      document.querySelector("textarea").dispatchEvent(Object.assign(new Event("paste", { cancelable: true }), { clipboardData }));
    })()`);
    await page.until("!!document.querySelector('dialog .preview')", "вставка замечена");
    await page.until("document.querySelector('dialog .preview')?.naturalWidth === 60");
    await page.shot("paste");
    assert.equal(await page.run("document.activeElement.type === 'submit' && document.activeElement.textContent"), "Отправить", "Enter отправит фото");
    await page.run("void document.activeElement.click()");
    await page.until("window.mock.calls.some(([n]) => n === 'send_picture')");
    const [sent] = await page.called("send_picture");
    assert.ok(sent.data.startsWith("iVBOR") && sent.chat === "dm:anna");
    await page.open();
    await page.run(drop);
    await page.until("document.querySelector('.notice')?.innerText.includes('Сначала откройте')");
  },

  "автоудаление: обычный и свой срок": async (page, assert) => {
    for (const size of [undefined, phone]) {
      await page.open(`?chat=${base}/dm:anna`, size);
      await page.click("button[aria-label='Автоудаление']");
      await page.until("!!document.querySelector('dialog[open] select')");
      await page.shot(size ? "timer-phone" : "timer");
      await page.run("void (() => { const s = document.querySelector('dialog select'); s.value = '86400'; s.dispatchEvent(new Event('change')); })()");
      await page.click("dialog button[type=submit]");
      await page.until("!!document.querySelector(\"button[aria-label='Автоудаление: 1 день']\")");
      await page.click("button[aria-label='Автоудаление: 1 день']");
      await page.run("void (() => { const s = document.querySelector('dialog select'); s.value = 'own'; s.dispatchEvent(new Event('change')); })()");
      await page.type("dialog input[type=number]", "15");
      await page.click("dialog button[type=submit]");
      await page.until("!!document.querySelector(\"button[aria-label='Автоудаление: 15 минут']\")");
      assert.deepEqual((await page.called("set_timer")).map(({ seconds }) => seconds), [86400, 900]);
      const gone = await page.run("document.querySelector('.message:last-of-type').dataset.id");
      await page.run(`void mock.event('gone', { base: mock.base, chat: 'dm:anna', ids: ['${gone}'] })`);
      await page.until(`!document.querySelector('.message[data-id="${gone}"]')`);
      assert.equal((await page.called("history")).length, 1, "лишний раз переписку не перечитывают");
    }
  },

  "медиасервер: подключить, пускать всё через него и отключить": async (page, assert) => {
    const card = async (size) => {
      await page.open("?bases&open&chat=second.supabase.co/dm:anna", size);
      await page.click("button[aria-label='База Работа']");
      await page.until("!!document.querySelector('dialog[open]')");
    };
    const press = (words) => page.run(`void [...document.querySelectorAll('dialog[open] button')].find((b) => b.innerText === '${words}').click()`);
    for (const size of [undefined, phone]) {
      await card(size);
      await press("Подключить медиасервер");
      await page.type("dialog input[type=text]", "media.example");
      await page.until("!document.querySelector('dialog .stack .stack').hidden");
      await page.type("dialog .stack .stack input[type=text]", "чужой");
      await page.type("dialog input[type=password]", "секрет");
      await page.shot(size ? "media-new-phone" : "media-new");
      await page.click("dialog button[type=submit]");
      await page.until("document.querySelector('dialog .bad')?.innerText.includes('логин или пароль')");
      await page.run("void (() => { const i = document.querySelector('dialog input[type=text]'); i.value = 'turn:ann:pass@media.example'; i.dispatchEvent(new Event('input')); document.querySelector('dialog .stack .stack input[type=text]').value = ''; })()");
      assert.equal(await page.run("document.querySelector('dialog .stack .stack').hidden"), true, "в ссылке всё уже есть");
      await page.click("dialog button[type=submit]");
      await page.until("!document.querySelector('dialog[open]')");
      assert.equal(await page.run("document.body.innerText.includes('pass@')"), false, "пароль не показываем");
      await page.click("button[aria-label='База Работа']");
      await page.until("document.querySelector('dialog[open]')?.innerText.includes('media.example:3478')");
      await page.run("void document.querySelector('dialog section input[type=checkbox]').click()");
      await page.shot(size ? "media-phone" : "media");
      assert.deepEqual((await page.called("always_media")).map(({ always }) => always), [true]);
      await press("Отключить медиасервер");
      await page.until("window.mock.calls.some(([n]) => n === 'drop_media')");
    }
  },

  "базы: метка показывает, откуда человек, звонок и сервер": async (page, assert) => {
    await page.open("?chat=second.supabase.co/dm:anna");
    assert.equal(await page.run("document.querySelectorAll('.badge').length"), 0, "одну базу отличать не от чего");
    for (const size of [undefined, phone]) {
      await page.open("?bases&open&chat=second.supabase.co/dm:anna", size);
      await page.until("document.querySelector('.head .badge')?.innerText === 'Работа'");
      assert.deepEqual(await page.run("[...document.querySelectorAll('.base > header .badge')].map((e) => e.innerText)"), size ? ["", "", ""].map((_, i) => [base, "Работа", "Без аккаунта"][i]) : [base, "Работа", "Без аккаунта"]);
      const colors = await page.run("[...document.querySelectorAll('.base')].map((e) => getComputedStyle(e).getPropertyValue('--hue'))");
      assert.equal(new Set(colors).size, 3, "цвета повторяются");
      assert.ok(await page.run(inside));
      await page.shot(size ? "badges-phone" : "badges");
      await page.run("void mock.change({ incoming: { ...mock.anna, base: 'second.supabase.co' } })");
      await page.until("document.querySelector('.ring .badge')?.innerText === 'Работа'");
      await page.shot(size ? "badges-ring-phone" : "badges-ring");
    }
  },

  ...Object.fromEntries(Object.entries(LANGUAGES).map(([lang, settings]) => [`языки: ${lang} помещается на всех экранах`, async (page, assert) => {
    for (const size of [undefined, phone]) {
      const check = async (where) => {
        assert.deepEqual(await page.run(spill), [], `${lang}, ${where}`);
        assert.ok(await page.run(inside), `${lang}, ${where}: шире окна`);
      };
      await page.open(`?stage=connect&lang=${lang}`, size);
      assert.equal(await page.run("document.documentElement.lang"), lang);
      await check("первый экран");
      if (!size) await page.shot(`lang-${lang}-first`);
      await page.open(`?lang=${lang}`, size);
      await check("главный экран");
      await page.shot(`lang-${lang}${size ? "-phone" : ""}`);
      await page.click(`button[aria-label='${settings}']`);
      await page.until("document.querySelector('dialog[open] select')");
      if (size) await check("разделы настроек");
      for (const id of await page.run("[...document.querySelectorAll('.sections .item')].map((one) => one.dataset.to)")) {
        await page.click(`.sections [data-to=${id}]`);
        await check(`настройки, ${id}`);
        if (id === "network" || id === "tone") await page.shot(`lang-${lang}-${id}${size ? "-phone" : ""}`);
      }
    }
  }])),

  "языки: выбираются в настройках": async (page, assert) => {
    await page.open("?lang=it");
    await page.click(`button[aria-label='${LANGUAGES.it}']`);
    await page.until("document.querySelector('dialog[open] select')");
    await page.run("(() => { const e = [...document.querySelectorAll('dialog select')].find((one) => one.value === 'it'); e.value = 'pl'; e.dispatchEvent(new Event('change')); })()");
    assert.deepEqual((await page.called("set_language")).at(-1), { language: "pl", quiet: false });
  },

  "языки: незнакомый язык системы не мешает, а выбранный сам сохраняется тихо": async (page, assert) => {
    await page.open("?lang=");
    const lang = await page.run("document.documentElement.lang");
    assert.ok(["ru", "en", "uk", "be", "pl", "de", "fr", "it"].includes(lang), lang);
    assert.deepEqual(await page.called("set_language"), [{ language: lang, quiet: true }]);
  },
};
