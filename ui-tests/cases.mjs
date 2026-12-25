// Сценарии интерфейса. Каждый открывает страницу заново.

const inside = "document.documentElement.scrollWidth <= innerWidth";
const phone = [390, 780];

export default {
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
    await page.type("input[name=password]", "верный пароль");
    await page.click("button", "Войти");
    await page.until("!!document.querySelector('.frame')");
    assert.deepEqual((await page.called("sign_in")).at(-1), { login: "sasha", password: "верный пароль" });
  },

  "вход: свой проект и регистрация с разными паролями": async (page, assert) => {
    await page.open("?stage=connect");
    await page.run("void (document.querySelector('details').open = true)");
    await page.until("!document.querySelector('input').required");
    await page.run("void document.querySelectorAll('input').forEach((e, i) => (e.value = ['', 'https://x.supabase.co', 'sb_publishable_x'][i]))");
    await page.click("button", "Подключиться");
    await page.until("window.mock.calls.some(([n]) => n === 'set_project')");
    assert.deepEqual(await page.called("set_project"), [{ url: "https://x.supabase.co", key: "sb_publishable_x" }]);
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
      await page.run("void mock.change({ elsewhere: { user: 'anna', server: null, channel: null, title: 'Анна' } })");
      await page.until("!document.querySelector('.live-bar').hidden");
      assert.match(await page.text(".live-bar"), /Разговор на другом устройстве\s+Анна/);
      assert.ok(await page.run(inside));
      await page.shot(size ? "elsewhere-phone" : "elsewhere");
      await page.click(".live-bar button", "Продолжить здесь");
      await page.until("!!document.querySelector('.stage:not([hidden]) .tile')", "разговор на экране");
      assert.deepEqual([await page.called("resume"), await page.called("open_chat")], [[{}], [{ user: "anna" }]]);
      assert.equal(await page.run("document.querySelector('.live-bar').hidden"), true);
      await page.run("void mock.change({ call: null, elsewhere: { user: null, server: 's1', channel: 'room', title: 'Гостиная' } })");
      await page.until("document.querySelector('.live-bar').innerText.includes('Гостиная')");
      await page.run("void mock.change({ elsewhere: null })");
      await page.until("document.querySelector('.live-bar').hidden");
    }
  },

  "показ экрана: окон много, но выбрать можно любое": async (page, assert) => {
    for (const size of [[1200, 760], [900, 560]]) {
      await page.open("?os=windows", size);
      await page.run("void (window.mock.screens = Array.from({ length: 41 }, (_, i) => ({ id: `w${i}`, name: i ? `Окно ${i} с длинным названием, как любят писать браузеры и редакторы` : 'Весь экран, 1920×1080' })))");
      await page.run("void mock.change({ call: mock.callWith({ people: [mock.inCall(mock.anna)] }) })");
      await page.click("button[aria-label='Показать экран']");
      await page.until("document.querySelectorAll('dialog .choice').length === 41");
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
    await page.click(".item", "Анна");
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
    await page.open("?chat=dm:anna");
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
    await page.click(".item", "Борис");
    await page.until("document.querySelector('textarea').value === ''");
    await page.click(".item", "Анна");
    await page.until("document.querySelector('textarea').value === 'сбой'");
  },

  "чат: входящее в открытый разговор и просмотр": async (page, assert) => {
    await page.open("?chat=dm:anna");
    await page.until("document.querySelectorAll('.message').length > 30");
    assert.deepEqual((await page.called("view")).at(-1), { chat: "dm:anna" });
    await page.run("void window.mock.event('message', { chat: 'dm:anna', message: window.mock.say('anna', 'свежее', 0) })");
    await page.run("void window.mock.event('message', { chat: 'dm:boris', message: window.mock.say('boris', 'чужое', 0) })");
    await page.until("document.querySelector('.messages').textContent.includes('свежее')");
    assert.ok(!(await page.text(".messages")).includes("чужое"));
    await page.run("void window.mock.emit('visible', false)");
    await page.run("void window.mock.emit('visible', true)");
    await page.until("window.mock.calls.filter(([n]) => n === 'view').length >= 2");
    assert.deepEqual((await page.called("view")).at(-1), { chat: "dm:anna" });
  },

  "новое устройство: предупреждение и сверка кода": async (page, assert) => {
    await page.open();
    await page.click(".item", "Борис");
    await page.until("!document.querySelector('.caution').hidden");
    await page.click(".caution button", "Проверить");
    await page.until("!!document.querySelector('dialog .code')");
    await page.shot("safety");
    await page.click("dialog button", "Коды совпали");
    await page.until("window.mock.calls.some(([n]) => n === 'trust')");
    assert.deepEqual(await page.called("trust"), [{ user: "boris", verified: true }]);
    await page.until("!document.querySelector('dialog')");
  },

  "голосовой канал: чат рядом, стрим, кнопки": async (page, assert) => {
    await page.open();
    await page.click(".item", "Гостиная");
    await page.until("document.querySelectorAll('.tile').length === 4");
    assert.deepEqual(await page.called("join"), [{ server: "s1", channel: "room" }]);
    assert.ok(await page.run("document.querySelector('.composer').getBoundingClientRect().width > 200"), "чат виден рядом со звонком");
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

  "свой стрим: выбор экрана, качества и звука": async (page, assert) => {
    await page.open();
    await page.click(".item", "Гостиная");
    await page.click(".controls button[aria-label='Показать экран']");
    await page.click("dialog .choice", "Второй экран");
    await page.run("void (document.querySelector('dialog select').value = 'P1080F60')");
    await page.shot("start-stream");
    await page.click("dialog button", "Начать стрим");
    await page.until("window.mock.calls.some(([n]) => n === 'stream')");
    assert.deepEqual(await page.called("stream"), [{ request: { device: "2", quality: "P1080F60", sound: "loop" } }]);
    await page.until("document.querySelector('.tiles').textContent.includes('Пока никто не смотрит')");
  },

  "разговор не прерывается, пока читают другой чат": async (page) => {
    await page.open();
    await page.click(".item", "Гостиная");
    await page.until("!document.querySelector('.stage').hidden");
    await page.click(".item", "Анна");
    await page.until("document.querySelector('.stage').hidden && !document.querySelector('.live-bar').hidden");
    await page.shot("live-bar");
    await page.click(".live-bar button", "Гостиная");
    await page.until("!document.querySelector('.stage').hidden");
  },

  "входящий звонок: ответить и отклонить": async (page, assert) => {
    await page.open();
    await page.run("void window.mock.change({ incoming: window.mock.anna })");
    await page.until("!!document.querySelector('dialog.ring')");
    await page.shot("ring");
    await page.click("dialog.ring button", "Отклонить");
    await page.until("!document.querySelector('dialog.ring')");
    await page.run("void window.mock.change({ incoming: window.mock.anna })");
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
    await page.shot("settings");
    assert.equal(await page.run("document.querySelector('.choice[aria-pressed=true]').textContent.includes('Чистый голос')"), true);
    await page.click("dialog .choice", "Шумное место");
    await page.until("window.mock.calls.some(([n]) => n === 'set_settings')");
    const { settings } = (await page.called("set_settings")).at(-1);
    assert.equal(settings.audio.processing.noise, "maximum");
    await page.click("dialog button", "Отвязать");
    await page.until("window.mock.calls.some(([n]) => n === 'remove_device')");
    await page.click("dialog button", "Послушать себя");
    await page.until("window.mock.calls.some(([n]) => n === 'mic_test')");
    await page.click("dialog button[aria-label='Закрыть']");
    await page.until("window.mock.calls.filter(([n]) => n === 'mic_test').length === 2");
    assert.deepEqual((await page.called("mic_test")).at(-1), { on: false });
  },

  "сервер: приглашение, исключение, канал": async (page, assert) => {
    await page.open();
    await page.click("button[aria-label='Участники и приглашение']");
    await page.until("document.querySelector('dialog .code')?.textContent === 'abcd-efgh-jkmn'");
    await page.shot("server");
    await page.click("dialog button", "Сменить код");
    await page.until("document.querySelector('dialog .code').textContent === 'new1-new2-new3'");
    await page.click("dialog button[aria-label='Исключить Борис']");
    await page.click("dialog button.danger", "Исключить");
    await page.until("window.mock.calls.some(([n]) => n === 'kick')");
    await page.click("button[aria-label='Новый канал']");
    await page.type("dialog input", "Кино");
    await page.run("void (document.querySelector('dialog select').value = 'voice')");
    await page.click("dialog button", "Создать канал");
    await page.until("!document.querySelector('dialog')");
    assert.deepEqual(await page.called("create_channel"), [{ server: "s1", title: "Кино", kind: "voice" }]);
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
    await page.click(".item", "Анна");
    await page.until("getComputedStyle(document.querySelector('.side')).display === 'none'");
    assert.ok(await page.run(inside), "чат по ширине");
    await page.shot("phone-chat");
    await page.click(".head button[aria-label='К списку']");
    await page.until("getComputedStyle(document.querySelector('.main')).display === 'none'");
    await page.click(".item", "Гостиная");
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
    await page.run("void window.mock.change({ online: false })");
    await page.until("!document.querySelector('.offline').hidden");
    await page.run("void window.mock.event('update', { state: 'ready', version: '0.2.0' })");
    await page.click(".bar button", "Обновить");
    await page.until("window.mock.calls.some(([n]) => n === 'install_update')");
  },
};
