// Lightweight bridge so the root shortcut listener can check whether Monaco
// is waiting for the next key of a chord (e.g. Ctrl+K, Ctrl+0) without eagerly
// importing the Monaco bundle.

let monacoChordProbe: (() => boolean) | null = null;

export function registerMonacoChordProbe(probe: (() => boolean) | null): () => void {
  monacoChordProbe = probe;
  return () => {
    if (monacoChordProbe === probe) monacoChordProbe = null;
  };
}

export function isMonacoChordPending(): boolean {
  try {
    return Boolean(monacoChordProbe?.());
  } catch {
    return false;
  }
}
