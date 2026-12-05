import { useEffect, useState } from 'react';

import { currentStepFunPeakStatus, type StepFunPeakStatus } from '../shared/stepfun-peak';
import { t } from './i18n';
import { quotaResetLabel } from './quota-continue';

export function PeakBadge({
  status,
  className = '',
  activeOnly = false,
}: {
  status: StepFunPeakStatus;
  className?: string;
  activeOnly?: boolean;
}) {
  const [, setClockTick] = useState(0);
  const endsAt = status.eligible && status.active ? status.endsAt : null;
  useEffect(() => {
    if (endsAt === null) return undefined;
    const timer = window.setTimeout(() => setClockTick((tick) => tick + 1), Math.max(0, endsAt - Date.now()));
    return () => window.clearTimeout(timer);
  }, [endsAt]);
  const current = currentStepFunPeakStatus(status);
  if (!current.eligible || (activeOnly && !current.active)) return null;
  const activeEndsAt = current.active ? current.endsAt : null;
  const text = activeEndsAt !== null
    ? t('Peak 2x active until {{time}}', { time: quotaResetLabel(activeEndsAt) })
    : t('Peak 2x');
  return (
    <span className={`model-peak-badge ${className}`.trim()} title={t('This model uses 2x credits during peak hours.')}>
      {text}
    </span>
  );
}
