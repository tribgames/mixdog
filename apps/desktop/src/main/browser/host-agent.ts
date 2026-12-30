import type { WebContents } from 'electron';

import type { BrowserActionServices } from './actions';
import {
  type ApprovalBox,
  type ApprovalViewport,
  type BoundPageCardContext,
  captureBoundPageCardContext,
} from './approval-card-media';
import { type BrowserAutoSignInDeps, createBrowserAutoSignIn, httpsOrigin } from './auto-sign-in';
import { createBrowserAgentBridge } from './agent-bridge';
import type { CoreRequest } from './bridge-forward';
import { type BrowserCommand, COMMAND_TIMEOUT_MS, READ_ONLY_ACTIONS } from './host-types';
import { ownBotOfSession } from './approval-requester';
import { beginEdit, browserDocumentId, browserLoadId } from './host-state';
import { createBrowserCommandQueue } from './command-queue';
import { createBrowserCommandRunner } from './command-runner';
import type { createBrowserCommandToolkit } from './command-toolkit';
import { BrowserPageChangedError, type BrowserCredentialFillResult, type FillEngine } from './credential-autofill';
import type { createBrowserGuestLifecycle } from './guest-lifecycle';
import type { BrowserHostFoundation } from './host-types';
import { pageAsksForSignIn } from './imported-sign-in';
import { LINKED_FIELD_READ, type LinkedFieldFacts } from './linked-sign-in';
import type { BrowserProfileImportService } from './profile-import';
import { createSavedLoginHost, type SavedLoginWorkerPort } from './saved-login-host';
import { browserSessionId } from './session-registry';
import type { createBrowserTabs } from './tabs';
import { createBrowserTargetResolver } from './target-resolve';
import type { createBrowserTaskLifecycle } from './task-lifecycle';
import type { SignInDeps } from '../host/browser-engine/signin';
import { takeoverGate } from '../takeover-gate';
import { type SecretFillOutcome, secretInputs, type SecretInputs } from '../secret-input';

type Toolkit = ReturnType<typeof createBrowserCommandToolkit>;

/** A saved login filled for the agent's command is the agent's edit of the page. */
async function asAgentEdit(
  record: Parameters<typeof beginEdit>[0],
  fill: () => Promise<BrowserCredentialFillResult>
): Promise<BrowserCredentialFillResult> {
  const edited = beginEdit(record, 'agentEdits');
  const result = await fill();
  if (result.usernameFilled || result.passwordFilled) edited();
  return result;
}

const SAVED_LOGINS_OFF =
  'The user turned off sign-in with saved logins; nothing was filled. ' +
  'Hand the sign-in over once: handoff_user takeover with purpose:"login".';

/** `fill savedAccount`, for every engine: refused before the vault is read while the user's
 *  `browserAutoSignIn` setting is off, so not even a masked label is named. */
function storedCredentialFill(
  profileImporter: BrowserProfileImportService,
  allowed: () => boolean,
  fillCredentialInGuest: Toolkit['credentialFill']['fillCredentialInGuest'],
  recordUsed: (id: string) => Promise<void> = vaultSignInHooks.markUsed
): BrowserActionServices['credentials']['fillStored'] {
  const assertAllowed = () => {
    if (!allowed()) throw new Error(SAVED_LOGINS_OFF);
  };
  return async (guest, account, signal) => {
    signal?.throwIfAborted();
    assertAllowed();
    const url = guest.getURL();
    return profileImporter.useCredentialByAccount(
      url,
      account,
      async (credential, id) => {
        signal?.throwIfAborted();
        assertAllowed();
        if (guest.isDestroyed() || guest.getURL() !== url) {
          throw new Error('The page changed before stored credential input; input was not sent.');
        }
        const result = await fillCredentialInGuest(guest, credential, signal, url);
        // The password is in the form: a failed metadata write changes nothing for the reply.
        if (result.passwordFilled) await recordUsed(id).catch(() => undefined);
        return result;
      },
      signal
    );
  };
}

/** Save a sign-in typed in chat as this site's login (credential-vault.ts).
 *  Loaded on use: the vault reads Electron's safe storage. */
async function saveChatLogin(login: { origin: string; username: string; password: string }): Promise<void> {
  const vault = await import('./credential-vault');
  await vault.upsertVaultLogin({ ...login, source: 'chat' });
}

/** What the core's secret fill sends the desktop that bound a request: the value, handed over
 *  only after `precheckSecretFill` answered `ready`, for that one fill. */
export interface SecretFillValue {
  value: string;
  username: string;
  save: boolean;
}

interface SecretFillHost {
  /** This desktop's host id: the core compares it with the claim it bound the request to. */
  hostId: string;
  pageById(sessionId: string, pageId: string): WebContents | null | undefined;
  /** The load of the document a page shows now (host-state.ts browserLoadId). */
  loadId(guest: WebContents): string;
  fill: Toolkit['credentialFill']['fillSecretField'];
  assertFree?: (sessionId: string) => void;
  saveLogin?: (login: { origin: string; username: string; password: string }) => Promise<void>;
}

