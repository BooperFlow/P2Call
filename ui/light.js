// Стрим, который распаковывает сама страница, как это делают плееры на сайтах: приложение отдаёт
// ей кадры сжатыми, а раскрывает и рисует их видеокарта. Сырой кадр Full HD весит 3 МБ, и
// шестьдесят таких в секунду нагружали процессор больше, чем всё остальное вместе.
//
// Chromium (Windows, Android) раскрывает кадры по одному и сразу рисует. WebKit (Linux) рисует их
// так медленно, что проще отдать поток обычному <video>.

import { repack } from "./units.js";
import { CLOCK, join, opening, piece } from "./mp4.js";

/** 1080p, 60 кадров в секунду. */
const FULL = "avc1.42e02a";
/** То же в H265: картинка не хуже, а канал нужен почти вдвое уже. */
const FULL_H265 = "hvc1.1.6.L123.B0";
/** Сколько видео держит в запасе <video>, в секундах. Настолько же придерживают и звук. */
const RESERVE = 0.1;
/** Дальше отставать нельзя: проще начать заново. */
const TOO_LATE = 5;
/** Показанное видео остаётся в памяти столько секунд. */
const KEEP = 3;
/** Сколько раз за минуту плеер может ошибиться, прежде чем мы откажемся от него. */
const MISTAKES = 3;
/** Кадры идут, а на экране столько миллисекунд ничего не меняется: плеер не работает. */
const BLIND = 4000;
/** Показ стоит уже столько миллисекунд: пора показать кружок. */
const STUCK = 400;
/** На столько кадр может опоздать, и это ещё не заметно. */
const JERK = 150;
/** Одинаковые рывки приложению повторяем не чаще. */
const TELL = 500;
/** Плеер только что начал: первые кадры он всегда показывает рывком. */
const WARM = 2000;

const chromium = Boolean(window.VideoDecoder) && /Chrom/.test(navigator.userAgent);

/** H265 берём, только если раскрывает его видеокарта: процессору он втрое тяжелее. */
async function handyH265() {
  try {
    const video = { contentType: `video/mp4; codecs="${FULL_H265}"`, width: 1920, height: 1080, framerate: 60, bitrate: 6_000_000 };
    const { supported, smooth, powerEfficient } = await navigator.mediaCapabilities.decodingInfo({ type: "media-source", video });
    if (!(supported && smooth && powerEfficient)) return false;
    if (!chromium) return true;
    const config = { codec: FULL_H265, codedWidth: 1920, codedHeight: 1080, hardwareAcceleration: "prefer-hardware" };
    return (await VideoDecoder.isConfigSupported(config)).supported === true;
  } catch {
    return false;
  }
}

/** Умеет ли страница распаковывать стримы и на сколько миллисекунд картинка при этом отстаёт. */
export async function ability() {
  try {
    const on = chromium
      ? (await VideoDecoder.isConfigSupported({ codec: FULL })).supported === true
      : Boolean(window.MediaSource?.isTypeSupported(`video/mp4; codecs="${FULL}"`));
    return { on, delay: chromium ? 0 : RESERVE * 1000, h265: on && (await handyH265()) };
  } catch {
    return { on: false, delay: 0, h265: false };
  }
}

/** На чём показывать такой стрим. */
export const lightScreen = () => document.createElement(chromium ? "canvas" : "video");

/** Раскрывает кадры по одному и рисует на холсте; `done` узнаёт, какой кадр раскрыт. */
function framePlayer(canvas, failed, done) {
  const pen = canvas.getContext("2d", { alpha: false });
  let ready = null;
  let shown = 0;
  const paint = () => {
    const frame = ready;
    ready = null;
    if (!frame) return;
    if (canvas.width !== frame.displayWidth || canvas.height !== frame.displayHeight) {
      canvas.width = frame.displayWidth;
      canvas.height = frame.displayHeight;
    }
    pen.drawImage(frame, 0, 0);
    frame.close();
    canvas.classList.add("live");
  };
  const decoder = new VideoDecoder({
    output(frame) {
      shown += 1;
      done(frame.timestamp);
      // Экран не успел показать прошлый кадр — он уже не нужен.
      if (ready) ready.close();
      else requestAnimationFrame(paint);
      ready = frame;
    },
    error: failed,
  });
  return {
    take({ key, width, height, chunk, config, time }) {
      if (config) decoder.configure({ ...config, codedWidth: width, codedHeight: height, optimizeForLatency: true });
      decoder.decode(new EncodedVideoChunk({ type: key ? "key" : "delta", timestamp: Math.round(time * 1000), data: chunk }));
      if (decoder.decodeQueueSize > 120) throw new Error("decoder is too slow");
    },
    late: () => false,
    shown: () => shown,
    close() {
      if (decoder.state !== "closed") decoder.close();
      ready?.close();
      ready = null;
    },
  };
}

