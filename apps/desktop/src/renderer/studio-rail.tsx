// The Studio's settings in its pane's session panel: the board and model new runs use, the model's
// options, the reference images and, on a lane that prices in credits, what the next run spends.
import { LayoutGrid, Timer, Zap } from 'lucide-react';
import { useState } from 'react';
import { createPortal } from 'react-dom';
import { t } from './i18n';
import { OpenSelect } from './OpenSelect';
import { ProgressSpinner } from './ProgressSpinner';
import { RailSection } from './session-rail-parts';
import { StudioReferenceChips } from './studio-composer';
import type { StudioSlotTarget } from './studio-attachments';
import type { StudioBoard } from './studio-boards';
import type { StudioReference } from './studio-media-types';
import { StudioDropNote } from './studio-attach-drag';
import { StudioRecentRow } from './studio-attach-menu';
import type { StudioRecentItem } from './studio-pane-references';
import { type StudioKeptItem, type StudioWayChoice, StudioWayPicker, StudioWaySlots } from './studio-reference-ways';
import { studioRoomSize } from './studio-request-options';
import type { StudioClip, StudioInput, StudioRoom } from './studio-support';
import { StudioModelSelect } from './studio-model-select';
import { StudioPriceCheck, StudioPriceSlot } from './studio-composer-popovers';
import { StudioOptionSelect } from './studio-option-select';
import type { StudioPrice } from './studio-price';
import type { StudioModelEntry, StudioOptionRow, StudioSliderRow } from './studio-route-menu-model';

function StudioRailBoard({
  boards,
  boardId,
  onSelect,
}: {
  boards: readonly StudioBoard[];
  boardId: string;
  onSelect(boardId: string): void;
}) {
  const current = boards.find((board) => board.id === boardId);
  return (
    <OpenSelect
      className="session-rail-select"
      menuWidth="anchor"
      ariaLabel={t('Target board')}
      leading={<LayoutGrid size={14} aria-hidden="true" />}
      value={current ? current.id : ''}
      displayValue={current ? current.name : t('No board')}
      options={[
        { value: '', label: t('No board') },
        ...boards.map((board) => ({ value: board.id, label: board.name })),
      ]}
      onChange={onSelect}
    />
  );
}

function StudioRailDuration({ slider }: { slider: StudioSliderRow }) {
  const value = t('{{seconds}}s', { seconds: slider.value });
  return (
    <label className="session-rail-row studio-rail-duration">
      <Timer size={14} className="session-rail-ic" aria-hidden="true" />
      <span>{slider.label}</span>
      <input
        type="range"
        min={slider.min}
        max={slider.max}
        value={slider.value}
        disabled={slider.disabled}
        aria-label={slider.label}
        aria-valuetext={value}
        onChange={(event) => slider.onChange(Number(event.currentTarget.value))}
      />
      <span className="studio-rail-value">{value}</span>
    </label>
  );
}

function StudioRailCredits({
  price,
  count,
  countLabel,
  over = false,
}: {
  price: StudioPrice;
  count: number;
  countLabel: string;
  /** The price is more than one run may spend. */
  over?: boolean;
}) {
  let spend = <span className="studio-rail-value">–</span>;
  if (price.pending) {
    spend = (
      <span className="studio-rail-value" role="status">
        <ProgressSpinner size={12} aria-label={t('Checking cost…')} />
      </span>
    );
  } else if (price.credits !== null) {
    spend = (
      <span className="studio-rail-value" data-strong="" data-tone={over ? 'warning' : undefined}>
        {price.credits.toLocaleString()}
      </span>
    );
  } else if (price.error) {
    spend = (
      <StudioPriceCheck
        error={price.error}
        onRecheck={price.recheck}
        className="studio-rail-value studio-rail-price-check"
        placement="below"
      />
    );
  }
  return (
    <>
      <div className="session-rail-row">
        <Zap size={14} className="session-rail-ic studio-credit-ic" aria-hidden="true" />
        <span>{t('Credits')}</span>
        <StudioPriceSlot>{spend}</StudioPriceSlot>
      </div>
      {count > 1 && price.credits !== null && (
        <p className="studio-rail-note">
          {t('{{credits}} each × {{items}}', {
            credits: Math.round(price.credits / count).toLocaleString(),
            items: countLabel,
          })}
        </p>
      )}
      {price.cutout && <p className="studio-rail-note">{t('Background removal costs extra.')}</p>}
    </>
  );
}

/** The files used as references lately and not attached now: each attached again with a press, or dragged onto
 *  a slot (a full one too), and forgotten with its ×. */
function StudioRailRecent({
  recent,
  refusal,
  onAdd,
  onForget,
}: {
  recent: StudioRecentItem[];
  refusal(input: StudioInput): string | null;
  onAdd(entry: StudioRecentItem): void;
  onForget(entry: StudioRecentItem): void;
}) {
  if (!recent.length) return null;
  return (
    <div className="studio-ref-recent">
      <span className="studio-ref-recent-title">{t('Recent')}</span>
      <StudioRecentRow items={recent} refusal={refusal} onPick={onAdd} onForget={onForget} />
    </div>
  );
}

type StudioRailFold = 'info' | 'options' | 'references';

