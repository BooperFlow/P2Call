// Прогоняет интерфейс в Firefox с поддельным бэкендом: node ui-tests/browser.mjs [папка для снимков]
// PART=2/3 выполнит только вторую треть сценариев: части можно запускать одновременно.
// ONLY=чат выполнит только сценарии, в названии которых есть это слово.
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { mkdtemp, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const shots = process.argv[2];
const dist = join(root, "ui");
const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".wasm": "application/wasm" };

const { csp } = JSON.parse(await readFile(join(root, "src-tauri/tauri.conf.json"))).app.security;
const policy = Object.entries(csp).map(([name, value]) => `${name} ${value}`).join("; ");

const server = createServer(async (request, response) => {
  const path = normalize(decodeURIComponent(new URL(request.url, "http://x").pathname));
  try {
    let body;
    const type = types[extname(path)] ?? "text/html";
    if (["/", "/stream.html", "/overlay.html"].includes(path)) {
      body = String(await readFile(join(dist, path === "/" ? "index.html" : path))).replace("<head>", '<head><script src="/mock.js"></script>');
    } else {
      body = await readFile(path === "/mock.js" ? join(root, "ui-tests/mock.js") : join(dist, path));
    }
    // Политика та же, что в приложении: нарушение попадёт в консоль и провалит сценарий.
    response.setHeader("content-security-policy", policy);
    response.setHeader("content-type", `${type}; charset=utf-8`);
    response.end(body);
  } catch {
    response.writeHead(404).end();
  }
});
await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
const address = `http://127.0.0.1:${server.address().port}`;

const profile = await mkdtemp(join(tmpdir(), "p2call-ui-"));
const firefox = spawn("firefox", ["--headless", "--no-remote", "--profile", profile, "--remote-debugging-port", "0"], { stdio: ["ignore", "ignore", "pipe"] });
let failures = 0;
try {
  const socketUrl = await new Promise((resolve, reject) => {
    let log = "";
    firefox.stderr.on("data", (data) => {
      log += data;
      const found = /WebDriver BiDi listening on (ws:\S+)/.exec(log);
      if (found) resolve(found[1]);
    });
    firefox.on("exit", () => reject(new Error(`Firefox закрылся: ${log}`)));
    setTimeout(() => reject(new Error(`Firefox не ответил: ${log}`)), 30000).unref();
  });
  const socket = new WebSocket(`${socketUrl}/session`);
  await new Promise((open, fail) => Object.assign(socket, { onopen: open, onerror: fail }));
  const waiting = new Map();
  const problems = [];
  let lastId = 0;
  socket.onmessage = ({ data }) => {
    const message = JSON.parse(data);
    if (message.id) {
      const { resolve, reject } = waiting.get(message.id);
      message.type === "error" ? reject(new Error(message.message)) : resolve(message.result);
    } else if (message.method === "log.entryAdded" && message.params.level === "error") {
      problems.push(message.params.text.slice(0, 400));
    }
  };
  const send = (method, params) =>
    new Promise((resolve, reject) => {
      waiting.set(++lastId, { resolve, reject });
      socket.send(JSON.stringify({ id: lastId, method, params }));
    });
  await send("session.new", { capabilities: {} });
  await send("session.subscribe", { events: ["log.entryAdded"] });
  // Первая вкладка нового Firefox служебная, управлять ею нельзя.
  const { context } = await send("browsingContext.create", { type: "tab" });

  const page = {
    problems,
    size: (width, height) => send("browsingContext.setViewport", { context, viewport: { width, height } }),
    open: async (query = "", [width, height] = [1200, 760]) => {
      await page.size(width, height);
      await send("browsingContext.navigate", { context, url: `${address}/${query}`, wait: "complete" });
      // Отладочная сборка на занятой машине запускается долго.
      await page.until("window.mock.ready()", "запуск интерфейса", 30000);
    },
    run: async (expression) => {
      const answer = await send("script.evaluate", { expression: `(async () => JSON.stringify(await (${expression}) ?? null))()`, target: { context }, awaitPromise: true });
      if (answer.type === "exception") throw new Error(answer.exceptionDetails.text);
      return JSON.parse(answer.result.value);
    },
    until: async (expression, what = expression, patience = 5000) => {
      const end = Date.now() + patience;
      while (Date.now() < end) {
        if (await page.run(expression)) return;
        await new Promise((resume) => setTimeout(resume, 50));
      }
      throw new Error(`не дождались: ${what}`);
    },
    click: async (selector, text = "") => {
      const find = `[...document.querySelectorAll(${JSON.stringify(selector)})].find((e) => e.textContent.includes(${JSON.stringify(text)}))`;
      await page.until(`!!${find}`, `${selector} «${text}»`);
      await page.run(`void ${find}.click()`);
    },
    type: (selector, text) =>
      page.run(`(() => { const e = document.querySelector(${JSON.stringify(selector)}); e.focus(); e.value = ${JSON.stringify(text)}; e.dispatchEvent(new Event("input", { bubbles: true })); })()`),
    key: (selector, key, more = {}) =>
      page.run(`void document.querySelector(${JSON.stringify(selector)}).dispatchEvent(new KeyboardEvent("keydown", { key: ${JSON.stringify(key)}, bubbles: true, cancelable: true, ...${JSON.stringify(more)} }))`),
    text: (selector) => page.run(`document.querySelector(${JSON.stringify(selector)})?.innerText ?? ""`),
    called: (name) => page.run(`window.mock.calls.filter(([n]) => n === ${JSON.stringify(name)}).map(([, a]) => a)`),
    shot: async (name) => {
      if (!shots) return;
      await new Promise((resume) => setTimeout(resume, 350));
      const { data } = await send("browsingContext.captureScreenshot", { context });
      await mkdir(shots, { recursive: true });
      await writeFile(join(shots, `${name}.png`), Buffer.from(data, "base64"));
    },
  };

  const { default: tests } = await import("./cases.mjs");
  const [part, parts] = (process.env.PART ?? "1/1").split("/").map(Number);
  const own = Object.entries(tests).filter(([name], index) => index % parts === part - 1 && name.includes(process.env.ONLY ?? ""));
  for (const [name, test] of own) {
    problems.length = 0;
    try {
      await test(page, assert);
      assert.deepEqual(problems, [], "ошибки в консоли");
      console.log(`ok    ${name}`);
    } catch (error) {
      failures++;
      console.log(`FAIL  ${name}\n      ${error.message}`);
      await page.shot(`fail-${part}-${failures}`).catch(() => {});
    }
  }
  socket.close();
} finally {
  firefox.kill();
  await new Promise((done) => (firefox.exitCode === null && !firefox.signalCode ? firefox.on("exit", done) : done()));
  server.close();
  server.closeAllConnections();
  await rm(profile, { recursive: true, force: true });
}
process.exit(failures ? 1 : 0);
