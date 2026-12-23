/** What an import of Chrome's sign-ins needs to know of an open page: whether
 *  it is a login page, whether opening it again would lose anything, and the
 *  address the sign-in started at. */
import type { WebContents } from 'electron';

import { SIGN_IN_STATE } from './auto-sign-in';
import { BROWSER_DOCUMENT_ROOTS } from './documents';
import type { BrowserGuestState } from './host-types';
import { documentMethod, loginRefusal } from './login-takeover';

const GOOGLE_SIGN_IN_HOST = 'accounts.google.com';
/** The steps that take the address or the password. Google's other challenges
 *  are a second factor, and its remaining pages a consent or an account choice. */
const GOOGLE_SIGN_IN_STEP = /\/signin\/(?:v\d\/)?(?:identifier|challenge\/pwd)(?:\/|$)/;

/** Whether the address alone says the page asks for a sign-in; undefined where only the page can say. */
function asksByAddress(rawUrl: string): boolean | undefined {
  const url = URL.parse(rawUrl);
  if (url?.hostname !== GOOGLE_SIGN_IN_HOST) return undefined;
  return GOOGLE_SIGN_IN_STEP.test(url.pathname) || loginRefusal(rawUrl) !== '';
}

type NavigationRecord = Pick<BrowserGuestState, 'navigation' | 'network' | 'requestTypes'>;

/** The page asks for `url`. */
export function navigationRequested(record: NavigationRecord, url: string): void {
  record.navigation = { ...record.navigation, asked: [url] };
}

/** The site sent that request on to `url`. */
export function navigationRedirected(record: NavigationRecord, url: string): void {
  record.navigation = { ...record.navigation, asked: [...(record.navigation?.asked ?? []), url] };
}

/** The page shows `url`. Its sign-in started at the address asked for, unless
 *  this is a later step of one: a form it posted, or Google's next step. */
export function navigationCommitted(record: NavigationRecord, url: string): void {
  const last = record.navigation;
  const asked = last?.asked ?? [url];
  const posted = !['', 'GET'].includes(documentMethod(record, asked[0]).toUpperCase());
  const laterStep = posted || (asksByAddress(last?.committed ?? '') === true && asksByAddress(asked[0]) === true);
  record.navigation = { committed: url, starts: laterStep ? (last?.starts ?? [url]) : asked };
}

/** `rawUrl`, or what stands for a Google step: that shows its form whoever is
 *  signed in, while ServiceLogin goes on to where the sign-in was for. */
export function signInAddress(rawUrl: string): string {
  if (!asksByAddress(rawUrl)) return rawUrl;
  const step = new URL(rawUrl);
  const target = step.searchParams.get('continue');
  if (!target) return rawUrl;
  const login = new URL('/ServiceLogin', step.origin);
  login.searchParams.set('continue', target);
  const service = step.searchParams.get('service');
  if (service) login.searchParams.set('service', service);
  return login.href;
}

/** Where the login page at `rawUrl` can be opened again, best first: the
 *  address its sign-in was sent from, each it was sent on to, its own. */
export const signInStarts = (record: Pick<BrowserGuestState, 'navigation'> | undefined, rawUrl: string): string[] =>
  [...(record?.navigation?.starts ?? []), rawUrl].map(signInAddress);

interface SignInForm {
  asks: boolean;
  challenge: boolean;
  /** A field differs from what the document loaded with. */
  edited: boolean;
  /** A password is filled in, by whomever: its submit is next. */
  secret: boolean;
}

/** Script for an isolated world of every frame: facts only, never a value. */
export const SIGN_IN_FORM_SCRIPT = `(() => {
  const { password, username, challenge } = ${SIGN_IN_STATE};
  let edited = false;
  let secret = false;
  for (const root of (${BROWSER_DOCUMENT_ROOTS})()) {
    for (const field of root.querySelectorAll('input, textarea, select')) {
      const rect = field.getBoundingClientRect();
      const style = getComputedStyle(field);
      if (!(rect.width > 0 && rect.height > 0) || style.visibility === 'hidden' || style.display === 'none') continue;
      // An earlier step's address, kept unseen for password managers.
      if (field.closest('[aria-hidden="true"]')) continue;
      if (field.tagName === 'SELECT') {
        const options = [...field.options];
        const initial = options.findLast((option) => option.defaultSelected) || options.find((option) => !option.disabled);
        if (field.selectedOptions[0] !== initial) edited = true;
      } else if (field.type === 'checkbox' || field.type === 'radio') {
        if (field.checked !== field.defaultChecked) edited = true;
      } else if (field.type === 'file') {
        if (field.files.length) edited = true;
      } else if (!['hidden', 'submit', 'button', 'reset', 'image'].includes(field.type)) {
        if (field.value && field.value !== field.defaultValue) edited = true;
        if (field.type === 'password' && field.value) secret = true;
      }
    }
  }
  return { asks: password || username, challenge, edited, secret };
})()`;

type CollectForms = (guest: WebContents, expression: string) => Promise<SignInForm[]>;

/** Whether the page asks for a sign-in now: the step for the name or password, or a provider's refusal. */
export async function pageAsksForSignIn(guest: WebContents, collect: CollectForms): Promise<boolean> {
  return asksByAddress(guest.getURL()) ?? (await collect(guest, SIGN_IN_FORM_SCRIPT)).some(({ asks }) => asks);
}

/** A page nobody would lose anything of, as it was read. */
export interface SignInPage {
  /** A login page: the step for the name or password, or a provider's refusal. */
  asks: boolean;
  /** Whether it still is what was read, with nothing begun since. */
  idle(): boolean;
}

/** Null for a page that cannot be read, or that holds something a person typed or is doing. */
export async function readSignInPage(
  guest: WebContents,
  record: BrowserGuestState,
  deps: {
    collect: CollectForms;
    /** Someone works on the page: an agent's command, a card that fills it. */
    occupied: (guest: WebContents) => boolean;
    /** Counts everything a person or an agent did on the page. */
    uses: (guest: WebContents) => number;
  }
): Promise<SignInPage | null> {
  const underWay = () =>
    guest.isDestroyed() ||
    guest.isLoadingMainFrame() ||
    record.crashed ||
    Boolean(record.pendingDialog || record.pendingFileChooser) ||
    record.requestTypes.submitting ||
    record.network.submitting() ||
    deps.occupied(guest);
  if (underWay()) return null;
  const state = () =>
    [
      guest.getURL(),
      record.documentCommits,
      record.documentGeneration,
      record.userEdits,
      record.agentEdits,
      deps.uses(guest),
    ].join('\n');
  const read = state();
  let frames: SignInForm[];
  try {
    frames = await deps.collect(guest, SIGN_IN_FORM_SCRIPT);
  } catch {
    return null;
  }
  const any = (key: keyof SignInForm) => frames.some((frame) => frame[key]);
  // Text the agent alone typed is no loss; edits nobody claims count as the user's.
  const agentsOwn = record.agentEdits && !record.userEdits;
  if (any('challenge') || any('secret') || (any('edited') && !agentsOwn)) return null;
  const idle = () => !underWay() && state() === read;
  return idle() ? { asks: asksByAddress(guest.getURL()) ?? any('asks'), idle } : null;
}
