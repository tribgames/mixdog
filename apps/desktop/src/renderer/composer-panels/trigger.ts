import { type MouseEvent, useCallback, useEffect } from 'react';
import { panelTab, useCloseComposerPanel, useSharedIslandTabs } from '../composer-island-state';
import type { ZoneHidden } from '../composer-zone-fit';
import { keepDraftFocusOnPress } from '../surface-input-focus';
import { COMPOSER_PANELS, panelOf } from './registry';

/** What the button of an element with a panel takes. */
export interface ComposerPanelTrigger {
  'aria-haspopup': 'dialog';
  'aria-expanded': boolean;
  /** Known to `pressInIsland`: a press here is the panel's own. */
  'data-panel-trigger': '';
  onClick(): void;
  onMouseDown(event: MouseEvent): void;
  onPointerEnter(): void;
  onFocus(): void;
}

/** Opens `element`'s panel over the island and closes it, from whichever zone the element stands in; an element that goes,
 *  or is undefined once it has nothing left to tell, takes its panel with it. Null where there is no island to open one
 *  over, and without a panel: such an element is no button. */
export function useComposerPanelTrigger(element: string | undefined): ComposerPanelTrigger | null {
  const [expanded, setExpanded] = useSharedIslandTabs() ?? [];
  const panel = element === undefined ? null : panelOf(element);
  const tab = panelTab(element ?? '');
  const opens = panel !== null && setExpanded !== undefined;
  useEffect(() => {
    if (!opens) return undefined;
    return () => setExpanded((current) => (current === tab ? '' : current));
  }, [opens, setExpanded, tab]);
  if (!opens) return null;
  const load = () => void COMPOSER_PANELS[panel].module.load().catch(() => undefined);
  return {
    'aria-haspopup': 'dialog',
    'aria-expanded': expanded === tab,
    'data-panel-trigger': '',
    onClick: () => setExpanded((current) => (current === tab ? '' : tab)),
    onMouseDown: keepDraftFocusOnPress,
    onPointerEnter: load,
    onFocus: load,
  };
}

/** For `useZoneFit`: an element the zone has no room left for takes its panel with it. */
export function useClosePanelOfHidden(): ZoneHidden {
  const close = useCloseComposerPanel();
  return useCallback((_zone, hidden) => void close(hidden), [close]);
}
