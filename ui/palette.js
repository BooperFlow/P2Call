// Все цвета приложения поимённо: что можно перекрасить и где это видно.
// У каждого имени есть обычный цвет в `:root` файла style.css; других цветов в стилях быть не должно.

const row = (name, count, label, at) => Array.from({ length: count }, (_, index) => [`${name}${index}`, `${label} ${index + 1}`, at(index)]);

/** [раздел, [[имя, подпись, на каких элементах видно]]] */
export const GROUPS = [
  ["Основа", [
    ["ground", "Фон", "body, .main, .gate"], ["text", "Буквы", "body"], ["accent", "Главный цвет", "body"], ["on-mint", "Буквы на главном цвете", ""], ["lit", "Главный цвет в звонке", ""],
    ["panel", "Панели", ""], ["raised", "Выделенное", ""], ["line", "Линии", ""], ["soft", "Второстепенные надписи", ".soft, .hint, .or"],
    ["warm", "Предупреждения", ".warm, .caution, .stranger"], ["bad", "Ошибки", ".bad"],
    ["marks", "Галочки и ползунки", "input[type=checkbox], input[type=radio], input[type=range], label.check"], ["focus", "Рамка при выборе с клавиатуры", ""], ["scroll", "Полосы прокрутки", ".list, .messages"],
  ]],
  ["Кнопки", [
    ["button", "Обычная кнопка", ".button:not(.main, .danger)"], ["button-text", "Надпись на обычной кнопке", ".button:not(.main, .danger)"], ["button-hover", "Обычная кнопка под курсором", ".button:not(.main, .danger)"],
    ["main", "Главная кнопка", ".button.main, .shapes .button"], ["main-text", "Надпись на главной кнопке", ".button.main, .shapes .button"],
    ["bad-fill", "Опасная кнопка", ".button.danger"], ["on-bad", "Надпись на опасной кнопке", ".button.danger"],
    ["tool", "Значки-кнопки", ".tool"], ["tool-hover", "Подложка значка под курсором", ".tool"], ["tool-hover-icon", "Значок под курсором", ".tool"], ["tool-on", "Включённый значок", ".tool"], ["tool-off", "Выключенный значок", ".tool"],
  ]],
  ["Полоса серверов", [
    ["rail", "Фон полосы", ".rail"], ["rail-line", "Линия между базами", ".spots"], ["spot", "Значок", ".spot"], ["spot-text", "Рисунок на значке", ".spot"], ["spot-hover", "Значок под курсором", ".spot"],
    ["home", "Кнопка «Люди», когда открыта", ".spot.home"], ["home-icon", "Рисунок на ней", ".spot.home"], ["spot-mark", "Метка слева от значка", ".spot"], ["spot-add", "Плюс", ".spot.add"],
    ["talk", "Значок разговора", ".talking"], ["talk-icon", "Рисунок на значке разговора", ".talking"], ["talk-mine", "Значок моего разговора", ".talking"], ["talk-mine-icon", "Рисунок на значке моего разговора", ".talking"],
  ]],
  ["Список слева", [
    ["side", "Фон списка", ".side"], ["side-line", "Линии в списке", ".side"], ["find", "Поиск", ".find"], ["find-text", "Надпись в поиске", ".find"], ["title", "Заголовки разделов", ".fold:not(.beside *), .group > header:not(.beside *)"], ["server-name", "Название сервера", ".fold.server"],
    ["item-text", "Строка", ".item:not(.beside *)"], ["item-icon", "Значок в строке", ".item"], ["item-hover", "Строка под курсором", ".item"], ["item-open", "Открытая строка", ".item"], ["item-open-text", "Надпись открытой строки", ".item"], ["item-mark", "Полоска у открытой строки", ".item"], ["item-busy", "Канал, где говорят", ".item"],
    ["count", "Счётчик непрочитанного", ".count, .item"], ["count-text", "Число в счётчике", ".count, .item"], ["here", "Точка «в сети»", ".face"], ["me", "Своё имя внизу", ".mine-card"], ["me-hover", "Своё имя под курсором", ".mine-card"],
    ["live", "Надпись о разговоре", ".live-bar"], ["offline", "Полоса «нет связи»", ".offline"], ["offline-text", "Надпись «нет связи»", ".offline"],
  ]],
  ["Участники справа", [
    ["beside", "Фон участников", ".beside"], ["beside-line", "Линии у участников", ".beside"], ["beside-text", "Имена участников", ".beside > header, .beside .item"], ["beside-title", "Заголовки у участников", ".beside .fold, .beside .group > header"],
  ]],
  ["Чат", [
    ["chat", "Фон чата", ".main, .talk, .messages"], ["head", "Шапка", ".head"], ["head-text", "Название в шапке", ".head"], ["head-line", "Линия под шапкой", ".head"],
    ["name", "Имена", ".message header"], ["time", "Время", ".message time"], ["words", "Текст без облачков", ".message .text"], ["link", "Ссылки", ".message .text"], ["day", "Дата", ".day"], ["day-back", "Подложка даты на картинке", ".day"], ["event", "Подложка событий", ".event"], ["event-text", "События", ".event"], ["waiting", "Часы у недоставленного", ".waiting"],
    ["mine", "Моё облачко", ".message.mine .cloud"], ["mine-text", "Текст в моём облачке", ".message.mine .cloud"], ["mine-link", "Ссылки в моём облачке", ".message.mine .cloud"], ["mine-time", "Время в моём облачке", ".message.mine .cloud"],
    ["cloud", "Чужое облачко", ".message:not(.mine) .cloud"], ["cloud-text", "Текст в чужом облачке", ".message:not(.mine) .cloud"], ["cloud-link", "Ссылки в чужом облачке", ".message:not(.mine) .cloud"], ["cloud-time", "Время в чужом облачке", ".message:not(.mine) .cloud"],
    ["file", "Карточка файла", ".file, .photo"], ["file-text", "Надпись на файле", ".file, .photo"], ["file-icon", "Значок файла", ".file"],
    ["caution", "Полоса с вопросом", ".caution, .stranger"], ["caution-text", "Надпись на ней", ".caution, .stranger"],
  ]],
  ["Поле сообщения", [
    ["field", "Поле", ".composer textarea"], ["field-text", "Набранный текст", ".composer textarea"], ["field-hint", "Подсказка", ".composer textarea"], ["field-line", "Рамка", ".composer textarea"],
    ["attach", "Скрепка", ".composer .tool"], ["attach-icon", "Рисунок скрепки", ".composer .tool"], ["send", "Отправить", ".composer .send"], ["send-icon", "Рисунок «Отправить»", ".composer .send"],
  ]],
  ["Окошки и меню", [
    ["window", "Окошко", "dialog"], ["window-text", "Буквы в окошке", "dialog"], ["window-line", "Линии и рамка окошка", "dialog, dialog section"], ["shade", "Затемнение позади", ""],
    ["label", "Подписи полей", "label.field"], ["input", "Поле ввода", "dialog input, dialog textarea, dialog select, .gate input"], ["input-text", "Текст в поле", "dialog input, dialog textarea, dialog select, .gate input"], ["input-hint", "Подсказка в поле", "dialog input, dialog textarea, .gate input"], ["input-line", "Рамка поля", "dialog input, dialog textarea, dialog select, .gate input"], ["input-focus", "Рамка поля при вводе", "dialog input, dialog textarea, .gate input, .composer textarea"],
    ["choice", "Вариант выбора", ".choice"], ["choice-text", "Надпись варианта", ".choice"], ["choice-hover", "Вариант под курсором", ".choice"], ["choice-line", "Рамка варианта", ".choice"], ["choice-on", "Рамка выбранного", ".choice"],
    ["card", "Карточка", ".card"], ["code", "Код и ключи", ".code"], ["meter", "Полоска хода и громкости", ".meter"], ["meter-fill", "Её заполнение", ".meter"],
    ["menu", "Меню", ".menu"], ["menu-text", "Буквы в меню", ".menu"], ["menu-line", "Рамка меню", ".menu"],
    ["notice", "Сообщение внизу экрана", ".notice"], ["notice-text", "Его буквы", ".notice"], ["error", "Сообщение об ошибке", ".notice"], ["error-text", "Буквы об ошибке", ".notice"],
  ]],
  ["Звонок и стрим", [
    ["stage", "Фон разговора", ".stage, .solo-stage"], ["stage-text", "Буквы", ".stage, .solo-stage"], ["tile", "Плитка человека", ".tile"], ["video", "Поля вокруг видео", ".tile, .solo-stage"], ["speaking", "Рамка говорящего", ".tile, .speaking"],
    ["plate", "Подложка подписей", ".tag, .corner .tool"], ["plate-text", "Подписи", ".tag, .corner .tool"], ["tag-icon", "Выключенный микрофон в подписи", ".tag"], ["stage-button", "Кнопка на плитке", ".tile .button"], ["stage-button-text", "Надпись на ней", ".tile .button"],
    ["round", "Кнопка управления", ".controls .round"], ["round-icon", "Её рисунок", ".controls .round"], ["round-hover", "Кнопка под курсором", ".controls .round, .corner .tool"], ["round-on", "Включённая кнопка", ".controls .round, .corner .tool"], ["round-on-icon", "Рисунок включённой", ".controls .round, .corner .tool"], ["round-off", "Выключенный микрофон или звук", ".controls .round"], ["round-off-icon", "Рисунок выключенного", ".controls .round"],
    ["end", "Завершить", ".controls .end"], ["end-icon", "Рисунок «Завершить»", ".controls .end"], ["clock", "Время разговора", ".controls .clock"],
  ]],
  ["Метки баз", [...row("base", 6, "База", (index) => `.b${index}`), ["base-open", "Без аккаунта", ".b-open"], ["badge-text", "Буквы на метке", ".badge"]]],
  ["Кружки без картинки", [...row("face", 8, "Кружок", (index) => `.face.t${index}, .plate-letters.t${index}`), ["face-text", "Буква в кружке", ".face, .plate-letters"]]],
  ["Разноцветные имена", row("tint", 8, "Имя", (index) => `.names .message strong.t${index}`)],
  ["Логотип", [["logo", "Подложка", ".brand"], ["logo-one", "Линия и правый круг", ".brand"], ["logo-two", "Левый круг и дуги", ".brand"]]],
];

