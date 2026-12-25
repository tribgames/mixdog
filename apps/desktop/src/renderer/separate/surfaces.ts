import type { SeparateKind, SeparatePart } from '../../shared/separate-window';
import type { SeparateSurface } from './surface';

const as = <P extends SeparatePart>(surface: SeparateSurface<P>): SeparateSurface =>
  surface as unknown as SeparateSurface;

/** The parts that can stand in a window of their own. A kind that is not here cannot be taken out. */
const SURFACES: Readonly<Partial<Record<SeparateKind, () => Promise<SeparateSurface>>>> = {
  settings: () => import('./settings-surface').then((module) => as(module.settingsSurface)),
};

/** Whether this window can put a part of this kind in a window of its own. */
export function canSeparate(kind: SeparateKind): boolean {
  const separate = window.mixdogDesktop?.separate;
  return Boolean(separate && !separate.self && SURFACES[kind]);
}

/** The part as both windows use it, loaded with the first of them that asks; null for a kind that has none. */
export function loadSeparateSurface(kind: SeparateKind): Promise<SeparateSurface> | null {
  return SURFACES[kind]?.() ?? null;
}
