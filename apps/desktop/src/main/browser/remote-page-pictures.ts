import { createHash } from 'node:crypto';

import type { DesktopBrowserPageIdentity } from '../../shared/contract';
import type { BrowserSiteChange } from '../../shared/remote-browser';

const ASKED_LIMIT = 500;
const CHANGES_LIMIT = 16;

type Identity = DesktopBrowserPageIdentity | null;

const picturesOf = (identity: Identity): string =>
  createHash('sha256')
    .update(`${identity?.favicon ?? ''}\n${identity?.thumbnail ?? ''}`)
    .digest('base64');

/** The pages paired devices asked about, each with a digest of the pictures its last answer or notice stood for. */
const asked = new Map<string, string>();
let changes: BrowserSiteChange[] = [];
const listeners = new Set<() => void>();

/** `identity`, what the browser recorded of `url` (null: nothing), for a paired device: a screenshot kept on this PC goes as its
 *  bytes, since its address here means nothing there. A picture that comes after the answer is told as a change of its site. */
export async function remotePageIdentity(url: string, identity: Identity): Promise<Identity> {
  asked.delete(url);
  asked.set(url, picturesOf(identity));
  if (asked.size > ASKED_LIMIT) asked.delete(asked.keys().next().value as string);
  if (!identity?.thumbnail || identity.thumbnail.startsWith('data:')) return identity;
  const { thumbnail: address, ...facts } = identity;
  const { readBrowserPageThumbnailUrl } = await import('./page-thumbnail-disk');
  const image = await readBrowserPageThumbnailUrl(address);
  return image ? { ...facts, thumbnail: `data:${image.mime};base64,${image.bytes.toString('base64')}` } : facts;
}

/** The browser learned something of `origin`: devices are told only when a page they asked about has other pictures now. */
export function noteRemoteSiteChange(origin: string, lookup: (url: string) => Identity): void {
  let changed = false;
  for (const [url, before] of asked) {
    if (URL.parse(url)?.origin !== origin) continue;
    const pictures = picturesOf(lookup(url));
    if (pictures === before) continue;
    asked.set(url, pictures);
    changed = true;
  }
  if (!changed) return;
  // Clock-based, so the last one a device saw stays comparable over a restart of this app.
  const at = Math.max((changes.at(-1)?.[1] ?? 0) + 1, Date.now());
  const others = changes.filter(([site]) => site !== origin);
  changes = [...others, [origin, at] satisfies BrowserSiteChange].slice(-CHANGES_LIMIT);
  for (const listener of listeners) listener();
}

/** The sites whose pictures changed last, oldest first. */
export const remoteSiteChanges = (): readonly BrowserSiteChange[] => changes;

export function onRemoteSiteChange(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
