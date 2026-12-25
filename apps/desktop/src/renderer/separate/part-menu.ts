import { type SeparatePanelKind, type SeparatePart, separateKey } from '../../shared/separate-window';
import { t } from '../i18n';
import type { WorkspaceSelection } from '../nav-types';
import type { DockHeaderPart } from '../pane-dock-chrome';
import { type Grip, gripProps, openPartWindow } from './carry';
import { nativeCarry } from './native-carry';
import { outPart, panelPart, panelWindow } from './out-parts';
import { canSeparate } from './surfaces';
import { tabSlide } from './tab-slide';

interface PartMenuItem {
  id: string;
  label: string;
  onSelect(): void;
}

/** The menu's way out into a window of its own. */
export function partMenuItem(part: SeparatePart | null): PartMenuItem | null {
  if (!part) return null;
  if (outPart(separateKey(part)) || !canSeparate(part.kind)) return null;
  return { id: 'window-open', label: t('Open in new window'), onSelect: () => openPartWindow(part) };
}

/** The conversation or the Studio a tab shows, as a part; null for what has no window. */
export function tabPart(selection: WorkspaceSelection | undefined): SeparatePart | null {
  if (selection?.kind === 'session') return { kind: 'conversation', sessionId: selection.id };
  return selection?.kind === 'studio' ? { kind: 'studio' } : null;
}

export const tabMenuItem = (selection: WorkspaceSelection | undefined): PartMenuItem | null =>
  partMenuItem(tabPart(selection));

export const panelMenuItem = ({ kind, sessionId }: DockHeaderPart): PartMenuItem | null =>
  partMenuItem(panelPart(kind, sessionId));

const CONTROL = 'button, input, textarea, select, a, [role="button"], [contenteditable="true"]';

/** The pane a grip stands in: its picture fills the window at first. */
const paneOf = (target: Element): Element | null =>
  target.closest('.pane-leaf') ?? target.closest('.pane-cell') ?? target.closest('.main-panel');

const TAB_ID = '[data-terminal-id], [data-page-id], [data-visualize-tab-id]';
function tabIdOf(tab: Element): string {
  const named = tab.matches(TAB_ID) ? tab : tab.querySelector(TAB_ID);
  const { terminalId, pageId, visualizeTabId } = (named as HTMLElement | null)?.dataset ?? {};
  return terminalId ?? pageId ?? visualizeTabId ?? '';
}

/** A panel's header: a tab takes itself, the rest of the row the whole panel. */
export function panelGrip(part: DockHeaderPart | undefined): ReturnType<typeof gripProps> {
  if (!part) return {};
  const { kind, sessionId } = part;
  return gripProps(kind, (target, { currentTarget }): Grip | null => {
    const tab = target.closest('.browser-tab');
    const control = target.closest(CONTROL);
    if (control && !(tab && control.getAttribute('role') === 'tab')) return null;
    const id = tab ? tabIdOf(tab) : '';
    if (tab && !id) return null;
    return {
      part: panelPart(kind, sessionId, id),
      strip: currentTarget,
      inner: tab instanceof window.HTMLElement ? tabSlide(tab, part, tabIdOf) : undefined,
      from:
        currentTarget.closest('.pane-side-dock, .side-panel-view-place, [data-side-part]') ??
        currentTarget.parentElement,
    };
  });
}

/** A conversation's or the Studio's tab: along the strip and over the panes it is dragged as every tab is. */
export function tabGrip(selection: WorkspaceSelection, held: boolean): ReturnType<typeof gripProps> {
  const part = tabPart(selection);
  if (!part || !held) return {};
  return gripProps(part.kind, (target, { currentTarget }) =>
    target.closest('.workspace-tab-close, input')
      ? null
      : {
          part,
          strip: currentTarget.closest('.workspace-tabs-shell'),
          from: currentTarget.dataset.active === 'true' ? paneOf(currentTarget) : null,
          inner: nativeCarry(currentTarget),
        }
  );
}

/** The title of a pane that names one conversation. */
export function titleGrip(selection: WorkspaceSelection | undefined): ReturnType<typeof gripProps> {
  const part = tabPart(selection);
  if (!part) return {};
  return gripProps(part.kind, (_target, { currentTarget }) => ({
    part,
    strip: currentTarget.closest('.workspace-tabs-shell'),
    from: paneOf(currentTarget),
  }));
}

/** The button of a panel, open or not: out of the title row the panel stands in a window. */
export function toggleGrip(kind: SeparatePanelKind, sessionId: string): ReturnType<typeof gripProps> {
  return gripProps(kind, (_target, { currentTarget }) =>
    panelWindow(kind, sessionId)
      ? null
      : { part: panelPart(kind, sessionId), strip: currentTarget.closest('.workspace-tabs-shell'), opens: true }
  );
}

/** A row that opens a conversation: out of the list its conversation stands in a window. A finger drags it as before. */
export function rowGrip(sessionId: string, held: boolean): ReturnType<typeof gripProps> {
  if (!held) return {};
  return gripProps('conversation', (target, { currentTarget, pointerType }) =>
    pointerType === 'touch' ||
    outPart(separateKey({ kind: 'conversation', sessionId })) ||
    target.closest('.session-row-actions, .session-title-input')
      ? null
      : {
          part: { kind: 'conversation', sessionId },
          strip:
            currentTarget.closest('.session-sidebar') ??
            currentTarget.closest('.composer-island-panel, .pane-side-dock, .side-panel-view-place, [data-side-part]'),
          inner: nativeCarry(currentTarget),
          opens: true,
        }
  );
}
