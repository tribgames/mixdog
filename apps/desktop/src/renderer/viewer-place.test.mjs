import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><iframe></iframe><iframe></iframe>',
  jsdom: { url: 'https://mixdog.test/' },
});
const { askViewerPlace, returnViewer } = await import('./viewer-place.ts');
const { PDF_VIEWER_ORIGIN } = await import('../shared/viewer-place.ts');

/** The viewer of a frame, inside the frame of its file: it answers from where it stands, in the order `answers` lets it. */
function viewerIn(t, frame, at) {
  const { port1, port2 } = new MessageChannel();
  t.after(() => port1.close());
  const viewer = { at, puts: 0, answers: [] };
  port1.onmessage = ({ data }) => {
    if (data.put) viewer.at = data.put;
    if (data.put) viewer.puts += 1;
    const place = data.put ? undefined : { ...viewer.at };
    viewer.answers.push(() => port1.postMessage({ id: data.id, place }));
  };
  const message = new window.MessageEvent('message', { data: { mixdogViewer: true }, origin: PDF_VIEWER_ORIGIN });
  Object.defineProperty(message, 'ports', { value: [port2] });
  Object.defineProperty(message, 'source', { value: { parent: frame.contentWindow } });
  window.dispatchEvent(message);
  return viewer;
}
const turn = () => new Promise((resolve) => setTimeout(resolve, 20));
const place = (y) => ({ x: 0, y, zoom: 1, fit: 'none' });

test('two viewers of one file each tell and take their own place, whoever asks at once', async (t) => {
  const [left, right] = document.querySelectorAll('iframe');
  let placed = 0;
  t.after(
    returnViewer(
      left,
      () => undefined,
      () => assert.fail('it has no place to go to')
    )
  );
  t.after(
    returnViewer(
      right,
      () => place(900),
      () => (placed += 1)
    )
  );
  const one = viewerIn(t, left, place(100));
  const two = viewerIn(t, right, place(0));
  await turn();
  assert.deepEqual([one.puts, two.puts, two.at.y, placed], [0, 1, 900, 0]);

  const asked = [askViewerPlace(left), askViewerPlace(right), askViewerPlace(right)];
  await turn();
  two.answers.shift()();
  await turn();
  assert.equal(placed, 1, 'said once it stands there');
  one.at = place(150);
  asked.push(askViewerPlace(left));
  await turn();
  for (const answer of [...one.answers.reverse(), ...two.answers.reverse()]) answer();
  assert.deepEqual(
    (await Promise.all(asked)).map(({ y }) => y),
    [100, 900, 900, 150]
  );
});
