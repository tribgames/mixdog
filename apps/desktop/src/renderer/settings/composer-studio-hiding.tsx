// Which element leaves a zone first when the window is narrow: a row for each zone, each with an order of its own.
import type { KeyboardEvent as ReactKeyboardEvent, MouseEvent as ReactMouseEvent, PointerEvent } from 'react';
import { type ComposerLayout, hidingOrder, type Zone, ZONES } from '../composer-layout';
import { t } from '../i18n';
import { elementName, elementNote, gripOf, NamedFace, PIECE, Piece, type StudioData } from './composer-studio-elements';
import { giveTurn } from './composer-studio-moves';

const STEP: Record<string, -1 | 1> = { ArrowLeft: -1, ArrowUp: -1, ArrowRight: 1, ArrowDown: 1 };

export function StudioHiding({
  phone,
  layout,
  data,
  held,
  isListed,
  isShown,
  begin,
  longPress,
  clickCapture,
  press,
  onChange,
}: {
  phone: boolean;
  layout: ComposerLayout;
  data: StudioData;
  held: string | null;
  /** The others take no turn. */
  isListed(id: string): boolean;
  isShown(id: string): boolean;
  begin(event: PointerEvent<HTMLElement>, id: string): void;
  longPress(event: ReactMouseEvent<HTMLElement>): void;
  clickCapture(event: ReactMouseEvent<HTMLElement>): void;
  /** Opens an element's settings: on a phone one that is hidden cannot be pressed in the preview. */
  press(id: string): void;
  /** `focus` selects what a keyboard goes on from. */
  onChange(layout: ComposerLayout, focus: string): void;
}) {
  const names: Record<Zone, string> = {
    island: t('Zone: Island'),
    composer: t('Zone: Composer'),
    below: t('Zone: Below'),
  };
  const orderOf = (zone: Zone) => hidingOrder(layout, zone).filter(isListed);
  const keyDown = (event: ReactKeyboardEvent<HTMLElement>, zone: Zone, id: string) => {
    const by = event.altKey ? STEP[event.key] : undefined;
    if (!by) return;
    event.preventDefault();
    const order = orderOf(zone);
    const at = order.indexOf(id) + by;
    if (order[at]) onChange(giveTurn(layout, zone, id, at, isListed), `[data-studio-rank="${id}"]`);
  };
  return (
    <div className="composer-studio-hiding">
      <h3>{t('Hiding order')}</h3>
      {(Object.keys(ZONES) as Zone[]).map((zone) => {
        const order = orderOf(zone);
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
                  data-hidden={!isShown(id) || undefined}
                  data-tooltip={elementNote(id, data)}
                  data-drag-handle={gripOf(phone)}
                  aria-label={elementName(id, data)}
                  aria-keyshortcuts="Alt+ArrowLeft Alt+ArrowRight"
                  onPointerDown={(event) => begin(event, id)}
                  onContextMenu={longPress}
                  onClickCapture={clickCapture}
                  onClick={phone ? () => press(id) : undefined}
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
