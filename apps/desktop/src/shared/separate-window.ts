/** A part of the main window that can stand in a window of its own. */
export type SeparatePart =
  | { kind: 'settings' }
  | { kind: 'studio' }
  | { kind: 'conversation'; sessionId: string }
  | { kind: SeparatePanelKind; sessionId: string; tabIds?: string[] };

/** The panels beside a conversation; `tabIds` names the tabs taken along, none of them the whole panel. */
export type SeparatePanelKind = 'terminal' | 'browser' | 'visualize';

export type SeparateKind = SeparatePart['kind'];

/** What a part's content cannot read again from the core or the shared preferences (scroll, selection, unsent text). JSON. */
export type SeparateHandover = Record<string, unknown>;

/** Where a part goes back to: a place the main window named under the pointer, or its own place. */
export interface SeparatePlace {
  leafId?: string;
  zone?: 'center' | 'left' | 'right' | 'top' | 'bottom' | 'dock' | 'rail';
}

export function separateKey(part: SeparatePart): string {
  if (part.kind === 'settings' || part.kind === 'studio') return part.kind;
  if (part.kind === 'conversation') return `conversation:${part.sessionId}`;
  return [part.kind, part.sessionId, ...(part.tabIds ?? [])].join(':');
}
