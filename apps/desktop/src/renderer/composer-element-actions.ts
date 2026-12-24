import { createContext, useContext } from 'react';

export type ComposerOpenView = 'terminal' | 'browser' | 'files' | 'visualize';

/** What the composer's elements open outside their own conversation. */
export interface ComposerElementActions {
  /** Shows the view of the pane `leafId`, as that pane's own launcher does. */
  openView(view: ComposerOpenView, leafId: string, projectPath: string): void;
  /** Shows the Sessions list; never folds it. */
  openSessions(): void;
  openUsage(): void;
}

/** Null outside the app shell: an element with nothing to open there is not drawn. */
const ActionsContext = createContext<ComposerElementActions | null>(null);
export const ComposerElementActionsProvider = ActionsContext.Provider;

export function useComposerElementActions(): ComposerElementActions | null {
  return useContext(ActionsContext);
}
