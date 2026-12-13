import type React from 'react';
import { explorerTypeAheadIndex } from './explorer-logic';
import type { ExplorerRow } from './explorer-tree-model';
import { copyTextToClipboard } from './text-format';

const TYPE_AHEAD_RESET_MS = 700;

/** Keyboard command surface: navigation, expansion, clipboard, type-ahead.
 *  It reads the same row model and drives the same actions as the menu. */
export function explorerTreeKeyDown(
  event: React.KeyboardEvent,
  {
    absOf,
    beginRename,
    deleteSelection,
    focusRow,
    focusedRel,
    navRows,
    openFile,
    pasteClipboard,
    pasteTargetRel,
    patch,
    selectionRels,
    setSelected,
    stashClipboard,
    toggle,
    typeAhead,
  }: {
    absOf(rel: string): string;
    beginRename(rel: string, name: string, dir: boolean): void;
    deleteSelection(): void;
    focusRow(rel: string, options?: { extend?: boolean; keepSelection?: boolean }): void;
    focusedRel: string;
    navRows: readonly ExplorerRow[];
    openFile(rel: string, mode?: 'preview' | 'pinned'): void;
    pasteClipboard(targetDirRel: string): Promise<void>;
    pasteTargetRel(): string;
    patch(rel: string, next: { expanded: boolean }): void;
    selectionRels(): string[];
    setSelected(next: ReadonlySet<string>): void;
    stashClipboard(cut: boolean): void;
    toggle(rel: string): void;
    typeAhead: { current: { buffer: string; at: number } };
  }
): void {
  if ((event.target as HTMLElement).tagName === 'INPUT') return;
  if (navRows.length === 0) return;
  const index = navRows.findIndex((row) => row.rel === focusedRel);
  const row = index >= 0 ? navRows[index] : undefined;
  const focusAt = (nextIndex: number, extend: boolean) => {
    const next = navRows[Math.max(0, Math.min(navRows.length - 1, nextIndex))];
    if (next) focusRow(next.rel, { extend });
  };
  if (event.key === 'ArrowDown') {
    event.preventDefault();
    focusAt(index + 1, event.shiftKey);
  } else if (event.key === 'ArrowUp') {
    event.preventDefault();
    focusAt(index < 0 ? 0 : index - 1, event.shiftKey);
  } else if (event.key === 'Home') {
    event.preventDefault();
    focusAt(0, event.shiftKey);
  } else if (event.key === 'End') {
    event.preventDefault();
    focusAt(navRows.length - 1, event.shiftKey);
  } else if (event.key === 'ArrowRight' && row) {
    event.preventDefault();
    if (row.dir && !row.expanded) toggle(row.rel);
    else if (row.dir && row.expanded) focusAt(index + 1, false);
  } else if (event.key === 'ArrowLeft' && row) {
    event.preventDefault();
    if (row.dir && row.expanded) patch(row.rel, { expanded: false });
    else if (row.parentRel) focusRow(row.parentRel);
  } else if ((event.key === 'Enter' || event.key === ' ') && row) {
    event.preventDefault();
    if (row.dir) toggle(row.rel);
    else openFile(row.rel, 'preview');
  } else if (event.key === 'F2' && row) {
    event.preventDefault();
    beginRename(row.rel, row.name, row.dir);
  } else if (event.key === 'Delete') {
    event.preventDefault();
    deleteSelection();
  } else if (event.key === 'Escape') {
    // list.clear: Escape empties the selection without moving focus.
    event.preventDefault();
    setSelected(new Set());
  } else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'c') {
    event.preventDefault();
    stashClipboard(false);
  } else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'x') {
    event.preventDefault();
    stashClipboard(true);
  } else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'v') {
    event.preventDefault();
    void pasteClipboard(pasteTargetRel());
  } else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'a') {
    event.preventDefault();
    setSelected(new Set(navRows.map((candidate) => candidate.rel)));
  } else if (event.key.toLowerCase() === 'c' && event.shiftKey && event.altKey && !event.ctrlKey && !event.metaKey) {
    // Copy file path (Shift+Alt+C): absolute paths of the selection.
    event.preventDefault();
    const rels = selectionRels();
    if (rels.length) void copyTextToClipboard(rels.map(absOf).join('\n'));
  } else if (event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey && /\S/.test(event.key)) {
    const now = performance.now();
    const state = typeAhead.current;
    state.buffer = now - state.at > TYPE_AHEAD_RESET_MS ? event.key : state.buffer + event.key;
    state.at = now;
    const next = explorerTypeAheadIndex(
      navRows.map((candidate) => candidate.name),
      Math.max(0, index),
      state.buffer
    );
    if (next >= 0) focusRow(navRows[next].rel);
  }
}
