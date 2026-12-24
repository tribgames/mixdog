import type { KeyboardEvent as ReactKeyboardEvent, PointerEvent as ReactPointerEvent } from 'react';
import { moveProvider, PROVIDER_PREFIX } from './bot-order-store';
import { usePointerReorder } from './pointer-reorder';
import './provider-reorder.css';

/** What a provider's name line holds besides the name: a press or key there stays with it. */
const LINE_CONTROLS = [
  'button',
  'a',
  'input',
  'textarea',
  'select',
  'label',
  '.provider-accounts-heading-actions',
  '.settings-resource-control',
  '.settings-resource-meta',
  '.settings-oauth-layer',
].join(', ');

/** Arranges one list of model providers by dragging a provider's name line:
 *  `ids` are the providers the list shows, in its order. `blockProps` go on
 *  each provider's block (a child of `listRef`), `lineProps` on its name line.
 *  Nothing marks a block or line as movable until it is lifted. */
export function useProviderReorder<List extends HTMLElement>(ids: readonly string[], prefix = PROVIDER_PREFIX) {
  const { drag, listRef, beginDrag, moveDrag, endDrag, holdDrag, clickCapture, clearGesture, keyDown, rowStyle } =
    usePointerReorder<List>({
      ids,
      disabled: ids.length < 2,
      onReorder: (from, to) => moveProvider(prefix, ids, ids[from], ids[to]),
      rowSelector: '[data-provider-block]',
      ignore: LINE_CONTROLS,
      touch: 'hold',
    });
  const stateOf = (id: string) => {
    if (!drag?.moved) return '';
    return drag.id === id ? 'lifted' : 'aside';
  };
  return {
    listRef,
    blockProps: (id: string) => ({ 'data-provider-block': stateOf(id), style: rowStyle(ids.indexOf(id)) }),
    lineProps: (id: string) => ({
      'data-drag-handle': 'hold',
      onPointerDown: (event: ReactPointerEvent<HTMLElement>) => beginDrag(event, id),
      onPointerMove: moveDrag,
      onPointerUp: endDrag,
      onPointerCancel: clearGesture,
      onContextMenu: holdDrag,
      onClickCapture: clickCapture,
      onKeyDown: (event: ReactKeyboardEvent<HTMLElement>) => {
        if (!(event.target as Element).closest(LINE_CONTROLS)) keyDown(event, id);
      },
    }),
  };
}