/** Throws while the session's takeover lock is held. */
function assertSessionFree(host: Pick<SecretFillHost, 'assertFree'>, sessionId: string): void {
  (host.assertFree ?? ((id: string) => takeoverGate.assertFree(id)))(sessionId);
}

function boundTarget(
  host: SecretFillHost,
  sessionId: string,
  requestId: string,
  registry: SecretInputs
):
  | {
      guest: WebContents;
      binding: NonNullable<ReturnType<SecretInputs['binding']>>;
      /** Whether the page still is what the request was bound to. */
      stillBound: () => boolean;
    }
  | { text: 'blocked' | 'page_changed' | 'no_field' } {
  const refuse = (text: 'blocked' | 'page_changed' | 'no_field') => {
    registry.discard(requestId);
    return { text };
  };
  const binding = registry.binding(requestId);
  if (!binding || binding.sessionId !== sessionId) return refuse('blocked');
  try {
    assertSessionFree(host, sessionId);
  } catch {
    return refuse('blocked');
  }
  const guest = host.pageById(sessionId, binding.pageId);
  if (!guest || !binding.document) return refuse('page_changed');
  const stillBound = () =>
    !guest.isDestroyed() && httpsOrigin(guest.getURL()) === binding.origin && host.loadId(guest) === binding.loadId;
  if (!stillBound()) return refuse('page_changed');
  if (!binding.targets?.length) return refuse('no_field');
  return { guest, binding, stillBound };
}

/** Phase one of a secret fill (`secret_precheck`): no value on the wire. Answers `ready` with this
 *  desktop's host id when the bound page may be filled, else the outcome that refuses the fill. */
export function precheckSecretFill(
  host: SecretFillHost,
  sessionId: string,
  requestId: string,
  registry: SecretInputs = secretInputs
): { text: 'ready'; hostId: string } | { text: 'blocked' | 'page_changed' | 'no_field' } {
  const target = boundTarget(host, sessionId, requestId, registry);
  if ('text' in target) return target;
  return { text: 'ready', hostId: host.hostId };
}

/** Phase two (`secret_fill`): the value the core took from its slot, written into exactly the
 *  elements of the page the request was bound to through the isolated-world fill (which keeps it
 *  registered for redaction). The target is checked again as the value arrives, since the page
 *  can move between the phases; the binding is dropped, so a value is written at most once and is
 *  never logged. A sign-in the user chose to save is stored for the origin after it was entered.
 *  An `entered` fill that came with an account name says whether the page holds the name too.
 *
 *  Nothing is awaited between a check and the dispatch it guards: the guard (takeover free, the bound
 *  origin and load) runs inside the fill before every CDP send, the write included. A page that is no
 *  longer the bound one answers `page_changed` and nothing is typed; one that only changed its address
 *  inside the bound document is filled. */
export async function runSecretFill(
  host: SecretFillHost,
  sessionId: string,
  requestId: string,
  secret: SecretFillValue,
  signal?: AbortSignal,
  registry: SecretInputs = secretInputs
): Promise<{ text: SecretFillOutcome; usernameFilled?: boolean }> {
  const target = boundTarget(host, sessionId, requestId, registry);
  if ('text' in target) return target;
  registry.discard(requestId);
  const { guest, binding, stillBound } = target;
  if (!secret.value) return { text: 'blocked' };
  const filled = registry.fillOn(binding.pageId);
  const { value, username, save } = secret;
  const guard = () => {
    assertSessionFree(host, sessionId);
    if (!stillBound()) throw new BrowserPageChangedError();
  };
  try {
    const result = await host.fill(
      guest,
      { form: binding.form, value, username, targets: binding.targets!, document: binding.document, guard },
      signal
    );
    // A bound element gone or changed (stale) is no field: nothing was typed.
    if (!result.filled) return { text: 'no_field' };
    if (save && binding.form === 'login' && username) {
      await (host.saveLogin || saveChatLogin)({ origin: binding.origin, username, password: value }).catch((error) =>
        console.warn('[secret-input] saving the chat login failed:', (error as Error)?.message || error)
      );
    }
    return { text: 'entered', ...(username ? { usernameFilled: result.usernameFilled === true } : {}) };
  } catch (error) {
    const moved = error instanceof BrowserPageChangedError || !stillBound();
    return { text: moved ? 'page_changed' : 'blocked' };
  } finally {
    filled();
  }
}

/** How long a sign-in ask's page binding lasts: past the 15 minutes the core
 *  gives the user to answer it. */
const LOGIN_FILL_BINDING_MS = 16 * 60_000;

