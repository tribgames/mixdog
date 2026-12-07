let fallbackSeq = 0;

export function createVoiceTakeId(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  fallbackSeq += 1;
  return `voice-take-${Date.now()}-${fallbackSeq}`;
}

/** Ensures a `transcribeAudio` call carries a client-supplied `takeId` on `args[0]` and returns it for matching cancel. */
export function withVoiceTakeId(args: unknown[] | undefined): { args: unknown[] | undefined; takeId?: string } {
  const input = args?.[0];
  if (!input || typeof input !== 'object' || Array.isArray(input)) return { args };
  const existing = (input as { takeId?: unknown }).takeId;
  if (typeof existing === 'string' && existing.trim()) {
    return { args, takeId: existing.trim() };
  }
  const takeId = createVoiceTakeId();
  return { args: [{ ...(input as Record<string, unknown>), takeId }, ...(args?.slice(1) ?? [])], takeId };
}
