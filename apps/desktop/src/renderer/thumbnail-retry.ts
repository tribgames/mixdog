import { useEffect, useRef } from 'react';

import { forgetFailedLocalLinks } from './local-link-resolver';
import { projectRelativeFilePath } from './markdown-url';
import { projectWatchKey, subscribeProjectFileChanges } from './project-file-changes';
import { useSurfaceActive } from './surface-activity';

const linkListeners = new Set<() => void>();
let stopLink: (() => void) | undefined;

/** `listener` is told each time the window's core connection is back. One subscription serves all listeners. */
export function onCoreLinkReturn(listener: () => void): () => void {
  linkListeners.add(listener);
  if (!stopLink) {
    // Unknown at first, taken as down: a read the lost connection failed is heard of after the connection's own push.
    let up = false;
    // A paired device is told the link's state while it subscribes: where it stands, not a return.
    let subscribing = true;
    stopLink = window.mixdogDesktop?.sections?.subscribe((push) => {
      if (push.kind !== 'status') return;
      const back = push.status === 'ready' && !up && !subscribing;
      up = push.status === 'ready';
      if (back) for (const each of [...linkListeners]) each();
    });
    subscribing = false;
  }
  return () => {
    linkListeners.delete(listener);
    if (linkListeners.size > 0) return;
    stopLink?.();
    stopLink = undefined;
  };
}

/** Calls `again` when a picture that `failed` may be had now: the core connection is back, its file (`path` in
 *  `project`) changed, or its conversation is shown again. Nothing is watched for a picture that did not fail, nor
 *  while its conversation is hidden. */
export function useThumbnailRetry(failed: boolean, again: () => void, project = '', path = ''): void {
  const active = useSurfaceActive();
  const latest = useRef(again);
  latest.current = again;
  const hidden = useRef(false);
  useEffect(() => {
    if (!active) {
      hidden.current = true;
      return undefined;
    }
    const shownAgain = hidden.current;
    hidden.current = false;
    if (!failed) return undefined;
    const retry = (): void => {
      forgetFailedLocalLinks();
      latest.current();
    };
    if (shownAgain) retry();
    const stopReturn = onCoreLinkReturn(retry);
    const relative = path ? projectRelativeFilePath(project, path) : null;
    // A bare name may be a file of any folder of the Project, so the end of the changed path decides.
    const suffix = relative && `/${projectWatchKey(relative)}`;
    const stopChanges = suffix
      ? subscribeProjectFileChanges(project, (changed) => {
          if (changed?.some((key) => key.endsWith(suffix))) retry();
        })
      : undefined;
    return () => {
      stopReturn();
      stopChanges?.();
    };
  }, [active, failed, project, path]);
}
