import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';
import postcss from 'postcss';
import { installTestDom } from './test-support/test-dom.mjs';

/** A page the sync runs on. `frame` ends one: jsdom lays nothing out, so it delivers the size observations asked for since the
 *  last, in one call, as a browser does after the frame's layout. */
async function syncedPage(t, html) {
  const asked = new Set();
  let report;
  const { window } = installTestDom(t, {
    expose: ['Element', 'MutationObserver'],
    globals: {
      ResizeObserver: class {
        constructor(callback) {
          report = callback;
        }
        observe(host) {
          asked.add(host);
        }
        unobserve(host) {
          asked.delete(host);
        }
        disconnect() {
          asked.clear();
        }
      },
    },
  });
  window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  const { installDecorativeMotionSync } = await import('./decorative-motion-sync.ts');
  window.document.body.innerHTML = html;
  const page = { window, reads: 0, writtenBeforeRead: false, loops: [] };
  /** Gives every loop host on the page one running loop. */
  page.run = () => {
    page.loops = [...window.document.querySelectorAll('.live-activity-arcs, .spin, .turn-status-dots > span')].map(
      (target) => {
        const known = page.loops.find((loop) => loop.effect.target === target);
        if (known) return known;
        let startTime = 50;
        return {
          animationName: 'live-activity-logo-spin',
          playState: 'running',
          get startTime() {
            return startTime;
          },
          set startTime(value) {
            page.written = true;
            startTime = value;
          },
          effect: { target },
        };
      }
    );
  };
  page.run();
  window.document.getAnimations = () => {
    page.reads += 1;
    if (page.written) page.writtenBeforeRead = true;
    return page.loops;
  };
  t.after(installDecorativeMotionSync(window.document.documentElement));
  page.frame = async () => {
    // Mutation records are delivered before the frame.
    await new Promise((resolve) => setTimeout(resolve, 0));
    page.run();
    page.reads = 0;
    page.written = false;
    page.writtenBeforeRead = false;
    const entries = [...asked].map((target) => ({ target }));
    asked.clear();
    if (entries.length) report(entries);
  };
  page.locked = () =>
    page.loops.filter((loop) => loop.startTime === 0).map((loop) => loop.effect.target.closest('[id]').id);
  /** Every loop runs off the clock again. */
  page.drift = () => {
    for (const loop of page.loops) loop.startTime = 50;
  };
  await page.frame();
  page.drift();
  return page;
}

const mark = (id) => `<span id="${id}" class="progress-spinner-turn spin"></span>`;
const row = (id, attributes = '') =>
  `<div class="transcript-virtual-row" id="${id}" ${attributes}><span class="live-activity-arcs"></span></div>`;

test('loops already on the page, a burst of mounts and moves lock in one read that comes before any write', async (t) => {
  const page = await syncedPage(t, `${mark('first')}<main></main>`);
  const main = page.window.document.querySelector('main');
  main.innerHTML = '<div id="dots" class="turn-status-dots"><span></span><span></span><span></span></div>';
  main.append(page.window.document.createTextNode('text'));
  main.insertAdjacentHTML('beforeend', mark('second'));
  main.append(page.window.document.getElementById('first'));
  await page.frame();
  assert.deepEqual(page.locked().sort(), ['dots', 'dots', 'dots', 'first', 'second']);
  assert.equal(page.reads, 1);
  assert.equal(page.writtenBeforeRead, false);
});

test('a mount without a loop reads nothing', async (t) => {
  const page = await syncedPage(t, mark('mark'));
  page.window.document.body.insertAdjacentHTML('beforeend', '<article><pre><code>x</code></pre></article>');
  await page.frame();
  assert.equal(page.reads, 0);
});

test('a burst of loop starts locks in one pass', async (t) => {
  const page = await syncedPage(t, ['a', 'b', 'c'].map(mark).join(''));
  for (const loop of page.loops) {
    const event = new page.window.Event('animationstart', { bubbles: true });
    event.animationName = 'live-activity-logo-spin';
    loop.effect.target.dispatchEvent(event);
  }
  await page.frame();
  assert.deepEqual(page.locked(), ['a', 'b', 'c']);
  assert.equal(page.reads, 1);
  assert.equal(page.writtenBeforeRead, false);
});

