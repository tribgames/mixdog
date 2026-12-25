import { PanelRightClose, PanelRightOpen, Sparkles } from 'lucide-react';
import { type ReactNode, useEffect, useLayoutEffect, useRef, useState } from 'react';

import type { SeparateHandover } from '../../shared/separate-window';
import { OPEN_CONNECTORS_EVENT, takeDreaminaSettingsRequest } from '../connector-connect';
import { t } from '../i18n';
import { OPEN_PROVIDER_SETTINGS_EVENT } from '../open-provider-settings-event';
import { useScrollProgress } from '../scroll-progress';
import { SessionRailCard } from '../SessionRailCard';
import { sessionRailFit, useSessionRailWidth } from '../session-rail-layout';
import { SidebarPanelHeaderSlot } from '../session-sidebar-sections';
import { StudioPanel } from '../StudioPanel';
import { StudioPane } from '../StudioView';
import { openStudioBoard, openStudioBoardId, useStudioBoardTitle } from '../studio-boards';
import {
  arriveStudioState,
  collectStudioState,
  packStudioState,
  resumeStudioState,
  type StudioHandover,
  unpackStudioState,
} from '../studio-pane-handover';
import {
  WorkbenchSidePanel,
  type WorkbenchSideViewDescriptor,
  type WorkbenchSideViewId,
} from '../workbench-side-view-layout';
import { askStudioSettings } from './studio-settings';
import './studio-surface.css';
import type { SeparateSurface, SeparateSurfaceProps } from './surface';

type StudioPart = { kind: 'studio' };

/** `studio` is absent where no pane stood to ask; the stored draft is shown then. */
interface StudioPartHandover {
  /** Names this one handover (`takeOver`). */
  id?: string;
  board?: string;
  studio?: StudioHandover;
}

async function collect(): Promise<SeparateHandover> {
  const board = openStudioBoardId();
  const state = await collectStudioState();
  const id = globalThis.crypto.randomUUID();
  const handover: StudioPartHandover = { id, board, ...(state ? { studio: packStudioState(state) } : {}) };
  return { ...handover };
}

const TAKEN_KEY = 'mixdog.studio.taken-handovers';
const TAKEN_KEPT = 50;

/** Marks handover `id` as taken; false where a window took it before. */
function firstTaken(id: string): boolean {
  try {
    const stored: unknown = JSON.parse(window.localStorage.getItem(TAKEN_KEY) ?? '[]');
    const taken = Array.isArray(stored) ? stored.map(String) : [];
    if (taken.includes(id)) return false;
    window.localStorage.setItem(TAKEN_KEY, JSON.stringify([...taken, id].slice(-TAKEN_KEPT)));
  } catch {
    // Storage full or blocked: nothing newer is stored there either.
  }
  return true;
}

/** The next Studio pane goes on from `handover`. Main gives the same one again to a window that loads again, and to the
 *  main window when its window ends without giving a newer: what was stored since then is shown. */
function takeOver(handover: SeparateHandover): void {
  const { id, board, studio } = handover as StudioPartHandover;
  if (id && !firstTaken(id)) {
    resumeStudioState(studio ? unpackStudioState(studio).asked : []);
    return;
  }
  if (board !== undefined) openStudioBoard(board);
  if (studio) arriveStudioState(unpackStudioState(studio));
}

function useSettingsInMainWindow(): void {
  useEffect(() => {
    const providers = () => askStudioSettings('providers');
    const connectors = () => askStudioSettings(takeDreaminaSettingsRequest() ? 'dreamina' : 'connectors');
    window.addEventListener(OPEN_PROVIDER_SETTINGS_EVENT, providers);
    window.addEventListener(OPEN_CONNECTORS_EVENT, connectors);
    return () => {
      window.removeEventListener(OPEN_PROVIDER_SETTINGS_EVENT, providers);
      window.removeEventListener(OPEN_CONNECTORS_EVENT, connectors);
    };
  }, []);
}

const LIST_GROUPS: readonly WorkbenchSideViewId[][] = [['studio']];
const LIST_WIDTH_KEY = 'mixdog.studio-window.list-width';
const nothing = () => undefined;

