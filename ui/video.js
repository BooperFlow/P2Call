// Рисует кадры I420 прямо из приложения: через WebGL, а если его нет — на обычном холсте.
// Стримы, которые страница умеет распаковать сама, показывает light.js.

import { ability, lightScreen, playLight } from "./light.js";
import { please } from "./link.js";

const VERTEX = `
attribute vec2 corner; varying vec2 at; uniform float turn;
void main() {
  gl_Position = vec4(corner, 0.0, 1.0);
  vec2 p = corner * 0.5; float c = cos(turn), s = sin(turn);
  at = vec2(c * p.x - s * p.y, -(s * p.x + c * p.y)) + 0.5;
}`;
const FRAGMENT = `
precision mediump float; varying vec2 at; uniform sampler2D y, u, v;
void main() {
  float l = 1.1643 * (texture2D(y, at).r - 0.0625);
  float b = texture2D(u, at).r - 0.5, r = texture2D(v, at).r - 0.5;
  gl_FragColor = vec4(l + 1.5958 * r, l - 0.39173 * b - 0.8129 * r, l + 2.017 * b, 1.0);
}`;

function webglPainter(canvas) {
  const gl = canvas.getContext("webgl", { alpha: false, antialias: false });
  if (!gl) return null;
  const program = gl.createProgram();
  for (const [type, source] of [
    [gl.VERTEX_SHADER, VERTEX],
    [gl.FRAGMENT_SHADER, FRAGMENT],
  ]) {
    const shader = gl.createShader(type);
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    gl.attachShader(program, shader);
  }
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) return null;
  gl.useProgram(program);
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
  const corner = gl.getAttribLocation(program, "corner");
  gl.enableVertexAttribArray(corner);
  gl.vertexAttribPointer(corner, 2, gl.FLOAT, false, 0, 0);
  gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
  ["y", "u", "v"].forEach((name, unit) => {
    gl.activeTexture(gl.TEXTURE0 + unit);
    gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
    for (const [option, value] of [
      [gl.TEXTURE_MIN_FILTER, gl.LINEAR],
      [gl.TEXTURE_MAG_FILTER, gl.LINEAR],
      [gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE],
      [gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE],
    ]) {
      gl.texParameteri(gl.TEXTURE_2D, option, value);
    }
    gl.uniform1i(gl.getUniformLocation(program, name), unit);
  });
  const turn = gl.getUniformLocation(program, "turn");
  let size = "";
  return ({ width, height, rotation, planes }) => {
    // Память под кадр выделяется один раз: на шестидесяти кадрах в секунду это заметно.
    const same = size === `${width}x${height}/${rotation}`;
    if (!same) {
      size = `${width}x${height}/${rotation}`;
      const sideways = rotation % 180 !== 0;
      canvas.width = sideways ? height : width;
      canvas.height = sideways ? width : height;
      gl.viewport(0, 0, canvas.width, canvas.height);
      gl.uniform1f(turn, (rotation * Math.PI) / 180);
    }
    planes.forEach(([data, w, h], unit) => {
      gl.activeTexture(gl.TEXTURE0 + unit);
      if (same) gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, w, h, gl.LUMINANCE, gl.UNSIGNED_BYTE, data);
      else gl.texImage2D(gl.TEXTURE_2D, 0, gl.LUMINANCE, w, h, 0, gl.LUMINANCE, gl.UNSIGNED_BYTE, data);
    });
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
  };
}

// Запасной путь для WebView без WebGL: медленнее, но картинка есть.
function plainPainter(canvas) {
  const context = canvas.getContext("2d");
  return ({ width, height, planes }) => {
    canvas.width = width;
    canvas.height = height;
    const image = context.createImageData(width, height);
    const [[y], [u, chroma], [v]] = planes;
    for (let row = 0, out = 0; row < height; row++) {
      for (let column = 0; column < width; column++, out += 4) {
        const c = (row >> 1) * chroma + (column >> 1);
        const l = 1.1643 * (y[row * width + column] - 16);
        const b = u[c] - 128;
        const r = v[c] - 128;
        image.data[out] = l + 1.5958 * r;
        image.data[out + 1] = l - 0.39173 * b - 0.8129 * r;
        image.data[out + 2] = l + 2.017 * b;
        image.data[out + 3] = 255;
      }
    }
    context.putImageData(image, 0, 0);
  };
}

