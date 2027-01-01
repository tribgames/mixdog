import { Clock, SatelliteDish } from 'lucide-react';

export function RoutineGlyph({ kind }: { kind: 'schedule' | 'webhook' }) {
  const Icon = kind === 'webhook' ? SatelliteDish : Clock;
  return <Icon size={12} aria-hidden="true" />;
}