/** The login card's saved-login fill (ApprovalCard 이 계정으로 로그인): the
 *  stored login `credentialId` goes into the page the takeover was bound to
 *  at request time (handoffPageFacts login_accounts), never the selected tab,
 *  and only while that page still shows the main-frame document it showed
 *  then (a navigation, even within the origin, retires the binding; an
 *  address changed inside the document does not). The page's origin and load
 *  are checked before the vault is read, again once it was read, and before
 *  every dispatch of the isolated fill, which is held to the bound document
 *  (credential-autofill.ts openIsolatedWorld): a navigation meanwhile sends
 *  nothing to the new page.
 *  The password and username go only into the elements bound at request time
 *  (fillSecretField, as an ask_user secret does): a focus change or a
 *  replaced form leaves them stale, and nothing is typed.
 *  A sign-in with two steps: a request on a username-only page binds the
 *  username field alone, and its fill types the username only (`usernameFilled`,
 *  no `passwordFilled`: the takeover stays open). Each step binds its own
 *  page's fields: a username-step binding is re-bound (host.inspect, pinned to
 *  the document it reads, same session, page and https origin) when the user
 *  picks the login again, and fills the password page's field if that is what
 *  the page shows now. So is an offer whose page an import opened again, while
 *  that page asks for a sign-in: the imported one may have gone on past it. */
export async function fillBoundLogin(
  host: {
    pageById(sessionId: string, pageId: string): WebContents | null | undefined;
    loadId(guest: WebContents): string;
    useCredential: BrowserProfileImportService['useCredential'];
    fill: Toolkit['credentialFill']['fillSecretField'];
    inspect?: Toolkit['credentialFill']['inspectSecretField'];
    asksForSignIn(guest: WebContents, signal?: AbortSignal): Promise<boolean>;
  },
  sessionId: string,
  fillId: string,
  credentialId: string,
  signal?: AbortSignal,
  registry: SecretInputs = secretInputs
): Promise<BrowserCredentialFillResult> {
  const binding = registry.binding(fillId);
  const guest =
    binding?.sessionId === sessionId && binding.form === 'login' ? host.pageById(sessionId, binding.pageId) : null;
  const url = guest && !guest.isDestroyed() ? guest.getURL() : '';
  // A refusal is an answer the card words itself, never a raw error.
  const pageChanged: BrowserCredentialFillResult = {
    usernameFilled: false,
    passwordFilled: false,
    reason: 'page-changed',
  };
  if (!guest || !binding?.document || httpsOrigin(url) !== binding.origin) return pageChanged;
  // Bound to no element at request time: nothing to fill.
  const unfillable: BrowserCredentialFillResult = {
    usernameFilled: false,
    passwordFilled: false,
    reason: 'password-field-unavailable',
  };
  if (!binding.targets?.length) return unfillable;
  // The username step's binding, or a reopened page's: this click binds the page it is on now.
  const reopened = binding.offer === 'reopened';
  const rebind = reopened || binding.targets[0].type !== 'password' ? host.inspect : undefined;
  const loadId = rebind ? host.loadId(guest) : binding.loadId;
  const stillAt = () =>
    !guest.isDestroyed() && httpsOrigin(guest.getURL()) === binding.origin && host.loadId(guest) === loadId;
  if (!stillAt()) return pageChanged;
  const filling = registry.fillOn(binding.pageId);
  let result: BrowserCredentialFillResult;
  try {
    let { targets, document } = binding;
    if (rebind) {
      if (reopened && !(await host.asksForSignIn(guest, signal))) return pageChanged;
      const info = await rebind(guest, { form: 'login' }, signal);
      if (!stillAt()) throw new BrowserPageChangedError();
      if (!info.document || !info.targets?.length) return unfillable;
      targets = info.targets;
      document = info.document;
      const offer = binding.offer && 'bound';
      registry.bind(fillId, { ...binding, document, loadId, targets, offer }, LOGIN_FILL_BINDING_MS);
    }
    const passwordStep = targets[0].type === 'password';
    // biome-ignore lint/correctness/useHookAtTopLevel: useCredential is a vault method in the main process, not a React hook
    result = await host.useCredential(
      url,
      credentialId,
      async (credential) => {
        signal?.throwIfAborted();
        if (!stillAt()) throw new BrowserPageChangedError();
        // Only the elements bound for this step are written; a bound element
        // gone or changed (stale) fills nothing.
        const guard = () => {
          if (!stillAt()) throw new BrowserPageChangedError();
        };
        const filled = await host.fill(
          guest,
          passwordStep
            ? {
                form: 'login',
                value: credential.password,
                username: credential.username,
                targets,
                document,
                guard,
              }
            : { form: 'username', value: credential.username, targets, document, guard },
          signal
        );
        const reason = filled.filled ? {} : { reason: 'password-field-unavailable' as const };
        return passwordStep
          ? { usernameFilled: filled.usernameFilled === true, passwordFilled: filled.filled, ...reason }
          : { usernameFilled: filled.filled, passwordFilled: false, ...reason };
      },
      signal
    );
  } catch (error) {
    // The page moved while the login was read or on its way (the fill
    // refuses then): said as such. Anything else stays an error.
    if (!signal?.aborted && (error instanceof BrowserPageChangedError || !stillAt())) return pageChanged;
    throw error;
  } finally {
    filling();
  }
  if (result.passwordFilled) registry.discard(fillId);
  return result;
}

