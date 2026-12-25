import type { SeparateSelf } from '../../shared/separate-window';

/** This window, when it shows one part of the app; null in the main window. */
export const separateSelf = (): SeparateSelf | null =>
  (typeof window === 'undefined' ? undefined : window.mixdogDesktop?.separate?.self) ?? null;
