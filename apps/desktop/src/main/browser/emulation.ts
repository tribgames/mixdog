import type { WebContents } from 'electron';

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
  applyViewportOverride,
  type BrowserDeviceMetrics,
  resetEmulation,
  screenOrientation,
} from './emulation-overrides';
import { validateEmulationCommand } from './emulation-validation';

interface BrowserEmulationHost {
  cdp: BrowserCdpPort;
  /** An override changes the page, so refs taken before it are no longer safe. */
  invalidateInteractionState(guest: WebContents): void;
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
    const finishViewportChange = command.reset || validated.hasViewport ? host.beginViewportChange?.(guest) : undefined;
    try {
      const applied: string[] = [];
      if (command.reset) {
        await resetEmulation(cdp, guest, signal);
        retainedOverrides.delete(guest);
        baseMetrics.delete(guest);
        applied.push('reset');
      }
      if (validated.hasViewport) {
        const { label, viewport, metrics } = await applyViewportOverride(cdp, guest, command, signal);
        baseMetrics.set(guest, metrics);
        applied.push(label);
        onViewportChanged?.(guest, viewport);
      } else if (command.reset) {
        onViewportChanged?.(guest, null);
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
    try {
      const viewport = await run();
      onViewportChanged?.(guest, viewport);
      invalidateInteractionState(guest);
    } finally {
      finish?.();
    }
  }

  async function fitMetrics(
    guest: WebContents,
    viewport: { width: number; height: number; deviceScaleFactor: number }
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
      return { width: viewport.width, height: viewport.height };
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

  return { applyEmulation, configureEmulation, fitMetrics, unfitMetrics };
}
