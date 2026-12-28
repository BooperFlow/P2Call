// Оверлей в Windows: кто в разговоре и кто говорит, поверх игр. Что показать, решает приложение.

import { h, icon } from "./dom.js";
import { face } from "./faces.js";
import { ask } from "./link.js";

const list = document.getElementById("app");

function draw(scene) {
  if (!scene) return;
  const { back, text, ring, icon: muted, letter, faces } = scene.paint;
  const colors = { plate: back, "plate-text": text, speaking: ring, "tag-icon": muted, "face-text": letter };
  faces.forEach((color, index) => (colors[`face${index}`] = color));
  for (const [name, color] of Object.entries(colors)) document.documentElement.style.setProperty(`--${name}`, color);
  list.className = `${scene.corner.endsWith("right") ? "right" : ""} ${scene.corner.startsWith("bottom") ? "below" : ""}`;
  list.replaceChildren(
    ...scene.rows.map((row) => h("div.over-row", { class: row.speaking ? "speaking" : "" },
      face({ base: row.base, id: row.id, name: row.name, look: { at: row.face ?? 0, tint: row.tint, face: row.face !== null } }),
      h("span.cut", row.name), row.muted && icon("micOff"), row.live && h("i.over-live"))),
    scene.more ? h("div.over-row.more", `+${scene.more}`) : "",
  );
}

await window.__TAURI__.event.listen("overlay", ({ payload }) => draw(payload));
draw(await ask("overlay"));
