import { flushSync } from 'react-dom';

import type { SeparatePanelKind, SeparatePoint } from '../../shared/separate-window';
import type { InnerCarry } from './native-carry';

/** The user's own order of a panel's tabs, of which this window alone knows: `<kind>:<session>` to tab ids. */
const TAB_ORDER_KEY = 'mixdog.desktop.panel-tab-order.v1';

let orders: Record<string, readonly string[]> | null = null;
const listeners = new Set<() => void>();

export function panelTabOrders(): Readonly<Record<string, readonly string[]>> {
  if (orders) return orders;
  try {
    orders = JSON.parse(window.localStorage.getItem(TAB_ORDER_KEY) || '{}') as Record<string, readonly string[]>;
  } catch {
    orders = {};
  }
  return orders;
}

export function subscribePanelTabOrders(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function change(next: Record<string, readonly string[]>): void {
  orders = next;
  try {
    window.localStorage.setItem(TAB_ORDER_KEY, JSON.stringify(next));
  } catch {
    // The order stays for as long as this page does.
  }
  for (const listener of [...listeners]) listener();
}

export function forgetPanelTabOrders(sessionId: string): void {
  const kept = Object.entries(panelTabOrders()).filter(([key]) => key.slice(key.indexOf(':') + 1) !== sessionId);
  if (kept.length < Object.keys(panelTabOrders()).length) change(Object.fromEntries(kept));
}

/** `tabs` in `order`; those it does not name stay behind the one they follow. */
export function tabsInOrder<T extends { id: string }>(tabs: readonly T[], order: readonly string[] = []): readonly T[] {
  const known = tabs.filter(({ id }) => order.includes(id)).sort((a, b) => order.indexOf(a.id) - order.indexOf(b.id));
  if (known.length < 2) return tabs;
  let at = 0;
  return tabs.map((tab) => (order.includes(tab.id) ? known[at++] : tab));
}

/** A held tab follows the pointer along its strip and the others make room; undefined for a tab that is alone. */
export function tabSlide(
  tab: HTMLElement,
  { kind, sessionId }: { kind: SeparatePanelKind; sessionId: string },
  idOf: (tab: Element) => string
): InnerCarry | undefined {
  const list = tab.parentElement;
  const tabs = [...(list?.children ?? [])].filter(
    (other): other is HTMLElement => other instanceof window.HTMLElement && idOf(other) !== ''
  );
  if (!list || tabs.length < 2) return undefined;
  const from = tabs.indexOf(tab);
  let to = from;
  let start: SeparatePoint = { x: 0, y: 0 };
  let boxes: DOMRect[] = [];
  const rest = () => {
    for (const other of tabs) other.style.transform = '';
    delete tab.dataset.slide;
  };
  return {
    begin(at) {
      start = at;
      boxes = tabs.map((other) => other.getBoundingClientRect());
      tab.querySelector<HTMLElement>('[role="tab"]')?.click();
      tab.dataset.slide = '';
    },
    move(at) {
      const box = boxes[from];
      const strip = list.getBoundingClientRect();
      const dx = Math.max(strip.left - box.left, Math.min(at.x - start.x, strip.right - box.right));
      const middle = (left: DOMRect) => (left.left + left.right) / 2;
      to = boxes.filter((other, index) =>
        index < from ? middle(other) < box.left + dx : index > from && middle(other) < box.right + dx
      ).length;
      const step = from < tabs.length - 1 ? boxes[from + 1].left - box.left : box.left - boxes[from - 1].left;
      tabs.forEach((other, index) => {
        let shift = 0;
        if (index === from) shift = dx;
        else if (index > from && index <= to) shift = -step;
        else if (index < from && index >= to) shift = step;
        other.style.transform = shift ? `translateX(${shift}px)` : '';
      });
    },
    drop() {
      if (to !== from) {
        const ids = tabs.map((other) => idOf(other));
        ids.splice(to, 0, ...ids.splice(from, 1));
        flushSync(() => change({ ...panelTabOrders(), [`${kind}:${sessionId}`]: ids }));
      }
      rest();
    },
    cancel: rest,
  };
}
