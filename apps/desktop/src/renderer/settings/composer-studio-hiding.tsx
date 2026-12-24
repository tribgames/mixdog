// Which element leaves a zone first when the window is narrow: a row for each zone, each with an order of its own.
import type { KeyboardEvent as ReactKeyboardEvent, MouseEvent as ReactMouseEvent, PointerEvent } from 'react';
import { type ComposerLayout, hidingOrder, moveInHiding, type Zone, ZONES } from '../composer-layout';
import { t } from '../i18n';
import {
  elementName,
  elementNote,
  isDrawn,
  NamedFace,
  PIECE,
  Piece,
  type StudioData,
} from './composer-studio-elements';

const STEP: Record<string, -1 | 1> = { ArrowLeft: -1, ArrowUp: -1, ArrowRight: 1, ArrowDown: 1 };

export function StudioHiding({
  layout,
  data,
  held,
  isHidden,
  begin,
  clickCapture,
  onChange,
}: {
  layout: ComposerLayout;
  data: StudioData;
  held: string | null;
  isHidden(id: string): boolean;
  begin(event: PointerEvent<HTMLElement>, id: string): void;
  clickCapture(event: ReactMouseEvent<HTMLElement>): void;
  /** `focus` selects what a keyboard goes on from. */
  onChange(layout: ComposerLayout, focus: string): void;
}) {
  const names: Record<Zone, string> = {
    island: t('Zone: Island'),
    composer: t('Zone: Composer'),
    below: t('Zone: Below'),
  };
  const keyDown = (event: ReactKeyboardEvent<HTMLElement>, zone: Zone, id: string) => {
    const by = event.altKey ? STEP[event.key] : undefined;
    if (!by) return;
    event.preventDefault();
    const at = hidingOrder(layout, zone).indexOf(id) + by;
    if (at >= 0) onChange(moveInHiding(layout, zone, id, at), `[data-studio-rank="${id}"]`);
  };
  return (
    <div className="composer-studio-hiding">
      <h3>{t('Hiding order')}</h3>
      {(Object.keys(ZONES) as Zone[]).map((zone) => {
        const order = hidingOrder(layout, zone).filter((id) => isDrawn(id, 'conversation', data));
        return (
          <div key={zone} className="composer-studio-zone">
            <b>{names[zone]}</b>
            <div className="composer-studio-chips" data-studio-ranks={zone}>
              {order.map((id) => (
                <button
                  key={id}
                  type="button"
                  {...PIECE}
                  data-studio-rank={id}
                  data-held={held === id || undefined}
                  data-hidden={isHidden(id) || undefined}
                  data-tooltip={elementNote(id, data)}
                  data-drag-handle="grip touch"
                  aria-label={elementName(id, data)}
                  aria-keyshortcuts="Alt+ArrowLeft Alt+ArrowRight"
                  onPointerDown={(event) => begin(event, id)}
                  onClickCapture={clickCapture}
                  onKeyDown={(event) => keyDown(event, zone, id)}
                >
                  <Piece>
                    <NamedFace id={id} data={data} />
                  </Piece>
                </button>
              ))}
              {!order.length && <span className="composer-studio-none">{t('None')}</span>}
            </div>
          </div>
        );
      })}
    </div>
  );
}
