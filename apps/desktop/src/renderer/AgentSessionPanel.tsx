// The side dock's agent session view: a sub-agent's live conversation opened
// beside its chat from the Agents window (streaming, tool rows, its question
// cards and composer), under the dock's shared header row.
import type React from 'react';
import { useLayoutEffect, useRef } from 'react';
import { PanelTop } from 'lucide-react';
import { composerScopeHasContent } from './composer-draft';
import { t } from './i18n';
import { useUnsentInput } from './use-unsent-input';
import { sessionTabGlyph } from './WorkspaceTabStrip';
import { DockHeaderRow } from './pane-dock-chrome';
import { DesktopLoadingSurface } from './RendererRecovery';
import { PanePresentationContext, useShownPresentation } from './pane-presentation';
import { defaultSessionLaneStore, useSessionLane } from './session-lane-store';
import type { AgentSessionPanelTarget } from './session-side-surface-policy';
import { SurfaceActiveContext, useSurfaceActive } from './surface-activity';
import { ReaderPlaceScope } from './transcript-list-reader-place';
import './agent-session-panel.css';

type HeldLane = NonNullable<ReturnType<typeof useSessionLane>>;

const anyLane = () => true;

/** `sessionId`'s last live snapshot once its lane was torn down (the session
 *  ended for good or was deleted) while a panel showed it, else null. The
 *  copy is the panel's own: the shared store is never written, so nothing
 *  it derives (live or approval sessions) changes. A fresh live frame ends
 *  it. `retained` is the panel targets' map (heldAgentLanes), which outlives
 *  this component remounting on a host chat switch; its owner releases an
 *  entry with its panel target. Only the lane's coming and going renders:
 *  the conversation inside reads the lane's states itself. */
export function useHeldSessionLane(
  sessionId: string,
  store = defaultSessionLaneStore,
  retained?: Map<string, HeldLane>
): HeldLane | null {
  const lane = useSessionLane(sessionId, store, anyLane);
  const own = useRef(new Map<string, HeldLane>());
  const kept = retained ?? own.current;
  if (lane) kept.set(sessionId, lane);
  useLayoutEffect(() => {
    if (!sessionId) return undefined;
    const keep = () => {
      const latest = store.get(sessionId);
      if (latest) kept.set(sessionId, latest);
    };
    keep();
    return store.subscribe(sessionId, keep);
  }, [kept, sessionId, store]);
  return !lane && sessionId ? (kept.get(sessionId) ?? null) : null;
}

export function AgentSessionPanel({
  target,
  active,
  heldLanes,
  renderConversation,
  onOpenAsTab,
  onClose,
}: {
  target: AgentSessionPanelTarget;
  active: boolean;
  /** Where the sub-agent's final snapshot is kept (see useHeldSessionLane). */
  heldLanes?: Map<string, HeldLane>;
  /** The pane conversation surface for the sub-agent; `held` (its last
   *  snapshot, shown read-only) once it can no longer take input. */
  renderConversation(sessionId: string, title: string, held: HeldLane | null): React.ReactNode;
  onOpenAsTab(): void;
  onClose(): void;
}) {
  const held = useHeldSessionLane(target.sessionId, defaultSessionLaneStore, heldLanes);
  // No reload opens the panel again: what its composer holds would be out of sight.
  useUnsentInput(() => !held && composerScopeHasContent(target.sessionId));
  const title = target.title || t('Agent session');
  const shown = useSurfaceActive() && active;
  // Covered by another dock child, folded, or switched to another sub-agent, the conversation prepares anew.
  const presentation = useShownPresentation(shown, target.sessionId);
  return (
    <section className="agent-session-panel" aria-label={title} hidden={!active || undefined}>
      <DockHeaderRow
        className="session-diff-header"
        left={
          <div className="browser-tab is-active dock-header-chip">
            <span className="browser-tab-select" title={title}>
              {sessionTabGlyph(target.sessionId)}
              <span>{title}</span>
            </span>
          </div>
        }
        actions={[
          {
            id: 'open-in-tab',
            label: t('Open in tab'),
            // The browser panel's "Open in main tab" glyph.
            icon: PanelTop,
            onSelect: onOpenAsTab,
          },
        ]}
        onClose={onClose}
      />
      <SurfaceActiveContext.Provider value={shown}>
        <PanePresentationContext.Provider value={presentation}>
          <div className="agent-session-panel-body" data-preparing={presentation.preparing ? '' : undefined}>
            {/* No tab of a pane: the panel's conversation keeps its reader's place under its own scope. */}
            <ReaderPlaceScope session={target.sessionId} shown={shown}>
              {renderConversation(target.sessionId, target.title, held)}
            </ReaderPlaceScope>
            {presentation.preparing && (
              <div className="pane-surface-cover">
                <DesktopLoadingSurface label={t('Loading conversation…')} brand delayed />
              </div>
            )}
          </div>
        </PanePresentationContext.Provider>
      </SurfaceActiveContext.Provider>
    </section>
  );
}
