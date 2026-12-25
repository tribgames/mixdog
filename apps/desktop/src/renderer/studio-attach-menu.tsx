// The files used lately, as a row in the session panel and in the composer's + menu: each one attached with a
// press or dragged onto a slot, forgotten with its ×, and dimmed when the model takes no file of its kind.
import { FolderOpen, X } from 'lucide-react';
import { type RefObject, useEffect, useId, useRef } from 'react';
import { ComposerPalette } from './ComposerPalette';
import { t } from './i18n';
import { useMobileBack } from './mobile-back';
import { usePhoneSheet } from './phone-sheet';
import { useStudioDrag } from './studio-attach-drag';
import { StudioInputIcon, StudioPicture } from './studio-input-icon';
import { type StudioRecentItem, studioRecentKey as recentKey } from './studio-pane-references';
import { type StudioInput, studioClock } from './studio-support';

function recentLabel(entry: StudioRecentItem, count: number): string {
  if (entry.kind === 'image') return t('Recent image {{count}}', { count });
  return entry.kind === 'video' ? t('Recent video {{count}}', { count }) : t('Recent audio {{count}}', { count });
}

/** What a recent file shows: a picture, or a clip's still and its length. */
function studioRecentLook(entry: StudioRecentItem): string | undefined {
  return entry.kind === 'image' ? entry.item.url : entry.item.poster;
}

export function StudioRecentRow({
  items,
  refusal,
  onPick,
  onForget,
  onDragDone,
}: {
  items: StudioRecentItem[];
  /** Why the model takes no file of this kind; null when it takes one. */
  refusal(input: StudioInput): string | null;
  onPick(entry: StudioRecentItem): void;
  onForget(entry: StudioRecentItem): void;
  onDragDone?(): void;
}) {
  const hub = useStudioDrag();
  // A file attached by its drag leaves this row before its dragend, which then never arrives: the drag ends when
  // the hub lets go of it.
  const draggingRef = useRef(false);
  const onDragDoneRef = useRef(onDragDone);
  onDragDoneRef.current = onDragDone;
  const holding = Boolean(hub?.source);
  useEffect(() => {
    if (holding || !draggingRef.current) return;
    draggingRef.current = false;
    onDragDoneRef.current?.();
  }, [holding]);
  const counts: Record<StudioInput, number> = { image: 0, video: 0, audio: 0 };
  return (
    <div className="studio-recent-row">
      {items.map((entry) => {
        counts[entry.kind] += 1;
        const label = recentLabel(entry, counts[entry.kind]);
        const refused = refusal(entry.kind);
        const look = studioRecentLook(entry);
        const key = recentKey(entry);
        const dragged = hub?.source?.from === 'recent' && recentKey(hub.source.item) === key;
        return (
          <span key={key} className="studio-recent-item">
            <button
              type="button"
              className="studio-recent-pick"
              aria-label={refused ? `${label} · ${refused}` : label}
              aria-disabled={refused ? true : undefined}
              data-tooltip={refused ?? undefined}
              data-source={dragged ? '' : undefined}
              data-drag-handle={!refused && hub ? '' : undefined}
              draggable={!refused && Boolean(hub)}
              onDragStart={(event) => {
                draggingRef.current = true;
                hub?.begin(event, { from: 'recent', item: entry, look });
              }}
              onClick={() => {
                if (!refused) onPick(entry);
              }}
            >
              {entry.kind === 'image' ? (
                <StudioPicture src={look} input="image" />
              ) : (
                <>
                  {look ? <img src={look} alt="" draggable={false} /> : null}
                  <StudioInputIcon input={entry.kind} />
                </>
              )}
              {entry.kind !== 'image' && entry.item.seconds ? (
                <span className="studio-slot-time">{studioClock(entry.item.seconds)}</span>
              ) : null}
            </button>
            <button
              type="button"
              className="studio-recent-x"
              aria-label={t('Remove from recent')}
              data-tooltip={t('Remove from recent')}
              onClick={() => onForget(entry)}
            >
              <X size={12} aria-hidden="true" />
            </button>
          </span>
        );
      })}
    </div>
  );
}

/** The composer's + menu: a file from the computer, or one used lately. */
export function StudioAttachMenu({
  anchor,
  trigger,
  chooseDisabled,
  items,
  refusal,
  onClose,
  onChooseFile,
  onPick,
  onForget,
}: {
  anchor: RefObject<HTMLElement | null>;
  trigger: RefObject<HTMLButtonElement | null>;
  chooseDisabled: boolean;
  items: StudioRecentItem[];
  refusal(input: StudioInput): string | null;
  onClose(): void;
  onChooseFile(): void;
  onPick(entry: StudioRecentItem): void;
  onForget(entry: StudioRecentItem): void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const id = useId();
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  useMobileBack(true, () => closeRef.current());
  const sheet = usePhoneSheet(true, () => closeRef.current());
  useEffect(() => {
    panel.current?.querySelector<HTMLElement>('[role="menuitem"]:not(:disabled), .studio-recent-pick')?.focus();
    const pointer = (event: PointerEvent) => {
      const target = event.target as Node;
      if (!panel.current?.contains(target) && !trigger.current?.contains(target)) closeRef.current();
    };
    const key = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      closeRef.current();
      trigger.current?.focus();
    };
    document.addEventListener('pointerdown', pointer, true);
    document.addEventListener('keydown', key, true);
    return () => {
      document.removeEventListener('pointerdown', pointer, true);
      document.removeEventListener('keydown', key, true);
    };
  }, [trigger]);
  return (
    <ComposerPalette
      anchor={anchor}
      panel={panel}
      id={id}
      label={t('Attach reference')}
      role="menu"
      className="studio-attach-menu"
      sheet={sheet}
    >
      <button
        type="button"
        role="menuitem"
        className="studio-attach-menu-choose"
        disabled={chooseDisabled}
        onClick={() => {
          onClose();
          onChooseFile();
        }}
      >
        <FolderOpen size={16} aria-hidden="true" />
        {t('Choose file')}
      </button>
      <hr className="studio-attach-menu-sep" />
      <p className="studio-attach-menu-title">{t('Recent')}</p>
      <StudioRecentRow
        items={items}
        refusal={refusal}
        onPick={(entry) => {
          onClose();
          onPick(entry);
        }}
        onForget={onForget}
        onDragDone={onClose}
      />
    </ComposerPalette>
  );
}
