/** The model trigger a route label stands in for: the one beside it, in its place of the composer. None once the zone
 *  has folded that one away, or while it leads to the providers and has no menu; the label then opens its own. */
export function routeMenuTrigger(label: Element): HTMLElement | null {
  const trigger = label.closest('.composer-place')?.querySelector<HTMLElement>('.model-trigger') ?? null;
  return !trigger?.hasAttribute('aria-haspopup') || trigger.closest('[data-folded]') ? null : trigger;
}
