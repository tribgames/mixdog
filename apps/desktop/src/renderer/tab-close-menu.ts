import { useState } from 'react';
import { t } from './i18n';
import { contextMenuRowProps, type ScmContextMenuItem } from './ScmContextMenu';

/** The right-click menu of a tab strip with the tabs `ids`: which tab it is open on. It goes when that tab does. */
export function useTabMenu(ids: readonly string[]) {
  const [state, setState] = useState<{ id: string; label: string; x: number; y: number } | null>(null);
  const menu = state && ids.includes(state.id) ? state : null;
  if (state !== menu) setState(null);
  return {
    menu,
    closeMenu: () => setState(null),
    tabMenuProps: (id: string, label: string) => contextMenuRowProps((point) => setState({ id, label, ...point })),
  };
}

/** The menu's items for tab `id`: the strip's own (`before`), then the three closes. `close` takes the tabs to close
 *  and, when the selected tab is among them, the right-clicked one to show in its place. */
export function tabCloseItems(
  {
    ids,
    id,
    activeId,
    disabled = false,
    before = [],
  }: {
    ids: readonly string[];
    id: string;
    activeId: string | null | undefined;
    disabled?: boolean;
    before?: ScmContextMenuItem[];
  },
  close: (ids: readonly string[], show?: string) => void
): ScmContextMenuItem[] {
  const group = (itemId: string, label: string, closing: readonly string[]): ScmContextMenuItem => ({
    id: itemId,
    label,
    disabled: disabled || !closing.length,
    onSelect: () => close(closing, activeId && closing.includes(activeId) ? id : undefined),
  });
  return [
    ...before,
    {
      id: 'close-tab',
      label: t('Close tab'),
      disabled,
      separatorBefore: before.length > 0,
      onSelect: () => close([id]),
    },
    group(
      'close-others',
      t('Close Others'),
      ids.filter((other) => other !== id)
    ),
    group('close-right', t('Close to the Right'), ids.slice(ids.indexOf(id) + 1)),
  ];
}
