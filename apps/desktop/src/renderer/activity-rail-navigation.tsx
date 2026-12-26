import { ChartColumn, MoreHorizontal } from 'lucide-react';
import { useCallback, useRef, useState, type DragEvent, type KeyboardEvent } from 'react';
import { ScmContextMenu } from './ScmContextMenu';
import { t } from './i18n';
import { openSharedStats } from './shared-stats-window';
import { holdSideView } from './side-view-drag';
import { useStatsEntry } from './stats/use-stats-entry';
import { useActivityRailPins } from './use-activity-rail-pins';
import {
  pinnedRailViews,
  workbenchSideBarDropTarget,
  type WorkbenchSideViewDescriptor,
  type WorkbenchSideViewId,
} from './workbench-side-view-layout';

const PIN_DRAG_MIME = 'application/x-mixdog-activity-rail-pin';

/** The pins with `source` moved before or after `target`, or null when that changes nothing. */
function movedPins(
  pins: readonly string[],
  source: WorkbenchSideViewId,
  target: { root: WorkbenchSideViewId; placement: 'before' | 'after' }
): string[] | null {
  if (source === target.root || !pins.includes(source)) return null;
  const next = pins.filter((pin) => pin !== source);
  const index = next.indexOf(target.root) + (target.placement === 'after' ? 1 : 0);
  next.splice(index, 0, source);
  return next.some((pin, at) => pin !== pins[at]) ? next : null;
}

/** Drag-to-reorder of the rail's pinned destinations: the drop mark follows the pointer, a drop saves the new order. */
function usePinReorder(pins: readonly string[], savePins: (pins: string[]) => void) {
  const [drop, setDrop] = useState<ReturnType<typeof workbenchSideBarDropTarget>>(null);
  const [source, setSource] = useState<WorkbenchSideViewId | null>(null);
  const draggingPin = useRef<WorkbenchSideViewId | null>(null);
  const targetAt = (bar: HTMLElement, clientY: number) =>
    workbenchSideBarDropTarget(
      [...bar.querySelectorAll<HTMLButtonElement>(':scope > button[data-side-view]')].map((button) => {
        const bounds = button.getBoundingClientRect();
        return { root: button.dataset.sideView as WorkbenchSideViewId, start: bounds.top, end: bounds.bottom };
      }),
      clientY,
      drop
    );
  const railDropProps = {
    onDragOver(event: React.DragEvent<HTMLElement>) {
      const held = draggingPin.current;
      if (!held || !Array.from(event.dataTransfer.types).includes(PIN_DRAG_MIME)) return;
      const target = targetAt(event.currentTarget, event.clientY);
      setDrop(target);
      // Where the pins would keep their order the rail refuses the drop: no line, the no-drop cursor.
      if (!target || !movedPins(pins, held, target)) {
        event.dataTransfer.dropEffect = 'none';
        return;
      }
      event.preventDefault();
      event.dataTransfer.dropEffect = 'move';
    },
    onDragLeave(event: React.DragEvent<HTMLElement>) {
      if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setDrop(null);
    },
    onDrop(event: React.DragEvent<HTMLElement>) {
      const held = draggingPin.current;
      if (!held || !Array.from(event.dataTransfer.types).includes(PIN_DRAG_MIME)) return;
      event.preventDefault();
      const target = targetAt(event.currentTarget, event.clientY);
      draggingPin.current = null;
      setDrop(null);
      setSource(null);
      const next = target && movedPins(pins, held, target);
      if (next) savePins(next);
    },
  };
  const pinDragProps = (id: WorkbenchSideViewId, shown: readonly WorkbenchSideViewId[]) => ({
    draggable: true,
    'data-drag-handle': '',
    'data-reordering': source === id ? 'true' : undefined,
    'aria-keyshortcuts': 'Alt+ArrowUp Alt+ArrowDown',
    onDragStart(event: DragEvent<HTMLButtonElement>) {
      draggingPin.current = id;
      event.dataTransfer.setData(PIN_DRAG_MIME, id);
      holdSideView(event.nativeEvent, { id, by: 'icon', picture: event.currentTarget });
      setSource(id);
    },
    onDragEnd() {
      draggingPin.current = null;
      setDrop(null);
      setSource(null);
    },
    onKeyDown(event: KeyboardEvent<HTMLButtonElement>) {
      if (!event.altKey || (event.key !== 'ArrowUp' && event.key !== 'ArrowDown')) return;
      const down = event.key === 'ArrowDown';
      const neighbour = shown[shown.indexOf(id) + (down ? 1 : -1)];
      const next = neighbour && movedPins(pins, id, { root: neighbour, placement: down ? 'after' : 'before' });
      if (!next) return;
      event.preventDefault();
      const button = event.currentTarget;
      savePins(next);
      // The icon moved in the document, which drops focus: it keeps it.
      requestAnimationFrame(() => button.focus());
    },
  });
  const shownDrop = drop && source && movedPins(pins, source, drop) ? drop : null;
  return { drop: shownDrop, railDropProps, pinDragProps };
}

