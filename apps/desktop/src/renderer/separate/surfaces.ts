import type { SeparateKind, SeparatePart } from '../../shared/separate-window';
import type { SeparateSurface } from './surface';

type LoadSurface = () => Promise<SeparateSurface>;

const as = <P extends SeparatePart>(surface: SeparateSurface<P>): SeparateSurface =>
  surface as unknown as SeparateSurface;

/** The parts that can stand in a window of their own. A kind that is not here cannot be taken out. */
const SURFACES: Partial<Record<SeparateKind, LoadSurface>> = {
  settings: () => import('./settings-surface').then((module) => as(module.settingsSurface)),
  conversation: () => import('./conversation-surface').then((module) => as(module.separateSurface)),
  browser: () => import('./browser-surface').then((module) => as(module.browserSurface)),
  studio: () => import('./studio-surface').then((module) => as(module.studioSurface)),
  terminal: () => import('./terminal-surface').then((module) => as(module.terminalSurface)),
  visualize: () => import('./visualize-surface').then((module) => as(module.visualizeSurface)),
};

/** Test seam: `load` stands for the surface of `kind`, null for a kind that has none, until the answer is called. */
export function standInSurface(kind: SeparateKind, load: LoadSurface | null): () => void {
  const own = SURFACES[kind];
  SURFACES[kind] = load ?? undefined;
  loaded.delete(kind);
  return () => {
    SURFACES[kind] = own;
    loaded.delete(kind);
  };
}

/** Whether this window can put a part of this kind in a window of its own. */
export function canSeparate(kind: SeparateKind): boolean {
  const separate = typeof window === 'undefined' ? undefined : window.mixdogDesktop?.separate;
  return Boolean(separate && !separate.self && SURFACES[kind]);
}

/** The part as both windows use it, loaded with the first of them that asks; null for a kind that has none. */
export function loadSeparateSurface(kind: SeparateKind): Promise<SeparateSurface> | null {
  const load = SURFACES[kind];
  return (
    load?.().then((surface) => {
      if (SURFACES[kind] === load) loaded.set(kind, surface);
      return surface;
    }) ?? null
  );
}

const loaded = new Map<SeparateKind, SeparateSurface>();
/** The part, once it is loaded. */
export const separateSurfaceNow = (kind: SeparateKind): SeparateSurface | undefined => loaded.get(kind);
