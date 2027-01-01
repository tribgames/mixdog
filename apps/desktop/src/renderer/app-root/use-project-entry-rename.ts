import { useCallback, useRef } from 'react';

import { t } from '../i18n';
import type { NavigationSelection } from '../navigation';
import type { usePaneSideDocks } from '../pane-side-dock-state';
import type { usePaneWorkspace } from '../pane-workspace-state';
import { sideFileEditors, type SideFileRef } from '../side-file-tabs';
import { navigationKey } from '../text-format';
import type { AskEdits } from '../use-unsaved-question';

type FileSelection = Extract<NavigationSelection, { kind: 'file' }>;

const comparablePath = (path: string) =>
  path
    .replace(/[\\/]+/g, '/')
    .replace(/\/$/, '')
    .toLocaleLowerCase();

const normalizeRel = (rel: string) => rel.replace(/[\\/]+/g, '/').replace(/^\/+|\/+$/g, '');

const fileName = (rel: string) => rel.split('/').at(-1) || rel;

interface ProjectEntryTabSyncOptions {
  paneWorkspace: Pick<ReturnType<typeof usePaneWorkspace>, 'leaves' | 'promoteInLeaf'>;
  paneSideDocks: Pick<ReturnType<typeof usePaneSideDocks>, 'docks' | 'retargetFiles'>;
  askEdits: AskEdits;
  registerWorkspaceSelection(selection: NavigationSelection, title: string, replaceKey?: string): void;
}

function useProjectEntryRetarget({
  paneWorkspace,
  paneSideDocks,
  askEdits,
  registerWorkspaceSelection,
}: ProjectEntryTabSyncOptions) {
  const latest = useRef({ paneWorkspace, paneSideDocks, askEdits });
  latest.current = { paneWorkspace, paneSideDocks, askEdits };
  return useCallback(
    async ({
      projectPath,
      fromRel,
      toRel,
      unsavedError,
      commit,
    }: {
      projectPath: string;
      fromRel: string;
      toRel: string;
      unsavedError: (name: string) => string;
      commit: () => Promise<unknown>;
    }): Promise<void> => {
      const project = comparablePath(projectPath);
      const { paneWorkspace: workspace, paneSideDocks: docks, askEdits: ask } = latest.current;
      const moves = (file: Pick<SideFileRef, 'project' | 'rel'>) =>
        comparablePath(file.project) === project && (file.rel === fromRel || file.rel.startsWith(`${fromRel}/`));
      const retargeted = (rel: string) => `${toRel}${rel.slice(fromRel.length)}`;
      const affected = workspace.leaves.flatMap((leaf) =>
        leaf.tabs
          .filter((tab): tab is FileSelection => tab.kind === 'file' && moves(tab))
          .map((tab) => ({ leafId: leaf.id, tab }))
      );
      // Side-dock file tabs, those held for another tab included.
      const sideFiles = Object.values(docks.docks).flatMap((entry) =>
        [entry, ...Object.values(entry.held ?? {})].flatMap((part) => (part.files ?? []).filter(moves))
      );
      const files = [
        ...affected.map(({ tab }) => ({ ...tab, key: navigationKey(tab) })),
        ...sideFileEditors(sideFiles),
      ];
      await new Promise<void>((resolve, reject) => {
        const answer: Parameters<AskEdits>[1] = ({ unsaved, waiting }) => {
          const [edited] = [...unsaved, ...waiting];
          if (edited) reject(new Error(unsavedError(fileName(edited.rel))));
          else resolve();
        };
        ask(() => files, answer, reject);
      });
      await commit();
      for (const { leafId, tab } of affected) {
        const rel = retargeted(tab.rel);
        const next: FileSelection = { ...tab, rel };
        workspace.promoteInLeaf(leafId, next, navigationKey(tab));
        registerWorkspaceSelection(next, fileName(rel), navigationKey(tab));
      }
      if (sideFiles.length > 0) docks.retargetFiles((file) => (moves(file) ? retargeted(file.rel) : null));
    },
    [registerWorkspaceSelection]
  );
}

export function useProjectEntryRename(options: ProjectEntryTabSyncOptions) {
  const retarget = useProjectEntryRetarget(options);
  return useCallback(
    async (projectPath: string, relPath: string, newName: string): Promise<void> => {
      const fromRel = normalizeRel(relPath);
      const parentRel = fromRel.split('/').slice(0, -1).join('/');
      const toRel = parentRel ? `${parentRel}/${newName}` : newName;
      await retarget({
        projectPath,
        fromRel,
        toRel,
        unsavedError: (name) => t('Save or revert {{name}} before renaming it.', { name }),
        commit: () => Promise.resolve(window.mixdogDesktop.renameProjectEntry?.(projectPath, relPath, newName)),
      });
    },
    [retarget]
  );
}

export function useProjectEntryMove(options: ProjectEntryTabSyncOptions) {
  const retarget = useProjectEntryRetarget(options);
  return useCallback(
    async (projectPath: string, relPath: string, targetDirRel: string): Promise<void> => {
      const fromRel = normalizeRel(relPath);
      const targetDir = normalizeRel(targetDirRel);
      const name = fileName(fromRel);
      const toRel = targetDir ? `${targetDir}/${name}` : name;
      await retarget({
        projectPath,
        fromRel,
        toRel,
        unsavedError: (unsavedName) => t('Save or revert {{name}} before moving it.', { name: unsavedName }),
        commit: () => Promise.resolve(window.mixdogDesktop.moveProjectEntry?.(projectPath, relPath, targetDirRel)),
      });
    },
    [retarget]
  );
}
