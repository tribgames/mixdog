// A conversation that is not begun has no session yet: its part goes by the scope of the draft it is composed in, which its
// composer and its side dock go by too (paneDockOwnerOf).
import type { SeparateHandover } from '../../shared/separate-window';
import type { ComposerHandover } from '../composer-handover';
import type { NavigationSelection } from '../nav-types';

const DRAFT_SCOPE = 'draft:';

/** The draft of a conversation part; '' for a session. */
export const draftOf = (owner: string): string =>
  owner.startsWith(DRAFT_SCOPE) ? owner.slice(DRAFT_SCOPE.length) : '';

/** The conversation part of a draft goes by this in place of a session id. */
export const draftOwner = (draftId: string): string => `${DRAFT_SCOPE}${draftId}`;

export function conversationTab(owner: string): NavigationSelection {
  const draftId = draftOf(owner);
  return draftId ? { kind: 'new', draftId } : { kind: 'session', id: owner };
}

/** Whether what a draft's window left is worth going on with. */
export function holdsMessage(handover: SeparateHandover): boolean {
  const { message, spoken } = handover as { message?: ComposerHandover; spoken?: readonly unknown[] };
  if (spoken?.length) return true;
  if (!message) return false;
  const { text, attachments, loads } = message;
  return Boolean(text.trim() || attachments.length || loads.files.length || loads.paths.length);
}