// getAnimations collects every animation of the document. Asked of every row
// whose offscreen mark a scroll changed, it ran though no row held a loop.
test('offscreen marks only lock the loop hosts below a resumed row', async (t) => {
  const page = await syncedPage(
    t,
    `<div class="transcript-virtual-row" id="plain"><article>x</article></div>${row('live')}${row('other')}`
  );
  const plain = page.window.document.getElementById('plain');
  const live = page.window.document.getElementById('live');
  plain.setAttribute('data-offscreen', 'true');
  live.setAttribute('data-offscreen', 'true');
  await page.frame();
  assert.equal(page.reads, 0, 'a pause needs no lock');
  plain.removeAttribute('data-offscreen');
  await page.frame();
  assert.equal(page.reads, 0, 'a row without a loop host reads nothing');
  live.removeAttribute('data-offscreen');
  await page.frame();
  assert.equal(page.reads, 1, 'the resumed row reads once');
  assert.deepEqual(page.locked(), ['live'], 'the resumed row only');
});

// A phone back from the background: the root mode flips and rows unpause
// across several commits (each its own mutation delivery) within one frame.
test('mounts, resumes and a root mode change in one frame lock with one document read', async (t) => {
  const held = 'data-offscreen="true"';
  const page = await syncedPage(t, [1, 2, 3].map((n) => row(`row${n}`, held)).join(''));
  const { document } = page.window;
  const delivery = () => new Promise((resolve) => setTimeout(resolve, 0));
  document.documentElement.setAttribute('data-visibility', 'visible');
  await delivery();
  for (const n of [1, 2, 3]) {
    document.getElementById(`row${n}`).removeAttribute('data-offscreen');
    await delivery();
  }
  document.body.insertAdjacentHTML('beforeend', mark('mounted'));
  await page.frame();
  assert.equal(page.reads, 1);
  assert.deepEqual(page.locked(), ['row1', 'row2', 'row3', 'mounted']);
});

test('an icon given its spin while mounted keeps the start it got, whatever asks for a lock later', async (t) => {
  const icon = (id, turns) => `<div class="transcript-virtual-row"><svg id="${id}" class="lucide${turns}"></svg></div>`;
  const page = await syncedPage(t, `${icon('rest', '')}${icon('turning', ' spin')}${mark('mark')}`);
  const { document } = page.window;
  const rest = document.getElementById('rest');
  const turning = document.getElementById('turning');
  // With a root mode change in the same frame, which locks every other loop.
  rest.classList.add('spin');
  document.documentElement.setAttribute('data-visibility', 'visible');
  await page.frame();
  assert.deepEqual(page.locked(), ['turning', 'mark'], 'an icon mounted turning is on the clock');
  const event = new page.window.Event('animationstart', { bubbles: true });
  event.animationName = 'spin';
  rest.dispatchEvent(event);
  rest.parentElement.setAttribute('data-offscreen', 'true');
  rest.parentElement.removeAttribute('data-offscreen');
  await page.frame();
  assert.equal(page.reads, 0, 'its reported start and a resume ask for nothing');
  // The icon that was mounted turning stops, then turns again: from rest now.
  page.drift();
  turning.classList.remove('spin');
  await page.frame();
  turning.classList.add('spin');
  document.documentElement.setAttribute('data-visibility', 'hidden');
  await page.frame();
  assert.deepEqual(page.locked(), ['mark']);
});

test("an unparked browser pane's loops lock, and a parked one's are left alone", async (t) => {
  const page = await syncedPage(t, `<div id="pane" data-parked="true">${mark('mark')}</div>`);
  const pane = page.window.document.getElementById('pane');
  pane.setAttribute('data-parked', 'false');
  await page.frame();
  assert.deepEqual(page.locked(), ['mark']);
  pane.setAttribute('data-parked', 'true');
  await page.frame();
  assert.equal(page.reads, 0);
});

