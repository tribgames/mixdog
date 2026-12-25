// The terminal, the browser and Visualize in the window of their conversation. What each brought along waits until it is
// first shown, and goes on with the conversation as it came if it never is.
import type { SeparateHandover, SeparatePanelKind } from '../../shared/separate-window';
import { requestPaneDockClose } from '../pane-dock-chrome';
import { leaveTerminalTabs } from '../session-terminal-tabs';
import { flushEditorBackups } from '../use-editor-backup';
import { type ConversationPanels, type JoiningPanel, panelCame, type PanelPart, panelsIn } from './conversation-panels';
import { separateSelf } from './self';
import { loadSeparateSurface } from './surfaces';

type Arrangement = Pick<ConversationPanels, 'open' | 'dock'>;

const KINDS = ['terminal', 'browser', 'visualize'] as const;
const NOTHING: Arrangement = { open: null, dock: null };

const waiting = new Map<SeparatePanelKind, JoiningPanel[]>();
/** The part each stands here as, from its first showing on. */
const standing = new Map<SeparatePanelKind, PanelPart>();
const ready = new Set<SeparatePanelKind>();
const bringing = new Map<SeparatePanelKind, Promise<void>>();
const listeners = new Set<() => void>();
let arrived: { from: SeparateHandover; arrangement: Arrangement } | null = null;
let readArrangement: (() => Arrangement) | null = null;

export function subscribeArrivedPanels(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

const inConversationWindow = (): boolean => separateSelf()?.part.kind === 'conversation';

/** Whether the panel can be shown: anywhere but in a conversation's window, at once. */
export const panelReady = (kind: SeparatePanelKind): boolean => !inConversationWindow() || ready.has(kind);

/** What came with the conversation; its arrangement is the dock's to take. What the window is given later without panels
 *  leaves it. */
export function arrivePanels(handover: SeparateHandover): Arrangement {
  if (arrived?.from === handover) return arrived.arrangement;
  const panels = panelsIn(handover);
  if (!panels && arrived) return arrived.arrangement;
  arrived = { from: handover, arrangement: panels ? { open: panels.open, dock: panels.dock } : NOTHING };
  for (const panel of panels?.held ?? []) hold(panel);
  return arrived.arrangement;
}

function hold(panel: JoiningPanel): void {
  waiting.set(panel.part.kind, [...(waiting.get(panel.part.kind) ?? []), panel]);
}

/** A panel left its own window for this one. */
export async function joinPanel(panel: JoiningPanel): Promise<void> {
  const { kind, sessionId } = panel.part;
  panelCame(kind);
  hold(panel);
  if (ready.has(kind)) await bringPanel(kind, sessionId);
}

/** Puts what the panel brought where it is read as the panel is shown. */
export function bringPanel(kind: SeparatePanelKind, sessionId: string): Promise<void> {
  const next = (bringing.get(kind) ?? Promise.resolve()).then(async () => {
    const panels = waiting.get(kind) ?? [];
    waiting.delete(kind);
    if (!panels.length && ready.has(kind)) return;
    if (!standing.has(kind)) standing.set(kind, panels[0]?.part ?? { kind, sessionId });
    if (kind === 'terminal') {
      const { takeTerminals } = await import('./terminal-surface');
      const gone = () => {
        standing.delete(kind);
        ready.delete(kind);
        requestPaneDockClose('terminal', sessionId);
      };
      for (const { part, handover } of panels.length ? panels : [{ part: { kind, sessionId }, handover: {} }])
        await takeTerminals({ ...part, kind: 'terminal' }, handover, gone);
    } else if (panels.length) {
      const surface = await loadSeparateSurface(kind);
      for (const { part, handover } of panels) surface?.restore(part, handover);
    }
    ready.add(kind);
    for (const listener of [...listeners]) listener();
  });
  bringing.set(
    kind,
    next.catch(() => undefined)
  );
  return next;
}

/** The dock tells what stands open in it and what it holds, while it is there. */
export function tellArrangement(source: () => Arrangement): () => void {
  readArrangement = source;
  return () => {
    if (readArrangement !== source) return;
    if (arrived) arrived.arrangement = source();
    readArrangement = null;
  };
}

async function collected(part: PanelPart): Promise<JoiningPanel> {
  const handover = await Promise.resolve(loadSeparateSurface(part.kind))
    .then((surface) => surface?.collect(part))
    .catch(() => undefined);
  return { part, handover: handover ?? {} };
}

/** The panels as they go on with the conversation. */
export async function collectArrivedPanels(): Promise<ConversationPanels> {
  const { open, dock } = readArrangement?.() ?? arrived?.arrangement ?? NOTHING;
  const [held] = await Promise.all([
    Promise.all(
      KINDS.flatMap((kind): (JoiningPanel | Promise<JoiningPanel>)[] => {
        const part = standing.get(kind);
        return [...(part ? [collected(part)] : []), ...(waiting.get(kind) ?? [])];
      })
    ),
    dock?.files?.length ? flushEditorBackups() : undefined,
  ]);
  return { open, dock, held };
}

/** The window goes on with another conversation: this one's panels went with it (collectArrivedPanels). */
export function leavePanels(): void {
  leaveTerminalTabs();
  for (const map of [waiting, standing, bringing]) map.clear();
  ready.clear();
  arrived = null;
  readArrangement = null;
}
