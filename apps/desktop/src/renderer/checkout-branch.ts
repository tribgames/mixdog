import type { DesktopSessionWorkspace } from '../shared/contract';

/** A git checkout a branch can be named for. A project-folder workspace may carry
 *  its branch without repoCommonDir; a detached HEAD is told from "not a
 *  repository" by repoCommonDir alone. Outside a repository the workspace
 *  holds no git field at all (only a pending project move, say). */
export function showsBranch(workspace: DesktopSessionWorkspace): boolean {
  return Boolean(
    workspace.branch || workspace.repoCommonDir || workspace.worktreeId || workspace.transition?.state === 'recovery'
  );
}

/** The branch a workspace has checked out ('' detached); undefined while it is not known. */
export const checkedOutBranch = (workspace: DesktopSessionWorkspace | null | undefined): string | undefined =>
  workspace && showsBranch(workspace) ? (workspace.branch ?? '') : undefined;
