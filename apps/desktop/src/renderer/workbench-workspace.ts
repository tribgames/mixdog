import { useMemo } from 'react';

import type { DesktopWorkspace } from '../shared/contract';
import { displayProjectFolder } from './project-folder-label';

/** The read-only Project model for the active fallback folder. */
export function useWorkbenchWorkspace(fallbackFolder: string) {
  const workspace = useMemo<DesktopWorkspace>(() => {
    const path = fallbackFolder.trim();
    return path
      ? {
          kind: 'folder',
          name: displayProjectFolder(path),
          folders: [{ path }],
        }
      : {
          kind: 'empty',
          name: 'Project',
          folders: [],
        };
  }, [fallbackFolder]);

  return { workspace };
}