/** Whether a card fills the page now, or a secret card still can: a reload would answer that one `page_changed`.
 *  A saved-login offer holds nothing (secret-requests.ts reopenOffers). */
export function cardHoldsPage(
  page: { pageId: string; loadId: string },
  registry: SecretInputs = secretInputs
): boolean {
  return (
    registry.filling(page.pageId) ||
    registry.pageBindings(page.pageId).some(({ offer, loadId }) => !offer && loadId === page.loadId)
  );
}

type VaultAccounts = BrowserAutoSignInDeps['suggestions'];

/** What auto sign-in reads and writes in the vault besides its accounts. */
interface VaultSignInHooks {
  /** Remember `id` as the site's last used login. */
  markUsed(id: string): Promise<void>;
  /** The current one-time code of `id` for `url`'s origin ('' without a key). */
  totpCode(id: string, url: string): Promise<string>;
}

/** The vault's logins auto sign-in may use for an origin, the one to use
 *  first at the head (credential-vault.ts preferredAccountsFor). Loaded on
 *  use, like saveChatLogin: the vault reads Electron's safe storage. */
const vaultAccounts: VaultAccounts = (url, prefilled) =>
  import('./credential-vault').then((vault) => vault.vaultAutoSignInAccounts(url, prefilled));

const vaultSignInHooks: VaultSignInHooks = {
  markUsed: (id) => import('./credential-vault').then((vault) => vault.markVaultLoginUsed(id)),
  totpCode: (id, url) => import('./credential-vault').then((vault) => vault.vaultTotpCode(id, url)),
};

/** What auto sign-in (auto-sign-in.ts) works with. Its accounts are the
 *  vault's auto-sign-in logins only, so an origin signed out here (paused) or
 *  deleted never signs in by itself; the manual fill and the login card keep
 *  the full saved-login list. Its Enter goes through the bot's browser
 *  approval policy as the form submit it is, with the saved login as the
 *  user's consent: a policy that would only ask lets it through (the request
 *  is made as an unattended run of the page owner's bot, so only the bot's
 *  block, a denied action or an operator confirm applies), and a block or
 *  denial throws and hands the sign-in to the user. */
export function browserAutoSignInDeps(
  base: Pick<BrowserHostFoundation, 'profileImporter' | 'documents' | 'state' | 'approvals' | 'sessions'>,
  tools: Pick<Toolkit, 'credentialFill' | 'input'>,
  enabled: () => boolean,
  accounts: VaultAccounts = vaultAccounts,
  vault: VaultSignInHooks = vaultSignInHooks,
  onDiagnostic?: (event: string, data: Record<string, unknown>) => void
): BrowserAutoSignInDeps {
  return {
    onDiagnostic,
    enabled,
    suggestions: (url, prefilled) => accounts(url, prefilled),
    withCredential: (url, id, use, signal) => base.profileImporter.useCredential(url, id, use, signal),
    document: (guest, signal) => tools.credentialFill.pageDocument(guest, signal),
    fill: (guest, credential, signal, step, document) =>
      asAgentEdit(base.state.for(guest), () =>
        tools.credentialFill.fillCredentialInGuest(guest, credential, signal, '', step === 'username', document)
      ),
    submit: (guest, signal, beforeDispatch) => tools.input.pressKey(guest, 'enter', signal, beforeDispatch),
    // The asking session is the page's owner: the bot and its policy are read
    // from it (approval-dialog.ts ownBotOfSession), so it is never left blank.
    approveSubmit: (guest, signal) => {
      const sessionId = base.sessions.sessionIdForGuest(guest) || '';
      const owner = ownBotOfSession(sessionId);
      return base.approvals
        .approve(
          {
            action: 'press',
            key: 'enter',
            submit: true,
            session_id: sessionId,
            ...(owner ? { unattended_run: true, unattended_agent: owner } : {}),
          } as BrowserCommand,
          () => ({ url: guest.getURL(), identity: browserDocumentId(base.state, guest) }),
          signal
        )
        .then(() => undefined);
    },
    recordUsed: (_url, id) => vault.markUsed(id),
    code: {
      value: (url, id) => vault.totpCode(id, url),
      // The code field is bound on this very page, then written (as an
      // ask_user one-time code is); the value is remembered for redaction.
      fill: async (guest, code, signal, boundUrl, document) => {
        const field = tools.credentialFill;
        const info = await field.inspectSecretField(guest, { form: 'otp' }, signal);
        // Bound to the document the step was read on, as every automatic step is.
        if (info.form !== 'otp' || !info.targets?.length || !info.document) return false;
        if (document && info.document !== document) throw new BrowserPageChangedError();
        const result = await field.fillSecretField(
          guest,
          { form: 'otp', value: code, targets: info.targets, document: info.document, url: boundUrl },
          signal
        );
        return result.filled;
      },
    },
    collect: (guest, expression, signal) => base.documents.collect(guest, expression, signal),
    invalidate: (guest) => base.state.invalidateInteraction(guest),
  };
}

