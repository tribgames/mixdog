// Tells whoever fits text to its room that the type it is drawn in changed: the user's fonts and sizes, written on the root
// (font-settings.ts, chat-text-size-preference.ts), or a face that landed. A size observer on the text itself would be told
// at a depth whose own refit it could no longer be told of (`ResizeObserver` loops).
const TYPE = /^--mx-(?:font|(?:ui|code|chat)-scale)/;

const listeners = new Set<() => void>();
let written = '';
let root: MutationObserver | undefined;

function writtenType(): string {
  const { style, dataset } = document.documentElement;
  const names = Array.from(style).filter((name) => TYPE.test(name));
  return JSON.stringify([...names.map((name) => [name, style.getPropertyValue(name)]), dataset.mixdogMonoLigatures]);
}

function tell(): void {
  for (const listener of [...listeners]) listener();
}

function onRootChanged(): void {
  const now = writtenType();
  if (now === written) return;
  written = now;
  tell();
}

export function onTypeChange(listener: () => void): () => void {
  if (listeners.size === 0) {
    written = writtenType();
    root ??= new MutationObserver(onRootChanged);
    root.observe(document.documentElement, { attributeFilter: ['style', 'data-mixdog-mono-ligatures'] });
    document.fonts?.addEventListener?.('loadingdone', tell);
  }
  listeners.add(listener);
  return () => {
    if (!listeners.delete(listener) || listeners.size > 0) return;
    root?.disconnect();
    document.fonts?.removeEventListener?.('loadingdone', tell);
  };
}
