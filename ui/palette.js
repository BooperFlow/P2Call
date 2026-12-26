// Все цвета приложения поимённо: что можно перекрасить и где это видно.
// У каждого имени есть обычный цвет в `:root` файла style.css; других цветов в стилях быть не должно.

import { tr } from "./words.js";

const row = (name, count, label, at) => Array.from({ length: count }, (_, index) => [`${name}${index}`, `${label} ${index + 1}`, at(index)]);

/** [раздел, [[имя, подпись, на каких элементах видно]]] */
export const GROUPS = [
  [tr("Основа"), [
    ["ground", tr("Фон"), "body, .main, .gate"], ["text", tr("Буквы"), "body"], ["accent", tr("Главный цвет"), "body"], ["on-mint", tr("Буквы на главном цвете"), ""], ["lit", tr("Главный цвет в звонке"), ""],
    ["panel", tr("Панели"), ""], ["raised", tr("Выделенное"), ""], ["line", tr("Линии"), ""], ["soft", tr("Второстепенные надписи"), ".soft, .hint, .or"],
    ["warm", tr("Предупреждения"), ".warm, .caution, .stranger"], ["bad", tr("Ошибки"), ".bad"],
    ["marks", tr("Галочки и ползунки"), "input[type=checkbox], input[type=radio], input[type=range], label.check"], ["focus", tr("Рамка при выборе с клавиатуры"), ""], ["scroll", tr("Полосы прокрутки"), ".list, .messages"],
  ]],
  [tr("Кнопки"), [
    ["button", tr("Обычная кнопка"), ".button:not(.main, .danger)"], ["button-text", tr("Надпись на обычной кнопке"), ".button:not(.main, .danger)"], ["button-hover", tr("Обычная кнопка под курсором"), ".button:not(.main, .danger)"],
    ["main", tr("Главная кнопка"), ".button.main, .shapes .button"], ["main-text", tr("Надпись на главной кнопке"), ".button.main, .shapes .button"],
    ["bad-fill", tr("Опасная кнопка"), ".button.danger"], ["on-bad", tr("Надпись на опасной кнопке"), ".button.danger"],
    ["tool", tr("Значки-кнопки"), ".tool"], ["tool-hover", tr("Подложка значка под курсором"), ".tool"], ["tool-hover-icon", tr("Значок под курсором"), ".tool"], ["tool-on", tr("Включённый значок"), ".tool"], ["tool-off", tr("Выключенный значок"), ".tool"],
  ]],
  [tr("Полоса серверов"), [
    ["rail", tr("Фон полосы"), ".rail"], ["rail-line", tr("Линия между базами"), ".spots"], ["spot", tr("Значок"), ".spot"], ["spot-text", tr("Рисунок на значке"), ".spot"], ["spot-hover", tr("Значок под курсором"), ".spot"],
    ["home", tr("Кнопка «Люди», когда открыта"), ".spot.home"], ["home-icon", tr("Рисунок на ней"), ".spot.home"], ["spot-mark", tr("Метка слева от значка"), ".spot"], ["spot-add", tr("Плюс"), ".spot.add"],
    ["talk", tr("Значок разговора"), ".talking"], ["talk-icon", tr("Рисунок на значке разговора"), ".talking"], ["talk-mine", tr("Значок моего разговора"), ".talking"], ["talk-mine-icon", tr("Рисунок на значке моего разговора"), ".talking"],
  ]],
  [tr("Список слева"), [
    ["side", tr("Фон списка"), ".side"], ["side-line", tr("Линии в списке"), ".side"], ["find", tr("Поиск"), ".find"], ["find-text", tr("Надпись в поиске"), ".find"], ["title", tr("Заголовки разделов"), ".fold:not(.beside *), .group > header:not(.beside *)"], ["server-name", tr("Название сервера"), ".fold.server"],
    ["item-text", tr("Строка"), ".item:not(.beside *)"], ["item-icon", tr("Значок в строке"), ".item"], ["item-hover", tr("Строка под курсором"), ".item"], ["item-open", tr("Открытая строка"), ".item"], ["item-open-text", tr("Надпись открытой строки"), ".item"], ["item-mark", tr("Полоска у открытой строки"), ".item"], ["item-busy", tr("Канал, где говорят"), ".item"],
    ["count", tr("Счётчик непрочитанного"), ".count, .item"], ["count-text", tr("Число в счётчике"), ".count, .item"], ["here", tr("Точка «в сети»"), ".face"], ["me", tr("Своё имя внизу"), ".mine-card"], ["me-hover", tr("Своё имя под курсором"), ".mine-card"],
    ["live", tr("Надпись о разговоре"), ".live-bar"], ["offline", tr("Полоса «нет связи»"), ".offline"], ["offline-text", tr("Надпись «нет связи»"), ".offline"],
  ]],
  [tr("Участники справа"), [
    ["beside", tr("Фон участников"), ".beside"], ["beside-line", tr("Линии у участников"), ".beside"], ["beside-text", tr("Имена участников"), ".beside > header, .beside .item"], ["beside-title", tr("Заголовки у участников"), ".beside .fold, .beside .group > header"],
  ]],
  [tr("Чат"), [
    ["chat", tr("Фон чата"), ".main, .talk, .messages"], ["head", tr("Шапка"), ".head"], ["head-text", tr("Название в шапке"), ".head"], ["head-line", tr("Линия под шапкой"), ".head"],
    ["name", tr("Имена"), ".message header"], ["time", tr("Время"), ".message time"], ["words", tr("Текст без облачков"), ".message .text"], ["link", tr("Ссылки"), ".message .text"], ["day", tr("Дата"), ".day"], ["day-back", tr("Подложка даты на картинке"), ".day"], ["event", tr("Подложка событий"), ".event"], ["event-text", tr("События"), ".event"], ["waiting", tr("Часы у недоставленного"), ".waiting"],
    ["mine", tr("Моё облачко"), ".message.mine .cloud"], ["mine-text", tr("Текст в моём облачке"), ".message.mine .cloud"], ["mine-link", tr("Ссылки в моём облачке"), ".message.mine .cloud"], ["mine-time", tr("Время в моём облачке"), ".message.mine .cloud"],
    ["cloud", tr("Чужое облачко"), ".message:not(.mine) .cloud"], ["cloud-text", tr("Текст в чужом облачке"), ".message:not(.mine) .cloud"], ["cloud-link", tr("Ссылки в чужом облачке"), ".message:not(.mine) .cloud"], ["cloud-time", tr("Время в чужом облачке"), ".message:not(.mine) .cloud"],
    ["file", tr("Карточка файла"), ".file, .photo"], ["file-text", tr("Надпись на файле"), ".file, .photo"], ["file-icon", tr("Значок файла"), ".file"],
    ["caution", tr("Полоса с вопросом"), ".caution, .stranger"], ["caution-text", tr("Надпись на ней"), ".caution, .stranger"],
  ]],
  [tr("Поле сообщения"), [
    ["field", tr("Поле"), ".composer textarea"], ["field-text", tr("Набранный текст"), ".composer textarea"], ["field-hint", tr("Подсказка"), ".composer textarea"], ["field-line", tr("Рамка"), ".composer textarea"],
    ["attach", tr("Скрепка"), ".composer .tool"], ["attach-icon", tr("Рисунок скрепки"), ".composer .tool"], ["send", tr("Отправить"), ".composer .send"], ["send-icon", tr("Рисунок «Отправить»"), ".composer .send"],
  ]],
  [tr("Окошки и меню"), [
    ["window", tr("Окошко"), "dialog"], ["window-text", tr("Буквы в окошке"), "dialog"], ["window-line", tr("Линии и рамка окошка"), "dialog, dialog section"], ["shade", tr("Затемнение позади"), ""],
    ["label", tr("Подписи полей"), "label.field"], ["input", tr("Поле ввода"), "dialog input, dialog textarea, dialog select, .gate input"], ["input-text", tr("Текст в поле"), "dialog input, dialog textarea, dialog select, .gate input"], ["input-hint", tr("Подсказка в поле"), "dialog input, dialog textarea, .gate input"], ["input-line", tr("Рамка поля"), "dialog input, dialog textarea, dialog select, .gate input"], ["input-focus", tr("Рамка поля при вводе"), "dialog input, dialog textarea, .gate input, .composer textarea"],
    ["choice", tr("Вариант выбора"), ".choice"], ["choice-text", tr("Надпись варианта"), ".choice"], ["choice-hover", tr("Вариант под курсором"), ".choice"], ["choice-line", tr("Рамка варианта"), ".choice"], ["choice-on", tr("Рамка выбранного"), ".choice"],
    ["card", tr("Карточка"), ".card"], ["code", tr("Код и ключи"), ".code"], ["meter", tr("Полоска хода и громкости"), ".meter"], ["meter-fill", tr("Её заполнение"), ".meter"],
    ["menu", tr("Меню"), ".menu"], ["menu-text", tr("Буквы в меню"), ".menu"], ["menu-line", tr("Рамка меню"), ".menu"],
    ["notice", tr("Сообщение внизу экрана"), ".notice"], ["notice-text", tr("Его буквы"), ".notice"], ["error", tr("Сообщение об ошибке"), ".notice"], ["error-text", tr("Буквы об ошибке"), ".notice"],
  ]],
  [tr("Звонок и стрим"), [
    ["stage", tr("Фон разговора"), ".stage, .solo-stage"], ["stage-text", tr("Буквы"), ".stage, .solo-stage"], ["tile", tr("Плитка человека"), ".tile"], ["video", tr("Поля вокруг видео"), ".tile, .solo-stage"], ["speaking", tr("Рамка говорящего"), ".tile, .speaking"],
    ["plate", tr("Подложка подписей"), ".tag, .corner .tool"], ["plate-text", tr("Подписи"), ".tag, .corner .tool"], ["tag-icon", tr("Выключенный микрофон в подписи"), ".tag"], ["stage-button", tr("Кнопка на плитке"), ".tile .button"], ["stage-button-text", tr("Надпись на ней"), ".tile .button"],
    ["round", tr("Кнопка управления"), ".controls .round"], ["round-icon", tr("Её рисунок"), ".controls .round"], ["round-hover", tr("Кнопка под курсором"), ".controls .round, .corner .tool"], ["round-on", tr("Включённая кнопка"), ".controls .round, .corner .tool"], ["round-on-icon", tr("Рисунок включённой"), ".controls .round, .corner .tool"], ["round-off", tr("Выключенный микрофон или звук"), ".controls .round"], ["round-off-icon", tr("Рисунок выключенного"), ".controls .round"],
    ["end", tr("Завершить"), ".controls .end"], ["end-icon", tr("Рисунок «Завершить»"), ".controls .end"], ["clock", tr("Время разговора"), ".controls .clock"],
  ]],
  [tr("Метки баз"), [...row("base", 6, tr("База"), (index) => `.b${index}`), ["base-open", tr("Без аккаунта"), ".b-open"], ["badge-text", tr("Буквы на метке"), ".badge"]]],
  [tr("Кружки без картинки"), [...row("face", 8, tr("Кружок"), (index) => `.face.t${index}, .plate-letters.t${index}`), ["face-text", tr("Буква в кружке"), ".face, .plate-letters"]]],
  [tr("Разноцветные имена"), row("tint", 8, tr("Имя"), (index) => `.names .message strong.t${index}`)],
  [tr("Логотип"), [["logo", tr("Подложка"), ".brand"], ["logo-one", tr("Линия и правый круг"), ".brand"], ["logo-two", tr("Левый круг и дуги"), ".brand"]]],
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