/** The page an ask_user handoff is about: the named page of the session, else
 *  the page the agent last drove, else its current one. */
export function handoffGuest(
  sessions: Pick<BrowserHostFoundation['sessions'], 'agentPage' | 'currentGuest'>,
  findTab: (sessionId: string, tab: string) => WebContents | null,
  sessionId: string,
  tab: string
): WebContents | null {
  if (tab) return findTab(sessionId, tab);
  return sessions.agentPage(sessionId)?.guest ?? sessions.currentGuest(sessionId);
}

/** Answer one handoff fact; no value moves either way. `secret_bind` records
 *  the binding of `request_id` for an https page only: its page, main-frame
 *  document, origin, field form and the exact elements a fill writes, and
 *  names that page, which the same ask may go on to hand over;
 *  `login_accounts` lists an https sign-in page's masked saved logins only
 *  when the session's page is on that origin, binding that page and its
 *  main-frame document under `request_id` for the card's fill
 *  (fillBoundLogin). */
export async function handoffPageFacts(
  host: {
    guest(sessionId: string, tab: string): WebContents | null;
    pageId(guest: WebContents): string;
    /** The page's main-frame document now (credential-autofill.ts pageDocument). */
    document(guest: WebContents, signal?: AbortSignal): Promise<string>;
    /** The load that document came from (host-state.ts browserLoadId). */
    loadId(guest: WebContents): string;
    inspect: Toolkit['credentialFill']['inspectSecretField'];
    accounts(url: string): Promise<Array<{ id: string; label: string }>>;
    /** Optional ask-time card metadata + snapshot reader for the bound page. */
    pageCard?: (
      guest: WebContents,
      options: { expectedUrl?: string; targetRect?: ApprovalBox; viewport?: ApprovalViewport },
      signal?: AbortSignal
    ) => Promise<BoundPageCardContext>;
    /** Whether the page asks for a sign-in now (imported-sign-in.ts pageAsksForSignIn). */
    asksForSignIn?: (guest: WebContents, signal?: AbortSignal) => Promise<boolean>;
    /** Settles once the page the user just gave back is the one the agent goes on from. */
    settled?: (sessionId: string) => Promise<void>;
  },
  sessionId: string,
  action: string,
  input: Record<string, unknown>,
  signal?: AbortSignal,
  registry: SecretInputs = secretInputs
): Promise<Record<string, unknown>> {
  const text = (key: string) => (typeof input[key] === 'string' ? String(input[key]).trim() : '');
  const guest = host.guest(sessionId, text('tab'));
  if (action === 'page_card') {
    if (!guest || guest.isDestroyed() || !host.pageCard) return {};
    const expectedUrl = text('url') || undefined;
    const [card, signedOut] = await Promise.all([
      host.pageCard(guest, { expectedUrl }, signal).catch((): BoundPageCardContext => ({})),
      // A page that cannot be read is not said to be signed out.
      host.asksForSignIn?.(guest, signal).catch(() => false),
    ]);
    return {
      ...(signedOut ? { signedOut } : {}),
      ...(card.url ? { url: card.url } : {}),
      ...(card.pageTitle ? { pageTitle: card.pageTitle } : {}),
      ...(card.favicon ? { favicon: card.favicon } : {}),
      ...(card.snapshot ? { snapshot: card.snapshot } : {}),
    };
  }
  if (action === 'login_accounts') {
    const origin = httpsOrigin(text('url'));
    const onOrigin = (page: WebContents) => !page.isDestroyed() && httpsOrigin(page.getURL()) === origin;
    if (!origin || !guest || !onOrigin(guest)) return { accounts: [] };
    const loadId = host.loadId(guest);
    // The password (and username) elements the fill will write, bound now.
    const info = await host.inspect(guest, { form: 'login' }, signal);
    const { document, targets } = info;
    if (!document || !targets?.length || !onOrigin(guest)) return { accounts: [] };
    const accounts = await host.accounts(text('url'));
    // The page moved while its logins were read: nothing is bound or offered.
    if (!onOrigin(guest) || (await host.document(guest, signal)) !== document) return { accounts: [] };
    const pageId = host.pageId(guest);
    const binding = {
      ...{ sessionId, pageId, document, loadId, origin, targets },
      ...{ form: 'login' as const, offer: 'bound' as const },
    };
    const card = host.pageCard
      ? await host
          .pageCard(guest, { expectedUrl: text('url'), targetRect: info.rect, viewport: info.viewport }, signal)
          .catch((): BoundPageCardContext => ({}))
      : {};
    if (!onOrigin(guest) || host.loadId(guest) !== loadId) return { accounts: [] };
    return {
      accounts: accounts.length && registry.bind(text('request_id'), binding, LOGIN_FILL_BINDING_MS) ? accounts : [],
      ...(card.pageTitle ? { pageTitle: card.pageTitle } : {}),
      ...(card.favicon ? { favicon: card.favicon } : {}),
      ...(card.snapshot ? { snapshot: card.snapshot } : {}),
    };
  }
  if (action === 'page_url') {
    await host.settled?.(sessionId);
    return guest && !guest.isDestroyed() ? { url: guest.getURL() } : {};
  }
  if (!guest || guest.isDestroyed()) return {};
  const url = guest.getURL();
  // Not an https page: no origin, and the runtime refuses the request
  // (ask-user-tool.mjs: blocked) before the user is asked for anything.
  const origin = httpsOrigin(url);
  if (!origin) return {};
  const loadId = host.loadId(guest);
  const info = await host.inspect(guest, { hint: text('field').slice(0, 80) }, signal);
  // No such field, or the page left the origin or its document while it was read: nothing is bound.
  const moved = httpsOrigin(guest.getURL()) !== origin || host.loadId(guest) !== loadId;
  if (!info.form || !info.targets?.length || !info.document || moved) {
    return { origin, form: '' };
  }
  registry.bind(
    text('request_id'),
    {
      sessionId,
      pageId: host.pageId(guest),
      document: info.document,
      loadId,
      origin,
      form: info.form,
      targets: info.targets,
    },
    LOGIN_FILL_BINDING_MS
  );
  const card = host.pageCard
    ? await host
        .pageCard(guest, { expectedUrl: url, targetRect: info.rect, viewport: info.viewport }, signal)
        .catch((): BoundPageCardContext => ({}))
    : {};
  return {
    tab: host.pageId(guest),
    url,
    origin,
    form: info.form,
    ...(info.length ? { length: info.length } : {}),
    ...(card.pageTitle ? { pageTitle: card.pageTitle } : {}),
    ...(card.favicon ? { favicon: card.favicon } : {}),
    ...(card.snapshot ? { snapshot: card.snapshot } : {}),
  };
}

