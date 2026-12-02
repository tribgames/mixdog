import { type RefObject, useEffect, useRef } from 'react';
import type { MediaAsset } from './studio-support';

export function useStudioDetailKeyboardNav(
  selected: MediaAsset | null,
  visibleAssets: readonly MediaAsset[],
  setSelected: (asset: MediaAsset | null) => void,
  paneRef: RefObject<HTMLElement | null>,
  ownsPage: boolean
) {
  const ownsPageRef = useRef(ownsPage);
  ownsPageRef.current = ownsPage;
  useEffect(() => {
    if (!selected) return undefined;
    const navigate = (event: KeyboardEvent) => {
      if (event.isComposing || event.defaultPrevented) return;
      const pane = paneRef.current;
      // The area editor overlays the detail viewer and owns keyboard input while open.
      if (pane?.querySelector('.studio-paint')) return;
      const target = event.target;
      const viewer = pane?.querySelector('.studio-detail');
      const isNode = target !== null && typeof target === 'object' && 'nodeType' in target;
      const inViewer = Boolean(viewer && isNode && viewer.contains(target as Node));
      const onPage =
        target === window || target === document || target === document.documentElement || target === document.body;
      const owned = inViewer || (onPage && ownsPageRef.current);
      if (event.key === 'Escape') {
        if (!owned) return;
        event.preventDefault();
        setSelected(null);
        return;
      }
      if (
        (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') ||
        event.altKey ||
        event.ctrlKey ||
        event.metaKey ||
        event.shiftKey ||
        !owned
      )
        return;
      if (
        target instanceof HTMLInputElement ||
        target instanceof HTMLTextAreaElement ||
        target instanceof HTMLSelectElement ||
        (target instanceof HTMLElement &&
          (target.isContentEditable || target.tagName === 'VIDEO' || target.tagName === 'AUDIO'))
      )
        return;
      const index = visibleAssets.findIndex((asset) => asset.id === selected.id);
      if (index < 0) return;
      const next = visibleAssets[index + (event.key === 'ArrowRight' ? 1 : -1)];
      if (!next) return;
      event.preventDefault();
      setSelected(next);
    };
    window.addEventListener('keydown', navigate);
    return () => window.removeEventListener('keydown', navigate);
  }, [selected, setSelected, visibleAssets, paneRef]);
}
