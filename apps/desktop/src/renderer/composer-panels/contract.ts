import type { ComponentType } from 'react';
import type { ModelInUse } from '../use-provider-usage';

/** What a panel is given, the same in a conversation, a new task, a bot's chat, a server's window and a conversation's own
 *  window. What it opens outside the composer it opens through `useComposerElementActions()`. */
export interface ComposerPanelProps {
  /** The element pressed: `usage:<subscription>` names the provider meant, and `tokens`, `speed`, `cache` and `cost` share
   *  the panel of `usage`. It changes in place while that panel is open. */
  element: string;
  /** '' in a new task that has not started. */
  sessionId: string;
  /** The project's folder, on the server in a server's window; '' without one. */
  projectPath: string;
  /** The project's name as the app shows it; '' without one. */
  projectLabel: string;
  /** The pane it stands in, as `openView` takes it; '' outside of one. */
  leafId: string;
  /** The model the composer sends with. */
  inUse: ModelInUse;
  /** The link is down: what is known can be read, and nothing can be started or changed. */
  readOnly: boolean;
  /** Closes the panel; the draft has its focus back. */
  close(): void;
}

/** A panel file's default export: an IslandPanelHead, a `composer-island-pbody` and, where it has actions, an
 *  IslandPanelFoot. The island has the frame around them. */
export type ComposerPanel = ComponentType<ComposerPanelProps>;
