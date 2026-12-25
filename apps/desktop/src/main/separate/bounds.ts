// The size and place of separate windows: one record per kind of part, in the profile. Settings have none.
import { readFileSync } from 'node:fs';
import type { Rectangle } from 'electron';

import { writeJsonAtomicAsync } from '../../../../../src/runtime/shared/atomic-file.mjs';
import type { SeparateKind, SeparateSize } from '../../shared/separate-window';
import { clampBoundsToWorkArea } from '../window-state';

export const SEPARATE_SIZES: Record<SeparateKind, { min: SeparateSize; open: SeparateSize }> = {
  conversation: { min: { width: 400, height: 400 }, open: { width: 720, height: 680 } },
  visualize: { min: { width: 368, height: 360 }, open: { width: 640, height: 600 } },
  browser: { min: { width: 388, height: 400 }, open: { width: 800, height: 640 } },
  terminal: { min: { width: 368, height: 280 }, open: { width: 720, height: 480 } },
  studio: { min: { width: 680, height: 520 }, open: { width: 920, height: 680 } },
  // The dialog's 980 x 760 and the window's own band and edge around it.
  settings: { min: { width: 768, height: 520 }, open: { width: 984, height: 797 } },
};

export interface SeparateScreens {
  /** The work area of the display that holds most of these bounds. */
  workAreaFor(bounds: Rectangle): Rectangle;
}

const isRectangle = (value: unknown): value is Rectangle =>
  Boolean(value) &&
  (['x', 'y', 'width', 'height'] as const).every((side) => Number.isInteger((value as Rectangle)[side]));

export interface SeparateBounds {
  /** Where a kind last stood. */
  last(kind: SeparateKind): Rectangle | undefined;
  remember(kind: SeparateKind, bounds: Rectangle): void;
  flush(): Promise<void>;
}

export function createSeparateBounds(
  filePath: string,
  onFailure: (stage: 'read' | 'write', error: unknown) => void
): SeparateBounds {
  let records: Partial<Record<SeparateKind, Rectangle>> | null = null;
  let writes = Promise.resolve();
  const read = (): Partial<Record<SeparateKind, Rectangle>> => {
    if (records) return records;
    records = {};
    try {
      const stored = JSON.parse(readFileSync(filePath, 'utf8')) as Record<string, unknown>;
      for (const kind of Object.keys(SEPARATE_SIZES) as SeparateKind[]) {
        const bounds = stored?.[kind];
        if (kind !== 'settings' && isRectangle(bounds)) records[kind] = bounds;
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') onFailure('read', error);
    }
    return records;
  };
  return {
    last: (kind) => read()[kind],
    remember(kind, bounds) {
      if (kind === 'settings') return;
      const { x, y, width, height } = bounds;
      const had = read()[kind];
      if (had && had.x === x && had.y === y && had.width === width && had.height === height) return;
      records = { ...records, [kind]: { x, y, width, height } };
      const next = records;
      writes = writes.then(async () => {
        try {
          await writeJsonAtomicAsync(filePath, next, { compact: true });
        } catch (error) {
          onFailure('write', error);
        }
      });
    },
    flush: () => writes,
  };
}

function clamped(kind: SeparateKind, bounds: Rectangle, screens: SeparateScreens): Rectangle {
  const { min } = SEPARATE_SIZES[kind];
  return clampBoundsToWorkArea(bounds, screens.workAreaFor(bounds), min.width, min.height) as Rectangle;
}

/** Where a window opens that no pointer holds. Settings: centred on the main window. The others: where their kind last
 *  stood, else at the right of the main window, half over its edge, each further one a step on. */
export function openingBounds(
  kind: SeparateKind,
  { main, last, open }: { main: Rectangle; last: Rectangle | undefined; open: number },
  screens: SeparateScreens
): Rectangle {
  if (kind !== 'settings' && last) return clamped(kind, last, screens);
  const area = screens.workAreaFor(main);
  const size = {
    width: Math.min(SEPARATE_SIZES[kind].open.width, area.width),
    height: Math.min(SEPARATE_SIZES[kind].open.height, area.height),
  };
  if (kind === 'settings') {
    const x = Math.round(main.x + (main.width - size.width) / 2);
    const y = Math.round(main.y + (main.height - size.height) / 2);
    return clampBoundsToWorkArea({ x, y, ...size }, area, 0, 0) as Rectangle;
  }
  const step = open * 28;
  const x = Math.round(main.x + main.width - size.width / 2) + step;
  return clampBoundsToWorkArea({ x, y: main.y + 40 + step, ...size }, area, 0, 0) as Rectangle;
}

/** The size of a window taken out by the pointer: what was asked for, else its kind's last, else its first. */
export function carriedSize(kind: SeparateKind, asked: SeparateSize | undefined, last: Rectangle | undefined) {
  const { min, open } = SEPARATE_SIZES[kind];
  const size = asked ?? last ?? open;
  return {
    width: Math.max(min.width, Math.round(size.width)),
    height: Math.max(min.height, Math.round(size.height)),
  };
}

/** Where a window rests once it is let go: enough of its title bar stays on a screen to take hold of. */
export function restingBounds(bounds: Rectangle, screens: SeparateScreens): Rectangle {
  const area = screens.workAreaFor(bounds);
  return {
    ...bounds,
    x: Math.min(Math.max(bounds.x, area.x + 240 - bounds.width), area.x + area.width - 24),
    y: Math.min(Math.max(bounds.y, area.y), area.y + area.height - 48),
  };
}
