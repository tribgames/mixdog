import { type ReactNode, useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { editorFileOpener } from '../shared/file-preview';
import { wrappedNavigationIndex } from './list-navigation';
import { t } from './i18n';
import { MenuCheck } from './menu-check';
import { openEditorFileExternally } from './editor-external-file';
import { startFolderDownload, startProjectFileDownload } from './project-file-download';
import { isSshConnectionWindow } from './desktop-connection';
import { useMobileBack } from './mobile-back';
import { PhoneSheetHead, usePhoneSheet } from './phone-sheet';
import { isPhoneSurfaceMarked } from './mobile-surface';
import { useSurfaceActive } from './surface-activity';
import { isRemoteHostRenderer } from './remote-ui-projection';
import { copyTextToClipboard } from './text-format';

export interface ExplorerMenu {
  x: number;
  y: number;
  rel: string;
  parent: string;
  name: string;
  isDir: boolean;
  background?: boolean;
}

/** Right-click command surface. The row menu and the background menu are one
 *  portal over a single command set, so the whole surface lives beside the
 *  pane instead of inside it; the pane only owns where it is anchored. */
export function explorerContextMenu({
  sessionId,
  menu,
  sheet,
  api,
  projectPath,
  selected,
  clipboard,
  menuRef,
  absOf,
  beginCreate,
  beginRename,
  closeMenu,
  deleteSelection,
  openFile,
  pasteClipboard,
  stashClipboard,
}: {
  /** The conversation that owns the pane: a paired device downloads as it. */
  sessionId: string;
  menu: ExplorerMenu;
  /** A phone's bottom sheet (useExplorerMenu), named by its row, in place of the menu at the pointer. */
  sheet: boolean;
  api: typeof window.mixdogDesktop;
  projectPath: string;
  selected: ReadonlySet<string>;
  clipboard: { rels: string[]; cut: boolean } | null;
  menuRef: { current: HTMLDivElement | null };
  absOf(rel: string): string;
  beginCreate(dir: boolean, explicitParent?: string): void;
  beginRename(rel: string, name: string, dir: boolean): void;
  closeMenu(): void;
  deleteSelection(): void;
  openFile(rel: string, mode?: 'preview' | 'pinned'): void;
  pasteClipboard(targetDirRel: string): Promise<void>;
  stashClipboard(cut: boolean): void;
}): ReactNode {
  const menuAction = (action: () => void) => () => {
    closeMenu();
    action();
  };
  const remote = isRemoteHostRenderer();
  // A server window's tree IS where its files are shown: no file manager of
  // this PC to reveal them in, and opening means downloading first.
  const serverWindow = isSshConnectionWindow();
  const multi = !menu.background && selected.size > 1 && selected.has(menu.rel);
  let pasteTarget = '';
  if (!menu.background) pasteTarget = menu.isDir ? menu.rel : menu.parent;
  const copyRels = multi ? [...selected] : [menu.rel];
  // Catalog keys only: an interpolated literal ("Delete 3 items")
  // matches no key, so the multi-select label is composed from the
  // same keys the confirm dialog above uses.
  const deleteLabel = multi ? 'Delete {{name}}' : 'Delete';
  const deleteValues = multi ? { name: t('{{count}} items', { count: selected.size }) } : undefined;
  const showsHere = remote || editorFileOpener(menu.rel) === 'editor';
  // Keyboard hints mean nothing on a touch-only phone surface.
  const phoneSurface = isPhoneSurfaceMarked();
  const item = (
    label: string,
    onClick: () => void,
    options?: {
      hint?: string;
      danger?: boolean;
      disabled?: boolean;
      values?: Record<string, unknown>;
      /** An opening of the row: whether a press uses it. */
      checked?: boolean;
    }
  ) => (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: role is menuitemradio whenever checked is defined
    <button
      type="button"
      role={options?.checked === undefined ? 'menuitem' : 'menuitemradio'}
      aria-checked={options?.checked}
      key={label}
      className={options?.danger ? 'danger' : undefined}
      disabled={options?.disabled}
      onClick={menuAction(onClick)}
    >
      <span>{t(label, options?.values)}</span>
      {options?.hint && !phoneSurface && <span className="dock-file-menu-key">{options.hint}</span>}
      {options?.checked !== undefined && <MenuCheck checked={options.checked} size={12} />}
    </button>
  );
  // biome-ignore lint/a11y/noAriaHiddenOnFocusable: a decorative <hr> inside the menu is not focusable; hiding it leaves the menu items as the only announced content.
  const sep = (id: string) => <hr key={id} className="dock-file-menu-sep" aria-hidden="true" />;
  return createPortal(
    <div
      className="dock-file-menu"
      role="menu"
      data-phone-sheet={sheet ? '' : undefined}
      style={sheet ? undefined : { left: menu.x, top: menu.y }}
      ref={(element) => {
        menuRef.current = element;
        // Clamp into the viewport: near the bottom/right edge the menu
        // flips inward instead of clipping off-screen.
        if (!element || sheet) return;
        const rect = element.getBoundingClientRect();
        element.style.left = `${Math.max(4, Math.min(menu.x, window.innerWidth - rect.width - 4))}px`;
        element.style.top = `${Math.max(4, Math.min(menu.y, window.innerHeight - rect.height - 4))}px`;
      }}
      onPointerDown={(event) => event.stopPropagation()}
      onContextMenu={(event) => event.preventDefault()}
      onKeyDown={(event) => {
        const entries = [
          ...event.currentTarget.querySelectorAll<HTMLButtonElement>("[role^='menuitem']:not(:disabled)"),
        ];
        if (!entries.length) return;
        if (event.key === 'Tab') {
          closeMenu();
          return;
        }
        if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
        const current = Math.max(0, entries.indexOf(document.activeElement as HTMLButtonElement));
        event.preventDefault();
        entries[
          wrappedNavigationIndex(event.key, current, entries.length, event.key === 'ArrowDown' ? 1 : -1)
        ]?.focus();
      }}
    >
      {sheet && <PhoneSheetHead title={menu.background ? t('Files') : menu.name} />}
      {menu.background ? (
        <>
          {item('New file…', () => beginCreate(false, ''))}
          {item('New folder…', () => beginCreate(true, ''))}
          {sep('bg-clipboard')}
          {item('Paste', () => void pasteClipboard(''), { hint: 'Ctrl+V', disabled: !clipboard })}
          {sep('bg-path')}
          {!remote && !serverWindow && item('Reveal in Explorer', () => void api?.openProjectInExplorer(projectPath))}
          {item(serverWindow ? 'Copy server path' : 'Copy path', () => void copyTextToClipboard(projectPath))}
        </>
      ) : (
        <>
          {/* What only another program opens has that entry alone. */}
          {!multi && !menu.isDir && showsHere && item('Open in Mixdog', () => openFile(menu.rel), { checked: true })}
          {!remote &&
            !multi &&
            !menu.isDir &&
            item(
              serverWindow ? 'Download to this PC and open' : 'Open in default app',
              () => void openEditorFileExternally(projectPath, menu.rel),
              { checked: !showsHere }
            )}
          {remote &&
            !multi &&
            !menu.isDir &&
            item('Download / Share', () => void startProjectFileDownload(sessionId, menu.rel))}
          {remote &&
            !multi &&
            menu.isDir &&
            item(
              'Download / Share (zip)',
              () => void startFolderDownload(sessionId, absOf(menu.rel), `${menu.name}.zip`)
            )}
          {!multi && menu.isDir && item('New file…', () => beginCreate(false, menu.rel))}
          {!multi && menu.isDir && item('New folder…', () => beginCreate(true, menu.rel))}
          {!multi && sep('row-open')}
          {item('Cut', () => stashClipboard(true), { hint: 'Ctrl+X' })}
          {item('Copy', () => stashClipboard(false), { hint: 'Ctrl+C' })}
          {!multi && item('Paste', () => void pasteClipboard(pasteTarget), { hint: 'Ctrl+V', disabled: !clipboard })}
          {sep('row-clipboard')}
          {!remote &&
            !serverWindow &&
            !multi &&
            item('Reveal in Explorer', () => void api?.revealFile?.(projectPath, menu.rel))}
          {item(
            serverWindow ? 'Copy server path' : 'Copy path',
            () => void copyTextToClipboard(copyRels.map(absOf).join('\n')),
            {
              hint: 'Shift+Alt+C',
            }
          )}
          {item('Copy relative path', () => void copyTextToClipboard(copyRels.join('\n')))}
          {sep('row-path')}
          {!multi && item('Rename…', () => beginRename(menu.rel, menu.name, menu.isDir), { hint: 'F2' })}
          {item(deleteLabel, deleteSelection, {
            hint: 'Del',
            danger: true,
            values: deleteValues,
          })}
        </>
      )}
    </div>,
    document.body
  );
}

/** The right-click menu's state and its dismissal rules. */
export function useExplorerMenu() {
  const [menu, setMenu] = useState<ExplorerMenu | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  // The menu escapes the clipping Dock through a body portal. Retained tabs
  // stay mounted, so their active signal must hide and clear that portal when
  // the user switches views.
  const surfaceActive = useSurfaceActive();
  const visibleMenu = surfaceActive ? menu : null;
  useEffect(() => {
    if (!surfaceActive && menu) setMenu(null);
  }, [menu, surfaceActive]);
  useEffect(() => {
    if (!visibleMenu) return undefined;
    // Keyboard users land ON the menu; closing hands focus back to the row
    // (same grammar as ScmContextMenu).
    const previous = document.activeElement as HTMLElement | null;
    queueMicrotask(() =>
      menuRef.current?.querySelector<HTMLButtonElement>("[role^='menuitem']:not(:disabled)")?.focus()
    );
    const close = () => setMenu(null);
    const keydown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      // The tree's own Escape handler (clear selection) must not fire on the
      // keystroke that only closed this menu.
      event.stopPropagation();
      close();
    };
    window.addEventListener('pointerdown', close);
    window.addEventListener('blur', close);
    document.addEventListener('keydown', keydown, true);
    return () => {
      window.removeEventListener('pointerdown', close);
      window.removeEventListener('blur', close);
      document.removeEventListener('keydown', keydown, true);
      if (previous?.isConnected) previous.focus?.();
    };
  }, [visibleMenu]);
  // ABB: hardware back closes the menu instead of leaving the PWA.
  useMobileBack(Boolean(visibleMenu), () => setMenu(null));
  const sheet = usePhoneSheet(Boolean(visibleMenu), () => setMenu(null));
  return { setMenu, visibleMenu, menuRef, sheet };
}
