// Browser entry of the separate-conversation cases: the session-switch rig, whose page is either the main window or, after
// `rig.separate`, the window of one conversation with the app's own surface in it.
import { Suspense } from 'react';
import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { separateKey } from '../../shared/separate-window';
import { stashComposerDraft } from '../composer-draft';
import { OPEN_IMPORTED_SESSION_EVENT } from '../import-conversation-events';
import { separateSurface } from '../separate/conversation-surface';
import { setOutPart } from '../separate/out-parts';
import { restorePart } from '../separate/part-state';
import { loadSeparateSurface } from '../separate/surfaces';
import { keepReaderPlaces } from '../transcript-list-reader-place';
import { surfaceView } from './session-switch-harness';

const { rig, mixdogDesktop } = window;
const part = (sessionId) => ({ kind: 'conversation', sessionId });
const told = [];
let closed = 0;
let root = null;

/** The session's row as the core lists it, and what the list tells since. */
const row = (id, more) => ({
  id,
  title: `Task ${id}`,
  preview: '',
  updatedAt: 1,
  messageCount: 1,
  cwd: 'C:/fixture',
  classification: 'task',
  projectPath: null,
  ...more,
});
const listeners = { deleted: new Set(), listed: new Set(), panel: new Set(), held: new Set() };
const needs = [];
const hears = (set) => (listener) => {
  set.add(listener);
  return () => set.delete(listener);
};
Object.assign(mixdogDesktop, {
  listSessions: async () => [row(rig.separated)],
  listProjects: async () => ({ projects: [] }),
  subscribeSessions: hears(listeners.listed),
  subscribeSessionDeleted: hears(listeners.deleted),
  readActivityRailPins: async () => ({ pins: null }),
  subscribeActivityRailPins: () => () => undefined,
  separate: {},
});
const self = (sessionId) => ({
  part: part(sessionId),
  tell: (message) => told.push(message),
  needs: (size) => needs.push(size?.width ?? null),
  onPanel: hears(listeners.panel),
  onHeld: hears(listeners.held),
});

Object.assign(rig, {
  separated: '',
  /** What the conversation's window gives away, as the bridge hands it over. */
  leave: async (id) => {
    const surface = await loadSeparateSurface('conversation');
    return JSON.stringify(await surface.collect(part(id)));
  },
  back: (id, handover) => restorePart(part(id), JSON.parse(handover)),
  /** Whether conversation `id` stands in a window of its own, as the main window knows it. */
  out: (id, stands) => setOutPart(separateKey(part(id)), stands ? { part: part(id) } : null),
  /** This page becomes the window of conversation `id`. */
  separate(id, handover) {
    rig.separated = id;
    mixdogDesktop.separate = { self: self(id) };
    document.querySelector('.app-shell').remove();
    // A window of its own never had the main window's panes, whose tabs say what places are kept.
    keepReaderPlaces(new Map([['separate-conversation', new Set([id])]]));
    const shell = document.createElement('div');
    shell.className = 'app-shell sidebar-collapsed';
    document.body.append(shell);
    root = createRoot(shell);
    const { Surface } = separateSurface;
    flushSync(() =>
      root.render(
        <Suspense fallback={null}>
          <Surface part={part(id)} handover={JSON.parse(handover)} onClose={() => (closed += 1)} />
        </Suspense>
      )
    );
  },
  endSeparate: () => flushSync(() => root.unmount()),
  separateView() {
    const cell = document.querySelector('.pane-cell');
    return surfaceView('separate', cell.querySelector('.conversation-persistent-surface'), cell);
  },
  told: () => told,
  /** What a fork from this window's conversation does once the core made it (message-undo.tsx). */
  forked(id, prompt) {
    stashComposerDraft(id, prompt);
    window.dispatchEvent(new CustomEvent(OPEN_IMPORTED_SESSION_EVENT, { detail: { sessionId: id } }));
  },
  needs: () => needs,
  /** A panel let go over this window comes to it. */
  panel(panelPart, handover) {
    for (const listener of listeners.panel) listener(panelPart, handover, { window: 'conversation' });
  },
  closed: () => closed,
  deleted(id) {
    for (const listener of listeners.deleted) listener(id);
  },
  listed(id, more) {
    for (const listener of listeners.listed) listener([row(id, more)]);
  },
});