export function parseFrame(buffer) {
  const [number, width, height, rotation] = new Uint32Array(buffer.slice(0, 16));
  const [cw, ch] = [(width + 1) >> 1, (height + 1) >> 1];
  const luma = width * height;
  const plane = (from, w, h) => [new Uint8Array(buffer, 16 + from, w * h), w, h];
  const planes = [plane(0, width, height), plane(luma, cw, ch), plane(luma + cw * ch, cw, ch)];
  return { number, width, height, rotation, planes };
}

// Большие кадры приложение присылает отдельно, одним куском: ответ на просьбу для них медленный.
const letters = new Map();
let letter = 0;

function arrived(id, buffer, release = () => {}) {
  const take = letters.get(id);
  letters.delete(id);
  if (take) take({ buffer, release });
  else release();
}

const shared = window.chrome?.webview;
const canBeApart = Boolean(shared?.releaseBuffer || Uint8Array.fromBase64);
window.takeFrame = arrived;
shared?.addEventListener?.("sharedbufferreceived", (event) => {
  const buffer = event.getBuffer();
  arrived(event.additionalData, buffer, () => shared.releaseBuffer(buffer));
});

/** Кадр и функция, которая возвращает его память; `null` — нового кадра нет. */
async function askFrame(request) {
  const id = canBeApart ? (letter = (letter % 0xffffffff) + 1) : 0;
  const apart = new Promise((resume) => letters.set(id, resume));
  const answer = window.__TAURI__.core.invoke("frame", { ...request, letter: id }).then(async (data) => {
    const buffer = data instanceof ArrayBuffer ? data : new Uint8Array(data).buffer;
    if (buffer.byteLength > 16) return { buffer, release() {} };
    // Кадр отправлен отдельно и вот-вот придёт.
    if (buffer.byteLength === 1) await sleep(1000);
    return null;
  });
  try {
    const got = await Promise.race([apart, answer]);
    return got && { ...parseFrame(got.buffer), release: got.release };
  } finally {
    letters.delete(id);
  }
}

const sleep = (time) => new Promise((resume) => setTimeout(resume, time));

const isLight = (key) => key.startsWith("p");

/** На чём показывать поток `key`. */
export const screenFor = (key) => (isLight(key) ? lightScreen() : document.createElement("canvas"));

/** Плеер не справился. Был H265 — попросим H264, а не вышло и с ним — приложение раскроет само. */
async function refuseLight(h265) {
  const { on, delay } = h265 ? await ability() : { on: false, delay: 0 };
  please("light", { on, delay, h265: false });
}

/**
 * Рисует поток `key` на холсте, пока не позовут возвращённую функцию. `pause` — сколько
 * отдыхать между кадрами: своему предпросмотру все шестьдесят в секунду ни к чему.
 */
export function playVideo(canvas, key, pause = 0) {
  if (isLight(key)) return playLight(canvas, key, refuseLight, (late) => please("slow", { key, late }));
  const viewer = String(Math.random());
  let alive = true;
  let paint = null;
  let last = 0;
  const next = async () => {
    const width = Math.ceil(canvas.clientWidth * (window.devicePixelRatio || 1));
    if (!width || document.hidden) return null;
    // Приложение отвечает, как только появится новый кадр, поэтому спрашивать чаще незачем.
    return askFrame({ key, viewer, width });
  };
  const show = (frame) => {
    // Кадры могут обогнать друг друга в пути, назад картинка не идёт.
    if (!alive || frame.number < last) return;
    last = frame.number;
    paint ??= webglPainter(canvas) ?? plainPainter(canvas);
    paint(frame);
    canvas.classList.add("live");
  };
  const play = async () => {
    while (alive) {
      try {
        const frame = await next();
        if (!frame) {
          await sleep(document.hidden ? 300 : 40);
          continue;
        }
        if (pause) await sleep(pause);
        try {
          show(frame);
        } finally {
          frame.release();
        }
      } catch (error) {
        console.error(error);
        await sleep(500);
      }
    }
  };
  // Просим по два кадра сразу: пока один рисуется, другой уже в пути.
  play();
  if (!pause) play();
  return () => {
    alive = false;
  };
}
