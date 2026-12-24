import { Folder, MessagesSquare, Package } from 'lucide-react';
import type { ComponentType } from 'react';
import { useAgentChatSession } from './agent-chat-mode';
import { useHeldWorkingIds } from './app-shell-session-title';
import { type ComposerOpenView, useComposerElementActions } from './composer-element-actions';
import { type ComposerElementProps, ElementCount, ElementSegment } from './composer-element-parts';
import { PullElement } from './composer-element-pull';
import { TimeElement } from './composer-element-time';
import { costReadoutItem } from './composer-usage-readout';
import { useConversationRuns } from './conversation-run-store';
import { usageSlice, usePaneSlice } from './desktop-snapshot-store';
import { t } from './i18n';
import { usePaneKey } from './pane-key-context';
import { agentChatStripGroups, codingStripGroups, paneRightGroupsFor } from './routines-tile';
import { useSessionAttentionIndex } from './session-attention-index';
import { useSideViewArrangement } from './side-view-title';
import { usageMoney } from './usage-format';
import { revealVisualizeTab, useVisualizeState } from './visualize-store';

/** How many outputs the conversation shows; a click opens the one last in front, in the Visualize view. */
function OutputsElement({ compact, sessionId }: ComposerElementProps) {
  const { tabs, active } = useVisualizeState(sessionId);
  const count = tabs.length;
  const shown = tabs.find((tab) => tab.id === active) ?? tabs[count - 1];
  if (!shown) return null;
  const text = t('Outputs {{count}}', { count });
  return (
    <ElementSegment
      name="outputs"
      compact={compact}
      title={text}
      icon={Package}
      onClick={() => revealVisualizeTab(sessionId, shown.id)}
    >
      <ElementCount text={text} count={count} compact={compact} />
    </ElementSegment>
  );
}

/** The other conversations at work, and those that wait for the user; a click shows the Sessions list. */
function OthersElement({ compact, sessionId }: ComposerElementProps) {
  const { listed, working } = useConversationRuns();
  const held = useHeldWorkingIds(working);
  const { needsUser, asking, waiting } = useSessionAttentionIndex();
  const actions = useComposerElementActions();
  const others = [...listed].filter((id) => id !== sessionId);
  const needing = others.filter((id) => needsUser.has(id));
  const running = others.filter((id) => !needsUser.has(id) && (held.has(id) || waiting.has(id))).length;
  if (!actions || (running === 0 && needing.length === 0)) return null;
  const runningText = running > 0 ? t('Running {{count}}', { count: running }) : '';
  let needingText = '';
  if (needing.some((id) => asking.has(id))) needingText = t('Needs you {{needs}}', { needs: needing.length });
  else if (needing.length > 0) needingText = t('Waiting for approval {{count}}', { count: needing.length });
  return (
    <ElementSegment
      name="others"
      compact={compact}
      title={[t('Other conversations'), runningText, needingText].filter(Boolean).join(' · ')}
      icon={MessagesSquare}
      onClick={actions.openSessions}
    >
      {runningText && <ElementCount text={runningText} count={running} compact={compact} />}
      {needingText && <ElementCount text={needingText} count={needing.length} compact={compact} tone="warning" />}
    </ElementSegment>
  );
}

function ProjectElement({ compact, sessionId, projectLabel }: ComposerElementProps) {
  if (!sessionId || !projectLabel) return null;
  return (
    <ElementSegment name="project" compact={compact} title={projectLabel} icon={Folder}>
      {!compact && <span className="composer-island-seg-text">{projectLabel}</span>}
    </ElementSegment>
  );
}

/** The conversation's estimated cost, as the session panel's Usage row words it; a click opens Usage, as the readout does. */
function CostElement({ compact, sessionId }: ComposerElementProps) {
  const usd = Number(usePaneSlice(sessionId, usageSlice).stats?.costUsd);
  const actions = useComposerElementActions();
  if (!actions || !(usd > 0)) return null;
  const { text, label } = costReadoutItem(usageMoney(usd));
  return (
    <ElementSegment name="cost" compact={compact} title={label} onClick={actions.openUsage}>
      {text}
    </ElementSegment>
  );
}

/** Whether the launcher of the pane showing the conversation offers `view`. */
function useViewOffered(view: ComposerOpenView, sessionId: string, projectPath: string): boolean {
  const arrangement = useSideViewArrangement();
  const agentChat = useAgentChatSession(sessionId);
  if (!arrangement) return false;
  const groups = paneRightGroupsFor(arrangement.layout.right, sessionId);
  if (view === 'files') return Boolean(projectPath) && !agentChat && groups.length > 0;
  const strip = agentChat ? agentChatStripGroups(groups) : codingStripGroups(groups);
  return Boolean(sessionId) && strip.some((group) => group.includes(view));
}

function OpenViewElement({ view, compact, sessionId, projectPath }: ComposerElementProps & { view: ComposerOpenView }) {
  const leafId = usePaneKey();
  const actions = useComposerElementActions();
  const descriptor = useSideViewArrangement()?.descriptors.get(view);
  const offered = useViewOffered(view, sessionId, projectPath);
  if (!actions || !descriptor || !leafId || !offered) return null;
  const label = descriptor.title ?? descriptor.label;
  return (
    <ElementSegment
      name={`open:${view}`}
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
  project: ProjectElement,
  pull: PullElement,
  cost: CostElement,
  'open:terminal': openElement('terminal'),
  'open:browser': openElement('browser'),
  'open:files': openElement('files'),
  'open:visualize': openElement('visualize'),
} satisfies Record<string, ComponentType<ComposerElementProps>>;