export const COLORS = GROUPS.flatMap(([, list]) => list);
/** Имена, кроме трёх главных: они в теме лежат отдельно. */
export const NAMES = COLORS.map(([name]) => name).filter((name) => !["ground", "text", "accent"].includes(name));
/** Что на чём написано: перекрасили подложку — буквы остаются читаемыми, пока их цвет не выбрали отдельно. */
export const ON = {
  button: ["button-text"], main: ["main-text"], "bad-fill": ["on-bad"], spot: ["spot-text"], home: ["home-icon"], talk: ["talk-icon"], "talk-mine": ["talk-mine-icon"],
  side: ["item-text", "item-icon", "title", "server-name", "me"], find: ["find-text"], "item-open": ["item-open-text"], count: ["count-text"], offline: ["offline-text"],
  beside: ["beside-text", "beside-title"],
  chat: ["name", "time", "words", "link", "day", "waiting"], head: ["head-text"], event: ["event-text"], file: ["file-text", "file-icon"], caution: ["caution-text"],
  field: ["field-text", "field-hint"], attach: ["attach-icon"], send: ["send-icon"],
  window: ["window-text", "label"], input: ["input-text", "input-hint"], choice: ["choice-text"], menu: ["menu-text"], notice: ["notice-text"], error: ["error-text"],
  stage: ["stage-text", "clock"], plate: ["plate-text"], "stage-button": ["stage-button-text"], round: ["round-icon"], "round-on": ["round-on-icon"], "round-off": ["round-off-icon"], end: ["end-icon"],
};
/** Под каким именем цвет известен стилям. */
export const css = (name) => `--${name === "accent" ? "mint" : name}`;

/** Что можно перекрасить в этом месте: ближнее сначала. */
export function colorsAt(target) {
  const found = [];
  for (let element = target; element; element = element.parentElement) {
    // Своё точное правило важнее общего, а в реестре точные стоят позже.
    for (const one of [...COLORS].reverse()) if (one[2] && !found.includes(one) && element.matches(one[2])) found.push(one);
  }
  // В одном элементе порядок как в реестре: сначала фон, потом буквы.
  const depth = new Map(found.map((one) => [one, distance(target, one[2])]));
  return found.sort((a, b) => depth.get(a) - depth.get(b) || COLORS.indexOf(a) - COLORS.indexOf(b));
}

function distance(target, selector) {
  let steps = 0;
  for (let element = target; element && !element.matches(selector); element = element.parentElement) steps++;
  return steps;
}
