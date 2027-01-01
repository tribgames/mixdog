import type { CommandSurface as CommandSurfaceName } from './slash-commands';
import { record } from './record-utils';

/** The surfaces that share the frame of CommandSurface.tsx; /doctor is a small dialog with a state of its own. */
export type FramedSurface = Exclude<CommandSurfaceName, 'doctor'>;

export function commandSurfaceSessionId(surface: FramedSurface, explicitSessionId: unknown, snapshot: unknown): string {
  if (surface !== 'context' && surface !== 'inherit') return '';
  return String(explicitSessionId || record(snapshot).sessionId || '').trim();
}

export function commandSurfaceCacheKey(surface: FramedSurface, sessionId: string): string {
  return surface === 'context' || surface === 'inherit' ? `${surface}:${sessionId}` : surface;
}

export function commandSurfaceDisplaySnapshot(data: Record<string, unknown>, fallback: unknown): unknown {
  return data.snapshot ?? fallback;
}
