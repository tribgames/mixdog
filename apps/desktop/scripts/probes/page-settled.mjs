import { readFile } from 'node:fs/promises';
import { basename } from 'node:path';

export const PHONE_USER_AGENT =
  'Mozilla/5.0 (Linux; Android 14; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Mobile Safari/537.36';

/** An `--eval` file, an async function body, as an expression for the page, and the name its picture and result go by. */
export const readStep = async (file) => ({
  name: basename(file).replace(/\.[^.]+$/, ''),
  body: `(async () => { ${await readFile(file, 'utf8')} \n})()`,
});

/** Runs in the page: what a capture waits for (fonts, the animations that end, a DOM that stopped changing for 100 ms, two
 *  frames). False when the page was still changing after 3 s. */
export async function pageSettled() {
  const started = performance.now();
  const within = (wait) =>
    Promise.race([
      wait.then(() => true),
      new Promise((done) => setTimeout(done, Math.max(0, 3000 - (performance.now() - started)), false)),
    ]);
  await document.fonts.ready;
  const ending = document
    .getAnimations()
    .filter((animation) => Number.isFinite(animation.effect?.getComputedTiming().endTime));
  const ended = await within(Promise.allSettled(ending.map((animation) => animation.finished)));
  const still = await within(
    new Promise((done) => {
      let timer;
      const observer = new MutationObserver(arm);
      function arm() {
        clearTimeout(timer);
        timer = setTimeout(() => {
          observer.disconnect();
          done();
        }, 100);
      }
      observer.observe(document.documentElement, {
        subtree: true,
        childList: true,
        attributes: true,
        characterData: true,
      });
      arm();
    })
  );
  const frame = () => new Promise((done) => requestAnimationFrame(done));
  await frame();
  await frame();
  return ended && still;
}