/** The Studio's list as the sidebar shows it, its title row and all. */
function StudioList(): ReactNode {
  const scroller = useRef<HTMLDivElement>(null);
  const [actions, setActions] = useState<HTMLDivElement | null>(null);
  useScrollProgress(scroller, ':scope > .session-panel-header');
  return (
    <aside className="sidebar session-sidebar open" data-state="open" aria-label={t('Studio')}>
      <header className="session-panel-header">
        <span className="session-panel-title">{t('Studio')}</span>
        <div className="session-panel-header-actions" ref={setActions} />
      </header>
      <div
        ref={scroller}
        className="session-sidebar-scroll session-sidebar-panels session-sidebar-surface"
        data-surface-active="true"
      >
        <SidebarPanelHeaderSlot.Provider value={actions}>
          <StudioPanel active onShowStudio={nothing} />
        </SidebarPanelHeaderSlot.Provider>
      </div>
    </aside>
  );
}

const LEAF = 'studio-window';
const TAB = 'studio';
const RAIL_KEY = 'mixdog.studio-window.side-panel';

/** The side panel with the Studio's settings: whether the user opened it, and its place where the window has room. */
function useSidePanel(cell: HTMLElement | null) {
  const [width, setWidth] = useState(0);
  const [open, setOpen] = useState(() => window.localStorage.getItem(RAIL_KEY) === 'open');
  useLayoutEffect(() => {
    if (!cell) return undefined;
    const measure = () => setWidth(cell.clientWidth);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(cell);
    return () => observer.disconnect();
  }, [cell]);
  const fit = sessionRailFit({ cellWidth: width, railPref: useSessionRailWidth() });
  const toggle = () => {
    window.localStorage.setItem(RAIL_KEY, open ? 'closed' : 'open');
    setOpen(!open);
  };
  return { fit, roomy: fit.width > 0, shown: open && fit.width > 0, toggle };
}

function Surface({ handover }: SeparateSurfaceProps<StudioPart>) {
  const taken = useRef<SeparateHandover | null>(null);
  if (!taken.current) {
    taken.current = handover;
    takeOver(handover);
  }
  // Asked for again with something in hand: the pane that stands goes on from that.
  useEffect(() => {
    if (taken.current === handover) return;
    taken.current = handover;
    takeOver(handover);
  }, [handover]);
  useSettingsInMainWindow();
  const [cell, setCell] = useState<HTMLDivElement | null>(null);
  const { fit, roomy, shown, toggle } = useSidePanel(cell);
  const [descriptors] = useState(
    () =>
      new Map<WorkbenchSideViewId, WorkbenchSideViewDescriptor>([
        ['studio', { id: 'studio', label: t('Studio'), icon: Sparkles }],
      ])
  );
  const title = useStudioBoardTitle();
  const railLabel = shown ? t('Close side panel') : t('Open side panel');
  const RailIcon = shown ? PanelRightClose : PanelRightOpen;
  return (
    <div className="studio-window">
      <WorkbenchSidePanel
        side="left"
        open
        widthStorageKey={LIST_WIDTH_KEY}
        groups={LIST_GROUPS}
        activeRoot="studio"
        descriptors={descriptors}
        onSelect={nothing}
        renderView={() => <StudioList />}
      />
      <div className="pane-cell is-focused" data-pane-id={LEAF} ref={setCell}>
        <div className="workspace-tabs-shell" data-count={1} data-single="true" data-focused="true">
          <div className="workspace-tab-compact-current" data-tooltip={title}>
            <Sparkles size={14} aria-hidden="true" />
            <span>{title}</span>
          </div>
          <div className="workspace-tabs-trailing">
            <div className="pane-dock-toggles">
              <button
                type="button"
                className="pane-dock-toggle"
                data-view="session-panel"
                aria-pressed={shown}
                aria-disabled={!roomy || undefined}
                aria-label={railLabel}
                data-tooltip={railLabel}
                onClick={() => roomy && toggle()}
              >
                <RailIcon size={16} aria-hidden="true" />
              </button>
            </div>
          </div>
        </div>
        <div className="pane-surface-stack">
          <StudioPane tabKey={TAB} paneLeafId={LEAF} />
        </div>
        {shown && <SessionRailCard leafId={LEAF} sessionId="" draftId={TAB} width={fit.width} reserve={fit.reserve} />}
      </div>
    </div>
  );
}

export const studioSurface: SeparateSurface<StudioPart> = {
  kind: 'studio',
  Surface,
  collect,
  restore: (_part, handover) => takeOver(handover),
};
