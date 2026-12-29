import { FileText, FileDiff, Folder, Globe, MessageCircle, Palette, Terminal } from 'lucide-react';
import type { SessionAttention } from '../shared/session-attention';
import type { WorkspaceTab } from './nav-types';
import { SessionAttentionGlyph } from './session-status-mark';
import { t } from './i18n';
import { ProgressSpinner } from './ProgressSpinner';
import { isAgentChatSession } from './agent-chat-mode';
import { AgentChatTabFace } from './agent-chat-header';

export function TabStatusMark({
  tab,
  attention,
  working,
}: {
  tab: WorkspaceTab;
  attention: SessionAttention | '';
  working: boolean;
}) {
  if (attention === 'needs-you' || attention === 'asking' || attention === 'failed' || attention === 'waiting') {
    return <SessionAttentionGlyph status={attention} name={tab.title} size={14} className="workspace-tab-attention" />;
  }
  if (working) {
    return (
      <ProgressSpinner
        size={14}
        className="workspace-tab-status"
        role="status"
        aria-label={t('{{name}} is working', { name: tab.title })}
      />
    );
  }
  return tabGlyph(tab);
}

/** A bot chat's tab: its glyph is the bot's face. */
export function isBotTab(tab: WorkspaceTab): boolean {
  return tab.selection.kind === 'session' && isAgentChatSession(tab.selection.id);
}

/** A session tab's glyph, also on the side panel's sub-agent chip: a bot
 *  chat carries the bot's face, every other chat the bubble. */
export function sessionTabGlyph(sessionId: string, size = 14) {
  if (isAgentChatSession(sessionId)) return <AgentChatTabFace sessionId={sessionId} />;
  return <MessageCircle size={size} />;
}

export function tabGlyph(tab: WorkspaceTab, size = 14) {
  switch (tab.selection.kind) {
    case 'project':
      return <Folder size={size} />;
    case 'file':
      return <FileText size={size} />;
    case 'diff':
      return <FileDiff size={size} />;
    case 'studio':
      return <Palette size={size} />;
    case 'terminal':
      return <Terminal size={size} />;
    case 'browser':
      return <Globe size={16} />;
    case 'session':
      return sessionTabGlyph(tab.selection.id, size);
    default:
      // Chat/new-task tabs keep the bubble icon.
      return <MessageCircle size={size} />;
  }
}

/** The title pill's glyph slot: the spinner while the tab works or waits on background work, else its glyph. */
export function compactTitleGlyph(activeTab: WorkspaceTab | undefined, working: boolean, waiting: boolean) {
  if (working || waiting) {
    const name = activeTab?.title ?? '';
    return (
      <ProgressSpinner
        size={14}
        className="workspace-tab-status"
        role="status"
        aria-label={waiting ? `${name}: ${t('Waiting for tasks')}` : t('{{name}} is working', { name })}
      />
    );
  }
  return activeTab && tabGlyph(activeTab);
}
