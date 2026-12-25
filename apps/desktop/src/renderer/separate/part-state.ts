import type { SeparateHandover, SeparatePart } from '../../shared/separate-window';
import { loadSeparateSurface } from './surfaces';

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
