import type { DesktopSessionSummary } from '../../shared/contract';
import type { WorkspaceSelection } from '../nav-types';
import { tabMenuItem } from '../separate/part-menu';
import { postSlug, type ReleasePlace } from '../settings/changelog';
import { openExternalUrl } from '../settings/desktop-bridge';
import type { SettingsCategory } from '../settings/settings-items';
import { useSettingsPages } from '../settings/use-settings-pages';
import { websiteUrl } from '../settings/website';

type Way = (() => void) | null;

/** The ways to the places besides the settings pages and posts; null where this device, or the work on it, has no such place. */
export type ReleaseWays = Record<ReleasePlace, () => Way>;

export function releaseWays({
  openFiles,
  projectPaths,
  selection,
  sessions,
}: {
  openFiles(projectPath: string): void;
  /** The project of the pane in use first. */
  projectPaths: readonly string[];
  selection: WorkspaceSelection | undefined;
  sessions: readonly DesktopSessionSummary[];
}): ReleaseWays {
  return {
    'panel:files': () => {
      const path = projectPaths.find(Boolean);
      return path ? () => openFiles(path) : null;
    },
    'window:conversation': () => {
      const shown = selection?.kind === 'session' ? [selection.id] : [];
      const others = sessions.filter(({ agentSession, archived }) => !agentSession && !archived).map(({ id }) => id);
      for (const id of [...shown, ...others]) {
        const item = tabMenuItem({ kind: 'session', id });
        if (item) return item.onSelect;
      }
      return null;
    },
  };
}

/** The way to a release item's `open` from here. */
export function useReleasePlaces(
  ways: ReleaseWays,
  openSettings: (page: SettingsCategory) => void
): (open: string | undefined) => Way {
  const { has } = useSettingsPages();
  return (open = '') => {
    const post = postSlug(open);
    if (post) return () => openExternalUrl(websiteUrl(`blog/${post}`));
    const page = open.startsWith('settings:') ? open.slice('settings:'.length) : '';
    return has(page) ? () => openSettings(page) : (ways[open as ReleasePlace]?.() ?? null);
  };
}
