import type { WebContents } from 'electron';

import type { DesktopBrowserGuestViewportChange } from '../../shared/contract';
import type { BrowserCdpPort } from './cdp';
import {
  type BrowserCommand,
  type BrowserCommandResult,
  type BrowserSnapshotResultOptions,
  CDP_ANSWERED_LATE,
} from './host-types';
import {
  applyContextOverrides,
  applyIdentityOverrides,
  applyPreferenceOverrides,
  type BrowserDeviceMetrics,
  resetEmulation,
  screenOrientation,
  viewportOverride,
} from './emulation-overrides';
import { validateEmulationCommand } from './emulation-validation';

interface BrowserEmulationHost {
  cdp: BrowserCdpPort;
  /** An override changes the page, so refs taken before it are no longer safe. */
  invalidateInteractionState(guest: WebContents): void;
  /** An emulate command's own metrics are about to be sent. */
  onOwnMetrics?(guest: WebContents): void;
  /** An emulate command cleared the metrics, a phone's fit among them. */
  onMetricsCleared?(guest: WebContents): Promise<void>;
  /** Hold presentation until the complete metrics override has settled. */
  beginViewportChange?(guest: WebContents): () => void;
  /** Device metrics were set (size) or cleared (null) on this guest. The pane
   *  that shows it mirrors the size as a centered device frame. */
  onViewportChanged?(guest: WebContents, viewport: { width: number; height: number } | null): void;
  snapshotResult(
    guest: WebContents,
    command: BrowserCommand,
    signal?: AbortSignal,
    options?: BrowserSnapshotResultOptions
  ): Promise<BrowserCommandResult>;
}

/** Tells the pane the size to frame a page at. Only the selected page, a selected popup included, may reframe the pane; but the
 *  pane keeps the frame it was told for a page, so it is told of that page's changes also when another one is selected by then. */
export function createPaneFrames(host: {
  sessions: {
    sessionIdForGuest(guest: WebContents): string | null | undefined;
    currentGuest(sessionId: string): WebContents | null | undefined;
  };
  send(change: DesktopBrowserGuestViewportChange): void;
}): NonNullable<BrowserEmulationHost['onViewportChanged']> {
  const framed = new WeakSet<WebContents>();
  return (guest, viewport) => {
    const sessionId = host.sessions.sessionIdForGuest(guest);
    if (!sessionId || (host.sessions.currentGuest(sessionId) !== guest && !framed.has(guest))) return;
    if (viewport) framed.add(guest);
    else framed.delete(guest);
    host.send({ sessionId, webContentsId: guest.id, viewport });
  };
}