/** Складывает поток в обычный <video>. */
function filmPlayer(video, failed) {
  const source = new MediaSource();
  const address = URL.createObjectURL(source);
  let buffer = null;
  let codec = null;
  let waiting = [];
  let number = 0;
  /** Где кончается то, что уже отдано, и сколько обычно длится кадр. */
  let end = 0;
  let usual = CLOCK / 60;
  let before = null;
  let cleaned = 0;
  let closed = false;

  const push = () => {
    if (closed || !buffer || buffer.updating) return;
    try {
      if (video.currentTime - cleaned > KEEP * 2) {
        cleaned = video.currentTime - KEEP;
        buffer.remove(0, cleaned);
      } else if (waiting.length) {
        const all = join(waiting);
        waiting = [];
        buffer.appendBuffer(all);
      }
    } catch (error) {
      failed(error);
    }
  };
  const begin = () => {
    if (closed || buffer || !codec || source.readyState !== "open") return;
    try {
      buffer = source.addSourceBuffer(`video/mp4; codecs="${codec}"`);
      buffer.addEventListener("updateend", push);
      push();
    } catch (error) {
      failed(error);
    }
  };
  const lag = () => end / CLOCK - video.currentTime;

  source.addEventListener("sourceopen", begin);
  video.addEventListener("error", () => closed || failed(video.error));
  video.addEventListener("playing", () => video.classList.add("live"));
  Object.assign(video, { muted: true, autoplay: true, playsInline: true, disableRemotePlayback: true, src: address });
  return {
    take({ width, height, chunk, config, time }) {
      if (config) {
        codec ??= config.codec;
        waiting.push(opening(width, height, config));
      }
      if (before !== null) usual += (Math.min(Math.max(time - before, 4), 100) * (CLOCK / 1000) - usual) / 16;
      before = time;
      // Плеер идёт с одной скоростью: перемотка и ускорение сбили бы декодер. Поэтому отставание
      // убираем иначе: новым кадрам отводим чуть меньше времени, а если запас мал — чуть больше.
      const pace = Math.min(Math.max(1 - (lag() - RESERVE) * 2, 0.05), 1.2);
      const long = Math.max(1, Math.round(usual * pace));
      waiting.push(piece((number += 1), end, long, chunk));
      end += long;
      begin();
      push();
      if (video.paused) video.play().catch(() => {});
    },
    late: () => lag() > TOO_LATE,
    shown: () => video.currentTime,
    close() {
      closed = true;
      waiting = [];
      video.removeAttribute("src");
      video.load();
      URL.revokeObjectURL(address);
    },
  };
}

/**
 * Кадры из ответа приложения; `null` — часть их пропала, и надо ждать полного, `"empty"` — новых
 * нет из-за сети. `wait` — через сколько миллисекунд кадр показать, не число — сразу.
 */
export function parsePackets(answer) {
  if (answer.byteLength === 1) return new Uint8Array(answer)[0] === 2 ? "empty" : null;
  const view = new DataView(answer);
  const packets = [];
  for (let at = 0; at < answer.byteLength; ) {
    const [size, key, width, height] = [0, 4, 8, 12].map((field) => view.getUint32(at + field, true));
    const time = view.getFloat64(at + 16, true);
    const wait = view.getFloat64(at + 24, true);
    packets.push({ key: key === 1, width, height, time, wait, data: new Uint8Array(answer, at + 32, size) });
    at += 32 + size;
  }
  return packets;
}

const sleep = (time) => new Promise((resume) => setTimeout(resume, time));

/**
 * Показывает стрим `key`, пока не позовут возвращённую функцию. `refuse` — плеер не справился, и
 * с H265 ли,
 * `slow` — кадр опоздал на столько миллисекунд из-за самого компьютера.
 */
