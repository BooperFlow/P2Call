// Рисует кадры I420 прямо из приложения: через WebGL, а если его нет — на обычном холсте.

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

const sleep = (time) => new Promise((resume) => setTimeout(resume, time));

/**
 * Рисует поток `key` на холсте, пока не позовут возвращённую функцию. `pause` — сколько
 * отдыхать между кадрами: своему предпросмотру все шестьдесят в секунду ни к чему.
 */
export function playVideo(canvas, key, pause = 0) {
  let alive = true;
  let paint = null;
  const next = async (after) => {
    const width = Math.ceil(canvas.clientWidth * (window.devicePixelRatio || 1));
    if (!width || document.hidden) return null;
    // Приложение отвечает, как только появится новый кадр, поэтому спрашивать чаще незачем.
    const answer = await window.__TAURI__.core.invoke("frame", { key, after, width });
    const buffer = answer instanceof ArrayBuffer ? answer : new Uint8Array(answer).buffer;
    return buffer.byteLength > 16 ? parseFrame(buffer) : null;
  };
  (async () => {
    let after = 0;
    let coming = null;
    while (alive) {
      try {
        const frame = await (coming ?? next(after));
        coming = null;
        if (!alive) return;
        if (!frame) {
          await sleep(document.hidden ? 300 : 40);
          continue;
        }
        after = frame.number;
        if (pause) await sleep(pause);
        // Следующий кадр просим до рисования этого, чтобы не опоздать к нему.
        else (coming = next(after)).catch(() => {});
        paint ??= webglPainter(canvas) ?? plainPainter(canvas);
        paint(frame);
        canvas.classList.add("live");
      } catch (error) {
        console.error(error);
        coming = null;
        await sleep(500);
      }
    }
  })();
  return () => {
    alive = false;
  };
}
