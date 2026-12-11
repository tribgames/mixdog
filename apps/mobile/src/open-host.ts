import { extractPairingLink, rememberHost, type HostBook } from './hosts.ts';

export interface OpenHostDeps {
  getBook(): HostBook;
  setBook(book: HostBook): void;
  saveBook(): Promise<void>;
  syncOrigins(): Promise<void>;
  /** False once the pairing attempt was cancelled; checked after every await. */
  isCurrent(): boolean;
  onRedeemed(name: string): void;
  navigate(url: string): void;
  now(): number;
}

/** The fragment of a PC the app opened by itself at launch with other PCs saved: the relay page shows the app's PC list as
 *  soon as the relay says this PC is not connected, before a first connection (apps/mobile/src/phone-boot.ts). */
export const OFFLINE_LIST_MARK = '#mxOfflineList';

/** Remember the host and open it. A cancelled attempt never navigates, and if
 *  Cancel lands while the host is being persisted the previous book is restored. */
export async function openHostFlow(
  deps: OpenHostDeps,
  url: string,
  redeemed?: { name: string; ticket: string },
  listIfOffline = false
): Promise<void> {
  const link = extractPairingLink(url);
  if (!link || !deps.isCurrent()) return;
  const previous = deps.getBook();
  const mine = rememberHost(previous, link, deps.now(), redeemed?.name);
  deps.setBook(mine);
  await deps.saveBook();
  if (!deps.isCurrent()) return rollback(deps, previous, mine);
  await deps.syncOrigins();
  if (!deps.isCurrent()) return rollback(deps, previous, mine);
  if (redeemed) deps.onRedeemed(redeemed.name);
  // The one-time ticket rides the fragment (never sent to the relay with the
  // page request); the relay web app uses it for its first claim.
  const hostParam = redeemed?.name ? `&host=${encodeURIComponent(redeemed.name)}` : '';
  const mark = listIfOffline ? OFFLINE_LIST_MARK : '';
  deps.navigate(redeemed ? `${link.url}#pair=${redeemed.ticket}${hostParam}` : `${link.url}${mark}`);
}

/** Undo this attempt's book, unless a newer open already replaced it (that
 *  open owns the book now, and restoring ours would drop its host). */
async function rollback(deps: OpenHostDeps, previous: HostBook, mine: HostBook): Promise<void> {
  if (deps.getBook() !== mine) return;
  deps.setBook(previous);
  await deps.saveBook();
  await deps.syncOrigins();
}
