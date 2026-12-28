// Видео приходит сплошным потоком, а декодеры браузеров надёжнее всего понимают его так, как оно
// лежит в файле MP4: длина перед каждой частью, а параметры картинки отдельно.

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
const listed = (list) => list.flatMap((unit) => [unit.length >> 8, unit.length & 255, ...unit]);

const H264 = {
  name: "avc",
  kind: (unit) => unit[0] & 31,
  /** Какие части — параметры картинки, а какие плееру не нужны. */
  parameters: [7, 8],
  extra: [9],
  describe([first, second]) {
    const [, profile, limits, level] = first[0];
    return {
      codec: `avc1.${hex(profile)}${hex(limits)}${hex(level)}`,
      description: new Uint8Array([
        1, profile, limits, level, 0xff, 0xe0 | first.length, ...listed(first), second.length, ...listed(second),
      ]),
    };
  },
};

/** Убирает байты, которые вставлены, чтобы внутри части не нашлось разделителя. */
function plain(unit) {
  const out = [];
  let zeros = 0;
  for (const byte of unit) {
    if (zeros >= 2 && byte === 3) zeros = 0;
    else {
      out.push(byte);
      zeros = byte ? 0 : zeros + 1;
    }
  }
  return out;
}

const H265 = {
  name: "hvc",
  kind: (unit) => (unit[0] >> 1) & 63,
  parameters: [32, 33, 34],
  extra: [35],
  describe(lists) {
    // Профиль, уровень и ограничения стоят в самом начале вторых параметров.
    const [layers, profile, ...rest] = plain(lists[1][0].subarray(0, 40)).slice(2, 15);
    const [fits, limits, level] = [rest.slice(0, 4), rest.slice(4, 10), rest[10]];
    // В названии биты совместимости записаны задом наперёд, а нули в конце ограничений опущены.
    let turned = 0;
    fits.forEach((byte, at) => {
      for (let bit = 0; bit < 8; bit++) if (byte & (128 >> bit)) turned += 2 ** (at * 8 + bit);
    });
    const strict = limits.slice(0, limits.findLastIndex((byte) => byte) + 1);
    const names = [
      "hvc1", ["", "A", "B", "C"][profile >> 6] + (profile & 31), turned.toString(16),
      (profile & 32 ? "H" : "L") + level, ...strict.map((byte) => byte.toString(16)),
    ];
    const arrays = lists.flatMap((list, at) => [0x80 | this.parameters[at], list.length >> 8, list.length & 255, ...listed(list)]);
    return {
      codec: names.join("."),
      // Цвета 4:2:0, по восемь бит: другими стрим не бывает.
      description: new Uint8Array([
        1, profile, ...rest, 0xf0, 0, 0xfc, 0xfd, 0xf8, 0xf8, 0, 0,
        ((((layers >> 1) & 7) + 1) << 3) | ((layers & 1) << 2) | 3, lists.length, ...arrays,
      ]),
    };
  },
};

/**
 * Кадр для декодера и, если это полный кадр, настройки, с которыми его раскрывать. `known` — в чём
 * сжат прошлый полный кадр: по остальным этого не видно.
 */
export function repack(data, known = H264) {
  const all = units(data);
  // Параметры, с которых начинается H265, в H264 невозможны, и наоборот.
  if (all.some((unit) => unit[0] === 0x40 && unit[1] === 1)) known = H265;
  else if (all.some((unit) => unit[0] === 0x67 || unit[0] === 0x27)) known = H264;
  const { kind, parameters, extra } = known;
  const lists = parameters.map((wanted) => all.filter((unit) => kind(unit) === wanted));
  const rest = all.filter((unit) => !parameters.includes(kind(unit)) && !extra.includes(kind(unit)));
  const chunk = new Uint8Array(rest.reduce((sum, unit) => sum + 4 + unit.length, 0));
  const view = new DataView(chunk.buffer);
  let at = 0;
  for (const unit of rest) {
    view.setUint32(at, unit.length);
    chunk.set(unit, at + 4);
    at += 4 + unit.length;
  }
  return { chunk, config: lists.every((list) => list.length) ? known.describe(lists) : null, known };
}
