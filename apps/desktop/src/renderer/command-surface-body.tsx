import type { DesktopCapability, DesktopModelSelection } from '../shared/contract';
import type { SurfaceApi } from './command-surface-cache';
import { commandSurfaceDisplaySnapshot, type FramedSurface } from './command-surface-state';
import { ContextBody } from './ContextBody';
import { UsageSurfaceBody } from './UsageSurface';
import type { UsageSurfaceMode } from './usage-surface-mode';
import { InheritBody } from './command-surface-inherit';

type SurfaceRun = (capability: DesktopCapability, args?: unknown[]) => Promise<unknown>;

export function SurfaceBody({
  surface,
  data,
  snapshot,
  sessionId,
  onInherit,
  onClose,
  loading,
  request,
  api,
  usageMode = 'tokens',
}: {
  surface: FramedSurface;
  data: Record<string, unknown>;
  snapshot?: unknown;
  sessionId?: string;
  onInherit?: (sourceSessionId: string, route: DesktopModelSelection, options?: { compact: boolean }) => Promise<void>;
  onClose?: () => void;
  loading?: boolean;
  request: SurfaceRun;
  api: SurfaceApi;
  /** Which question the usage dialog shows (its header tabs choose). */
  usageMode?: UsageSurfaceMode;
}) {
  if (surface === 'context') {
    return (
      <ContextBody
        status={data.contextStatus}
        snapshot={commandSurfaceDisplaySnapshot(data, snapshot)}
        sessionUsage={data.getSessionUsage}
        request={request}
        loading={loading}
        readingInHeader
      />
    );
  }
  if (surface === 'stats') {
    return (
      <UsageSurfaceBody data={data} request={request} api={api} loading={loading} mode={usageMode} onClose={onClose} />
    );
  }
  return (
    <InheritBody
      snapshot={commandSurfaceDisplaySnapshot(data, snapshot)}
      sessionId={sessionId ?? ''}
      loading={loading}
      onInherit={onInherit}
      onClose={onClose}
    />
  );
}
