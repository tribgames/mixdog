import { Folder, MessagesSquare, Package } from 'lucide-react';
import type { ComponentType } from 'react';
import { useAgentChatSession } from './agent-chat-mode';
import { useHeldWorkingIds } from './app-shell-session-title';
import {
  type ComposerElementActions,
  type ComposerOpenView,
  useComposerElementActions,
} from './composer-element-actions';
import { type ComposerElementProps, ElementCount, ElementSegment } from './composer-element-parts';
import { PullElement } from './composer-element-pull';
import { ScheduleElement } from './composer-element-schedule';
import { StudioElement } from './composer-element-studio';
import { TimeElement } from './composer-element-time';
import { useConversationRuns } from './conversation-run-store';
import { usageSlice, usePaneSlice } from './desktop-snapshot-store';
import { t } from './i18n';
import { usePaneKey } from './pane-key-context';
import { agentChatStripGroups, codingStripGroups, paneRightGroupsFor } from './routines-tile';
import { useSessionAttentionIndex } from './session-attention-index';
import { sessionCostItem, useSessionCost } from './session-ledger-cost';
import { writeUsageSurfaceMode } from './usage-surface-mode';
import { useVisualizeState } from './visualize-store';

/** How many outputs the conversation shows. */
function OutputsElement({ compact, sessionId }: ComposerElementProps) {
  const count = useVisualizeState(sessionId).tabs.length;
  if (count === 0) return null;
  const text = t('Outputs {{count}}', { count });
  return (
    <ElementSegment compact={compact} title={text} icon={Package} panel="outputs">
      <ElementCount text={text} count={count} compact={compact} />
    </ElementSegment>
  );
}

/** The other conversations at work, and those that wait for the user. */
function OthersElement({ compact, sessionId }: ComposerElementProps) {
  const { listed, working } = useConversationRuns();
  const held = useHeldWorkingIds(working);
  const { needsUser, asking, waiting } = useSessionAttentionIndex();
  const others = [...listed].filter((id) => id !== sessionId);
  const needing = others.filter((id) => needsUser.has(id));
  const running = others.filter((id) => !needsUser.has(id) && (held.has(id) || waiting.has(id))).length;
  if (running === 0 && needing.length === 0) return null;
  const runningText = running > 0 ? t('Running {{count}}', { count: running }) : '';
  let needingText = '';
  if (needing.some((id) => asking.has(id))) needingText = t('Needs you {{needs}}', { needs: needing.length });
  else if (needing.length > 0) needingText = t('Waiting for approval {{count}}', { count: needing.length });
  return (
    <ElementSegment
      compact={compact}
      title={[t('Other conversations'), runningText, needingText].filter(Boolean).join(' · ')}
      icon={MessagesSquare}
      panel="others"
    >
      {runningText && <ElementCount text={runningText} count={running} compact={compact} />}
      {needingText && <ElementCount text={needingText} count={needing.length} compact={compact} tone="warning" />}
    </ElementSegment>
  );
}

function ProjectElement({ compact, sessionId, projectLabel }: ComposerElementProps) {
  if (!sessionId || !projectLabel) return null;
  return (
    <ElementSegment compact={compact} title={projectLabel} icon={Folder} panel="project">
      {!compact && <span className="composer-island-seg-text">{projectLabel}</span>}
    </ElementSegment>
  );
}

/** The conversation's estimated cost, as the session panel's Usage row words it; a press opens the usage window, as the
 *  readout's does. */
function CostElement({ compact, sessionId }: ComposerElementProps) {
  const cost = sessionCostItem(useSessionCost(sessionId, usePaneSlice(sessionId, usageSlice).stats));
  const actions = useComposerElementActions();
  if (!cost) return null;
  const { text, label } = cost;
  const open = () => {
    writeUsageSurfaceMode('tokens');
    actions?.openUsage();
  };
  return (
    <ElementSegment compact={compact} title={label} onClick={actions ? open : undefined}>
      {text}
    </ElementSegment>
  );
}

/** Whether the launcher of the pane showing the conversation offers `view`. */
function viewOffered(
  view: ComposerOpenView,
  views: ComposerElementActions['views'],
  agentChat: boolean,
  { sessionId, projectPath }: ComposerElementProps
): boolean {
  const groups = paneRightGroupsFor(views, sessionId);
  if (view === 'files') return Boolean(projectPath) && !agentChat && groups.length > 0;
  const strip = agentChat ? agentChatStripGroups(groups) : codingStripGroups(groups);
  return Boolean(sessionId) && strip.some((group) => group.includes(view));
}

function OpenViewElement({ view, ...element }: ComposerElementProps & { view: ComposerOpenView }) {
  const { compact, sessionId, projectPath } = element;
  const leafId = usePaneKey();
  const actions = useComposerElementActions();
  const agentChat = useAgentChatSession(sessionId);
  const descriptor = actions?.descriptors.get(view);
  if (!actions || !descriptor || !leafId || !viewOffered(view, actions.views, agentChat, element)) return null;
  const label = descriptor.title ?? descriptor.label;
  return (
    <ElementSegment
      compact={compact}
      title={t('Open {{label}}', { label })}
      icon={descriptor.icon}
      onClick={() => actions.openView(view, leafId, projectPath)}
      onPrefetch={descriptor.onPrefetch}
    >
      {!compact && <span>{label}</span>}
    </ElementSegment>
  );
}

const openElement = (view: ComposerOpenView) => (props: ComposerElementProps) => (
  <OpenViewElement view={view} {...props} />
);

/** The composer's elements that stand on their own, by element id (composer-layout.ts). Each reads what it shows by itself
 *  and draws nothing when it has nothing to tell. */
export const COMPOSER_EXTRA_ELEMENTS = {
  outputs: OutputsElement,
  time: TimeElement,
  others: OthersElement,
  schedule: ScheduleElement,
  studio: StudioElement,
  project: ProjectElement,
  pull: PullElement,
  cost: CostElement,
  'open:terminal': openElement('terminal'),
  'open:browser': openElement('browser'),
  'open:files': openElement('files'),
  'open:visualize': openElement('visualize'),
} satisfies Record<string, ComponentType<ComposerElementProps>>;
