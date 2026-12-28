// Обёртка MP4 для видео, которое приходит по кадру: плеер страницы принимает только её.
// Заголовок описывает картинку, а дальше каждый кадр едет своим маленьким куском.

/** Сколько отсчётов времени в секунде. */
export const CLOCK = 90000;

const u32 = (...values) => {
  const out = new Uint8Array(values.length * 4);
  const view = new DataView(out.buffer);
  values.forEach((value, at) => view.setUint32(at * 4, value));
  return out;
};
const u16 = (...values) => values.flatMap((value) => [(value >> 8) & 255, value & 255]);
const text = (string) => [...string].map((letter) => letter.charCodeAt(0));

export function join(parts) {
  const out = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0));
  let at = 0;
  for (const part of parts) {
    out.set(part, at);
    at += part.length;
  }
  return out;
}

const box = (name, ...parts) => join([u32(8 + parts.reduce((sum, part) => sum + part.length, 0)), text(name), ...parts]);
const empty = (name) => box(name, u32(0, 0));
const MATRIX = u32(0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x40000000);

/** Начало файла; `description` — параметры `codec` в том виде, в каком они лежат в MP4. */
export function opening(width, height, { codec, description }) {
  const kind = codec.slice(0, 3);
  const picture = box(
    `${kind}1`,
    u32(0), u16(0, 1), new Uint8Array(16), u16(width, height), u32(0x480000, 0x480000, 0),
    u16(1), new Uint8Array(32), u16(24, 0xffff), box(`${kind}C`, description),
  );
  const samples = box(
    "stbl",
    box("stsd", u32(0, 1), picture), empty("stts"), empty("stsc"), box("stsz", u32(0, 0, 0)), empty("stco"),
  );
  const media = box(
    "mdia",
    box("mdhd", u32(0, 0, 0, CLOCK, 0), u16(0x55c4, 0)),
    box("hdlr", u32(0, 0), text("vide"), u32(0, 0, 0), [0]),
    box("minf", box("vmhd", u32(1, 0, 0)), box("dinf", box("dref", u32(0, 1), box("url ", u32(1)))), samples),
  );
  const track = box("tkhd", u32(3, 0, 0, 1, 0, 0, 0, 0, 0, 0), MATRIX, u32(width * 65536, height * 65536));
  return join([
    box("ftyp", text("iso5"), u32(1), text(`iso5iso6${kind}1`)),
    box(
      "moov",
      box("mvhd", u32(0, 0, 0, CLOCK, 0, 0x10000), u16(0x100, 0), u32(0, 0), MATRIX, u32(0, 0, 0, 0, 0, 0, 2)),
      box("trak", track, media),
      box("mvex", box("trex", u32(0, 1, 1, 0, 0, 0))),
    ),
  ]);
}

/**
 * Один кадр: `time` — когда показать, `long` — сколько держать на экране.
 *
 * Каждый кадр назван самостоятельным, хотя это не так: иначе плеер хранил бы всё видео от
 * последнего полного кадра, а их разделяет минута. Перематывать такое видео нельзя, но мы и не
 * перематываем.
 */
export function piece(number, time, long, chunk) {
  const head = (offset) =>
    box(
      "moof",
      box("mfhd", u32(0, number)),
      box(
        "traf",
        box("tfhd", u32(0x20000, 1)),
        box("tfdt", u32(0x1000000, Math.floor(time / 2 ** 32), time % 2 ** 32)),
        box("trun", u32(0x701, 1, offset, long, chunk.length, 0x2000000)),
      ),
    );
  return join([head(head(0).length + 8), box("mdat", chunk)]);
}
