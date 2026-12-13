import type { IBufferLine } from '@xterm/xterm';
import { t } from './i18n';
import type { ScmContextMenuState } from './ScmContextMenu';
import { openTerminalPath, type TerminalLink, terminalSessionId } from './terminal-links';
import { copyTextToClipboard } from './text-format';
import { openWebLink, reportOpenFailure } from './web-link-open';

/** A buffer line's text with the cell each character sits in (wide characters take two cells). */
export function terminalLineCells(line: IBufferLine): { text: string; cells: number[] } {
  let text = '';
  const cells: number[] = [];
  for (let x = 0; x < line.length; x += 1) {
    const cell = line.getCell(x);
    if (!cell || cell.getWidth() === 0) continue;
    const chars = cell.getChars() || ' ';
    for (let i = 0; i < chars.length; i += 1) cells.push(x);
    text += chars;
  }
  return { text, cells };
}

export function openTerminalLink(terminalId: string, link: TerminalLink): void {
  if (link.kind === 'url') {
    // A new tab of the dock's own browser; the system browser where there is none.
    void openWebLink(terminalSessionId(terminalId) || undefined, link.url, false, true).catch(reportOpenFailure);
    return;
  }
  openTerminalPath(terminalId, { path: link.path, line: link.line, column: link.column });
}

export function terminalLinkMenu(
  terminalId: string,
  link: TerminalLink,
  point: { x: number; y: number }
): ScmContextMenuState {
  const url = link.kind === 'url';
  return {
    label: link.text,
    ...point,
    items: [
      {
        id: 'open',
        label: url ? t('Open link') : t('Open in editor'),
        onSelect: () => openTerminalLink(terminalId, link),
      },
      {
        id: 'copy',
        label: url ? t('Copy link') : t('Copy path'),
        onSelect: () => void copyTextToClipboard(link.text).catch(() => undefined),
      },
    ],
  };
}
