import type { SeparateHandover, SeparateKind, SeparatePart } from '../../shared/separate-window';
import type { SeparateSurface } from './surface';

type LoadSurface = () => Promise<Record<string, unknown>>;

/** Each `<kind>-surface.tsx` beside this file is that kind's surface. */
const found = import.meta.env ? import.meta.glob<Record<string, unknown>>('./*-surface.tsx') : {};

const surfaces = new Map<SeparateKind, LoadSurface>(
  Object.entries(found).map(([path, load]) => [path.slice(2, -'-surface.tsx'.length) as SeparateKind, load])
);

export function registerSeparateSurface(kind: SeparateKind, load: LoadSurface): () => void {
  surfaces.set(kind, load);
  return () => {
    surfaces.delete(kind);
  };
}

/** Whether this window can put a part of this kind in a window of its own. */
export function canSeparate(kind: SeparateKind): boolean {
  const separate = typeof window === 'undefined' ? undefined : window.mixdogDesktop?.separate;
  return Boolean(separate && !separate.self && surfaces.has(kind));
}

export async function loadSeparateSurface(kind: SeparateKind): Promise<SeparateSurface | null> {
  const loaded = await surfaces.get(kind)?.();
  const surface = Object.values(loaded ?? {}).find((value) => (value as SeparateSurface | null)?.kind === kind);
  return (surface as SeparateSurface | undefined) ?? null;
}

/** What `part` holds that its window cannot read by itself; nothing where that cannot be told. */
export async function collectPart(part: SeparatePart): Promise<SeparateHandover> {
  try {
    return (await (await loadSeparateSurface(part.kind))?.collect(part)) ?? {};
  } catch {
    return {};
  }
}

export async function restorePart(part: SeparatePart, handover: SeparateHandover): Promise<void> {
  try {
    (await loadSeparateSurface(part.kind))?.restore(part, handover);
  } catch {
    // The part is shown all the same, as the core has it.
  }
}