/** The Studio pane's part of the session panel, drawn into `host`. */
export function StudioRail({
  host,
  boards,
  boardId,
  onSelectBoard,
  modelEntries,
  modelEmptyText,
  lane,
  model,
  onSelectModel,
  rows,
  slider,
  references,
  clips,
  keptCount = 0,
  kept = [],
  onClearKept,
  room,
  ways,
  onAttach,
  recent,
  recentRefusal = () => null,
  onAddRecent,
  onForgetRecent = () => {},
  onOpenReference,
  onSlotMove,
  onSlotRemove,
  credits,
}: {
  host: HTMLElement;
  boards: readonly StudioBoard[];
  boardId: string;
  onSelectBoard(boardId: string): void;
  modelEntries: StudioModelEntry[];
  /** Why the model catalog is empty before any search. */
  modelEmptyText?: string;
  lane: string;
  model: string;
  onSelectModel(entry: StudioModelEntry): void;
  rows: StudioOptionRow[];
  slider: StudioSliderRow | null;
  /** The pictures in the active slots (`null` marks an emptied frame slot). */
  references: (StudioReference | null)[];
  clips: StudioClip[];
  /** Held attachments the current room does not show. */
  keptCount?: number;
  kept?: StudioKeptItem[];
  onClearKept?: () => void;
  /** How many of each input the run takes. */
  room: StudioRoom;
  /** A video model's ways: the way's buttons over its own slots. */
  ways: StudioWayChoice | null;
  onAttach(target?: StudioSlotTarget): void;
  /** The files used as references lately and not attached now, newest first. */
  recent: StudioRecentItem[];
  /** Why the model takes no file of this kind; null when it takes one. */
  recentRefusal?: (input: StudioInput) => string | null;
  onAddRecent(entry: StudioRecentItem): void;
  onForgetRecent?: (entry: StudioRecentItem) => void;
  onOpenReference(reference: StudioReference, index: number): Promise<void>;
  onSlotMove(from: StudioSlotTarget, to: StudioSlotTarget, position?: 'before' | 'after'): void;
  onSlotRemove(target: StudioSlotTarget): void;
  /** What the next run spends, on a lane that prices in credits. */
  credits: { price: StudioPrice; count: number; countLabel: string; over?: boolean } | null;
}) {
  const [folded, setFolded] = useState<ReadonlySet<StudioRailFold>>(() => new Set());
  const capacity = studioRoomSize(room);
  const shownReferences = references.filter((entry): entry is StudioReference => entry !== null);
  const shownCount = shownReferences.length + clips.length;
  const holdsReferences = capacity > 0 || keptCount > 0;
  const fold = (id: StudioRailFold) => ({
    open: !folded.has(id),
    onToggle: () =>
      setFolded((current) => {
        const next = new Set(current);
        if (!next.delete(id)) next.add(id);
        return next;
      }),
  });
  return createPortal(
    <div className="session-rail-content studio-rail">
      <RailSection title={t('Info')} {...fold('info')}>
        <StudioRailBoard boards={boards} boardId={boardId} onSelect={onSelectBoard} />
        <StudioModelSelect
          entries={modelEntries}
          lane={lane}
          model={model}
          emptyText={modelEmptyText}
          onSelect={onSelectModel}
        />
        {credits && <StudioRailCredits {...credits} />}
      </RailSection>
      {(rows.length > 0 || slider) && (
        <RailSection title={t('Generation options')} {...fold('options')}>
          {rows.map((row) => (
            <StudioOptionSelect key={row.id} row={row} />
          ))}
          {slider && <StudioRailDuration slider={slider} />}
        </RailSection>
      )}
      {holdsReferences && (
        <RailSection
          title={t('References')}
          count={capacity > 0 ? `${shownCount} / ${capacity}` : undefined}
          {...fold('references')}
        >
          {ways ? (
            <div className="studio-way-refs">
              <StudioWayPicker choice={ways} place="rail" />
              <StudioWaySlots
                choice={ways}
                room={room}
                references={references}
                clips={clips}
                keptCount={keptCount}
                kept={kept}
                onClearKept={onClearKept}
                place="rail"
                onAttach={onAttach}
                onOpenReference={onOpenReference}
                onSlotMove={onSlotMove}
                onSlotRemove={onSlotRemove}
              />
              <StudioDropNote />
            </div>
          ) : (
            <StudioReferenceChips
              references={shownReferences}
              clips={clips}
              keptCount={keptCount}
              kept={kept}
              onClearKept={onClearKept}
              onOpenReference={onOpenReference}
              onSlotMove={onSlotMove}
              onSlotRemove={onSlotRemove}
              slots={
                capacity > 0
                  ? {
                      max: capacity,
                      addLabel: room.video + room.audio > 0 ? t('Add reference') : t('Add reference image'),
                      onAttach,
                    }
                  : undefined
              }
            />
          )}
          {!ways && <StudioDropNote />}
          <StudioRailRecent recent={recent} refusal={recentRefusal} onAdd={onAddRecent} onForget={onForgetRecent} />
        </RailSection>
      )}
      {/* With the References body out of view, the note stands at the panel's foot. */}
      {(!holdsReferences || folded.has('references')) && <StudioDropNote />}
    </div>,
    host
  );
}
