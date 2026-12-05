export type StepFunPeakStatus = {
  eligible: boolean;
  active: boolean;
  endsAt: number | null;
  nextStartAt: number;
};

export type StepFunPeakAlternate = {
  provider: string;
  model: string;
  effort?: string;
};

export type StepFunPeakPolicy =
  | { mode: 'off' }
  | { mode: 'pause' }
  | { mode: 'switch'; alternate: StepFunPeakAlternate };

export const STEPFUN_PEAK_MODELS = new Set(['step-5', 'step-5-preview']);

function plainRecord(value: unknown): Record<string, unknown> | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const prototype = Object.getPrototypeOf(value);
  return prototype === Object.prototype || prototype === null ? (value as Record<string, unknown>) : null;
}

function timestamp(value: unknown): value is number {
  return typeof value === 'number' && Number.isFinite(value) && value > 0;
}

export function currentStepFunPeakStatus(status: StepFunPeakStatus, now = Date.now()): StepFunPeakStatus {
  if (!status.active || status.endsAt === null || status.endsAt <= now) {
    return { ...status, active: false, endsAt: null };
  }
  return status;
}

export function normalizedStepFunPeakStatus(value: unknown): StepFunPeakStatus | null {
  const status = plainRecord(value);
  if (!status || typeof status.eligible !== 'boolean' || typeof status.active !== 'boolean') return null;
  if (status.endsAt !== null && !timestamp(status.endsAt)) return null;
  if (!timestamp(status.nextStartAt)) return null;
  if (status.active && status.endsAt === null) return null;
  if (!status.active && status.endsAt !== null) return null;
  return {
    eligible: status.eligible,
    active: status.active,
    endsAt: status.endsAt,
    nextStartAt: status.nextStartAt,
  };
}

function boundedString(value: unknown, maximum: number): string | null {
  if (typeof value !== 'string') return null;
  const trimmed = value.trim();
  return trimmed && trimmed.length <= maximum ? trimmed : null;
}

export function normalizedStepFunPeakPolicy(value: unknown): StepFunPeakPolicy | null {
  const policy = plainRecord(value);
  if (!policy || Object.keys(policy).some((key) => key !== 'mode' && key !== 'alternate')) return null;
  const mode = policy.mode;
  if (mode !== 'off' && mode !== 'pause' && mode !== 'switch') return null;
  if (mode !== 'switch') return Object.hasOwn(policy, 'alternate') ? null : { mode };
  const alternate = plainRecord(policy.alternate);
  if (!alternate || Object.keys(alternate).some((key) => !['provider', 'model', 'effort'].includes(key))) return null;
  const provider = boundedString(alternate.provider, 128);
  const model = boundedString(alternate.model, 300);
  if (!provider || !model || (provider === 'stepfun' && STEPFUN_PEAK_MODELS.has(model))) return null;
  if (!Object.hasOwn(alternate, 'effort')) return { mode, alternate: { provider, model } };
  const effort = boundedString(alternate.effort, 64);
  return effort ? { mode, alternate: { provider, model, effort } } : null;
}
