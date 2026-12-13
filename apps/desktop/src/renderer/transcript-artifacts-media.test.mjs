// Chat audio and video across a reconnect: a new URL only for the media whose session ended, the position kept, and nothing
// else in the transcript made again.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { MarkdownProjectContext, MarkdownSessionContext } from './MarkdownLink.tsx';
import { notifyMediaSessionChanged } from './remote-file-preview.ts';
import { publishMediaKey, remoteMediaLaneUrl, revokeMediaKey } from './remote-media-lane.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { TranscriptArtifacts } from './transcript-artifacts-ui.tsx';

const tick = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));

const generated = (assetId, kind, output) => ({
  kind: 'tool',
  name: 'media',
  args: { action: 'generate', kind },
  result: { ok: true, assetId, output },
});

/** Drives `node` the way the browser does: properties a test sets, `play()` that plays. */
function driven(window, node) {
  for (const [name, value] of [
    ['currentTime', 0],
    ['readyState', 1],
    ['duration', 60],
    ['paused', true],
  ]) {
    Object.defineProperty(node, name, { value, writable: true, configurable: true });
  }
  const emit = (type) => node.dispatchEvent(new window.Event(type));
  node.play = () => {
    node.paused = false;
    emit('play');
    return Promise.resolve();
  };
  node.load = () => undefined;
  return emit;
}

test('a reconnect gives chat audio a new URL only when its session ended, and it plays on where it was', async (t) => {
  const view = installTestDom(t, { rootId: 'root' });
  view.window.mixdogRemoteServer = 'https://relay.test';
  const [first, second] = ['A'.repeat(43), 'B'.repeat(43)];
  let sid = first;
  const made = [];
  view.window.mixdogDesktop = {
    mediaUrl: (assetId, variant) => {
      made.push(`${assetId}:${variant}`);
      return remoteMediaLaneUrl({ base: 'https://relay.test', token: null, sid, supported: true, assetId, variant });
    },
  };
  publishMediaKey(first, { type: 'secret' });
  t.after(() => {
    revokeMediaKey(first);
    revokeMediaKey(second);
  });
  let renders = 0;
  const items = [generated('sound-1', 'audio', 'C:/media/song.mp3'), generated('pic-1', 'image', 'C:/media/pic.png')];
  function Transcript() {
    renders += 1;
    return React.createElement(TranscriptArtifacts, { items });
  }
  await act(async () =>
    view.root.render(
      React.createElement(
        MarkdownProjectContext.Provider,
        { value: 'C:/work' },
        React.createElement(MarkdownSessionContext.Provider, { value: 's1' }, React.createElement(Transcript))
      )
    )
  );
  await tick();
  const audio = view.document.querySelector('audio');
  const picture = () => view.document.querySelector('.transcript-artifact-frame img');
  const pictureSrc = picture().getAttribute('src');
  assert.match(audio.getAttribute('src'), new RegExp(`sid=${first}`));
  const emit = driven(view.window, audio);
  await act(async () => audio.play());
  audio.currentTime = 33;
  emit('timeupdate');
  const shownRenders = renders;
  const madeBefore = made.length;

  // A resumed session (the same one) announces nothing new to the held URLs.
  await act(async () => notifyMediaSessionChanged());
  assert.equal(made.length, madeBefore, 'a live URL is not made again');

  // The connection ended and a new session came.
  revokeMediaKey(first);
  publishMediaKey(second, { type: 'secret' });
  sid = second;
  await act(async () => notifyMediaSessionChanged());
  assert.equal(view.document.querySelector('audio'), audio, 'the same player');
  assert.match(audio.getAttribute('src'), new RegExp(`sid=${second}`), 'its dead URL is replaced');
  assert.equal(picture().getAttribute('src'), pictureSrc, 'the shown picture keeps its URL: nothing asks for it again');
  assert.deepEqual(made.slice(madeBefore).sort(), ['pic-1:original', 'sound-1:original']);
  assert.equal(renders, shownRenders, 'the transcript is not rendered again');

  Object.assign(audio, { readyState: 0, currentTime: 0, paused: true });
  emit('emptied');
  assert.equal(audio.paused, false, 'it was playing: the new source is asked for at once');
  audio.readyState = 1;
  emit('loadedmetadata');
  assert.equal(audio.currentTime, 33, 'where it was, not 0 s');
});

test('a chat video playing in its dialog goes on from its position on the next session', async (t) => {
  const view = installTestDom(t, { rootId: 'root' });
  view.window.mixdogRemoteServer = 'https://relay.test';
  const [first, second] = ['C'.repeat(43), 'D'.repeat(43)];
  let sid = first;
  view.window.mixdogDesktop = {
    mediaUrl: (assetId, variant) =>
      remoteMediaLaneUrl({ base: 'https://relay.test', token: null, sid, supported: true, assetId, variant }),
  };
  view.window.HTMLDialogElement.prototype.showModal ??= function showModal() {
    this.setAttribute('open', '');
  };
  publishMediaKey(first, { type: 'secret' });
  t.after(() => {
    revokeMediaKey(first);
    revokeMediaKey(second);
  });
  await act(async () =>
    view.root.render(
      React.createElement(
        MarkdownSessionContext.Provider,
        { value: 's1' },
        React.createElement(TranscriptArtifacts, { items: [generated('clip-1', 'video', 'C:/media/clip.mp4')] })
      )
    )
  );
  await tick();
  const poster = view.document.querySelector('.transcript-artifact-frame img').getAttribute('src');
  await act(async () =>
    view.document
      .querySelector('.transcript-artifact-frame')
      .dispatchEvent(new view.window.MouseEvent('click', { bubbles: true }))
  );
  const video = view.document.querySelector('dialog video');
  const emit = driven(view.window, video);
  await act(async () => video.play());
  video.currentTime = 12;
  emit('timeupdate');

  revokeMediaKey(first);
  publishMediaKey(second, { type: 'secret' });
  sid = second;
  await act(async () => notifyMediaSessionChanged());
  assert.equal(view.document.querySelector('dialog video'), video);
  assert.match(video.getAttribute('src'), new RegExp(`sid=${second}`));
  assert.equal(
    view.document.querySelector('.transcript-artifact-frame img').getAttribute('src'),
    poster,
    'the card still is kept'
  );
  Object.assign(video, { readyState: 0, currentTime: 0, paused: true });
  emit('emptied');
  video.readyState = 1;
  emit('loadedmetadata');
  assert.equal(video.currentTime, 12);
  assert.equal(video.paused, false);
});