/** A turn's end: its temporary pages close, and the implicit blank page the
 *  agent has since left behind goes with them. */
export function finishBrowserTurn(
  host: {
    taskLifecycle: Pick<ReturnType<typeof createBrowserTaskLifecycle<WebContents>>, 'finish'>;
    sessions: Pick<BrowserHostFoundation['sessions'], 'agentPage'>;
    lifecycle: Pick<ReturnType<typeof createBrowserGuestLifecycle>, 'discardUntouchedBlank'>;
  },
  sessionId: string,
  turnId: number,
  options: { aborted: boolean }
): number {
  const closed = host.taskLifecycle.finish(sessionId, turnId, options);
  const page = host.sessions.agentPage(sessionId);
  if (page) host.lifecycle.discardUntouchedBlank(sessionId, page.guest);
  return closed;
}

function createBrowserActionServices(
  parts: Omit<BrowserActionServices, 'targets' | 'credentials' | 'runCommand'>,
  tools: {
    profileImporter: BrowserProfileImportService;
    credentialFill: Toolkit['credentialFill'];
    savedLoginsAllowed: () => boolean;
  },
  runCommand: BrowserActionServices['runCommand']
): BrowserActionServices {
  const targets = createBrowserTargetResolver({
    captureSnapshotPayload: parts.snapshots.captureSnapshotPayload,
    state: parts.state,
    cdp: parts.cdp,
    evaluate: parts.cdp.evaluate,
  });
  return {
    ...parts,
    targets,
    credentials: {
      fillStored: storedCredentialFill(tools.profileImporter, tools.savedLoginsAllowed, (guest, credential, signal) =>
        asAgentEdit(parts.state.for(guest), () => tools.credentialFill.fillCredentialInGuest(guest, credential, signal))
      ),
    },
    runCommand,
  };
}

/** A host with no computer host attached: no saved login is filled. */
const NO_COMPUTER_HOST: SavedLoginWorkerPort = {
  async run() {
    throw new Error('saved_login_unavailable: no computer host is attached; no input was sent');
  },
};

