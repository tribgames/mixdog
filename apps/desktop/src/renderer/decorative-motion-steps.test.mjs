// One visible loop that is not stepped, or one keyframe of it eased by anything but steps, and the compositor draws the
// window on every display refresh for as long as it runs; stepped loops draw on their steps alone.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';
import postcss from 'postcss';

/** The infinite loops that may run unstepped, by @keyframes name, each with what ends it or where it is confined. */
const CONTINUOUS_LOOPS = {
  'rail-update-ring-spin': 'the update ring: runs only while an app update downloads',
  'workspace-tab-home-dot-pulse': 'phone tab bar: runs only while the phone reconnects',
  'composer-mic-preparing': 'runs only while the microphone opens',
  'studio-pending': 'a Studio tile: runs only while its picture is being made',
  'studio-pending-idle': 'a Studio bar: runs only while a picture without a reported progress is being made',
  'usage-skeleton-breathe': 'a placeholder: runs only until the usage figures load',
  'voice-install-indeterminate': 'an install bar: runs only while a download of unknown size is under way',
  'message-undo-spin': 'runs only while one undo is applied',
  'conn-pulse': 'the pairing code placeholder: runs only until the code arrives',
  'conn-spin': 'the connection banner: runs only while the app reconnects',
  'starter-tour-pulse': "the first-run tour's highlight: gone with the tour",
  'window-loading-mark-wave': 'the loading cover: gone once the window or the conversation shows',
};

/** What Chromium animates on the compositor. A loop of anything else runs on the main thread: a frame of the whole window at
 *  every display refresh, also while its steps draw nothing new and while it is out of view. */
const COMPOSITED = new Set(['opacity', 'transform', 'translate', 'rotate', 'scale']);
/** In a keyframe, how it plays, not what it animates. */
const KEYFRAME_DESCRIPTORS = new Set(['animation-timing-function', 'animation-composition']);
/** A filter is composited too, save a reference to an SVG one and, on the element itself, one that moves pixels. */
const compositedFilter = ({ prop, value }) =>
  (prop === 'filter' && !/\b(?:blur|drop-shadow|url)\(/.test(value)) || (prop === 'backdrop-filter' && !/\burl\(/.test(value));
const onMainThread = (decl) =>
  !COMPOSITED.has(decl.prop) && !KEYFRAME_DESCRIPTORS.has(decl.prop) && !compositedFilter(decl);
/** The loops that may run on the main thread, by @keyframes name. */
const MAIN_THREAD_LOOPS = {
  'starter-tour-pulse': "the first-run tour's highlight: gone with the tour",
};

const stepped = (timing) => /\bstep(?:s\(|-end\b|-start\b)/.test(timing);

// @test-input ./
test('every infinite loop in the renderer stylesheets is stepped and composited, or is a listed exception', () => {
  const directory = new URL('./', import.meta.url);
  const sheets = readdirSync(directory, { recursive: true })
    .filter((name) => name.endsWith('.css'))
    .map((name) => name.replaceAll('\\', '/'))
    .map((name) => ({ name, css: postcss.parse(readFileSync(new URL(name, directory), 'utf8')) }));
  const keyframes = new Map();
  for (const { css } of sheets) {
    css.walkAtRules('keyframes', (rule) => {
      const uncomposited = keyframes.get(rule.params) ?? new Set();
      rule.walkDecls((decl) => {
        if (onMainThread(decl)) uncomposited.add(decl.prop);
      });
      keyframes.set(rule.params, uncomposited);
    });
  }

  const continuous = new Map();
  const mainThread = new Set();
  const problems = [];
  let loops = 0;
  for (const { name: file, css } of sheets) {
    const where = (decl) => `${file}:${decl.source.start.line} ${decl.prop}: ${decl.value}`;
    css.walkDecls((decl) => {
      // A custom property holds a whole `animation` value too (--mx-motion-spin).
      if (decl.prop === 'animation' || decl.variable) {
        for (const animation of postcss.list.comma(decl.value)) {
          if (!/\binfinite\b/.test(animation)) continue;
          loops += 1;
          const name = animation.match(/[\w-]+/g).find((word) => keyframes.has(word));
          const uncomposited = [...(keyframes.get(name) ?? [])];
          if (uncomposited.length) {
            if (Object.hasOwn(MAIN_THREAD_LOOPS, name)) mainThread.add(name);
            else problems.push(`${where(decl)} animates ${uncomposited.join(', ')} on the main thread`);
          }
          if (stepped(animation)) continue;
          if (Object.hasOwn(CONTINUOUS_LOOPS, name)) continuous.set(name, where(decl));
          else problems.push(`${where(decl)} is not stepped`);
        }
      } else if (decl.prop === 'animation-iteration-count') {
        problems.push(`${where(decl)}: declare the loop in the shorthand, where its timing is read`);
      } else if (decl.prop === 'animation-timing-function' && !stepped(decl.value)) {
        problems.push(`${where(decl)} replaces a loop's steps`);
      }
    });
  }
  assert.ok(loops > 0, 'the stylesheets declare loops');
  assert.deepEqual(problems, []);
  assert.deepEqual([...continuous.keys()].sort(), Object.keys(CONTINUOUS_LOOPS).sort(), 'every exception is still in use');
  assert.deepEqual([...mainThread].sort(), Object.keys(MAIN_THREAD_LOOPS).sort(), 'every exception is still in use');
});
