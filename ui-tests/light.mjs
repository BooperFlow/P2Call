// Перепаковка стрима для плеера: node ui-tests/light.mjs
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

// Файлы страницы — модули, но проект об этом Node не говорит.
const names = ["h264", "mp4", "light"];
const sources = Object.fromEntries(await Promise.all(names.map(async (name) => [name, await readFile(new URL(`../ui/${name}.js`, import.meta.url), "utf8")])));
const address = (source) => `data:text/javascript,${encodeURIComponent(source)}`;
globalThis.window = {};
const [h264, mp4] = ["h264", "mp4"].map((name) => address(sources[name]));
const { repack, units } = await import(h264);
const { opening, piece } = await import(mp4);
const { ability, parsePackets } = await import(address(sources.light.replace("./h264.js", h264).replace("./mp4.js", mp4)));

const parameters = [0x67, 0x42, 0xc0, 0x2a, 0x8c, 0x68];
const picture = [0x68, 0xce, 0x3c, 0x80];
const whole = [0x65, 0xb8, 0, 3, 1, 4, 0, 0, 3, 1];

// Полный кадр: параметры уходят в настройки, а перед каждой частью встаёт её длина.
{
  const { chunk, config } = repack(new Uint8Array([0, 0, 0, 1, ...parameters, 0, 0, 0, 1, ...picture, 0, 0, 1, ...whole, 0, 0, 1, 0x41, 7]));
  assert.equal(config.codec, "avc1.42c02a");
  // Последний ноль параметров картинки — это уже запас перед разделителем, и терять его можно.
  assert.deepEqual([...config.description], [1, 0x42, 0xc0, 0x2a, 0xff, 0xe1, 0, 6, ...parameters, 1, 0, 4, ...picture]);
  assert.deepEqual([...chunk], [0, 0, 0, whole.length, ...whole, 0, 0, 0, 2, 0x41, 7]);
}
// Обычный кадр настроек не несёт, а обрезанный или пустой ничего не ломает.
assert.deepEqual(repack(new Uint8Array([0, 0, 0, 1, 0x61, 5, 6])), { chunk: new Uint8Array([0, 0, 0, 3, 0x61, 5, 6]), config: null });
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
  const { moov } = boxes(opening(1920, 1080, new Uint8Array([1, 2, 3])));
  const { trak, mvex } = boxes(moov);
  assert(mvex);
  const { stbl } = boxes(boxes(boxes(trak).mdia).minf);
  assert.equal(boxes(stbl).stsd.length, 8 + 86 + 11);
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
  const answer = new Uint8Array(24 + 2 + 24 + 1);
  const view = new DataView(answer.buffer);
  [2, 1, 640, 360].forEach((value, field) => view.setUint32(field * 4, value, true));
  view.setFloat64(16, 123, true);
  answer.set([5, 6], 24);
  [1, 0, 640, 360].forEach((value, field) => view.setUint32(26 + field * 4, value, true));
  view.setFloat64(42, 139, true);
  answer.set([7], 50);
  assert.deepEqual(parsePackets(answer.buffer), [
    { key: true, width: 640, height: 360, time: 123, data: new Uint8Array([5, 6]) },
    { key: false, width: 640, height: 360, time: 139, data: new Uint8Array([7]) },
  ]);
  assert.equal(parsePackets(new Uint8Array([1]).buffer), null);
  assert.deepEqual(parsePackets(new ArrayBuffer(0)), []);
}
assert.deepEqual(await ability(), { on: false, delay: 100 }, "без плеера стримы идут по-старому");
console.log("плеер стримов: порядок");