/** Every renderer stylesheet's declarations of `prop`, with their file. */
function declarations(prop) {
  const directory = new URL('./', import.meta.url);
  const found = [];
  for (const name of readdirSync(directory, { recursive: true }).filter((name) => name.endsWith('.css'))) {
    const file = name.replaceAll('\\', '/');
    const css = postcss.parse(readFileSync(new URL(file, directory), 'utf8'));
    css.walkDecls(prop, (decl) => {
      found.push({ file, value: decl.value, selectors: decl.parent.selectors });
    });
  }
  return found;
}

/** The attributes a selector reads below the root, whose own are watched apart. */
const states = (selector) =>
  [...selector.replace(/^(html|:root)\S* /, '').matchAll(/\[([\w-]+)/g)]
    .map(([, name]) => name)
    .filter((name) => !NAMES.includes(name) && !name.startsWith('data-mixdog-'));

/** Glyphs with a spinner class of their own inside ProgressSpinner: its box turns, the glyph holds still (styles.css). */
const PROGRESS_SPINNER_GLYPHS = [
  '.workspace-tab-status',
  '.composer-mic-spinner',
  '.desktop-loading-spinner',
  '.studio-spinner',
  '.schedules-row-spinner',
  '.editor-pane-spinner',
];

/** The one stepped spin that is not locked: the refresh icon turns from its resting pose, which a locked start would jump
 *  away from. */
const UNLOCKED = ['server-ports.css: .session-panel-action.is-busy svg'];

/** Attributes that never change on an element, so they start no loop: they name it. */
const NAMES = ['data-component', 'data-slot'];

// @test-input ./
test('every rule that starts a decorative loop does so on a host, by a mount or a watched attribute', async () => {
  const { DECORATIVE_LOOP_HOSTS, DECORATIVE_LOOPS, LOOP_STATES } = await import('./decorative-motion-sync.ts');
  const hosts = DECORATIVE_LOOP_HOSTS.split(', ');
  const found = new Set();
  const read = new Set();
  const outside = [];
  for (const { file, value, selectors } of declarations(/^animation(-name)?$/)) {
    const words = value.replace('var(--mx-motion-spin)', 'spin').match(/[\w-]+/g);
    const loop = words.find((word) => DECORATIVE_LOOPS.has(word));
    if (loop) found.add(loop);
    for (const selector of selectors) {
      const element = selector.replace(/\s+/g, ' ').replace(/::before$/, '');
      // A condition on an element between the host's own compounds is not one of them.
      const plain = element.replace(/ > \[[^\]]+\](?= )/g, '');
      const host = hosts.some((host) => plain.endsWith(host));
      if (loop && !host && !PROGRESS_SPINNER_GLYPHS.some((glyph) => element.endsWith(glyph)))
        outside.push(`${file}: ${selector}`);
      // A rule that ends a loop starts it again when its attribute goes.
      if (host && (loop || words.includes('none'))) for (const name of states(element)) read.add(name);
    }
  }
  assert.deepEqual(outside, UNLOCKED);
  assert.deepEqual([...found].sort(), [...DECORATIVE_LOOPS].sort());
  assert.deepEqual([...read].sort(), [...LOOP_STATES].sort());
});

// A loop resumed by an attribute nobody watches stays off the clock.
// @test-input ./
test('every attribute that pauses loops in the window is watched for their resume', async () => {
  const { MOTION_SIGNALS } = await import('./decorative-motion-sync.ts');
  const read = new Set();
  for (const { file, value, selectors } of declarations('animation-play-state')) {
    // The desktop pet runs in a window of its own.
    if (file === 'desktop-pet.css' || !value.startsWith('paused')) continue;
    for (const selector of selectors) for (const name of states(selector)) read.add(name);
  }
  assert.deepEqual([...read].sort(), [...MOTION_SIGNALS].sort());
});