export function createBrowserHostAgent(options: {
  /** This desktop's host id (host/claim): the secret fill answers with it. */
  hostId: string;
  base: Pick<
    BrowserHostFoundation,
    | 'state'
    | 'cdp'
    | 'documents'
    | 'settle'
    | 'intercept'
    | 'urls'
    | 'partition'
    | 'profileImporter'
    | 'approvals'
    | 'sessions'
    | 'leave'
    | 'display'
    | 'commandChains'
    | 'pendingReads'
    | 'linkedSignIns'
    | 'pageIdentity'
  >;
  tools: Omit<Toolkit, 'dispatchInput'>;
  lifecycle: ReturnType<typeof createBrowserGuestLifecycle>;
  tabs: ReturnType<typeof createBrowserTabs>;
  taskLifecycle: ReturnType<typeof createBrowserTaskLifecycle<WebContents>>;
  retainGuest: (guest: WebContents) => void;
  onDiagnostic?: (event: string, data: Record<string, unknown>) => void;
  /** The `browserAutoSignIn` setting (default on). */
  autoSignInEnabled?: () => boolean;
  /** The computer host, for the worker steps of a saved-login fill the core runs. */
  savedLoginWorker?: SavedLoginWorkerPort;
  /** The engine lane's view of the pages (the wiring builds it from the engine context): the core's
   *  saved-login writes are held to their `expect` through it. Absent without the lane. */
  engine?: FillEngine;
  /** When given, the loopback bridge forwards every command through the core instead of running local approval dialogs. */
  forwardBridgeCommand?: CoreRequest;
  /** Settles once the page of the session's last hand-over to the user shows what the agent goes on from. */
  pageSettled?: (sessionId: string) => Promise<void>;
}) {
  const { base, tools, lifecycle, taskLifecycle } = options;
  const autoSignInEnabled = options.autoSignInEnabled || (() => true);
  const autoSignIn = createBrowserAutoSignIn(
    browserAutoSignInDeps(base, tools, autoSignInEnabled, undefined, undefined, options.onDiagnostic)
  );
  const { state, cdp, sessions, leave, commandChains, pendingReads } = base;
  const services = createBrowserActionServices(
    {
      documents: base.documents,
      state,
      cdp,
      reply: tools.reply,
      settle: base.settle,
      input: tools.input,
      refActions: tools.refActions,
      refPoints: tools.refPoints,
      snapshots: tools.snapshots,
      screenshots: tools.screenshots,
      emulation: tools.emulation,
      pageState: tools.pageState,
      performance: tools.performance,
      intercept: base.intercept,
      initScripts: tools.initScripts,
      network: tools.network,
      dialogs: tools.dialogs,
      urls: base.urls,
      downloadsForSession: base.partition.downloadLedger.downloadsForSession,
    },
    {
      profileImporter: base.profileImporter,
      credentialFill: tools.credentialFill,
      savedLoginsAllowed: autoSignInEnabled,
    },
    (command, signal) => runCommand(command, signal)
  );
  // What the sign-in flows remember per turn goes with the turn or the session.
  sessions.onTurnFinished((sessionId, turn) => {
    autoSignIn.finishTurn(sessionId, turn);
    base.linkedSignIns.finishTurn(sessionId, turn);
  });
  sessions.onTurnForgotten((sessionId) => {
    autoSignIn.forgetSession(sessionId);
    base.linkedSignIns.forgetSession(sessionId);
  });
  const linkedSignIn: NonNullable<Parameters<typeof createBrowserCommandRunner>[0]['linkedSignIn']> = {
    // An input's own attributes, read through the snapshot's ref (no eval).
    beforeAction: (guest, action, command, signal) =>
      base.linkedSignIns.beforeAction(
        guest,
        action,
        command,
        async (ref) => {
          const read = await services.snapshots.callAccessibilityRef<LinkedFieldFacts | null>(
            guest,
            ref,
            LINKED_FIELD_READ,
            [],
            signal,
            3_000
          );
          return read.handled ? read.value : null;
        },
        signal
      ),
    replyLine: base.linkedSignIns.replyLine,
  };
  const drivePage = (guest: WebContents): (() => void) => {
    leave.agentActs(guest);
    // A window the page opens from here on is the agent's (popup-focus).
    state.for(guest).actor = 'agent';
    const releaseDomains = cdp.drive(guest);
    const releasePower = base.display.power.drive(guest);
    return () => {
      releasePower();
      releaseDomains();
    };
  };
  const runCommand = createBrowserCommandRunner({
    state,
    approvals: base.approvals,
    browserSessions: sessions,
    lifecycle,
    tabs: options.tabs,
    downloads: tools.downloads,
    taskLifecycle,
    retainGuest: options.retainGuest,
    autoSignIn,
    linkedSignIn,
    drivePage,
    services,
    pageIdentity: base.pageIdentity.store,
    onDiagnostic: options.onDiagnostic,
  });
  /** A page of the session by its page ID (shown or in the background). */
  const pageById = (sessionId: string, pageId: string): WebContents | null => {
    const wanted = pageId.toLowerCase();
    const guests = [
      ...sessions.visibleGuests(sessionId),
      ...[...sessions.backgroundPages(sessionId).values()].map((page) => page.guest),
    ];
    return guests.find((guest) => !guest.isDestroyed() && state.pageId(guest).toLowerCase() === wanted) ?? null;
  };
  const loadId = (guest: WebContents): string => browserLoadId(state, guest);
  const secretFillHost: SecretFillHost = {
    hostId: options.hostId,
    pageById,
    loadId,
    fill: tools.credentialFill.fillSecretField,
  };
  const queue = createBrowserCommandQueue({
    chains: commandChains,
    pendingReads,
    sessionId: (command) => browserSessionId(command.session_id),
    currentPageId: (sessionId) => {
      const guest = sessions.currentGuest(sessionId);
      return guest && !guest.isDestroyed() ? state.pageId(guest) : undefined;
    },
    backgroundEntryByPageId: lifecycle.backgroundEntryByPageId,
    run: runCommand,
    bounded: cdp.bounded,
    readOnlyActions: READ_ONLY_ACTIONS,
    commandTimeoutMs: COMMAND_TIMEOUT_MS,
    aimedPageId: (command) => {
      const owner = browserSessionId(command.session_id);
      const tab = String(command.tab || (command.background === true ? 'bg' : '')).trim();
      const guest = tab ? options.tabs.findTabGuest(owner, tab) : sessions.currentGuest(owner);
      return guest && !guest.isDestroyed() ? state.pageId(guest) : undefined;
    },
    pageExists: (sessionId, pageId) => pageById(sessionId, pageId) !== null,
  });
  const bridge = createBrowserAgentBridge({
    forward: options.forwardBridgeCommand,
    chains: commandChains,
    pendingReads,
    execute: (command, signal) => queue.executeSerialized(command, signal),
    finishTurn: (sessionId, turnId, finish) =>
      finishBrowserTurn({ taskLifecycle, sessions, lifecycle }, sessionId, turnId, finish),
    beginTurn: (sessionId, turnId) => sessions.beginTurn(sessionId, turnId),
    secretFill: {
      precheck: (sessionId, requestId) => precheckSecretFill(secretFillHost, sessionId, requestId),
      fill: (sessionId, requestId, secret, signal) =>
        runSecretFill(secretFillHost, sessionId, requestId, secret, signal),
    },
    savedLogin: createSavedLoginHost({
      autoSignIn: autoSignInEnabled,
      credentials: base.profileImporter,
      worker: options.savedLoginWorker ?? NO_COMPUTER_HOST,
      engine: options.engine,
      text: () => import('./credential-vault'),
    }),
    handoffPage: (sessionId, action, input, signal) =>
      handoffPageFacts(
        {
          guest: (id, tab) => handoffGuest(sessions, options.tabs.findTabGuest, id, tab),
          pageId: (guest) => state.pageId(guest),
          document: tools.credentialFill.pageDocument,
          loadId,
          inspect: tools.credentialFill.inspectSecretField,
          accounts: (url) => base.profileImporter.credentialSuggestions(url),
          pageCard: (guest, cardOptions, cardSignal) => {
            const owner = sessions.sessionIdForGuest(guest);
            const bg = owner ? sessions.backgroundPageForGuest(owner, guest) : undefined;
            const isBackground = bg !== undefined && bg.kind !== 'user';
            return captureBoundPageCardContext({
              guest,
              background: isBackground,
              expectedUrl: cardOptions.expectedUrl,
              pageIdentity: base.pageIdentity.store,
              captureScreenshot: tools.screenshots.capture,
              evaluateFrames: (expression, evalSignal) => base.documents.collect(guest, expression, evalSignal),
              targetRect: cardOptions.targetRect,
              viewport: cardOptions.viewport,
              signal: cardSignal,
            });
          },
          asksForSignIn,
          settled: options.pageSettled,
        },
        sessionId,
        action,
        input,
        signal
      ),
    visibleGuests: () => sessions.visibleGuests(),
    lifecycle,
    onDiagnostic: options.onDiagnostic,
  });
  const asksForSignIn = (guest: WebContents, signal?: AbortSignal) =>
    pageAsksForSignIn(guest, (target, expression) => base.documents.collect(target, expression, signal));
  /** The login card's saved-login fill into its takeover's bound page. */
  const loginFill = (sessionId: string, fillId: string, credentialId: string) =>
    fillBoundLogin(
      {
        pageById,
        loadId,
        useCredential: (url, id, use, signal) => base.profileImporter.useCredential(url, id, use, signal),
        fill: tools.credentialFill.fillSecretField,
        inspect: tools.credentialFill.inspectSecretField,
        asksForSignIn,
      },
      browserSessionId(sessionId),
      fillId,
      credentialId
    );
  /** What the core's engine asks the desktop about sign-ins and turns (host/browser-engine/signin.ts). */
  const signIn: SignInDeps = {
    beforeAction: (guest, action, command, signal) =>
      linkedSignIn.beforeAction(guest, action, { ...command, action } as BrowserCommand, signal),
    afterCommand: (input) => autoSignIn.afterCommand(input),
    replyLine: (input) => linkedSignIn.replyLine(input),
    fillStored: (guest, account, signal) => services.credentials.fillStored(guest, account, signal),
    beginTurn: (sessionId, turn) => sessions.beginTurn(sessionId, turn),
    finishTurn: (sessionId, turn, aborted) =>
      finishBrowserTurn({ taskLifecycle, sessions, lifecycle }, sessionId, turn, { aborted }),
    forget: (sessionId) => taskLifecycle.forget(sessionId),
    endTurns: (sessionId) => {
      sessions.endLinkTurns(sessionId);
      taskLifecycle.renumber(sessionId);
    },
    onDiagnostic: options.onDiagnostic,
  };
  return { ...queue, bridge, loginFill, signIn, drivePage };
}
