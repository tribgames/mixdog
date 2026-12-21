import { useEffect, useRef } from 'react';
import { isElectronRenderer } from './remote-ui-projection';
import { reloadForShellUpdate, subscribeShellUpdate } from './shell-update-state';
import { hasUnsentInput } from './unsent-input';

/** How long the app has to sit untouched before a reload interrupts a VISIBLE
 *  screen. Off screen there is nothing to interrupt. */
export const SHELL_RELOAD_IDLE_MS = 2000;

interface ShellReloadState {
  /** A changed document is waiting to be adopted. */
  pending: boolean;
  /** A turn is running somewhere in the app. */
  busy: boolean;
  /** The app is not on screen. */
  hidden: boolean;
  /** The user has put in something that was neither sent nor saved. */
  unsent: boolean;
  /** Milliseconds since the last pointer or key event. */
  idleFor: number;
  idleThreshold?: number;
}

/** null: nothing to schedule — a later state change re-decides.
 *  0: reload now. Positive: re-decide after that many milliseconds. */
export function shellReloadDelay({
  pending,
  busy,
  hidden,
  unsent,
  idleFor,
  idleThreshold = SHELL_RELOAD_IDLE_MS,
}: ShellReloadState): number | null {
  if (!pending) return null;
  // The reload would discard what is unsent. The tap that sends or discards it
  // is seen before it has done so, so the pause after it decides once more.
  if (unsent) return hidden || idleFor >= idleThreshold ? null : idleThreshold - idleFor;
  // Off screen there is nothing to interrupt: a turn runs on the desktop and
  // the reloaded app resumes its view. Waiting for every turn to end kept a
  // phone on the previous build for as long as any agent was working.
  if (hidden) return 0;
  if (busy) return null;
  if (idleFor >= idleThreshold) return 0;
  return idleThreshold - idleFor;
}

export function useShellUpdateReload({
  busy,
  reload,
}: {
  busy: boolean;
  /** Test seam; defaults to reloading this window. */
  reload?: () => void;
}): void {
  const pending = useRef(false);
  // Zero means "never touched since launch", which reads as fully idle: a
  // deploy found during boot applies before the user does anything.
  const lastInteraction = useRef(0);
  const reloadRef = useRef(reload);
  reloadRef.current = reload;

  useEffect(() => {
    // The desktop window has no worker to bring it a release, though its navigator offers one.
    if (typeof window === 'undefined' || typeof navigator === 'undefined' || isElectronRenderer()) return undefined;
    if (!('serviceWorker' in navigator)) return undefined;
    let timer = 0;
    let settled = false;

    const decide = (): void => {
      if (settled || !pending.current) return;
      window.clearTimeout(timer);
      const delay = shellReloadDelay({
        pending: true,
        busy,
        hidden: document.visibilityState === 'hidden',
        unsent: hasUnsentInput(),
        idleFor: Date.now() - lastInteraction.current,
      });
      if (delay === null) return;
      if (delay === 0) {
        if (reloadRef.current) reloadRef.current();
        else if (!reloadForShellUpdate()) return;
        settled = true;
        return;
      }
      timer = window.setTimeout(decide, delay);
    };

    const onUpdate = (): void => {
      pending.current = true;
      decide();
    };
    const onInteraction = (): void => {
      lastInteraction.current = Date.now();
      decide();
    };

    const unsubscribe = subscribeShellUpdate(onUpdate);
    document.addEventListener('visibilitychange', decide);
    // Capture: a pause in use is a pause anywhere, including inside surfaces
    // that stop their own events from bubbling.
    window.addEventListener('pointerdown', onInteraction, true);
    window.addEventListener('keydown', onInteraction, true);
    // A busy turn that just ended, or a re-mount with an update already
    // pending, decides immediately rather than waiting for the next event.
    decide();
    return () => {
      settled = true;
      window.clearTimeout(timer);
      unsubscribe();
      document.removeEventListener('visibilitychange', decide);
      window.removeEventListener('pointerdown', onInteraction, true);
      window.removeEventListener('keydown', onInteraction, true);
    };
  }, [busy]);
}