export function createBrowserEmulation(host: BrowserEmulationHost) {
  const { cdp, invalidateInteractionState, snapshotResult, onViewportChanged } = host;
  const overrideGroups = [
    ['userAgent', 'locale'],
    ['colorScheme', 'reducedMotion'],
  ] as const;
  const retainedOverrides = new WeakMap<WebContents, Partial<BrowserCommand>>();
  /** The device metrics an emulate command last left on each guest (absent:
   *  none) — what a phone's fit lays over and gives back. */
  const baseMetrics = new WeakMap<WebContents, BrowserDeviceMetrics>();
  /** Guests a phone's fit currently lays out. */
  const fitted = new WeakSet<WebContents>();
  /** The newest change of each guest's metrics. */
  const newestChange = new WeakMap<WebContents, object>();

  /** Reports the size of a metrics change that begins now, unless another began before the page answered. */
  function viewportReport(guest: WebContents) {
    const change = {};
    newestChange.set(guest, change);
    return (viewport: { width: number; height: number } | null): void => {
      if (newestChange.get(guest) === change) onViewportChanged?.(guest, viewport);
    };
  }

  async function configureEmulation(
    guest: WebContents,
    command: BrowserCommand,
    signal?: AbortSignal
  ): Promise<string[]> {
    const validated = validateEmulationCommand(command);
    const previous = command.reset ? {} : retainedOverrides.get(guest) || {};
    const effective = { ...command };
    // CDP replaces these groups as a whole, while the public command changes
    // only the supplied switches. Preserve their previously applied siblings.
    for (const group of overrideGroups) {
      if (!group.some((key) => command[key] !== undefined)) continue;
      for (const key of group) {
        if (effective[key] === undefined && previous[key] !== undefined) {
          Object.assign(effective, { [key]: previous[key] });
        }
      }
    }
    const changesViewport = command.reset || validated.hasViewport;
    const finishViewportChange = changesViewport ? host.beginViewportChange?.(guest) : undefined;
    let report: ReturnType<typeof viewportReport> | undefined;
    /** Only from here on: a command held behind one the page is stuck in is sent later than a fit begun meanwhile, and one
     *  that is given up is not sent at all. */
    const metricsSent = (metrics?: BrowserDeviceMetrics) => {
      if (metrics) baseMetrics.set(guest, metrics);
      else baseMetrics.delete(guest);
      report = viewportReport(guest);
      if (metrics) host.onOwnMetrics?.(guest);
    };
    try {
      const applied: string[] = [];
      if (command.reset) {
        await resetEmulation(cdp, guest, signal, metricsSent);
        retainedOverrides.delete(guest);
        applied.push('reset');
      }
      if (validated.hasViewport) {
        const { label, viewport, metrics } = viewportOverride(command);
        await cdp.call(guest, 'Emulation.setDeviceMetricsOverride', metrics, signal, {
          beforeDispatch: () => metricsSent(metrics),
        });
        applied.push(label);
        report?.(viewport);
      } else if (command.reset) {
        report?.(null);
        await host.onMetricsCleared?.(guest);
      }
      applied.push(...(await applyIdentityOverrides(cdp, guest, effective, signal)));
      applied.push(...(await applyPreferenceOverrides(cdp, guest, effective, validated.networkProfile, signal)));
      applied.push(...(await applyContextOverrides(cdp, guest, command, signal)));
      if (!applied.length) {
        throw new Error(
          'emulate requires reset and/or a viewport, touch, userAgent, locale, timezone, media, CPU, network, geolocation, or headers setting'
        );
      }
      const retained = { ...previous };
      for (const key of overrideGroups.flat()) {
        if (effective[key] !== undefined) Object.assign(retained, { [key]: effective[key] });
      }
      retainedOverrides.set(guest, retained);
      invalidateInteractionState(guest);
      return applied;
    } finally {
      finishViewportChange?.();
    }
  }

  async function applyEmulation(
    guest: WebContents,
    command: BrowserCommand,
    signal?: AbortSignal,
    options: BrowserSnapshotResultOptions = {}
  ): Promise<BrowserCommandResult> {
    const applied = await configureEmulation(guest, command, signal);
    const snapshot = await snapshotResult(guest, command, signal, {
      ...options,
      settleAction: true,
    });
    return {
      ...snapshot,
      text: `Emulation configured: ${applied.join(', ')}\n\n${snapshot.text}`,
    };
  }

  /** Run one device-metrics change with presentation held, then report it. */
  async function changeMetrics(guest: WebContents, run: () => Promise<{ width: number; height: number } | null>) {
    const finish = host.beginViewportChange?.(guest);
    const report = viewportReport(guest);
    try {
      report(await run());
      invalidateInteractionState(guest);
    } finally {
      finish?.();
    }
  }

  async function fitMetrics(
    guest: WebContents,
    viewport: { width: number; height: number; deviceScaleFactor: number },
    frame: { width: number; height: number }
  ): Promise<void> {
    const base = baseMetrics.get(guest);
    const metrics: BrowserDeviceMetrics = {
      width: viewport.width,
      height: viewport.height,
      deviceScaleFactor: viewport.deviceScaleFactor,
      mobile: base?.mobile ?? false,
      screenWidth: viewport.width,
      screenHeight: viewport.height,
      screenOrientation: screenOrientation(viewport.width > viewport.height),
    };
    // In force once sent, however late the page answers: there are metrics to give back from now on.
    fitted.add(guest);
    await changeMetrics(guest, async () => {
      await cdp.call(guest, 'Emulation.setDeviceMetricsOverride', metrics, undefined, CDP_ANSWERED_LATE);
      return { width: frame.width, height: frame.height };
    });
  }

  /** The fit ended: the metrics an emulate command last set come back (an
   *  agent's change during the fit included), or none. */
  async function unfitMetrics(guest: WebContents): Promise<void> {
    if (!fitted.has(guest)) return;
    fitted.delete(guest);
    const base = baseMetrics.get(guest);
    await changeMetrics(guest, async () => {
      if (!base) {
        await cdp.call(guest, 'Emulation.clearDeviceMetricsOverride', {}, undefined, CDP_ANSWERED_LATE);
        return null;
      }
      await cdp.call(guest, 'Emulation.setDeviceMetricsOverride', base, undefined, CDP_ANSWERED_LATE);
      return { width: base.width, height: base.height };
    });
  }

  const mobile = (guest: WebContents): boolean => baseMetrics.get(guest)?.mobile ?? false;

  return { applyEmulation, configureEmulation, fitMetrics, unfitMetrics, mobile };
}
