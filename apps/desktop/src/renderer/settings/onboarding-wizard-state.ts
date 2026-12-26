// The onboarding wizard's (OnboardingWizard.tsx) capability runner, its
// provider/profile reads, and its modal keyboard and focus handling.
import { type RefObject, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';

import type {
  DesktopApi,
  DesktopCapability,
  DesktopCapabilityReadRequest,
  DesktopCapabilityReadResult,
} from '../../shared/contract';
import { waitForDesktopProviders } from '../desktop-provider-retry';
import { errorMessage } from '../editor-pane-session-errors';
import { caughtNotice, type ScreenNotice } from '../ErrorNotice';
import { t } from '../i18n';
import { record } from '../record-utils';
import { invalidateSidebarReferenceForMutation } from '../sidebar-reference-cache';
import type { RecordValue } from './capability-data';
import { FOCUSABLE_SELECTOR, openModal, portaledMenuOpen, topNestedDialog, trapTab } from './dialog-modality';
import { friendlyCapabilityError } from './remote-capability-guard';
import { invokeOrHeld, readOrHeld, sectionSourceOf } from '../section-capabilities';

async function readCapabilityBatch(
  api: DesktopApi,
  requests: DesktopCapabilityReadRequest[]
): Promise<DesktopCapabilityReadResult[]> {
  if (typeof api.readCapabilities === 'function') return readOrHeld(api, requests);
  return Promise.all(
    requests.map(async (request) => {
      try {
        const result = await invokeOrHeld(api, { capability: request.capability, args: request.args });
        return { ok: true as const, value: result?.value };
      } catch (reason) {
        return { ok: false as const, error: errorMessage(reason) };
      }
    })
  );
}

/** What each wizard mutation's failure heads with when its cause is unclassified. */
const FAILED_ACTION: Partial<Record<DesktopCapability, () => string>> = {
  saveProviderApiKey: () => t("Couldn't save the API key."),
  skipOnboarding: () => t("Couldn't finish setup."),
  forgetProviderAuth: () => t("Couldn't sign out of this provider."),
  setProfile: () => t("Couldn't save your profile."),
};

/** The wizard's capability runner: a mutation runs after the ones before it,
 *  marks the wizard pending (by key) and reports its failure; a silent call
 *  (a status read) runs at once and reports nothing. */
export function useOnboardingRun(api: DesktopApi) {
  const [pending, setPending] = useState('');
  const [error, setError] = useState<ScreenNotice>('');
  const capabilityPendingRef = useRef(false);
  const mutationChain = useRef<Promise<unknown>>(Promise.resolve());
  const mutationCount = useRef(0);
  const run = useCallback(
    async <T>(
      capability: DesktopCapability,
      args: unknown[] = [],
      key: string = capability,
      _refresh = false,
      silent = false,
      errorMode: 'toast' | 'throw' = 'toast'
    ): Promise<T | undefined> => {
      if (!silent) {
        mutationCount.current += 1;
        capabilityPendingRef.current = true;
        setPending(key);
        setError('');
      }
      const execute = async (): Promise<T | undefined> => {
        try {
          const result = (await invokeOrHeld<T>(api, { capability, args }))!.value;
          // Invalidate only after the authoritative mutation has resolved.
          invalidateSidebarReferenceForMutation(capability);
          return result;
        } catch (rawReason) {
          const reason = friendlyCapabilityError(rawReason);
          // A throwing caller (the OAuth code paste) shows the error in its own dialog.
          if (errorMode === 'throw') throw reason;
          if (!silent) setError(caughtNotice(reason, FAILED_ACTION[capability]?.()));
          return undefined;
        } finally {
          if (!silent && --mutationCount.current === 0) {
            capabilityPendingRef.current = false;
            setPending('');
          }
        }
      };
      // OAuth status reads must not wait behind an interactive login mutation.
      if (silent) return execute();
      const task = mutationChain.current.then(execute);
      mutationChain.current = task.catch(() => undefined);
      return task;
    },
    [api]
  );
  return { run, pending, error, setError, capabilityPendingRef };
}

/** The provider setup and profile the steps edit, read on mount and again on `load(true)`. */
export function useOnboardingSetup(api: DesktopApi, setError: (error: ScreenNotice) => void) {
  const [loading, setLoading] = useState(true);
  const [providerSetup, setProviderSetup] = useState<RecordValue>({});
  const [profile, setProfile] = useState<RecordValue>({});
  const loadedRef = useRef(false);
  const load = useCallback(
    async (force = false) => {
      if (!loadedRef.current) setLoading(true);
      setError('');
      try {
        const readResults = await readCapabilityBatch(api, [
          { capability: 'getProviderSetup', args: [{ force }] },
          { capability: 'getProfile' },
        ]);
        const values = readResults.map((result) => (result.ok ? result.value : null));
        const readErrors = readResults.flatMap((result) => (result.ok ? [] : [result.error]));
        if (readErrors.length) setError({ failed: t("Couldn't load your setup."), error: readErrors.join(' · ') });
        setProviderSetup(record(values[0]));
        setProfile(record(values[1]));
      } catch (reason) {
        setError(caughtNotice(reason, t("Couldn't load your setup.")));
      } finally {
        loadedRef.current = true;
        setLoading(false);
      }
    },
    [api, setError]
  );

  useEffect(() => {
    if (!loadedRef.current) void load();
  }, [load]);

  useManagedSetupFollow(api, providerSetup.managedByClient === true, setProviderSetup);
  usePendingSetupFollow(
    api,
    providerSetup.pendingSecrets === true && providerSetup.managedByClient !== true,
    setProviderSetup
  );
  return { loading, load, providerSetup, profile, setProfile };
}

/** How soon a provisional (pendingSecrets) setup is read again where no section push exists. */
const PENDING_SETUP_RETRY_MS = 2_000;

/** The no-secrets snapshot served while credentials load is followed until the authoritative setup replaces it: on a
 *  core connection through the pushed `providerSetup` section, elsewhere by reading again. */
function usePendingSetupFollow(api: DesktopApi, pending: boolean, setProviderSetup: (setup: RecordValue) => void) {
  useEffect(() => {
    if (!pending) return;
    let done = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let stopPushes: (() => void) | undefined;
    const adopt = (value: unknown): boolean => {
      const setup = record(value);
      if (done || setup.pendingSecrets === true) return false;
      done = true;
      setProviderSetup(setup);
      return true;
    };
    const poll = () => {
      timer = setTimeout(async () => {
        try {
          const [result] = await readCapabilityBatch(api, [
            { capability: 'getProviderSetup', args: [{ force: false }] },
          ]);
          if (result?.ok && adopt(result.value)) return;
        } catch {
          // A failed read is retried like a provisional answer.
        }
        if (!done) poll();
      }, PENDING_SETUP_RETRY_MS);
    };
    const source = sectionSourceOf(window.mixdogDesktop);
    void source
      .core()
      .catch(() => false)
      .then((core) => {
        if (done) return;
        const store = core ? source.store() : undefined;
        if (!store) return poll();
        const follow = () => {
          const entry = store.get('providerSetup');
          if (entry) adopt(entry.value);
        };
        stopPushes = store.subscribe('providerSetup', follow);
        follow();
      });
    return () => {
      done = true;
      clearTimeout(timer);
      stopPushes?.();
    };
  }, [api, pending, setProviderSetup]);
}

/** A client-managed setup follows desktop sign-ins on the shared desktop-provider cadence, plus focus and reconnect. */
function useManagedSetupFollow(api: DesktopApi, managed: boolean, setProviderSetup: (setup: RecordValue) => void) {
  useEffect(() => {
    if (!managed) return;
    let cancelled = false;
    let pending = false;
    const refresh = async () => {
      if (pending) return;
      pending = true;
      try {
        const [result] = await readCapabilityBatch(api, [{ capability: 'getProviderSetup', args: [{ force: true }] }]);
        if (!cancelled && result?.ok) setProviderSetup(record(result.value));
      } finally {
        pending = false;
      }
    };
    const onRefresh = () => void refresh().catch(() => undefined);
    const leave = waitForDesktopProviders(onRefresh);
    window.addEventListener('focus', onRefresh);
    window.addEventListener('mixdog:remote-reconnected', onRefresh);
    return () => {
      cancelled = true;
      leave();
      window.removeEventListener('focus', onRefresh);
      window.removeEventListener('mixdog:remote-reconnected', onRefresh);
    };
  }, [api, managed, setProviderSetup]);
}

/** The wizard as a modal: background made inert while it is open and focus
 *  returned on close; Ctrl+Enter advances (never under a nested dialog),
 *  Escape closes the nested dialog or asks to skip, Tab stays inside. */
export function useOnboardingModality({
  layerRef,
  dialogRef,
  closeRef,
  advanceRef,
  requestSkip,
}: {
  layerRef: RefObject<HTMLDivElement | null>;
  dialogRef: RefObject<HTMLElement | null>;
  closeRef: RefObject<HTMLButtonElement | null>;
  advanceRef: RefObject<() => void>;
  requestSkip(trigger?: HTMLButtonElement | null): void;
}): void {
  const priorFocus = useRef<HTMLElement | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: opened once for the wizard's life; the refs are stable
  useLayoutEffect(() => {
    priorFocus.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const layer = layerRef.current;
    const restoreBackground = layer ? openModal(layer) : () => {};
    closeRef.current?.focus();
    return () => {
      restoreBackground();
      if (priorFocus.current?.isConnected) priorFocus.current.focus();
    };
  }, []);

  // biome-ignore lint/correctness/useExhaustiveDependencies: the handler reaches state only through refs and stable setters, so one registration serves every render (requestSkip is a per-render closure).
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const dialog = dialogRef.current;
      if (!dialog) return;
      const nested = topNestedDialog();
      if (nested?.dataset.settingsNestedDialog === 'own-keys') return;
      if ((event.ctrlKey || event.metaKey) && event.key === 'Enter') {
        // Screen-local submit: never advance underneath a
        // nested dialog (OAuth login, skip confirmation).
        if (nested) return;
        event.preventDefault();
        event.stopPropagation();
        advanceRef.current();
        return;
      }
      if (event.key === 'Escape') {
        if (portaledMenuOpen(dialog) || portaledMenuOpen(nested)) return;
        event.preventDefault();
        event.stopPropagation();
        // The close buttons' labels are translated, so they are found by their marker.
        if (nested) nested.querySelector<HTMLButtonElement>('[data-settings-nested-close]')?.click();
        else requestSkip(closeRef.current);
        return;
      }
      if (event.key !== 'Tab') return;
      const root = nested || dialog;
      trapTab(event, root, Array.from(root.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)));
    };
    document.addEventListener('keydown', onKeyDown, true);
    return () => document.removeEventListener('keydown', onKeyDown, true);
  }, []);
}