export function playLight(screen, key, refuse, slow = () => {}) {
  let viewer = "";
  let player = null;
  /** В чём сжат стрим. */
  let known;
  let alive = true;
  const mistakes = [];
  /** Докуда плеер дошёл и когда это было. */
  let progress = { shown: -1, at: 0 };
  /** Кадры, которым ещё рано: их держим сжатыми, так они почти ничего не весят. */
  let queue = [];
  let timer = 0;
  /** Когда показали последний кадр и когда начали. */
  let fed = performance.now();
  let begun = fed;
  /** Приложению самому нечего нам дать. */
  let empty = false;
  let told = 0;
  /** Когда должен быть виден кадр с этой меткой. */
  const dues = new Map();

  const restart = () => {
    player?.close();
    player = null;
    queue = [];
    dues.clear();
    begun = fed = performance.now();
    progress = { shown: -1, at: begun };
    // Под новым именем приложение отдаст кадры с последнего полного.
    viewer = String(Math.random());
  };
  const failed = (error, hopeless = false) => {
    if (!alive) return;
    console.warn("stream player:", error);
    restart();
    const now = performance.now();
    mistakes.push(now);
    if (!hopeless && mistakes.filter((at) => now - at < 60_000).length < MISTAKES) return;
    alive = false;
    refuse(known?.name === "hvc");
  };
  /** Кадр опоздал. Пока плеер разгоняется, это не в счёт. */
  const check = (due) => {
    const now = performance.now();
    const late = now - due;
    if (!(late > JERK) || now - begun < WARM || now - told < TELL) return;
    told = now;
    slow(Math.round(late));
  };
  const done = (stamp) => {
    const due = dues.get(stamp);
    // Кадры выходят по порядку: всё, что было до этого, уже не появится.
    for (const old of dues.keys()) {
      dues.delete(old);
      if (old === stamp) break;
    }
    if (due !== undefined) check(due);
  };
  const show = (packet) => {
    if (!player && !packet.key) return;
    const before = known;
    const frame = repack(packet.data, known);
    known = frame.known;
    if (player && known !== before) {
      // Стример сменил формат: прежний плеер настроен на другой.
      player.close();
      player = null;
      begun = performance.now();
      progress = { shown: -1, at: begun };
    }
    player ??= (chromium ? framePlayer : filmPlayer)(screen, failed, done);
    if (!Number.isNaN(packet.due)) {
      if (chromium) dues.set(Math.round(packet.time * 1000), packet.due);
      else check(packet.due);
    }
    player.take({ ...packet, ...frame });
  };
  const circle = () => {
    const now = performance.now();
    const stuck = !document.hidden && now - fed > STUCK && (empty || queue.length > 0);
    screen.parentElement?.classList.toggle("loading", stuck);
    screen.parentElement?.setAttribute("aria-busy", String(stuck));
  };
  /** Отдаёт плееру кадры, которым пора. */
  const feed = () => {
    clearTimeout(timer);
    timer = 0;
    if (!alive) return;
    try {
      while (queue.length && !(queue[0].due > performance.now())) {
        show(queue.shift());
        fed = performance.now();
      }
    } catch (error) {
      failed(error);
    }
    circle();
    if (alive && queue.length) timer = setTimeout(feed, Math.min(Math.max(queue[0].due - performance.now(), 0), STUCK / 2));
  };
  /** Кадры только что пришли: видно ли их. */
  const watch = () => {
    if (!player) return;
    const [shown, now] = [player.shown(), performance.now()];
    if (shown !== progress.shown) progress = { shown, at: now };
    else if (now - progress.at > BLIND) failed(new Error("no picture"), true);
  };
  const play = async () => {
    restart();
    while (alive) {
      try {
        if (document.hidden) {
          // Картинку никто не видит: видеокарта отдыхает, а потом начнём с полного кадра.
          if (player) restart();
          await sleep(300);
          continue;
        }
        // Приложение отвечает, как только появятся новые кадры, поэтому спрашивать чаще незачем.
        const answer = await window.__TAURI__.core.invoke("packets", { key, viewer });
        if (!alive) break;
        const packets = parsePackets(answer instanceof ArrayBuffer ? answer : new Uint8Array(answer).buffer);
        // Приложение уже просит полный кадр.
        empty = packets === "empty";
        circle();
        if (empty) continue;
        if (!packets) await sleep(300);
        else if (!packets.length) await sleep(40);
        else {
          const now = performance.now();
          queue.push(...packets.map((packet) => ({ ...packet, due: now + packet.wait })));
          const before = fed;
          feed();
          // Кадрам в запасе ещё рано: то, что картинка стоит, не вина плеера.
          if (fed !== before) watch();
          else progress.at = now;
        }
        if (player?.late()) restart();
      } catch (error) {
        failed(error);
        await sleep(300);
      }
    }
  };
  play();
  return () => {
    alive = false;
    clearTimeout(timer);
    screen.parentElement?.classList.remove("loading");
    player?.close();
    player = null;
  };
}
