// Перепаковка стрима для плеера: node ui-tests/light.mjs
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

// Файлы страницы — модули, но проект об этом Node не говорит.
const names = ["units", "mp4", "light"];
const sources = Object.fromEntries(await Promise.all(names.map(async (name) => [name, await readFile(new URL(`../ui/${name}.js`, import.meta.url), "utf8")])));
const address = (source) => `data:text/javascript,${encodeURIComponent(source)}`;
globalThis.window = {};
const [units_, mp4] = ["units", "mp4"].map((name) => address(sources[name]));
const { repack, units } = await import(units_);
const { opening, piece } = await import(mp4);
const { ability, parsePackets } = await import(address(sources.light.replace("./units.js", units_).replace("./mp4.js", mp4)));

const parameters = [0x67, 0x42, 0xc0, 0x2a, 0x8c, 0x68];
const picture = [0x68, 0xce, 0x3c, 0x80];
const whole = [0x65, 0xb8, 0, 3, 1, 4, 0, 0, 3, 1];

// Полный кадр: параметры уходят в настройки, а перед каждой частью встаёт её длина.
{
  const { chunk, config, known } = repack(new Uint8Array([0, 0, 0, 1, ...parameters, 0, 0, 0, 1, ...picture, 0, 0, 1, ...whole, 0, 0, 1, 0x41, 7]));
  assert.equal(config.codec, "avc1.42c02a");
  // Последний ноль параметров картинки — это уже запас перед разделителем, и терять его можно.
  assert.deepEqual([...config.description], [1, 0x42, 0xc0, 0x2a, 0xff, 0xe1, 0, 6, ...parameters, 1, 0, 4, ...picture]);
  assert.deepEqual([...chunk], [0, 0, 0, whole.length, ...whole, 0, 0, 0, 2, 0x41, 7]);
  assert.equal(known.name, "avc");
}
// H265: название формата собирается из параметров, а дальше кадры понимаем по прошлому полному.
{
  const bytes = (text) => text.match(/../g).map((pair) => parseInt(pair, 16));
  const lists = ["40010c01ffff01600000030090000003000003005d959809", "42010101600000030090000003000003005da00280802d165959a4932b", "4401c172b46240"].map(bytes);
  const [frame, next] = [[0x26, 1, 0xaf, 5], [2, 1, 0xd0, 9]];
  const stream = (...parts) => new Uint8Array(parts.flatMap((part) => [0, 0, 0, 1, ...part]));
  const { chunk, config, known } = repack(stream([0x46, 1, 0x50], ...lists, frame));
  assert.equal(config.codec, "hvc1.1.6.L93.90");
  assert.deepEqual([...chunk], [0, 0, 0, 4, ...frame]);
  const head = [1, 1, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 93, 0xf0, 0, 0xfc, 0xfd, 0xf8, 0xf8, 0, 0, 0x0f, 3];
  assert.deepEqual([...config.description], [...head, ...lists.flatMap((list, at) => [0xa0 + at, 0, 1, 0, list.length, ...list])]);
  const plain = repack(stream([0x46, 1, 0x50], next), known);
  assert.deepEqual([[...plain.chunk], plain.config, plain.known], [[0, 0, 0, 4, ...next], null, known]);
  // Стример вернулся к H264.
  assert.equal(repack(stream(parameters, picture, whole), known).known.name, "avc");
}
// Обычный кадр настроек не несёт, а обрезанный или пустой ничего не ломает.
assert.deepEqual(repack(new Uint8Array([0, 0, 0, 1, 0x61, 5, 6])), { chunk: new Uint8Array([0, 0, 0, 3, 0x61, 5, 6]), config: null, known: repack(new Uint8Array([])).known });
for (const broken of [[], [1], [0, 0, 1], [0, 0, 0, 1], [9, 9, 9]]) assert.deepEqual(units(new Uint8Array(broken)), []);

// Размеры коробок сходятся до байта, а кадр лежит там, где сказано.
const boxes = (data) => {
  const found = {};
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  for (let at = 0; at < data.length; ) {
    const size = view.getUint32(at);
    assert(size >= 8 && at + size <= data.length, "размер коробки");
    found[String.fromCharCode(...data.subarray(at + 4, at + 8))] = data.subarray(at + 8, at + size);
    at += size;
  }
  return found;
};
{
  const { moov } = boxes(opening(1920, 1080, { codec: "hvc1.1.6.L123.B0", description: new Uint8Array([1, 2, 3]) }));
  const { trak, mvex } = boxes(moov);
  assert(mvex);
  const { stbl } = boxes(boxes(boxes(trak).mdia).minf);
  const { stsd } = boxes(stbl);
  assert.equal(stsd.length, 8 + 86 + 11);
  assert.deepEqual([12, 98].map((at) => String.fromCharCode(...stsd.subarray(at, at + 4))), ["hvc1", "hvcC"]);
  // Время переживает и границу в 32 бита: это тринадцать часов стрима.
  const time = 2 ** 32 + 5;
  const film = piece(7, time, 1500, new Uint8Array([9, 8, 7]));
  const { traf } = boxes(boxes(film).moof);
  const { tfdt, trun } = boxes(traf);
  assert.equal(Number(new DataView(tfdt.buffer, tfdt.byteOffset).getBigUint64(4)), time);
  const offset = new DataView(trun.buffer, trun.byteOffset).getUint32(8);
  assert.deepEqual([...film.subarray(offset)], [9, 8, 7]);
}

