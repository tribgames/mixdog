import type { SeparateHandover, SeparatePart } from '../../shared/separate-window';
import { collectPanels, panelsIn } from './conversation-panels';
import type { SeparateReturn } from './surface';
import { loadSeparateSurface } from './surfaces';

/** What `part` holds that its window cannot read by itself; nothing where that cannot be told. */
export async function collectPart(part: SeparatePart): Promise<SeparateHandover> {
  const [handover, panels] = await Promise.all([
    collectOne(part),
    part.kind === 'conversation' ? collectPanels(part.sessionId, collectOne) : null,
  ]);
  return panels ? { ...handover, panels } : handover;
}

async function collectOne(part: SeparatePart): Promise<SeparateHandover> {
  try {
    return (await (await loadSeparateSurface(part.kind))?.collect(part)) ?? {};
  } catch {
    return {};
  }
}

/** `along` are the panels that left with a conversation: one that does not come back with it is this window's as well. */
export async function restorePart(
  part: SeparatePart,
  handover: SeparateHandover,
  along: readonly SeparatePart[] = [],
  how: SeparateReturn = 'shown'
): Promise<void> {
  const held = part.kind === 'conversation' ? (panelsIn(handover)?.held ?? []) : [];
  const beside = how === 'shown' ? how : 'along';
  await Promise.all([
    restoreOne(part, handover, how),
    ...held.map((panel) => restoreOne(panel.part, panel.handover, beside)),
    ...along
      .filter(({ kind }) => !held.some((panel) => panel.part.kind === kind))
      .map((panel) => restoreOne(panel, {}, beside)),
  ]);
}

async function restoreOne(part: SeparatePart, handover: SeparateHandover, how: SeparateReturn): Promise<void> {
  try {
    (await loadSeparateSurface(part.kind))?.restore(part, handover, how);
  } catch {
    // The part is shown all the same, as the core has it.
  }
}
