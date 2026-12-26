// Первым делом язык, потом сама страница: её имя написано в разметке.
import { prepare } from "./words.js";

open();

async function open() {
  await prepare();
  await import(`./${document.documentElement.dataset.page}.js`);
}