/** Destinations open independently of their pins; new pins append above More. */
export function ActivityRailNavigation({
  entries,
  activeIds,
  onSelect,
}: {
  entries: readonly WorkbenchSideViewDescriptor[];
  /** The views on screen: a group's stand together. */
  activeIds: readonly WorkbenchSideViewId[];
  onSelect(id: WorkbenchSideViewId): void;
}) {
  const { pins, savePins } = useActivityRailPins();
  const [point, setPoint] = useState<{ x: number; y: number } | null>(null);
  const { drop, railDropProps, pinDragProps } = usePinReorder(pins, savePins);
  const moreRef = useRef<HTMLButtonElement>(null);
  const statsOffered = useStatsEntry();
  const close = useCallback(() => setPoint(null), []);
  const togglePin = (id: WorkbenchSideViewId) => {
    savePins(pins.includes(id) ? pins.filter((pin) => pin !== id) : [...pins, id]);
  };
  const descriptors = new Map(entries.map((entry) => [entry.id, entry]));
  const activeInMenu = activeIds.some((id) => descriptors.has(id) && !pins.includes(id));
  const shown = pinnedRailViews(
    pins,
    entries.map((entry) => entry.id)
  );
  return (
    <div className="workbench-side-icon-bar is-vertical activity-rail-navigation" {...railDropProps}>
      {shown.map((id) => {
        const descriptor = descriptors.get(id);
        if (!descriptor) return null;
        const Icon = descriptor.icon;
        const active = activeIds.includes(descriptor.id);
        return (
          <button
            key={id}
            type="button"
            className={active ? 'active selected' : ''}
            data-side-view={id}
            aria-label={descriptor.label}
            aria-current={active ? 'page' : undefined}
            data-tooltip={descriptor.tooltip || descriptor.label}
            data-drop-position={drop?.root === id ? drop.placement : undefined}
            onPointerEnter={descriptor.onPrefetch}
            onFocus={descriptor.onPrefetch}
            onPointerDown={(event) => {
              if (event.button === 0) descriptor.onPrefetch?.();
            }}
            {...pinDragProps(descriptor.id, shown)}
            onClick={() => onSelect(descriptor.id)}
          >
            <Icon size={24} aria-hidden="true" />
          </button>
        );
      })}
      {statsOffered && (
        <button
          type="button"
          data-open-stats
          aria-label={t('Statistics')}
          aria-haspopup="dialog"
          data-tooltip={t('Statistics')}
          onClick={openSharedStats}
        >
          <ChartColumn size={24} aria-hidden="true" />
        </button>
      )}
      <button
        type="button"
        ref={moreRef}
        className={point || activeInMenu ? 'active selected' : ''}
        data-activity-more
        aria-label={t('More')}
        aria-haspopup="menu"
        aria-expanded={point !== null}
        aria-current={activeInMenu ? 'page' : undefined}
        data-tooltip={t('More')}
        onClick={(event) => {
          const bounds = event.currentTarget.getBoundingClientRect();
          setPoint((current) => (current ? null : { x: bounds.right + 4, y: bounds.top }));
        }}
      >
        <MoreHorizontal size={24} aria-hidden="true" />
      </button>
      <ScmContextMenu
        anchorRef={moreRef}
        onClose={close}
        state={
          point && {
            ...point,
            label: t('Sidebar'),
            items: entries.map((entry) => {
              const Icon = entry.icon;
              return {
                id: entry.id,
                label: entry.tooltip || entry.label,
                icon: <Icon size={16} aria-hidden="true" />,
                active: activeIds.includes(entry.id),
                pinned: pins.includes(entry.id),
                onSelect: () => onSelect(entry.id),
                onPrefetch: entry.onPrefetch,
                onTogglePin: () => togglePin(entry.id),
              };
            }),
          }
        }
      />
    </div>
  );
}
