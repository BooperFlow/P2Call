// H.264 приходит сплошным потоком, а декодеры браузеров надёжнее всего понимают его так, как он
// лежит в файле MP4: длина перед каждой частью, а параметры картинки отдельно.

const PARAMETERS = 7;
const PICTURE_PARAMETERS = 8;
const DELIMITER = 9;

/** Части потока без разделителей между ними. */
export function units(data) {
  const found = [];
  let start = -1;
  for (let at = data.indexOf(1, 2); at >= 0; at = data.indexOf(1, at + 1)) {
    if (data[at - 1] || data[at - 2]) continue;
    if (start >= 0) found.push([start, at - 2]);
    start = at + 1;
  }
  if (start >= 0) found.push([start, data.length]);
  return found
    .map(([from, to]) => {
      // Нули перед разделителем к части не относятся.
      while (to > from && data[to - 1] === 0) to--;
      return data.subarray(from, to);
    })
    .filter((unit) => unit.length);
}

const hex = (byte) => byte.toString(16).padStart(2, "0");

/** Кадр для декодера и, если это полный кадр, настройки, с которыми его раскрывать. */
export function repack(data) {
  const all = units(data);
  const kind = (unit) => unit[0] & 31;
  const parameters = all.filter((unit) => kind(unit) === PARAMETERS);
  const pictures = all.filter((unit) => kind(unit) === PICTURE_PARAMETERS);
  const rest = all.filter((unit) => ![PARAMETERS, PICTURE_PARAMETERS, DELIMITER].includes(kind(unit)));
  const chunk = new Uint8Array(rest.reduce((sum, unit) => sum + 4 + unit.length, 0));
  const view = new DataView(chunk.buffer);
  let at = 0;
  for (const unit of rest) {
    view.setUint32(at, unit.length);
    chunk.set(unit, at + 4);
    at += 4 + unit.length;
  }
  if (!parameters.length || !pictures.length) return { chunk, config: null };
  const [, profile, limits, level] = parameters[0];
  const listed = (list) => list.flatMap((unit) => [unit.length >> 8, unit.length & 255, ...unit]);
  const description = new Uint8Array([
    1, profile, limits, level, 0xff, 0xe0 | parameters.length, ...listed(parameters),
    pictures.length, ...listed(pictures),
  ]);
  return { chunk, config: { codec: `avc1.${hex(profile)}${hex(limits)}${hex(level)}`, description } };
}
