/** The model trigger a route label stands in for: the one beside it, in its place of the composer. None once the zone
 *  has folded that one away; the label then opens its own menu. */
export function routeMenuTrigger(label: Element): HTMLElement | null {
  const trigger = label.closest('.composer-place')?.querySelector<HTMLElement>('.model-trigger') ?? null;
  return trigger?.closest('[data-folded]') ? null : trigger;
}
