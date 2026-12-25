import {
  Blocks,
  Bot,
  CalendarDays,
  EthernetPort,
  FileDiff,
  Folder,
  FolderTree,
  GitCompare,
  Github,
  Globe,
  IdCard,
  MessageSquare,
  Network,
  Palette,
  PieChart,
  SatelliteDish,
  ScrollText,
  Search,
  SquareTerminal,
  Users,
} from 'lucide-react';
import { t } from './i18n';
import { loadStudioViewModule } from './studio-loader';
import { VisualizeIcon } from './visualize-icon';

import type { WorkbenchSideViewDescriptor, WorkbenchSideViewId } from './workbench-side-view-layout';

export function createAppSideViewDescriptors(
  onPrefetch: (id: WorkbenchSideViewId) => void,
  onFocusStudio: () => void,
  onFocusConversation: () => void
): ReadonlyMap<WorkbenchSideViewId, WorkbenchSideViewDescriptor> {
  return new Map([
    // Selecting it also brings the pane's conversation forward from behind Studio; folding its drawer moves nothing.
    [
      'sessions',
      {
        id: 'sessions',
        label: t('Sessions'),
        icon: MessageSquare,
        onActivate: (folding: boolean) => {
          if (!folding) onFocusConversation();
        },
      },
    ],
    // Selecting it also brings Studio forward in the centre.
    [
      'studio',
      {
        id: 'studio',
        label: t('Studio'),
        icon: Palette,
        onPrefetch: () => void loadStudioViewModule().catch(() => undefined),
        onActivate: () => onFocusStudio(),
      },
    ],
    ['projects', { id: 'projects', label: t('Projects'), icon: Folder, onPrefetch: () => onPrefetch('projects') }],
    ['workflows', { id: 'workflows', label: t('Workflow'), icon: Network, onPrefetch: () => onPrefetch('workflows') }],
    [
      'extensions',
      { id: 'extensions', label: t('Extensions'), icon: Blocks, onPrefetch: () => onPrefetch('extensions') },
    ],
    ['skills', { id: 'skills', label: t('Skills'), icon: ScrollText, onPrefetch: () => onPrefetch('skills') }],
    [
      'schedules',
      { id: 'schedules', label: t('Schedules'), icon: CalendarDays, onPrefetch: () => onPrefetch('schedules') },
    ],
    [
      'webhooks',
      { id: 'webhooks', label: t('Webhooks'), icon: SatelliteDish, onPrefetch: () => onPrefetch('webhooks') },
    ],
    ['ports', { id: 'ports', label: t('Ports'), icon: EthernetPort }],
    ['usage', { id: 'usage', label: t('Usage'), icon: PieChart }],
    ['files', { id: 'files', label: t('Files'), icon: FolderTree }],
    [
      'browser',
      {
        id: 'browser',
        label: t('Browser Use'),
        title: t('Browser'),
        icon: Globe,
        onPrefetch: () => onPrefetch('browser'),
      },
    ],
    [
      'terminal',
      { id: 'terminal', label: t('Terminal'), icon: SquareTerminal, onPrefetch: () => onPrefetch('terminal') },
    ],
    [
      'session-diff',
      {
        id: 'session-diff',
        label: t('Changes'),
        tooltip: t('Changes'),
        icon: FileDiff,
        onPrefetch: () => onPrefetch('session-diff'),
      },
    ],
    [
      'visualize',
      {
        id: 'visualize',
        label: t('Visualize'),
        tooltip: t('Visualize'),
        icon: VisualizeIcon,
        onPrefetch: () => onPrefetch('visualize'),
      },
    ],
    // A home thread's agent panel (프로필 · 루틴); the view id stays 'routines'.
    ['routines', { id: 'routines', label: t('Profile'), tooltip: t('Profile'), icon: IdCard }],
    // A group room's panel: members, limits, leave/delete.
    ['room', { id: 'room', label: t('Room info'), tooltip: t('Room info'), icon: Users }],
    ['agents', { id: 'agents', label: t('Bots'), icon: Bot, onPrefetch: () => onPrefetch('agents') }],
    // A sub-agent's conversation beside its chat; opened from an Agents row only.
    ['agent-session', { id: 'agent-session', label: t('Agent session'), icon: Bot }],
    ['search', { id: 'search', label: t('Search'), icon: Search, onPrefetch: () => onPrefetch('search') }],
    [
      'source-control',
      {
        id: 'source-control',
        label: t('Source Control'),
        icon: GitCompare,
        onPrefetch: () => onPrefetch('source-control'),
      },
    ],
    [
      'pull-requests',
      {
        id: 'pull-requests',
        label: t('GitHub'),
        tooltip: t('GitHub'),
        icon: Github,
        onPrefetch: () => onPrefetch('pull-requests'),
      },
    ],
  ]);
}
