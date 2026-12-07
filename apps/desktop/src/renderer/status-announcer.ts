// One polite status region for the whole window, made on the first announcement. A control's passing result
// ("Copied") is said from here, so rows and buttons carry no live region at rest.
let region: HTMLElement | null = null;

function statusRegion(): HTMLElement {
  if (region?.isConnected) return region;
  region = document.createElement('div');
  region.className = 'sr-only';
  region.setAttribute('role', 'status');
  region.setAttribute('aria-live', 'polite');
  region.setAttribute('aria-atomic', 'true');
  document.body.append(region);
  return region;
}

export function announceStatus(text: string): void {
  const live = statusRegion();
  if (live.textContent !== text) {
    live.textContent = text;
    return;
  }
  // Unchanged words are not announced again: the region empties, and they land on the next frame.
  live.textContent = '';
  window.requestAnimationFrame(() => {
    live.textContent = text;
  });
}
