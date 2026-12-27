// The Studio's tools in a phone's top strip, on the slots a conversation's dock toggles have there. The pane, loaded
// later than the strip, hands them over here.
import { Grid2x2, SquareCheck } from 'lucide-react';
import { useLayoutEffect, useSyncExternalStore } from 'react';
import { t } from './i18n';
import { usePhoneSurfaceMarked } from './mobile-surface';
import { PanelOverflowMenu } from './pane-dock-toggles';
import type { ScmContextMenuItem } from './ScmContextMenu';

export interface StudioStrip {
  /** The bar that sizes the pictures is open under the strip. */
  sizing: boolean;
  selecting: boolean;
  /** Something is there to select. */
  selectable: boolean;
  /** The ⋯ menu's rows; none leaves it dimmed. */
  more: ScmContextMenuItem[];
  onSize(): void;
  onSelect(): void;
}

const panes = new Map<string, StudioStrip>();
const listeners = new Set<() => void>();
const tell = (): void => {
  for (const listener of [...listeners]) listener();
};
const subscribe = (listener: () => void): (() => void) => {
  listeners.add(listener);
  return () => void listeners.delete(listener);
};

/** The Studio on screen in `pane` puts its tools in the strip; null: its slots stay empty. */
export function useOfferStudioStrip(pane: string, strip: StudioStrip | null): void {
  useLayoutEffect(() => {
    if (!pane || !strip) return undefined;
    panes.set(pane, strip);
    tell();
    return () => {
      if (panes.get(pane) !== strip) return;
      panes.delete(pane);
      tell();
    };
  }, [pane, strip]);
}

export function StudioStripTools({ leafId }: { leafId: string }) {
  const phone = usePhoneSurfaceMarked();
  const strip = useSyncExternalStore(subscribe, () => (phone ? panes.get(leafId) : undefined));
  if (!strip) return null;
  const { sizing, selecting, more } = strip;
  const inert = !selecting && !strip.selectable;
  const size = t('Thumbnail size');
  const select = t('Select');
  return (
    // biome-ignore lint/a11y/useSemanticElements: a <fieldset> brings its own border, padding and min-width into the toggle strip.
    <div className="pane-dock-toggles" role="group" aria-label={t('Studio')}>
      <button
        type="button"
        className="pane-dock-toggle"
        data-view="studio-size"
        aria-pressed={sizing}
        aria-label={size}
        data-tooltip={size}
        onClick={strip.onSize}
      >
        <Grid2x2 size={16} aria-hidden="true" />
      </button>
      <button
        type="button"
        className="pane-dock-toggle"
        data-view="studio-select"
        aria-pressed={selecting}
        aria-disabled={inert || undefined}
        aria-label={select}
        data-tooltip={select}
        onClick={() => {
          if (!inert) strip.onSelect();
        }}
      >
        <SquareCheck size={16} aria-hidden="true" />
      </button>
      <PanelOverflowMenu items={more} menuLabel={t('More')} />
    </div>
  );
}
