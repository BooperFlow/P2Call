// Сверяет переводы с тем, что написано в программе: ничего не забыто, не лишнее и подстановки на месте.
import { readFileSync, readdirSync } from "node:fs";

const RUSSIAN = /[А-Яа-яЁё]/;
const problems = [];
const wrong = (text) => problems.push(text);

/** Обходит код и отдаёт строки вместе с тем, стоит ли перед ними `tr`. */
function strings(code) {
  const found = [];
  let at = 0;
  let last = "";
  const plain = (quote) => {
    const start = at++;
    while (code[at] !== quote) at += code[at] === "\\" ? 2 : 1;
    at++;
    return JSON.parse(quote === '"' ? code.slice(start, at) : JSON.stringify(code.slice(start + 1, at - 1)));
  };
  const template = () => {
    let text = "";
    let holes = 0;
    at++;
    while (code[at] !== "`") {
      if (code[at] === "\\") text += code[at + 1], at += 2;
      else if (code.startsWith("${", at)) {
        at += 2;
        text += `{${holes++}}`;
        walk("}");
      } else text += code[at++];
    }
    at++;
    return text;
  };
  function walk(end) {
    let depth = 0;
    while (at < code.length) {
      const one = code[at];
      if (end && one === end && !depth) return at++;
      if (one === "{") depth++;
      if (one === "}") depth--;
      if (code.startsWith("//", at)) at = (code.indexOf("\n", at) + 1 || code.length + 1) - 1;
      else if (code.startsWith("/*", at)) at = code.indexOf("*/", at) + 2;
      // Регулярное выражение стоит там, где делить ещё нечего.
      else if (one === "/" && /[(,=:[!&|?{};>]$/.test(last)) {
        for (let set = false; code[++at] !== "/" || set;) {
          if (code[at] === "\\") at++;
          else if (code[at] === "[") set = true;
          else if (code[at] === "]") set = false;
        }
        at++;
        last = "/";
      } else if (one === '"' || one === "'" || one === "`") {
        const called = one === "`" ? /\btr$/.test(last) : /\btr\($/.test(last);
        const line = code.slice(0, at).split("\n").length;
        found.push({ line, called, text: one === "`" ? template() : plain(one) });
        last = '"';
      } else {
        if (/\S/.test(one)) last = (last + one).slice(-6);
        else if (/\w$/.test(last)) last += " ";
        at++;
      }
    }
  }
  walk();
  return found;
}

const holes = (text) => [...new Set(text.match(/\{\d\}/g))].sort().join();

function compare(language, where, needed, words) {
  for (const key of needed) if (!(key in words)) wrong(`${where}, ${language}: нет «${key}»`);
  for (const [key, text] of Object.entries(words)) {
    if (!needed.has(key)) wrong(`${where}, ${language}: лишнее «${key}»`);
    if (!text.trim()) wrong(`${where}, ${language}: пусто «${key}»`);
    if (holes(key) !== holes(text)) wrong(`${where}, ${language}: другие подстановки в «${key}»`);
    if (/^\s|\s$/.test(key) && key.match(/^\s*/)[0].length + key.match(/\s*$/)[0].length !== text.match(/^\s*/)[0].length + text.match(/\s*$/)[0].length) wrong(`${where}, ${language}: пробелы по краям «${key}»`);
  }
}

// Страница.
const needed = new Set();
for (const file of readdirSync("ui").filter((name) => name.endsWith(".js") && name !== "words.js")) {
  for (const { line, called, text } of strings(readFileSync(`ui/${file}`, "utf8"))) {
    if (called) needed.add(text);
    else if (text.length > 1 && RUSSIAN.test(text) && !text.startsWith("https://") && !text.startsWith("ёйцукен")) wrong(`ui/${file}:${line}: «${text}» без tr`);
  }
}
const languages = readdirSync("ui/words").map((name) => name.replace(".js", ""));
for (const language of languages) compare(language, "страница", needed, (await import(`../ui/words/${language}.js`)).default);

// Программа: каждая фраза таблицы должна ещё встречаться в коде.
const roots = [...readdirSync("crates").filter((name) => !name.endsWith(".rs")).map((name) => `crates/${name}/src`), "src-tauri/src", "src-tauri/gen/android/app/src/main/java/app/p2call"];
const code = roots.flatMap((root) => readdirSync(root, { recursive: true }).map((name) => `${root}/${name}`))
  .filter((name) => /\.(rs|kt)$/.test(name))
  .map((name) => readFileSync(name, "utf8").replace(/\\\n\s*/g, "").replace(/\\"/g, '"').replace(/\{[^{}"\n]*\}|\$\w+/g, "{}")).join("\n");
const table = (language) => JSON.parse(readFileSync(`src-tauri/words/${language}.json`, "utf8"));
const phrases = new Set(Object.keys(table("en")));
for (const key of phrases) if (!code.includes(key.replace(/\{\d\}/g, "{}"))) wrong(`программа: фразы «${key}» больше нет в коде`);
for (const language of languages) compare(language, "программа", phrases, table(language));

// Android: одинаковые имена строк.
const android = (folder) => new Map([...readFileSync(`src-tauri/gen/android/app/src/main/res/${folder}/strings.xml`, "utf8").matchAll(/name="(\w+)">([^<]*)</g)].map(([, name, text]) => [name, text]));
const names = [...android("values").keys()].filter((name) => !["app_name", "main_activity_title"].includes(name));
for (const language of languages) {
  const words = android(`values-${language}`);
  if ([...words.keys()].sort().join() !== [...names].sort().join()) wrong(`Android, ${language}: строки не совпадают`);
  for (const [name, text] of words) if (text.includes("%s") !== android("values").get(name).includes("%s") || /'/.test(text)) wrong(`Android, ${language}: ${name}`);
}

if (problems.length) {
  console.error(problems.join("\n"));
  process.exit(1);
}
console.log(`Переводы на месте: ${languages.length} языков, ${needed.size} фраз страницы, ${phrases.size} фраз программы, ${names.length} строк Android`);