// Ответ приложения: несколько кадров подряд, «кадры потеряны» и пусто.
{
  const answer = new Uint8Array(32 + 2 + 32 + 1);
  const view = new DataView(answer.buffer);
  [2, 1, 640, 360].forEach((value, field) => view.setUint32(field * 4, value, true));
  view.setFloat64(16, 123, true);
  view.setFloat64(24, 250, true);
  answer.set([5, 6], 32);
  [1, 0, 640, 360].forEach((value, field) => view.setUint32(34 + field * 4, value, true));
  view.setFloat64(50, 139, true);
  view.setFloat64(58, NaN, true);
  answer.set([7], 66);
  assert.deepEqual(parsePackets(answer.buffer), [
    { key: true, width: 640, height: 360, time: 123, wait: 250, data: new Uint8Array([5, 6]) },
    { key: false, width: 640, height: 360, time: 139, wait: NaN, data: new Uint8Array([7]) },
  ]);
  assert.equal(parsePackets(new Uint8Array([1]).buffer), null);
  assert.equal(parsePackets(new Uint8Array([2]).buffer), "empty");
  assert.deepEqual(parsePackets(new ArrayBuffer(0)), []);
}
// Показ по времени: без запаса кадры идут сразу, а в запасе ждут своей минуты и опоздания не прячут.
{
  const taken = [];
  const classes = new Set();
  const parent = { classList: { toggle: (name, on) => (on ? classes.add(name) : classes.delete(name)), remove: (name) => classes.delete(name) }, setAttribute() {} };
  globalThis.VideoDecoder = class {
    state = "configured";
    decodeQueueSize = 0;
    constructor({ output }) { this.output = output; }
    configure() {}
    decode({ timestamp }) {
      taken.push([timestamp / 1000, performance.now()]);
      setTimeout(() => this.output({ timestamp, displayWidth: 1, displayHeight: 1, close() {} }), decoding);
    }
    close() { this.state = "closed"; }
  };
  let decoding = 1;
  const old = { window: globalThis.window, document: globalThis.document };
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: { userAgent: "Chrome" } });
  globalThis.EncodedVideoChunk = class { constructor(chunk) { Object.assign(this, chunk); } };
  globalThis.requestAnimationFrame = (paint) => setTimeout(paint, 1);
  globalThis.document = { hidden: false };
  const reply = (frames) => {
    const answer = new Uint8Array(frames.length * 37);
    const view = new DataView(answer.buffer);
    frames.forEach(([time, wait, key], index) => {
      const at = index * 37;
      [5, key ? 1 : 0, 640, 360].forEach((value, field) => view.setUint32(at + field * 4, value, true));
      view.setFloat64(at + 16, time, true);
      view.setFloat64(at + 24, wait, true);
      answer.set([0, 0, 1, key ? 0x65 : 0x41, 7], at + 32);
    });
    return answer.buffer;
  };
  const answers = [];
  globalThis.window = { VideoDecoder, __TAURI__: { core: { invoke: async () => { while (!answers.length) await new Promise((next) => setTimeout(next, 5)); return answers.shift(); } } } };
  const fresh = await import(address(`${sources.light.replace("./units.js", units_).replace("./mp4.js", mp4)}\n// Chromium`));
  const canvas = { getContext: () => ({ drawImage() {} }), classList: { add() {} }, parentElement: parent };
  const slow = [];
  const pause = (time) => new Promise((next) => setTimeout(next, time));
  const stop = fresh.playLight(canvas, "p1", () => assert.fail("плеер отказался"), (late) => slow.push(late));
  const start = performance.now();
  answers.push(reply([[0, NaN, true], [16, NaN, false]]));
  await pause(60);
  assert.deepEqual(taken.map(([time]) => time), [0, 16], "без запаса ждать нечего");
  assert.ok(taken[1][1] - start < 50);
  answers.push(reply([[32, 900, false], [48, 920, false]]));
  await pause(600);
  assert.equal(taken.length, 2, "этим кадрам ещё рано");
  assert.ok(classes.has("loading"), "картинка стоит, а кружка нет");
  await pause(500);
  assert.equal(taken.length, 4);
  assert.ok(taken[2][1] - start > 900 && !classes.has("loading"));
  answers.push(new Uint8Array([2]).buffer);
  await pause(1100);
  answers.push(new Uint8Array([2]).buffer);
  await pause(50);
  assert.ok(classes.has("loading"), "сеть встала, а кружка нет");
  assert.deepEqual(slow, []);
  // Компьютер раскрывает кадр слишком долго: об этом узнаёт приложение.
  decoding = 400;
  answers.push(reply([[64, 0, false]]));
  await pause(500);
  assert.ok(slow.length === 1 && slow[0] >= 380 && slow[0] < 600, `${slow}`);
  assert.ok(!classes.has("loading"));
  stop();
  // Плеер ещё ждёт ответа: без него проверка не закончилась бы.
  answers.push(new ArrayBuffer(0));
  await pause(20);
  Object.assign(globalThis, old);
}
assert.deepEqual(await ability(), { on: false, delay: 100, h265: false }, "без плеера стримы идут по-старому");
console.log("плеер стримов: порядок");
