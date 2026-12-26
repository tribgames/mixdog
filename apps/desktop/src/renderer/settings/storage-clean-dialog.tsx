// The popup of the Storage page: what goes, chosen. Over all kinds it holds the disposable items, by kind; of one kind it
// holds everything, the disposable items checked.
import { type KeyboardEvent, memo, useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import type { StorageItem, StorageKind } from '../../../../../packages/protocol/src/index.ts';
import { ErrorNotice } from '../ErrorNotice';
import { t } from '../i18n';
import { useMobileBack } from '../mobile-back';
import { ProgressSpinner } from '../ProgressSpinner';
import { scrimDismiss } from '../scrim-dismiss';
import { acquireTitleBarDim } from '../titlebar-dim';
import { Checkbox } from '../ui/checkbox';
import { DialogCloseGlyphs } from '../ui/primitives';
import { type MeasureItem, WindowedResults } from '../windowed-results';
import { ListEmpty } from './capability-controls';
import { openModal } from './dialog-modality';
import {
  bytesOf,
  isLostKind,
  itemName,
  itemNote,
  itemTitle,
  pickedItems,
  refusalText,
  storageKindLabel,
  storageSize,
} from './storage-model';
import { cleanStorage, type StoragePlace } from './storage-store';
import { type StoragePages, useStoragePages } from './use-storage-pages';

/** Read ahead: a fling does not reach the end before the next page is there. */
const NEAR_END_PX = 1200;
const ROW_ESTIMATE = 33;
/** The "Select all" row, before the first item. */
const ALL_ROW = -1;

/** What is checked before the person says otherwise: what the app offered, all that can go, or nothing. */
type PickBase = 'safe' | 'all' | 'none';
interface ItemGroup {
  readonly key: string;
  readonly label: string;
  readonly items: readonly StorageItem[];
}
type Row = { group: ItemGroup } | { item: StorageItem };
type Toggle = (item: StorageItem, checked: boolean, range: boolean) => void;

function byKind(items: Iterable<StorageItem>): Map<StorageKind, StorageItem[]> {
  const kinds = new Map<StorageKind, StorageItem[]>();
  for (const item of items) {
    const held = kinds.get(item.kind);
    if (held) held.push(item);
    else kinds.set(item.kind, [item]);
  }
  return kinds;
}

const rowsOf = (key: string, label: string, items: readonly StorageItem[]): Row[] =>
  items.length ? [{ group: { key, label, items } }, ...items.map((item) => ({ item }))] : [];

const newItems = (count: number) => t('{{count}} new items', { count });

/** It came, or became what it is, after the popup did: the person's to check. */
const isLater = ({ added, changed }: StoragePages, { id }: StorageItem) => added.has(id) || changed.has(id);

const setAll = (items: readonly StorageItem[], checked: boolean) =>
  items.flatMap(({ id, inUse }) => (inUse ? [] : [[id, checked] as const]));

const CleanItem = memo(function CleanItem({
  item,
  index,
  checked,
  changed,
  stop,
  measure,
  onToggle,
}: {
  item: StorageItem;
  index: number;
  checked: boolean;
  /** It is not as it was when the popup came up. */
  changed: boolean;
  /** The list's one Tab stop; the arrows walk on from it. */
  stop: boolean;
  measure?: MeasureItem;
  onToggle: Toggle;
}) {
  const id = useId();
  const locked = item.inUse ? refusalText(item.inUse) : undefined;
  const note = locked ?? itemNote(item);
  return (
    <label
      ref={measure}
      htmlFor={id}
      className="clean-item"
      data-index={index}
      data-locked={locked === undefined ? undefined : ''}
      title={itemTitle(item)}
    >
      <Checkbox
        id={id}
        checked={checked}
        aria-disabled={locked === undefined ? undefined : true}
        tabIndex={stop ? 0 : -1}
        onChange={(next, event) => {
          if (locked === undefined) onToggle(item, next, event.shiftKey);
        }}
      />
      <span className="clean-item-name">{itemName(item)}</span>
      <span
        className="clean-item-note"
        data-merged={locked === undefined && item.detail.merged && !item.detail.uncommitted ? '' : undefined}
      >
        {note}
        {changed && locked === undefined && (
          <span>
            {note && ' · '}
            {refusalText('changed')}
          </span>
        )}
      </span>
      <span className="clean-item-size">{storageSize(item.bytes)}</span>
    </label>
  );
});

function CleanGroup({
  label,
  index,
  picked,
  whole,
  busy = false,
  stop,
  measure,
  onToggle,
}: {
  label: string;
  index: number;
  /** The checked items the row stands for. */
  picked: readonly StorageItem[];
  /** Everything the row stands for is checked. */
  whole: boolean;
  busy?: boolean;
  stop: boolean;
  measure?: MeasureItem;
  onToggle(): void;
}) {
  const id = useId();
  return (
    <label ref={measure} htmlFor={id} className="clean-item clean-group" data-index={index}>
      <Checkbox id={id} checked={whole} mixed={picked.length > 0} tabIndex={stop ? 0 : -1} onChange={onToggle} />
      <span className="clean-item-name">{label}</span>
      <span className="clean-item-note">{busy && <ProgressSpinner size={14} aria-hidden="true" />}</span>
      <span className="clean-item-size">{storageSize(bytesOf(picked))}</span>
    </label>
  );
}

export function StorageCleanDialog({
  place,
  measured,
  onReady,
  onClose,
}: {
  place: StoragePlace;
  /** No measurement runs: a list read during one is read again. */
  measured: boolean;
  /** The popup shows: until then the page waits for its first items. */
  onReady(): void;
  onClose(): void;
}) {
  const titleId = useId();
  const kind = place === 'all' ? null : place;
  const [base, setBase] = useState<PickBase>('safe');
  const [chosen, setChosen] = useState<ReadonlyMap<string, boolean>>(new Map());
  const [starting, setStarting] = useState(false);
  const [failure, setFailure] = useState<unknown>(null);
  const [scrollEl, setScrollEl] = useState<HTMLDivElement | null>(null);
  const [current, setCurrent] = useState(kind ? ALL_ROW : 0);
  const dialogRef = useRef<HTMLElement>(null);
  const lastPressed = useRef('');

  // Everything disposable is read whole, so the count is right from the start however far a kind's list has been read.
  const safe = useStoragePages(kind && isLostKind(kind) ? null : { safe: true }, { whole: true, measured });
  const listed = useStoragePages(kind ? { kind } : null, { whole: base === 'all', measured });
  const list = kind ? listed : safe;
  const known = useMemo(() => {
    const items = new Map(list.items.map((item) => [item.subject, item]));
    if (kind && list.more)
      for (const item of safe.items) if (item.kind === kind && !items.has(item.subject)) items.set(item.subject, item);
    return [...items.values()];
  }, [kind, list.items, list.more, safe.items]);
  const { picked, beyond } = useMemo(() => {
    const offered = new Set(safe.items.flatMap((item) => (item.inUse || isLater(safe, item) ? [] : [item.id])));
    const byDefault = (item: StorageItem) =>
      !isLater(list, item) && (base === 'all' || (base === 'safe' && offered.has(item.id)));
    return pickedItems(known, (item) => chosen.get(item.id) ?? byDefault(item));
  }, [known, safe, list, base, chosen]);
  const settling = (safe.more && !safe.error) || (base === 'all' && listed.more && !listed.error);
  const error = failure ?? safe.error ?? listed.error;

  const came = useMemo(() => list.items.filter(({ id }) => list.added.has(id)), [list.items, list.added]);
  const rows = useMemo<Row[]>(() => {
    const here = list.items.filter(({ id }) => !list.added.has(id));
    // The new ones come last, apart from what was on show.
    if (kind) return [...here.map((item) => ({ item })), ...rowsOf('new', newItems(came.length), came)];
    return [
      ...[...byKind(here)].flatMap(([group, items]) => rowsOf(group, storageKindLabel(group), items)),
      ...[...byKind(came)].flatMap(([group, items]) =>
        rowsOf(`new:${group}`, `${newItems(items.length)} · ${storageKindLabel(group)}`, items)
      ),
    ];
  }, [kind, list.items, list.added, came]);

  const ready = safe.ready && listed.ready;
  const readyRef = useRef(onReady);
  readyRef.current = onReady;
  useEffect(() => {
    if (!ready) return undefined;
    readyRef.current();
    const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const releaseModal = dialogRef.current ? openModal(dialogRef.current) : () => {};
    const releaseDim = acquireTitleBarDim();
    dialogRef.current?.querySelector<HTMLElement>('footer button')?.focus();
    return () => {
      releaseDim();
      releaseModal();
      opener?.focus();
    };
  }, [ready]);
  useMobileBack(true, onClose);

  const toggle = useCallback<Toggle>(
    (item, checked, range) => {
      const at = (id: string) => rows.findIndex((row) => 'item' in row && row.item.id === id);
      const from = range ? at(lastPressed.current) : -1;
      lastPressed.current = item.id;
      if (from < 0) {
        setChosen((held) => new Map(held).set(item.id, checked));
        return;
      }
      const to = at(item.id);
      const between = rows
        .slice(Math.min(from, to), Math.max(from, to) + 1)
        .flatMap((row) => ('item' in row ? [row.item] : []));
      setChosen((held) => new Map([...held, ...setAll(between, true)]));
    },
    [rows]
  );
  const everything = useMemo(() => known.filter((item) => !item.inUse).length, [known]);
  const allChosen =
    picked.size > 0 && (list.more ? base === 'all' && !chosen.size : picked.size + beyond === everything);
  const toggleAll = (all = !allChosen) => {
    setBase(all ? 'all' : 'none');
    setChosen(
      new Map(
        setAll(
          list.items.filter((item) => isLater(list, item)),
          all
        )
      )
    );
  };

  const pickedOf = useMemo(
    () =>
      new Map(
        rows.flatMap((row) =>
          'group' in row ? [[row.group.key, row.group.items.filter(({ id }) => picked.has(id))] as const] : []
        )
      ),
    [rows, picked]
  );
  const estimateSize = useCallback(() => ROW_ESTIMATE, []);
  const getItemKey = useCallback(
    (index: number) => {
      const row = rows[index];
      return 'item' in row ? row.item.subject : `group:${row.group.key}`;
    },
    [rows]
  );
  const renderItem = (index: number, measure?: MeasureItem) => {
    const row = rows[index];
    const stop = index === Math.min(current, rows.length - 1);
    const key = getItemKey(index);
    if ('item' in row) {
      const { item } = row;
      const checked = picked.has(item.id);
      return (
        <CleanItem
          key={key}
          item={item}
          index={index}
          checked={checked}
          changed={list.changed.has(item.id)}
          stop={stop}
          measure={measure}
          onToggle={toggle}
        />
      );
    }
    const { label, items } = row.group;
    const mine = pickedOf.get(row.group.key) ?? [];
    const whole = mine.length > 0 && mine.length === items.filter((item) => !item.inUse).length;
    return (
      <CleanGroup
        key={key}
        index={index}
        label={label}
        picked={mine}
        whole={whole}
        stop={stop}
        measure={measure}
        onToggle={() => setChosen((held) => new Map([...held, ...setAll(items, !whole)]))}
      />
    );
  };

  const walk = (event: KeyboardEvent<HTMLElement>) => {
    if ((event.ctrlKey || event.metaKey) && !event.shiftKey && !event.altKey && event.key.toLowerCase() === 'a') {
      event.preventDefault();
      toggleAll(true);
      return;
    }
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (!step || !scrollEl?.contains(event.target as Node)) return;
    event.preventDefault();
    scrollEl.querySelector<HTMLElement>(`[data-index="${current + step}"] input`)?.focus();
  };

  const submit = async () => {
    if (starting) return;
    setStarting(true);
    setFailure(null);
    try {
      if (await cleanStorage([...picked.values()], place, beyond > 0)) onClose();
    } catch (reason) {
      setFailure(reason);
    } finally {
      setStarting(false);
    }
  };

  if (!ready) return null;
  const count = picked.size;
  return createPortal(
    // A backdrop press closes the dialog; Escape and the close button are the keyboard routes.
    <div className="settings-confirm-layer" {...scrimDismiss(onClose)}>
      <section
        ref={dialogRef}
        className="settings-confirm-dialog clean-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        data-settings-nested-dialog
        onKeyDown={walk}
      >
        <header>
          <h3 id={titleId} aria-live="polite">
            {t('Clean up {{count}} items · {{size}}', { count, size: storageSize(bytesOf(picked.values())) })}
            {beyond > 0 && <small>{t('{{count}} more items', { count: beyond })}</small>}
            {came.length > 0 && <small>{newItems(came.length)}</small>}
            {(settling || starting) && <ProgressSpinner size={14} aria-hidden="true" />}
          </h3>
          <button type="button" aria-label={t('Close')} data-settings-nested-close onClick={onClose}>
            <DialogCloseGlyphs />
          </button>
        </header>
        {/* biome-ignore lint/a11y/useSemanticElements: a <fieldset> does not scroll as an overflow container in Chromium, and this list pages in rows on scroll. */}
        <div
          ref={setScrollEl}
          role="group"
          className="clean-list"
          aria-label={kind ? storageKindLabel(kind) : t('All')}
          aria-busy={list.loading}
          onFocus={(event) => {
            const index = event.target.closest('[data-index]')?.getAttribute('data-index');
            if (index) setCurrent(Number(index));
          }}
          onScroll={(event) => {
            const el = event.currentTarget;
            if (!error && el.scrollHeight - el.scrollTop - el.clientHeight < NEAR_END_PX) list.loadMore();
          }}
        >
          {rows.length === 0 && !list.more && <ListEmpty text={t('Nothing to clean up.')} />}
          {kind && rows.length > 0 && (
            <CleanGroup
              label={t('Select all')}
              index={ALL_ROW}
              picked={[...picked.values()]}
              whole={allChosen && !list.more && !beyond}
              busy={base === 'all' && settling}
              stop={current === ALL_ROW}
              onToggle={() => toggleAll()}
            />
          )}
          <WindowedResults
            scrollEl={scrollEl}
            count={rows.length}
            estimateSize={estimateSize}
            getItemKey={getItemKey}
            renderItem={renderItem}
          />
        </div>
        {error !== null && (
          <ErrorNotice
            error={error}
            onRetry={
              failure === null
                ? () => {
                    safe.loadMore();
                    listed.loadMore();
                  }
                : undefined
            }
          />
        )}
        <footer>
          <button type="button" onClick={onClose}>
            {t('Cancel')}
          </button>
          <button
            type="button"
            className="primary"
            disabled={!count || settling}
            aria-busy={starting}
            onClick={() => void submit()}
          >
            {t('Clean up')}
          </button>
        </footer>
      </section>
    </div>,
    document.body
  );
}
