// Browser entry of the separate-conversation cases: the session-switch rig, whose page is either the main window or, after
// `rig.separate`, the window of one conversation with the app's own surface in it.
import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { separateKey } from '../../shared/separate-window';
import { separateSurface } from '../separate/conversation-surface';
import { setOutPart } from '../separate/out-parts';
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
const listeners = { deleted: new Set(), listed: new Set() };
const hears = (set) => (listener) => {
  set.add(listener);
  return () => set.delete(listener);
};
Object.assign(mixdogDesktop, {
  listSessions: async () => [row(rig.separated)],
  listProjects: async () => ({ projects: [] }),
  subscribeSessions: hears(listeners.listed),
  subscribeSessionDeleted: hears(listeners.deleted),
  separate: { self: { tell: (message) => told.push(message) } },
});

Object.assign(rig, {
  separated: '',
  /** What the conversation's window gives away, as the bridge hands it over. */
  leave: async (id) => JSON.stringify(await separateSurface.collect(part(id))),
  back: (id, handover) => separateSurface.restore(part(id), JSON.parse(handover)),
  /** Whether conversation `id` stands in a window of its own, as the main window knows it. */
  out: (id, stands) => setOutPart(separateKey(part(id)), stands ? { part: part(id) } : null),
  /** This page becomes the window of conversation `id`. */
  separate(id, handover) {
    rig.separated = id;
    document.querySelector('.app-shell').remove();
    // A window of its own never had the main window's panes, whose tabs say what places are kept.
    keepReaderPlaces(new Map([['separate-conversation', new Set([id])]]));
    const shell = document.createElement('div');
    shell.className = 'app-shell sidebar-collapsed';
    document.body.append(shell);
    root = createRoot(shell);
    const { Surface } = separateSurface;
    flushSync(() =>
      root.render(<Surface part={part(id)} handover={JSON.parse(handover)} onClose={() => (closed += 1)} />)
    );
  },
  endSeparate: () => flushSync(() => root.unmount()),
  separateView() {
    const cell = document.querySelector('.pane-cell');
    return surfaceView('separate', cell.querySelector('.conversation-persistent-surface'), cell);
  },
  told: () => told,
  closed: () => closed,
  deleted(id) {
    for (const listener of listeners.deleted) listener(id);
  },
  listed(id, more) {
    for (const listener of listeners.listed) listener([row(id, more)]);
  },
});
