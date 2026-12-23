import type { WebContents } from 'electron';

import { SIGN_IN_STATE } from './auto-sign-in';
import type { BrowserGuestState } from './host-types';
import type { BrowserNetworkLedger, InflightRequestTypes } from './network';
import { isLoopbackHostname, normalizePageUrl, type BrowserUrlPolicy } from './url-policy';

export { loginTakeoverOf } from './login-takeover-snapshot';

/** The address a sign-in takeover may open: the Browser Use URL policy, and HTTPS
 *  except on loopback (a local site). Throws otherwise. */
export function loginNavigationUrl(raw: string, policy: BrowserUrlPolicy): string {
  const href = normalizePageUrl(raw, policy);
  const url = new URL(href);
  if (url.protocol !== 'https:' && !isLoopbackHostname(url.hostname)) {
    throw new Error(`Sign-in pages must use HTTPS: ${url.host}`);
  }
  return href;
}

/** Providers that refuse sign-in inside an embedded browser, by the page they
 *  send it to (Google: "This browser or app may not be secure"). */
const LOGIN_REFUSALS = [{ host: 'accounts.google.com', path: /\/signin\/(?:v\d\/)?rejected\b/, provider: 'Google' }];

/** The provider refusing embedded sign-in at `rawUrl`, else ''. */
export function loginRefusal(rawUrl: string): string {
  const url = URL.parse(rawUrl);
  return LOGIN_REFUSALS.find((rule) => url?.hostname === rule.host && rule.path.test(url.pathname))?.provider ?? '';
}

/** The agent's page reloads after a sign-in only when nothing would be lost:
 *  no edit a person made, a document fetched by GET (a reload would resend a
 *  POST; an unknown method is not safe), and no edited form field unless the
 *  edits are the agent's. A challenge shown in a document the agent typed into
 *  may be a later step only that document holds, so it stays. */
export function safeToReloadAfterSignIn(page: {
  userEdits: boolean;
  agentEdits: boolean;
  editedFields: boolean;
  challenge: boolean;
  documentMethod: string;
}): boolean {
  if (page.userEdits || page.documentMethod.toUpperCase() !== 'GET') return false;
  return page.agentEdits ? !page.challenge : !page.editedFields;
}

type DocumentRequests = {
  network: Pick<BrowserNetworkLedger, 'list'>;
  requestTypes?: Pick<InflightRequestTypes, 'documentMethod'>;
};

/** How the page's own document at `url` was last requested; '' when that was not seen. */
export function documentMethod(record: DocumentRequests | undefined, url: string): string {
  const address = url.split('#', 1)[0];
  // The ledger lists newest first: the request behind the current document.
  // While the core drives the browser the ledger is the core's, and the page's
  // own record keeps the method.
  const document = record?.network
    .list({ resourceTypes: ['document'], limit: 200 })
    .requests.find((request) => request.sessionId === undefined && request.url.split('#', 1)[0] === address);
  return document?.method ?? record?.requestTypes?.documentMethod(address) ?? '';
}

/** Reloads the agent's page after a sign-in when that is safe; true when it
 *  did. A person's click alone keeps nothing: on a handed-over page it is how
 *  the sign-in in another window starts. */
export async function reloadPageAfterSignIn(
  guest: WebContents | null,
  record: (Pick<BrowserGuestState, 'userEdits' | 'agentEdits'> & DocumentRequests) | undefined
): Promise<boolean> {
  if (!guest || guest.isDestroyed()) return false;
  const method = documentMethod(record, guest.getURL());
  const form = await readPageForm(guest);
  if (
    guest.isDestroyed() ||
    !safeToReloadAfterSignIn({
      ...form,
      userEdits: record?.userEdits === true,
      agentEdits: record?.agentEdits === true,
      documentMethod: method,
    })
  ) {
    return false;
  }
  guest.reload();
  return true;
}

/** Whether any form field of the page differs from what it loaded with, and
 *  whether it shows a sign-in challenge; an unreadable page counts as both. */
function readPageForm(guest: WebContents): Promise<{ editedFields: boolean; challenge: boolean }> {
  return guest.executeJavaScriptInIsolatedWorld(PAGE_FORM_WORLD, [{ code: PAGE_FORM_SCRIPT }]).then(
    (form) => ({ editedFields: form?.editedFields !== false, challenge: form?.challenge !== false }),
    () => ({ editedFields: true, challenge: true })
  );
}

const PAGE_FORM_WORLD = 1_197;

/** Any form field whose value differs from what the document loaded with. */
const EDITED_FIELDS_SCRIPT = `(() => {
  for (const field of document.querySelectorAll('input, textarea, select')) {
    if (field instanceof HTMLSelectElement) {
      if ([...field.options].some((option) => option.selected !== option.defaultSelected)) return true;
    } else if (field.type === 'checkbox' || field.type === 'radio') {
      if (field.checked !== field.defaultChecked) return true;
    } else if (!['hidden', 'submit', 'button', 'reset', 'image', 'file'].includes(field.type) && field.value !== field.defaultValue) {
      return true;
    }
  }
  return false;
})()`;

/** Script for an isolated world of the agent's page (readPageForm). */
const PAGE_FORM_SCRIPT = `({ editedFields: ${EDITED_FIELDS_SCRIPT}, challenge: ${SIGN_IN_STATE}.challenge })`;
