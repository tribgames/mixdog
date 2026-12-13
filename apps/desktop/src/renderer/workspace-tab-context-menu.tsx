import type React from 'react';
import { createPortal } from 'react-dom';
import { explorerAbsolutePath } from './explorer-tree-model';
import { isRemoteHostRenderer } from './remote-ui-projection';
import type { WorkspaceTab } from './nav-types';
import { t } from './i18n';
import { revealFileFromWindow } from './server-transfers';
import { PhoneSheetHead } from './phone-sheet';
import type { TabMenuAnchor } from './workspace-tab-layout';
import { moveMenuItemFocus } from './ScmContextMenu';

function menuFileTarget(selection: WorkspaceTab['selection']) {
  if (selection.kind === 'file') {
    return { project: selection.project, rel: selection.rel, accessToken: selection.accessToken };
  }
  if (selection.kind === 'diff') return { project: selection.project, rel: selection.rel, accessToken: undefined };
  return null;
}

/** Tab context menu (Close / Close Others / Close to the Right / Keep Open /
 *  the file-target paths), portaled to the body at the clamped anchor. */
export function workspaceTabContextMenu({
  tabMenu,
  tabs,
  tabMenuNode,
  sheet,
  close,
  onCloseTab,
  onPinTab,
}: {
  tabMenu: TabMenuAnchor;
  tabs: WorkspaceTab[];
  tabMenuNode: React.RefObject<HTMLDivElement | null>;
  /** A phone's bottom sheet named by its tab, in place of the menu at the anchor. */
  sheet: boolean;
  /** Closes the menu, handing focus back to its tab. */
  close(): void;
  onCloseTab(tab: WorkspaceTab): void;
  onPinTab?(tab: WorkspaceTab): void;
}) {
  const menuIndex = tabs.findIndex((row) => row.key === tabMenu.key);
  const menuTab = tabs[menuIndex];
  if (!menuTab) return null;
  const others = tabs.filter((row) => row.key !== menuTab.key);
  const toRight = tabs.slice(menuIndex + 1);
  const fileTarget = menuFileTarget(menuTab.selection);
  const items: Array<{ label: string; disabled?: boolean; run: () => void }> = [
    { label: t('Close'), run: () => onCloseTab(menuTab) },
    {
      label: t('Close Others'),
      disabled: !others.length,
      run: () => {
        for (const row of others) onCloseTab(row);
      },
    },
    {
      label: t('Close to the Right'),
      disabled: !toRight.length,
      run: () => {
        for (const row of toRight) onCloseTab(row);
      },
    },
    ...(onPinTab && menuTab.preview ? [{ label: t('Keep Open'), run: () => onPinTab(menuTab) }] : []),
    ...(fileTarget
      ? [
          {
            label: t('Copy Path'),
            run: () => {
              const absolute = explorerAbsolutePath(fileTarget.project, fileTarget.rel);
              void navigator.clipboard?.writeText(absolute)?.then(undefined, () => {});
            },
          },
          {
            label: t('Copy Relative Path'),
            run: () => {
              void navigator.clipboard?.writeText(fileTarget.rel)?.then(undefined, () => {});
            },
          },
        ]
      : []),
    ...(fileTarget && !isRemoteHostRenderer()
      ? [
          {
            label: t('Reveal in Explorer'),
            run: () => {
              void revealFileFromWindow(fileTarget.project, fileTarget.rel, fileTarget.accessToken);
            },
          },
        ]
      : []),
  ];
  return createPortal(
    <div
      ref={tabMenuNode}
      className="workspace-tab-new-menu workspace-tab-context-menu"
      role="menu"
      aria-label={t('{{title}} tab actions', { title: menuTab.title })}
      data-phone-sheet={sheet ? '' : undefined}
      style={sheet ? undefined : { left: tabMenu.left, top: tabMenu.top }}
      onKeyDown={moveMenuItemFocus}
    >
      {sheet && <PhoneSheetHead title={menuTab.title} />}
      {items.map((item) => (
        <button
          type="button"
          role="menuitem"
          key={item.label}
          disabled={item.disabled}
          onClick={() => {
            close();
            item.run();
          }}
        >
          <span>{item.label}</span>
        </button>
      ))}
    </div>,
    document.body
  );
}
