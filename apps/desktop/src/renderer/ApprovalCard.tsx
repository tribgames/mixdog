import { CreditCard, FileText, Globe, KeyRound, Mail, Monitor, Plug, Send, SquareTerminal, Trash2 } from 'lucide-react';
import {
  Fragment,
  type KeyboardEvent,
  type ReactNode,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import {
  MIXY_AGENT_ID,
  agentHomeSessionId,
} from '../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import type { ToolApprovalDecision } from '../shared/contract';
import { BROWSER_SECRET_SELF_DECISION } from '../shared/contract-browser';
import { insteadDecision } from '../shared/handoff-answer';
import { loginSiteLabel } from '../shared/login-site';
import { SECRET_SAVE_SUFFIX, SECRET_USERNAME_SUFFIX } from '../shared/secret-slots';
import { agentHomeTitle } from './agent-contacts-model';
import { browserPageRequestsAvailable, requestBrowserImport, revealBrowserPane } from './browser-page-request';
import { takeHandedOver, useHandedOver } from './conversation-handed-over';
import { showBrowserPage } from './browser-page-view';
import { clearBorrowedBrowserTab, showBorrowedBrowserTab } from './browser-pane-borrowed-tab';
import { isMobileRemoteSurface } from './mobile-surface';
import { openRemoteScreen, remoteScreenAvailable } from './remote-screen-request';
import { holdBrowserTakeover } from './browser-takeover-input';
import { useBrowserPageIdentity } from './browser-page-identity';
import { useLoginTakeover } from './browser-takeover-state';
import { isSshConnectionWindow } from './desktop-connection';
import { MarkdownSessionContext } from './MarkdownLink';
import type { Approval, TranscriptItem } from './desktop-types';
import type { ScreenNotice } from './ErrorNotice';
import { t } from './i18n';
import { useDesktopStatus } from './settings/use-desktop-status';
import {
  type ApprovalButton,
  type ApprovalFact,
  ApprovalFacts,
  ApprovalOwnWords,
  ApprovalPageSnapshot,
  ApprovalPicture,
  ApprovalPrompt,
  ApprovalRaw,
  ApprovalTarget,
  ApprovalText,
  ApprovalTop,
  ApprovalWay,
  ApprovalWhere,
  ApprovalWords,
  addressOf,
  clock,
  parseApprovalPageSnapshot,
  safeApprovalImageUrl,
  shortAddress,
  spelled,
  useNow,
} from './approval-prompt';
import { noteApprovalDecision } from './approval-focus';
import { carriedLatest } from './list-carry';
import { asRecord, textOf } from './text-format';
import { PasswordField, TextField } from './ui/fields';
import { HeightSeat } from './transcript-height-motion';
import { ownedFocus } from './own-scroll-writes';
import { useOwnWords } from './own-words';
import { isImeKey } from './question-card-keys';
import { usePhoneSurfaceMarked } from './mobile-surface';
import {
  type CardRow,
  actionLabel,
  approvalCardModel,
  approvalChainLabel,
  approvalDeadline,
  mailAccountNote,
  amountText,
  officeChoice,
  sizeText,
  toolActionNoun,
  toolKind,
  actionQuestion,
  approvalCardRows,
  connectorChangeText,
  leftOutFacts,
  workFolder,
} from './approval-card-model';
import { useRemoteHostImageUrl } from './local-image-preview';
import { isRemoteHostRenderer } from './remote-ui-projection';
import { useSidebarReferences } from './sidebar-reference-cache';
import { useConversationReleaseHold } from './conversation-release';
import { useSessionTitle } from './session-glance-store';
import { approvalAllowIsPointerOnly, permissionChoices } from '../shared/approval-enter-rule';

export {
  actionLabel,
  actionQuestion,
  alwaysAllowScope,
  approvalCardModel,
  approvalCardRows,
  approvalChainLabel,
  approvalReasonText,
  connectorToolLabel,
} from './approval-card-model';

function localPreviewUrl(path: unknown): string {
  const value = String(path || '').replace(/\\/g, '/');
  return value ? `file:///${encodeURI(value).replace(/^\/+/, '')}` : '';
}

// Desktop shows the host file directly; a paired browser has no access to the
// host disk, so it reads the image through the remote preview lane instead.
function ApprovalPreviewImage({ path, alt }: { path: unknown; alt: string }) {
  const remoteUrl = useRemoteHostImageUrl(String(path || ''));
  const src = isRemoteHostRenderer() ? remoteUrl : localPreviewUrl(path);
  return <ApprovalPicture src={src || ''} alt={alt} label={alt} name={alt} />;
}

const AGENT_KEYS = ['agents'] as const;

const desktopApi = () => (typeof window === 'undefined' ? undefined : window.mixdogDesktop);

/** The "save sign-ins typed in chat" setting (`saveChatLogins`, on unless
 *  set off): the default of a sign-in card's save box. `null` while the
 *  stored value is unknown (not loaded yet, or its read failed): the box is
 *  not offered and nothing is saved until the setting arrives, which every
 *  settings announcement reads again. */
function useSaveChatLogins(enabled: boolean): boolean | null {
  const api = desktopApi();
  const settings = useDesktopStatus(api, 'settings', enabled);
  return settings ? settings.saveChatLogins !== false : null;
}

/** An agent's display name (its home tab title); its id until the catalog has it. */
function useAgentName(agentId: string): string {
  const api = desktopApi();
  const { values } = useSidebarReferences(api, AGENT_KEYS, Boolean(agentId));
  return agentHomeTitle(agentHomeSessionId(agentId) || '', values.agents) || agentId;
}

/** Who asks. A bot's chat (agent mode) names the bot, Mixy included; a coding
 *  session is the Lead's (the runtime tags it 'lead') and names nobody; any
 *  other agent the request names is named, a sub-agent by its chain from the
 *  top-level chat down ("사무관 › Worker", "Lead › Reviewer"). `agentName` is
 *  whom a remembered allow is for; the pet's bubble shows `headAgent`. */
export function useRequester(approval: Approval, agentMode: boolean): { agentName: string; headAgent: string } {
  const agentId = String(approval.agentId || '');
  const named = agentMode || (agentId !== '' && agentId !== MIXY_AGENT_ID);
  const name = useAgentName(agentId || MIXY_AGENT_ID);
  const requester = named ? { agentName: name, headAgent: name } : { agentName: t('Lead'), headAgent: '' };
  const chain = approvalChainLabel(approval.chain);
  return chain ? { ...requester, headAgent: chain } : requester;
}

function approvalHandoffTarget(
  approval: Approval,
  hostSessionId: string
): { sessionId: string; title: string; agentId: string } | null {
  const handoff = asRecord(approval.handoff);
  const sessionId = String(approval.sessionId || '');
  if (!handoff || !sessionId || sessionId === hostSessionId) return null;
  return { sessionId, title: String(handoff.title || ''), agentId: String(handoff.agentId || '') };
}

function useHandoffChip(target: ReturnType<typeof approvalHandoffTarget>): { name: string; agentId?: string } | null {
  const title = useSessionTitle(target?.sessionId ?? '', target?.title || t('Session'));
  const bot = useAgentName(target?.agentId ?? '');
  if (!target) return null;
  return target.agentId ? { name: bot, agentId: target.agentId } : { name: title };
}

function useOwnerChip(
  approval: Approval,
  hostSessionId: string,
  chain: string
): { name: string; agentId?: string } | null {
  const sessionId = String(approval.sessionId || '');
  const shownIn = hostSessionId || String(approval.surfaceSessionId || '') || sessionId;
  const differs = Boolean(sessionId) && shownIn !== sessionId;
  const handoffChip = useHandoffChip(differs ? approvalHandoffTarget(approval, shownIn) : null);
  const title = useSessionTitle(differs ? sessionId : '', t('Session'));
  if (!differs) return null;
  return handoffChip ?? { name: chain || title };
}

// A takeover's readiness outlives a remount (a virtualized row scrolled away
// and back) for as long as the request is pending.
const controlReadyIds = new Set<string>();
// Each remembered approval id's own session id (never a host chat displaying another session's card).
const approvalOwners = new Map<string, string>();

function noteApprovalOwner(id: string, ownerSessionId: string): void {
  if (!id || !ownerSessionId) return;
  approvalOwners.set(id, ownerSessionId);
}

/** The request was decided: what its card remembered for a remount goes. */
export function releaseApprovalCardState(id: string): void {
  if (!id) return;
  controlReadyIds.delete(id);
  approvalOwners.delete(id);
}

/** Releases every approval card remount state and held-request settlement belonging to `sessionId`. */
export function releaseApprovalSessionState(sessionId: string): void {
  if (!sessionId) return;
  for (const [id, owner] of [...approvalOwners]) {
    if (owner === sessionId) releaseApprovalCardState(id);
  }
  if (heldSettled.delete(sessionId)) notifyHeld();
}

/** Once the request ended (decided here or answered elsewhere) its card's remount memory goes. */
function useApprovalCardEnd(id: string, ended: boolean): void {
  useEffect(() => {
    if (ended) releaseApprovalCardState(id);
  }, [ended, id]);
}

/** A takeover starts only once this PC reports the agent stopped (takeover-gate.ts);
 *  a client without that boundary (a paired phone) has nothing to wait for. */
function useControlReady(id: string, sessionId: string, takeover: boolean): boolean {
  const awaits = takeover && Boolean(sessionId && window.mixdogDesktop?.takeoverReady);
  const [ready, setReady] = useState(() => !awaits || controlReadyIds.has(id));
  useEffect(() => {
    if (ready || !awaits) return;
    let live = true;
    void Promise.resolve(window.mixdogDesktop?.takeoverReady?.(sessionId, id)).then((value) => {
      if (!value || !live) return;
      controlReadyIds.add(id);
      noteApprovalOwner(id, sessionId);
      setReady(true);
    });
    return () => {
      live = false;
    };
  }, [ready, awaits, sessionId, id]);
  return ready;
}

type ApprovalCardProps = {
  approval: Approval;
  /** true: recorded; false: another device already answered (the rows stay
   *  disabled until the request leaves the snapshot). */
  resolve: (decision: ToolApprovalDecision) => Promise<unknown>;
  /** Agent mode: the card narrows to the bubble column with QuestionCard. */
  agentMode?: boolean;
  /** Answered on another device: shown disabled with who answered. */
  settled?: { approved: boolean; device: string } | null;
  /** The corner text (a held request: its run and the time left). */
  meta?: string;
  /** "1/2" when more requests wait behind this one. */
  queue?: string;
  /** The chat showing the card: no "세션 열기" to the chat it is already in. */
  hostSessionId?: string;
  /** Whether this conversation asked for the page of the sign-in now shown ("Open page" on the secret card it follows);
   *  true once. */
  claimPageOpen?: () => boolean;
};

/** The pending human decision of the session, in QuestionCard's place. A sign-in
 *  has one card, whatever it asks for; everything else is the approval card. */
export function ApprovalCard(props: ApprovalCardProps) {
  const { signIn } = approvalCardModel(props.approval);
  return signIn ? <SignInCard {...props} signIn={signIn} /> : <ToolApprovalCard {...props} />;
}

/** The page a browser hand-over or a browser step's request is about: the session whose browser holds it (a sub-agent's own), the conversation whose
 *  panel shows it, and the way there. */
export function useHandoverPage(
  approval: Readonly<Record<string, unknown>>,
  hostSessionId: string,
  setError: (error: ScreenNotice) => void
) {
  const transcriptSessionId = useContext(MarkdownSessionContext);
  const owner = String(approval.sessionId || transcriptSessionId || hostSessionId || '');
  const viewer = hostSessionId || transcriptSessionId || String(approval.surfaceSessionId || '') || owner;
  const ownerName = useSessionTitle(owner !== viewer ? owner : '', t('Another session'));
  const api = desktopApi();
  const remote =
    !api?.browserPageControl &&
    Boolean(api?.remoteBrowserControl || api?.remoteBrowserStream || isMobileRemoteSurface());
  /** Shows page `tabId` ('': the session's browser as it is); false once the card says why it could not. */
  const show = async (tabId: string): Promise<boolean> => {
    setError('');
    if (!tabId) {
      if (remote && !api?.remoteBrowserStream) {
        setError(takeoverPageOpenNotice('The desktop app is unavailable on this connection.', true));
        return false;
      }
      if (owner && owner !== viewer) {
        showBorrowedBrowserTab(viewer, { ownerSessionId: owner, ownerName, tabId: '' });
      } else {
        clearBorrowedBrowserTab(viewer);
      }
      revealBrowserPane(viewer);
      return true;
    }
    const shown = await showBrowserPage({ viewer, owner, ownerName, tabId });
    if (shown.status === 'gone') {
      setError({
        summary: t('This tab is no longer open'),
        ...(remote ? { recovery: t('Complete this step on your PC, then press Done.') } : {}),
        error: shown.message,
      });
    } else if (shown.status === 'failed') {
      setError(takeoverPageOpenNotice(shown.message, remote));
    }
    return shown.status === 'shown';
  };
  return {
    owner,
    viewer,
    remote,
    /** The Chrome import opens in the transcript's pane, or the docked card's host's. */
    importSession: transcriptSessionId || hostSessionId,
    /** A server window has no page of the browser that is on this PC. */
    available: Boolean(viewer && browserPageRequestsAvailable() && !isSshConnectionWindow()),
    show,
  };
}

/** The icon of the page a request is about: the one it came with, else the one this PC's browser has, or gets while the
 *  card waits (a request made as its page opens is ahead of the icon). */
function useRequestIcon(request: Record<string, unknown> | null): string | undefined {
  const carried = safeApprovalImageUrl(request?.favicon);
  const seen = useBrowserPageIdentity(carried ? '' : String(request?.url || request?.origin || ''));
  return carried ?? seen?.favicon;
}

/** Where a sign-in stands. `away`: this client can neither show the page nor take what is typed. */
type SignInStep = 'away' | 'asked' | 'open' | 'refused' | 'accounts' | 'form' | 'code';

/** Every sign-in's card: it asks, hands the page over, or takes what is typed. Its state is the request's and its
 *  PC's browser's, so a reload, a second window and a phone show the same. */
function SignInCard({
  approval,
  resolve,
  settled = null,
  queue,
  hostSessionId = '',
  claimPageOpen,
  signIn,
}: ApprovalCardProps & { signIn: NonNullable<ApprovalModel['signIn']> }) {
  const id = String(approval.id ?? '');
  const model = approvalCardModel(approval);
  const secret = model.kind === 'secret';
  const api = desktopApi();
  const decision = useApprovalDecision(id, resolve, settled);
  const { decide, decided, resolving, error, setError } = decision;
  const page = useHandoverPage(approval, hostSessionId, setError);
  const waiting = !secret && !settled && !decided;
  const controlReady = useControlReady(id, page.owner, waiting);
  // The PC forgets the page as the answer lands, a moment before the card goes: the card keeps what it showed.
  const host = useLoginTakeover(page.owner, id, waiting && !resolving);
  const entry = useSecretEntry(model, decision);
  const own = useOwnWords(hostSessionId, id, !settled);
  const owner = useOwnerChip(approval, hostSessionId, approvalChainLabel(approval.chain));
  const [shown, setShown] = useState(false);
  const [busyWith, setBusyWith] = useState<'page' | 'account' | ''>('');
  const [chosen, setChosen] = useState<string | null>(null);
  useConversationReleaseHold(() => !settled && entry.typed(), true);
  const icon = useRequestIcon(asRecord(secret ? approval.secret : approval.takeover));
  // Another device hears of the icon from the PC whose browser holds the page.
  const favicon = icon ?? safeApprovalImageUrl(host?.favicon);
  const { owner: ownerSession, viewer } = page;
  useEffect(() => {
    if (!waiting || !ownerSession) return undefined;
    const request = { id, viewer, favicon: favicon ?? '', stopping: !controlReady };
    return holdBrowserTakeover(ownerSession, signIn.tab, request);
  }, [waiting, ownerSession, signIn.tab, id, viewer, favicon, controlReady]);

  const canOpen =
    page.available &&
    Boolean(page.remote ? api?.remoteBrowserControl || api?.remoteBrowserStream : api?.browserTakeoverOpen);
  const canImport = Boolean(page.importSession && api?.browserProfileImportSources);
  // Saved logins are offered only with the page they may be filled into, and on the PC that holds them.
  const accounts = canOpen && !page.remote && api?.browserCredentialFill && model.fillId ? model.accounts : [];
  // The picked saved login ('': sign in by hand).
  const picked = chosen ?? accounts[0]?.id ?? '';
  const handsOver = canOpen && signIn.handsOver;
  // Merely in view, the page leaves the choice of a saved login open.
  const taken = signIn.opened || shown || (host?.opened === true && host.inView === undefined);
  let step: SignInStep = 'asked';
  if (secret) {
    if (typeof api?.provideSecretInput === 'function') step = model.secretForm === 'otp' ? 'code' : 'form';
    else if (!handsOver) step = 'away';
  } else if (host?.refusedProvider) step = 'refused';
  else if (accounts.length > 0 && !taken) step = 'accounts';
  else if (taken || host?.opened) step = 'open';
  else if (!canOpen) step = 'away';

  const openPage = async () => {
    setError('');
    setBusyWith('page');
    try {
      let tab = signIn.tab;
      if (!page.remote) {
        const reply = await api?.browserTakeoverOpen?.(page.owner, id);
        if (!reply || reply.status === 'failed') {
          setError(takeoverPageOpenNotice(reply?.message ?? '', false));
          return;
        }
        tab = reply.tabId || tab;
      }
      // A phone that cannot show the page says to finish on the PC and press Done.
      if ((await page.show(tab)) || page.remote) setShown(true);
    } catch (reason) {
      setError(takeoverPageOpenNotice(reason instanceof Error ? reason.message : String(reason), page.remote));
    } finally {
      setBusyWith('');
    }
  };
  const openPageRef = useRef(openPage);
  openPageRef.current = openPage;
  const followsSecret = signIn.opened && waiting && controlReady && canOpen;
  useEffect(() => {
    if (followsSecret && claimPageOpen?.()) void openPageRef.current();
  }, [followsSecret, claimPageOpen]);
  const fillAccount = async () => {
    setError('');
    setBusyWith('account');
    const filled = await Promise.resolve(api?.browserCredentialFill?.(page.owner, picked, model.fillId)).catch(
      () => undefined
    );
    setBusyWith('');
    if (filled?.passwordFilled) return decide({ approved: true, response: 'done', reason: 'saved_login' });
    // A two-step sign-in took the username alone: the user goes on in its page.
    if (filled?.usernameFilled) return openPage();
    setError(
      filled?.reason === 'page-changed'
        ? t('The sign-in page changed, so the saved login was not filled.')
        : t('The saved login could not be filled on this page.')
    );
  };

  const newPassword = model.secretForm === 'new-password';
  // Until the agent has stopped, nothing that opens, fills or hands back the page can be chosen.
  const blocked = !controlReady || busyWith !== '';
  const pageOpens = secret ? handsOver : canOpen;
  /** From the card of a secret its page goes on as the takeover of it. */
  const toPage = () => void (secret ? decide(BROWSER_SECRET_SELF_DECISION) : openPage());
  const signInThere: ApprovalButton = { label: t('Open sign-in'), disabled: !secret && blocked, onClick: toPage };
  const done: ApprovalButton = {
    label: t('Done'),
    disabled: blocked,
    onClick: () => void decide({ approved: true, response: 'done' }),
  };
  const importChrome = () => requestBrowserImport(page.importSession);
  const logIn: ApprovalButton = { label: t('Log in'), disabled: blocked, onClick: () => void fillAccount() };
  const forward: Record<SignInStep, ApprovalButton[]> = {
    away: [],
    asked: [signInThere],
    open: [done],
    refused: [canImport ? { label: t('Import'), onClick: importChrome } : done],
    accounts: [...(host?.inView ? [done] : []), ...(picked ? [logIn] : [])],
    form: [{ label: newPassword ? t('Enter') : t('Log in'), onClick: entry.submit }],
    code: [{ label: t('Enter'), onClick: entry.submit }],
  };
  const steps = step === 'accounts' && !forward.accounts.length ? [signInThere] : forward[step];
  const buttons: ApprovalButton[] = [
    {
      label: t('Cancel'),
      deny: true,
      onClick: () => void decide(secret ? { approved: false, response: 'skip' } : { approved: false }),
    },
    ...steps.map((button, index) => (index === steps.length - 1 ? { ...button, tone: 'primary' as const } : button)),
  ];

  let title = signIn.title;
  let line = '';
  if (step === 'away') title = secret ? t('Enter it on your PC') : t('Sign in on your PC');
  else if (step === 'refused') {
    title = t('{{provider}} blocked sign-in', { provider: host?.refusedProvider ?? '' });
    if (canImport) line = t('Import your sign-in from Chrome');
  } else if (step === 'open' && host?.tabGone) line = t('This tab is no longer open');
  // Under a title that names the site by its host, the host is said already, unless it is the way to the page.
  const named = step !== 'away' && step !== 'refused' && signIn.host.replace(/^www\./, '') === signIn.site;
  return (
    <ApprovalPrompt
      title={title}
      favicon={favicon}
      icon={<Globe />}
      announce={step === 'refused' ? `${title}. ${line}` : ''}
      target={owner}
      queue={queue}
      buttons={buttons}
      focus="card"
      enterAllows
      own={own}
      onSend={takesInstead() ? (words) => void answerInstead(words, decide) : undefined}
      status={approvalSettledStatus('takeover', settled)}
      error={error}
      busy={resolving || entry.sending}
      kind="sign-in"
      data={{ 'data-step': step }}
    >
      {(pageOpens || !named) && (
        <ApprovalWhere
          address={pageOpens ? addressOf(signIn.url) : signIn.host}
          onOpen={pageOpens && !settled ? toPage : undefined}
          disabled={resolving || entry.sending || (!secret && blocked)}
        />
      )}
      {line && <p className="approval-text">{line}</p>}
      {(step === 'form' || step === 'code') && (
        <SecretFields
          form={model.secretForm}
          length={model.secretLength}
          label={newPassword ? t('New password') : t('Password')}
          note={step === 'form' ? t('The agent never sees the password.') : t('The agent never sees this.')}
          disabled={resolving || Boolean(settled)}
          entry={entry}
        />
      )}
      {step === 'accounts' && (
        <SavedAccounts
          name={`approval-account-${id}`}
          accounts={accounts}
          picked={picked}
          disabled={resolving || busyWith !== ''}
          onPick={setChosen}
        />
      )}
      {(step === 'asked' || step === 'open') && !secret && canImport && (
        <ApprovalWay label={t('Import from Chrome')} disabled={resolving} onClick={importChrome} />
      )}
      <ApprovalOwnWords besideValue={step === 'form' || step === 'code'} />
    </ApprovalPrompt>
  );
}

/** A paired phone's PC may predate `instead`, and refuses it. */
function takesInstead(): boolean {
  return desktopApi()?.remoteInsteadRefused !== true;
}

/** The person's own words in place of done or cancel (shared/handoff-answer.ts). */
function answerInstead(words: string, decide: (decision: ToolApprovalDecision) => Promise<void>): Promise<void> | null {
  const decision = insteadDecision(words);
  return decision && decide(decision);
}

/** The page's saved logins (masked), and another account by hand. */
function SavedAccounts({
  name,
  accounts,
  picked,
  disabled,
  onPick,
}: {
  name: string;
  accounts: { id: string; label: string }[];
  picked: string;
  disabled: boolean;
  onPick(id: string): void;
}) {
  return (
    <div className="approval-accounts" role="radiogroup" aria-label={t('Saved logins')}>
      {[...accounts, { id: '', label: t('Use another account') }].map((account) => (
        <label
          key={account.id || 'other'}
          className="approval-account"
          data-selected={picked === account.id || undefined}
        >
          <input
            type="radio"
            name={name}
            value={account.id}
            checked={picked === account.id}
            disabled={disabled}
            onChange={() => onPick(account.id)}
          />
          <span className="approval-account-label">{account.label}</span>
        </label>
      ))}
    </div>
  );
}

/** The mark before the title: what kind of thing the request touches. */
function cardIcon(model: ApprovalModel): ReactNode {
  if (model.kind === 'secret') return <KeyRound />;
  if (model.kind === 'takeover') return model.surface === 'computer' ? <Monitor /> : <Globe />;
  if (model.kind === 'outbound') {
    if (['email', 'message'].includes(model.action)) return <Mail />;
    if (model.action === 'payment') return <CreditCard />;
    if (['delete', 'trash'].includes(model.action)) return <Trash2 />;
    return model.action === 'form' ? <Globe /> : <Send />;
  }
  if (model.office || toolKind(model.callName) === 'edit') return <FileText />;
  return model.toolId.startsWith('mcp__') ? <Plug /> : <SquareTerminal />;
}

/** The app or service at the head's right end; a command's or an edit's folder, where it has one, says where instead. */
function cardService(approval: Approval, model: ApprovalModel): string {
  const here = ['command', 'edit'].includes(toolKind(model.callName)) && !model.agentLabel;
  return here && workFolder(approval) ? '' : model.service;
}

/** The line under a value's field: where the core puts it (a page's address or an app's name), and that the agent does not
 *  see it. */
function valueNote(destination = ''): string {
  if (!destination) return t('The agent never sees this.');
  const place = /^https?:\/\//i.test(destination) ? shortAddress(addressOf(destination)) : destination;
  return t('Goes into {{place}}. The agent never sees it.', { place: spelled(place) });
}

/** Where a secret or a hand-over happens: the page and its whole address, or the window. */
function cardWhere(approval: Approval, model: ApprovalModel): { name: string; address: string } | null {
  if (model.kind === 'secret') {
    const secret = asRecord(approval.secret);
    const origin = String(secret?.origin || '');
    const pageTitle = String(secret?.pageTitle || '').trim();
    return {
      name: pageTitle || (origin ? loginSiteLabel(origin) : t('Secret value')),
      address: origin ? addressOf(origin) : String(secret?.field || secret?.target || ''),
    };
  }
  if (model.kind !== 'takeover') return null;
  const target = model.takeoverTarget;
  if (model.surface === 'computer') return { name: target?.app || t('This PC'), address: target?.label ?? '' };
  const takeover = asRecord(approval.takeover);
  const url = String(takeover?.url || '');
  const pageTitle = String(takeover?.pageTitle || '').trim();
  return {
    name: pageTitle || (url ? loginSiteLabel(url) : t('Browser')),
    address: url ? addressOf(url) : (target?.label ?? ''),
  };
}

type ApprovalModel = ReturnType<typeof approvalCardModel>;

/** The settled line once another device answered; undefined while unanswered. */
function approvalSettledStatus(kind: ApprovalModel['kind'], settled: ApprovalCardProps['settled']): string | undefined {
  if (!settled) return undefined;
  const device = settled.device;
  if (kind === 'takeover') {
    return settled.approved ? t('Done on {{device}}', { device }) : t('Cancelled on {{device}}', { device });
  }
  return settled.approved ? t('Allowed from {{device}}', { device }) : t('Denied from {{device}}', { device });
}

/** Whom or what an outbound action reaches: a payment's amount, what a deletion removes, the mails a trash moves, else
 *  the target; null when its facts or its command say it. */
function outboundTarget(model: ApprovalModel): ReactNode {
  const { details, target } = model;
  if (model.action === 'payment') {
    const terms = [target, details.currency, details.recurrence].filter(Boolean).join(' · ');
    return <ApprovalTarget className="approval-amount" main={amountText(details)} sub={terms} />;
  }
  if (model.action === 'delete' && !model.unverified) {
    const count = [t('{{n}} items', { n: details.count || '1' }), sizeText(details.size)].filter(Boolean).join(' · ');
    return <ApprovalTarget className="approval-amount" main={target || count} sub={target ? count : undefined} />;
  }
  if (model.action === 'trash' && details.messages) {
    return (
      <ul className="approval-lines">
        {details.messages.split('\n').map((line) => (
          <li key={line}>{spelled(line)}</li>
        ))}
        {details.more && (
          <li key="more" data-quiet="">
            {t('and {{n}} more', { n: details.more })}
          </li>
        )}
        {model.account && (
          <li key="account" data-quiet="">
            {t('Mail in {{account}}', { account: model.account })}
          </li>
        )}
      </ul>
    );
  }
  if (!target || model.action === 'email') return null;
  return <ApprovalTarget main={target} sub={model.detail ? undefined : mailAccountNote(model.action, model.account)} />;
}

/** An email's envelope, and the account a command writes with. */
function outboundFacts(model: ApprovalModel): ApprovalFact[] {
  if (model.kind !== 'outbound') return [];
  const email = model.action === 'email';
  const { to, cc, bcc, subject } = model.details;
  return [
    { label: t('To'), value: email ? to || model.target : '' },
    { label: t('Cc'), value: email ? cc : '' },
    { label: t('Bcc'), value: email ? bcc : '' },
    { label: t('Subject'), value: email ? subject : '' },
    { label: t('Account'), value: email || model.detail ? model.account : '' },
  ].filter((fact) => fact.value);
}

/** The editable text an action sends, with the way back to the original. */
export function ApprovalTextEditor({
  text,
  payload,
  disabled,
  settled,
  onChange,
}: {
  text: string;
  payload: string;
  disabled: boolean;
  settled: boolean;
  onChange(text: string): void;
}) {
  const edited = text !== payload;
  return (
    <>
      <ApprovalWords form="text" className="approval-edit">
        <textarea
          value={text}
          maxLength={40_000}
          rows={1}
          disabled={disabled}
          aria-label={t('Text to send, editable')}
          spellCheck={false}
          onChange={(event) => onChange(event.target.value)}
        />
      </ApprovalWords>
      {!settled && (
        <div className="approval-edit-row">
          <span className="approval-hint">
            {edited ? t('Edited · the edited text is sent') : t('Click the text to edit it')}
          </span>
          {edited && (
            <button type="button" className="approval-more" disabled={disabled} onClick={() => onChange(payload)}>
              {t('Back to original')}
            </button>
          )}
        </div>
      )}
    </>
  );
}

/** Up to four preview pages of an office transaction. */
function officePreviewImages(args: Record<string, unknown> | null | undefined): Record<string, unknown>[] {
  const preview = asRecord(args?.preview);
  const visualDiff = asRecord(preview?.visualDiff);
  return [
    ...(Array.isArray(preview?.images) ? preview.images : []),
    ...(Array.isArray(visualDiff?.images) ? visualDiff.images : []),
  ]
    .map(asRecord)
    .filter((image): image is Record<string, unknown> => Boolean(image?.path))
    .slice(0, 4);
}

function OfficeApprovalPages({ images }: { images: Record<string, unknown>[] }) {
  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: the preview strip is a plain container labelled for assistive tech
    <div className="office-approval-preview" aria-label={t('Document preview')}>
      {images.map((image, index) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: preview pages are positional and never reorder
        <figure key={`${String(image.path)}:${index}`}>
          <ApprovalPreviewImage
            path={image.path}
            alt={
              image.kind === 'visual-diff'
                ? t('Visual diff page {{page}}', { page: Number(image.page || index + 1) })
                : t('Preview page {{page}}', { page: Number(image.page || index + 1) })
            }
          />
          <figcaption>{image.kind === 'visual-diff' ? t('Visual diff') : t('Preview')}</figcaption>
        </figure>
      ))}
    </div>
  );
}

/** An office review's facts: the document, how much changed, its preview file and how far it looks different. */
function officeFacts(args: Record<string, unknown> | null | undefined): ApprovalFact[] {
  const transaction = asRecord(args?.transaction);
  const summary = asRecord(asRecord(transaction?.diff)?.summary);
  const preview = asRecord(args?.preview);
  const visualDiff = asRecord(preview?.visualDiff);
  // The review's own id is for support, not for the answer: the document's tooltip.
  const id = transaction?.id ? String(transaction.id) : undefined;
  return [
    ...(args?.document ? [{ label: t('Document'), value: String(args.document), code: true, title: id }] : []),
    ...(summary
      ? [
          {
            label: t('Changes'),
            value: t('{{total}} paths · +{{added}} −{{removed}} ~{{modified}}', {
              total: Number(summary.total || 0),
              added: Number(summary.added || 0),
              removed: Number(summary.removed || 0),
              modified: Number(summary.modified || 0),
            }),
          },
        ]
      : []),
    ...(preview?.output ? [{ label: t('Preview'), value: String(preview.output), code: true }] : []),
    ...(visualDiff?.available === true
      ? [
          {
            label: t('Visual diff'),
            value: t('{{percent}}% changed pixels', { percent: Number(visualDiff.changedPercent || 0) }),
          },
        ]
      : []),
  ];
}

type EditFile = { path: string; added: number; removed: number; lines: string[] };

/** The files a patch changes. The patch tool's own form marks its files and moves with `***`; every other line of it is
 *  the change, one of dashes or pluses too. */
function patchFiles(patch: string): EditFile[] {
  const own = /^\*\*\* (?:Add|Update|Delete) File: /m.test(patch);
  const files: EditFile[] = [];
  for (const line of patch.split('\n')) {
    const named = (own ? /^\*\*\* (?:Add|Update|Delete) File: (.+)$/ : /^\+\+\+ (?:b\/)?(.+)$/).exec(line);
    if (named) files.push({ path: named[1].trim(), added: 0, removed: 0, lines: [] });
    const file = files[files.length - 1];
    if (!file) continue;
    if (own && /^\*\*\* (?:Delete File|Move to): /.test(line)) file.lines.push(line);
    if (named || (own ? /^\*\*\*|^@@/ : /^(?:---|\*\*\*|@@|diff |index )/).test(line)) continue;
    if (line.startsWith('+')) file.added += 1;
    else if (line.startsWith('-')) file.removed += 1;
    else continue;
    file.lines.push(line);
  }
  return files;
}

/** A file edit's change as the call carries it, a patch's files or one file from its replacements or its new content,
 *  and the arguments that change does not show; null when nothing says. */
function fileEdit(
  tool: string,
  args: Record<string, unknown> | null
): { files: EditFile[]; rest: Record<string, unknown> } | null {
  if (!args || toolKind(tool) !== 'edit') return null;
  const text = (value: unknown) => (typeof value === 'string' ? value : '');
  const first = (...keys: string[]) => keys.find((key) => text(args[key])) ?? '';
  const without = (record: Record<string, unknown>, shown: string[]) =>
    Object.fromEntries(Object.entries(record).filter(([key]) => !shown.includes(key)));
  const patchKey = first('patch', 'diff', 'input');
  if (patchKey) {
    const files = patchFiles(text(args[patchKey]));
    return files.length ? { files, rest: without(args, [patchKey]) } : null;
  }
  const pathKey = first('file_path', 'path', 'notebook_path');
  const path = text(args[pathKey]);
  const newKey = first('new_string', 'new_source') || 'new_string';
  const content = text(args.content);
  let shown = ['old_string', newKey];
  if (content) shown = ['content'];
  else if (Array.isArray(args.edits)) shown = ['edits'];
  const rest = without(args, [pathKey, ...shown]);
  let pairs = [[text(args.old_string), text(args[newKey])]];
  if (!content && Array.isArray(args.edits)) {
    // An `edit` by lines names the lines it replaces, not their text: its new `text` shows, and the lines stand in `rest`.
    const edits = args.edits.map((edit): Record<string, unknown> => asRecord(edit) ?? { edit });
    const textKey = (edit: Record<string, unknown>) => (text(edit.new_string) ? 'new_string' : 'text');
    pairs = edits.map((edit) => [text(edit.old_string), text(edit[textKey(edit)])]);
    for (const [index, edit] of edits.entries()) {
      const unsaid = without(edit, ['old_string', textKey(edit), 'new_string']);
      if (Object.keys(unsaid).length) rest[`edits ${index + 1}`] = unsaid;
    }
  }
  const lines = content
    ? content.split('\n').map((line) => `+${line}`)
    : pairs.flatMap(([before, after]) => [
        ...(before ? before.split('\n').map((line) => `-${line}`) : []),
        ...(after ? after.split('\n').map((line) => `+${line}`) : []),
      ]);
  if (!path || !lines.length) return null;
  const added = lines.filter((line) => line.startsWith('+')).length;
  return { files: [{ path, added, removed: lines.length - added, lines }], rest };
}

function EditCounts({ file }: { file: EditFile }) {
  return (
    <span className="approval-count">
      <b>+{file.added}</b>
      {file.removed > 0 && <s>−{file.removed}</s>}
    </span>
  );
}

/** The edit's change, whole; several files each under their name and counts. */
function EditDiff({ files }: { files: EditFile[] }) {
  return (
    <ApprovalWords form="diff">
      <div className="approval-diff">
        {files.map((file) => (
          <Fragment key={file.path}>
            {files.length > 1 && (
              <div className="approval-diff-file">
                <span className="approval-file">{spelled(file.path)}</span> <EditCounts file={file} />
              </div>
            )}
            {file.lines.map((line, index) => (
              // biome-ignore lint/suspicious/noArrayIndexKey: diff lines are positional and never reorder
              <div key={index} className="approval-diff-line" data-sign={line[0]}>
                {spelled(line)}
              </div>
            ))}
          </Fragment>
        ))}
      </div>
    </ApprovalWords>
  );
}

/** The one file an edit changes: its folder dimmed, then the name and its counts. */
function EditFileName({ file }: { file: EditFile }) {
  const cut = file.path.replace(/\\/g, '/').lastIndexOf('/') + 1;
  return (
    <p className="approval-file-row">
      <span className="approval-file">
        <span>{spelled(file.path.slice(0, cut))}</span>
        {spelled(file.path.slice(cut))}
      </span>{' '}
      <EditCounts file={file} />
    </p>
  );
}

/** A short option (`--yes`) never breaks after its dashes. */
function unbrokenOptions(command: string): ReactNode {
  return command.split(/(\s+)/).map((part, index) =>
    /^-\S{1,23}$/.test(part) ? (
      // biome-ignore lint/suspicious/noArrayIndexKey: the command's parts are positional and never reorder
      <span key={index} className="approval-option">
        {part}
      </span>
    ) : (
      part
    )
  );
}

/** What the fields of a secret, or of the value a hand-over ends in, hold, and its hand-over to the PC. A value is never React
 *  state: the inputs hold it. A secret is read once, for the local IPC only, and leaves them at once; a hand-over's value may
 *  travel from a phone, so it leaves them once the PC has it or the card is answered another way. */
function useSecretEntry(
  model: ApprovalModel,
  { decide, ended, resolvingRef, setError }: ReturnType<typeof useApprovalDecision<ToolApprovalDecision>>
) {
  const secretRef = useRef<HTMLInputElement | null>(null);
  const usernameRef = useRef<HTMLInputElement | null>(null);
  /** How many code characters are typed (a count, no characters). */
  const [codeFilled, setCodeFilled] = useState(0);
  const saveDefault = useSaveChatLogins(model.secretForm === 'login');
  const [saveLogin, setSaveLogin] = useState<boolean | null>(null);
  const save = saveLogin ?? saveDefault;
  const [sending, setSending] = useState(false);
  const sendingRef = useRef(false);
  /** The card still waits for its answer. */
  const openRef = useRef(false);
  const clear = useCallback(() => {
    for (const { current: field } of [secretRef, usernameRef]) if (field) field.value = '';
    setCodeFilled(0);
  }, []);
  useLayoutEffect(() => {
    openRef.current = !ended;
    if (ended) clear();
    return () => {
      openRef.current = false;
    };
  }, [ended, clear]);
  const send = async (give: () => Promise<boolean | undefined>, decision: ToolApprovalDecision) => {
    sendingRef.current = true;
    setSending(true);
    setError('');
    let failed: ScreenNotice = '';
    try {
      if ((await give()) !== true) failed = t('The PC could not take the value. Please try again.');
    } catch {
      failed = { summary: t('Connection lost'), recovery: t('Try again.'), error: '' };
    }
    sendingRef.current = false;
    setSending(false);
    if (!openRef.current) return;
    if (failed) return setError(failed);
    clear();
    void decide(decision);
  };
  const submit = () => {
    if (resolvingRef.current || sendingRef.current) return;
    const field = secretRef.current;
    const value = field?.value ?? '';
    const otpShort = model.secretForm === 'otp' && value.length < model.secretLength;
    if (!field || !value || otpShort) return void ownedFocus(field);
    const { stepValue } = model;
    if (stepValue) {
      const give = async () => window.mixdogDesktop?.provideHandoffValue?.(stepValue.requestId, value);
      return void send(give, { approved: true, response: 'done' });
    }
    const name = model.secretForm === 'login' ? (usernameRef.current?.value ?? '').trim() : '';
    clear();
    void send(() => provideSecret(model.secretId, value, name, name !== '' && save === true), {
      approved: true,
      response: 'provide-secret',
    });
  };
  return {
    secretRef,
    usernameRef,
    /** `null` while the save default is unknown: no box is offered. */
    save,
    setSaveLogin,
    setCodeFilled,
    submit,
    clear,
    /** The value is on its way to the PC. */
    sending,
    typed: () => codeFilled > 0 || Boolean(secretRef.current?.value || usernameRef.current?.value),
  };
}

/** A sign-in's two fields (id, password), else the one field it asks for (a
 *  password, a secret, a one-time code); each named once, by its placeholder. */
function SecretFields({
  form,
  length,
  label,
  note,
  disabled,
  entry: { secretRef, usernameRef, save, setSaveLogin, setCodeFilled, submit, clear },
}: {
  form: string;
  length: number;
  label: string;
  /** That the agent does not see it. */
  note: string;
  disabled: boolean;
  entry: ReturnType<typeof useSecretEntry>;
}) {
  // As the layout is taken down the inputs are still there to be emptied.
  useLayoutEffect(() => clear, [clear]);
  const submitOnEnter = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key !== 'Enter' || event.repeat || isImeKey(event.nativeEvent)) return;
    event.preventDefault();
    submit();
  };
  if (form === 'otp') {
    // Typing or a paste: the field keeps only the code's characters, and a
    // full code is entered at once.
    const accept = (field: HTMLInputElement) => {
      const code = field.value.replace(/[^0-9A-Za-z]/g, '').slice(0, length);
      if (code !== field.value) field.value = code;
      setCodeFilled(code.length);
      if (code.length === length) submit();
    };
    return (
      <div className="approval-controls" data-code>
        <TextField
          ref={secretRef}
          label={t('Verification code')}
          placeholder={t('Verification code')}
          inputMode="numeric"
          autoComplete="one-time-code"
          maxLength={length * 2}
          disabled={disabled}
          spellCheck={false}
          onInput={(event) => accept(event.currentTarget)}
          onKeyDown={submitOnEnter}
        />
        <p className="approval-note">{note}</p>
      </div>
    );
  }
  return (
    <div className="approval-controls" data-two={form === 'login' || undefined}>
      {form === 'login' && (
        <TextField
          ref={usernameRef}
          label={t('Username or email')}
          placeholder={t('Username or email')}
          maxLength={4_096}
          disabled={disabled}
          autoComplete="off"
          spellCheck={false}
          onKeyDown={submitOnEnter}
        />
      )}
      <PasswordField
        ref={secretRef}
        label={label}
        placeholder={label}
        maxLength={4_096}
        disabled={disabled}
        onKeyDown={submitOnEnter}
      />
      <p className="approval-note">{note}</p>
      {form === 'login' && save !== null && (
        <label className="approval-check">
          <input
            type="checkbox"
            checked={save}
            disabled={disabled}
            onChange={(event) => setSaveLogin(event.target.checked)}
          />
          <span>{t("Save as this site's login")}</span>
        </label>
      )}
    </div>
  );
}

// The one lasting choice 항상 허용 stands for, widest first.
const LASTING_ORDER = ['always', 'agent', 'session'];

/** The card's buttons in reading order: deny, then a lasting allow, then the primary. A choice the request does not
 *  offer is not there. */
function cardButtons(
  rows: CardRow[],
  {
    clickOnly,
    permission,
    threeChoices,
    activate,
  }: {
    clickOnly: boolean;
    permission: ReturnType<typeof permissionChoices>;
    threeChoices: boolean;
    activate: (row: CardRow) => void;
  }
): { buttons: ApprovalButton[]; denyDecision: CardRow['decision'] | undefined } {
  const denyRow = rows.find((row) => typeof row.decision === 'object' && row.decision.approved === false);
  const [primary, ...others] = rows;
  const isAlways = (row: CardRow) => {
    const decision = typeof row.decision === 'object' ? row.decision : null;
    return (
      decision?.remember === 'agent' ||
      decision?.remember === 'always' ||
      decision?.remember === 'session' ||
      (Boolean(decision?.scope) && decision?.scope === permission.always?.id)
    );
  };
  // A permission's scope label (the folder, the host) is the tooltip of the button it widens to.
  const scopeHint = (row: CardRow) => {
    const scope = typeof row.decision === 'object' ? row.decision.scope : undefined;
    const shown = [permission.always, permission.once].find((choice) => choice && choice.id === scope);
    return shown && shown.label !== shown.id ? shown.label : undefined;
  };
  const toButton = (row: CardRow, tone?: ApprovalButton['tone']): ApprovalButton => ({
    label: row.label,
    tone,
    disabled: row.disabled,
    hint: row.desc ?? scopeHint(row),
    always: isAlways(row) || undefined,
    onClick: () => activate(row),
  });
  const clickHint = (button: ApprovalButton): ApprovalButton =>
    clickOnly ? { ...button, hint: t('Allowing takes a click; Enter does not allow.') } : button;
  const denyButton = denyRow ? [{ ...toButton(denyRow), deny: true }] : [];
  if (threeChoices) {
    const once = rows.find(
      (row) => typeof row.decision === 'object' && row.decision.approved === true && !isAlways(row)
    );
    const lastingRank = (row: CardRow) => {
      const remember = typeof row.decision === 'object' ? String(row.decision.remember ?? '') : '';
      const rank = LASTING_ORDER.indexOf(remember);
      return rank < 0 ? LASTING_ORDER.length : rank;
    };
    const lasting = rows.filter(isAlways).sort((a, b) => lastingRank(a) - lastingRank(b))[0];
    const main = once ?? lasting;
    return {
      buttons: [
        ...denyButton,
        ...(once && lasting ? [toButton(lasting)] : []),
        ...(main ? [clickHint(toButton(main, 'primary'))] : []),
      ],
      denyDecision: denyRow?.decision,
    };
  }
  const choices = others.filter((row) => row !== denyRow).map((row) => toButton(row));
  const main = primary === denyRow ? [] : [clickHint(toButton(primary, 'primary'))];
  return { buttons: [...denyButton, ...choices, ...main], denyDecision: denyRow?.decision };
}

/** The card's one decision path: a decision in flight blocks the next, an
 *  unconfirmed refusal is retryable, and a failure is worded for the card. */
export function useApprovalDecision<Decision>(
  id: string,
  resolve: (decision: Decision) => Promise<unknown>,
  settled: ApprovalCardProps['settled']
) {
  const [resolving, setResolving] = useState(false);
  const [decided, setDecided] = useState(false);
  /** Answered, here or elsewhere. */
  const ended = Boolean(settled) || decided;
  useApprovalCardEnd(id, ended);
  const [error, setError] = useState<ScreenNotice>('');
  const resolvingRef = useRef(false);
  const decide = async (decision: Decision) => {
    if (resolvingRef.current || settled) return;
    resolvingRef.current = true;
    noteApprovalDecision();
    setError('');
    setResolving(true);
    try {
      const accepted = await resolve(decision);
      // Recorded, or confirmed decided elsewhere: the buttons stay disabled
      // until the request leaves the snapshot. An unconfirmed refusal is retryable.
      if (accepted === 'unconfirmed') {
        resolvingRef.current = false;
        setResolving(false);
        return;
      }
      if (typeof accepted === 'boolean') {
        releaseApprovalCardState(id);
        setDecided(true);
        return;
      }
      setError(t('This decision could not be saved. Please try again.'));
    } catch (reason) {
      const detail = reason instanceof Error ? reason.message : String(reason || '');
      setError(
        detail
          ? t('This decision could not be saved: {{detail}}', { detail })
          : t('This decision could not be saved. Please try again.')
      );
    }
    resolvingRef.current = false;
    setResolving(false);
  };
  return { decide, decided, ended, resolving, resolvingRef, error, setError };
}

async function provideSecret(secretId: string, value: string, username: string, save: boolean): Promise<boolean> {
  const provide = window.mixdogDesktop?.provideSecretInput;
  try {
    if (username) await provide?.(`${secretId}${SECRET_USERNAME_SUFFIX}`, username);
    if (save) await provide?.(`${secretId}${SECRET_SAVE_SUFFIX}`, '1');
    return (await provide?.(secretId, value)) === true;
  } catch {
    return false;
  }
}

/** One-line cause when a takeover's page fails to open, with a PC fallback on remote surfaces and the raw error behind details. */
function takeoverPageOpenNotice(message: string, remote: boolean): ScreenNotice {
  const lower = message.toLowerCase();
  let summary: string;
  if (
    lower.includes('desktop app is unavailable') ||
    lower.includes('noclaimant') ||
    lower.includes('capabilityunavailable') ||
    lower.includes('browser use is unavailable')
  ) {
    summary = remote ? t('The PC browser is unavailable right now.') : t('Could not open the browser page.');
  } else if (lower.includes('browser tabs are unavailable')) {
    summary = remote ? t('Browser tabs are unavailable on this PC.') : t('Could not open the browser page.');
  } else if (
    lower.includes('tab id is invalid') ||
    lower.includes('document token is invalid') ||
    lower.includes('document id is invalid')
  ) {
    summary = t('Could not identify which browser tab to open.');
  } else if (
    remote &&
    (lower.includes('connection') ||
      lower.includes('disconnected') ||
      lower.includes('timed out') ||
      lower.includes('timeout') ||
      lower.includes('aborted') ||
      lower.includes('network'))
  ) {
    summary = t('Could not reach your PC to open the browser page.');
  } else {
    summary = remote ? t('Could not open the PC browser here.') : t('Could not open the browser page.');
  }
  return {
    summary,
    ...(remote ? { recovery: t('Complete this step on your PC, then press Done.') } : {}),
    error: message,
  };
}

function ToolApprovalCard({
  approval,
  resolve,
  agentMode = false,
  settled = null,
  meta,
  queue,
  hostSessionId = '',
}: ApprovalCardProps) {
  const id = String(approval.id ?? '');
  const model = approvalCardModel(approval);
  // A session this chat handed work to asks as it does in its own pane (a
  // bot's chat names its bot, a task session is the Lead's), not as this chat.
  const handoff = approvalHandoffTarget(approval, hostSessionId);
  const { agentName } = useRequester(approval, handoff ? Boolean(handoff.agentId) : agentMode);
  const handoffChip = useHandoffChip(handoff);
  const args = asRecord(approval.args);
  const decision = useApprovalDecision(id, resolve, settled);
  const { decide, decided, resolving, error, setError } = decision;
  const page = useHandoverPage(approval, hostSessionId, setError);
  const siteIcon = useRequestIcon(asRecord(model.kind === 'secret' ? approval.secret : approval.takeover));
  const { owner: takeoverSessionId, viewer } = page;
  const controlReady = useControlReady(id, takeoverSessionId, model.kind === 'takeover' && !settled && !decided);
  const browserTakeover = model.kind === 'takeover' && model.surface === 'browser' && !settled;
  // While it waits, a phone tap on the streamed page raises the soft keyboard, and a view of the page over this card can
  // finish it.
  const takeoverTab = model.takeoverTarget?.tab ?? '';
  const endsInValue = model.stepValue !== null;
  useEffect(() => {
    if (!browserTakeover || !takeoverSessionId) return undefined;
    return holdBrowserTakeover(takeoverSessionId, takeoverTab, {
      id,
      viewer,
      favicon: siteIcon ?? '',
      step: true,
      value: endsInValue,
      stopping: !controlReady,
    });
  }, [browserTakeover, takeoverSessionId, takeoverTab, id, viewer, siteIcon, endsInValue, controlReady]);
  const openScreen = remoteScreenAvailable(desktopApi(), isMobileRemoteSurface());
  const [text, setText] = useState(() => takeHandedOver<string>(hostSessionId, `approval:${id}`) ?? model.payload);
  const entry = useSecretEntry(model, decision);
  const own = useOwnWords(hostSessionId, id, !settled);
  const phone = usePhoneSurfaceMarked();
  const edited = model.editable.length > 0 && text !== model.payload;
  useHandedOver(hostSessionId, `approval:${id}`, () => (!settled && edited ? text : undefined));
  // Changed text or a partly filled sign-in form not sent yet keeps the
  // conversation; a field's value is only tested for emptiness, never kept.
  useConversationReleaseHold(() => !settled && (edited || entry.typed()), true);
  // The desktop API supplies both; a paired phone's takes no secret, and a hand-over's value from a PC that says so.
  const api = desktopApi();
  const secretEntry = typeof (model.stepValue ? api?.provideHandoffValue : api?.provideSecretInput) === 'function';
  const chain = approvalChainLabel(approval.chain);
  const owner = useOwnerChip(approval, hostSessionId, chain);
  const handsOver = model.kind === 'secret' || model.kind === 'takeover';
  const rows = approvalCardRows(model, {
    agentName,
    officeLabel: officeChoice(args).label,
    controlReady,
    secretEntry,
  });
  const disabled = resolving || Boolean(settled);
  const busy = disabled || entry.sending;

  // The page it is about, or on a phone the PC's whole screen for a step in a window.
  const secret = asRecord(approval.secret);
  const inWindow = (secret ? secret.surface : model.surface) === 'computer';
  let openPlace: (() => void) | undefined;
  if (!settled && !inWindow && page.available) {
    openPlace = () => void page.show(takeoverTab || String(secret?.tab || ''));
  } else if (!settled && model.surface === 'computer' && openScreen) {
    openPlace = () => {
      setError('');
      openRemoteScreen();
    };
  }

  const activate = (row: CardRow) => {
    if (row.disabled) return;
    if (row.decision === 'secret') return entry.submit();
    const decision = row.decision;
    void decide(
      row.edits && edited
        ? { ...decision, response: 'edit-and-approve', editedArgs: { [model.editable[0]]: text } }
        : decision
    );
  };

  const clickOnly = approvalAllowIsPointerOnly(approval);
  const permission = permissionChoices(model.kind === 'permission' ? model.scopes : []);
  const threeChoices =
    model.kind === 'permission' ||
    (model.kind === 'approval' && !model.office) ||
    (model.kind === 'outbound' && model.action !== 'payment' && model.action !== 'delete');
  const { buttons, denyDecision } = cardButtons(rows, { clickOnly, permission, threeChoices, activate });
  const sendWords = (words: string) => {
    if (handsOver) return void answerInstead(words, decide);
    if (typeof denyDecision === 'object') void decide({ ...denyDecision, reason: words });
  };
  const status = approvalSettledStatus(model.kind, settled);
  const ownSession = String(approval.sessionId || '');
  const surface = String(approval.surfaceSessionId || '');
  const sessionLink =
    !handsOver && ownSession && surface && ownSession !== surface && ownSession !== hostSessionId
      ? { sessionId: ownSession, label: t('Open session'), handoff: Boolean(handoff) }
      : null;
  // The conversation's own agent goes without saying. Another one asking in it is named: a delegated one by its chain,
  // a session this chat handed work to by its own name, any other by its session's title.
  const ownChat = ownSession !== '' && ownSession === hostSessionId;
  let requester = handsOver || handoff?.agentId || ownChat ? '' : chain;
  if (!requester && sessionLink && !handoffChip) requester = owner?.name ?? '';

  const edit = model.kind === 'approval' ? fileEdit(model.callName.toLowerCase(), args) : null;
  const edits = edit?.files;
  const command = !edits && !model.facts && Boolean(model.detail);
  const cardText = model.connector ? connectorChangeText(agentName, model.connector) : model.text;
  // The runtime's reason says what the request grants: always shown. Without one, a command, an edit or an app's
  // arguments say what they do themselves.
  const reason = model.kind === 'approval' && textOf(approval.reason).trim() ? cardText : '';
  const sentence =
    model.kind !== 'outbound' && model.kind !== 'secret' && !model.office && !edits && !model.detail ? cardText : '';
  // A command's or an edit's folder and the reason, on one quiet line.
  const quiet = command || edits ? [workFolder(approval), reason].filter(Boolean) : [];
  let note = quiet.length || sentence ? '' : reason;
  // Only the command itself says what an unknown change is.
  if (model.action === 'remote_write') note = t('What this command changes could not be confirmed.');
  const facts: ApprovalFact[] = [
    ...outboundFacts(model),
    ...(model.requestAccount ? [{ label: t('Account'), value: model.requestAccount }] : []),
    ...(model.office ? officeFacts(args) : []),
    ...(model.facts ?? (edit ? leftOutFacts(approval, edit.rest) : model.leftOut)),
  ];
  const where = cardWhere(approval, model);
  const pageSnapshot =
    model.kind === 'secret'
      ? parseApprovalPageSnapshot(asRecord(approval.secret)?.snapshot)
      : model.kind === 'takeover' && model.surface === 'browser'
        ? parseApprovalPageSnapshot(asRecord(approval.takeover)?.snapshot)
        : undefined;
  const officePages = model.office ? officePreviewImages(args) : [];
  // On a phone the row that opens the page carries its picture.
  const rowPicture = phone && openPlace ? pageSnapshot?.dataUrl : undefined;
  let visual: ReactNode;
  if (officePages.length) visual = <OfficeApprovalPages images={officePages} />;
  else if (pageSnapshot && !rowPicture)
    visual = <ApprovalPageSnapshot snapshot={pageSnapshot} label={model.title} onOpen={openPlace} />;
  let title = model.kind === 'outbound' ? actionQuestion(model.action) : model.title;
  if (model.kind === 'secret' && !secretEntry) title = t('Enter it on your PC');
  const takesValue = model.kind === 'secret' || endsInValue;
  const ownWords = <ApprovalOwnWords besideValue={takesValue && secretEntry} />;
  return (
    <ApprovalPrompt
      title={title}
      favicon={siteIcon}
      icon={cardIcon(model)}
      service={cardService(approval, model)}
      tooltip={model.toolId || undefined}
      requester={requester}
      target={handsOver ? owner : handoffChip}
      deadline={model.kind === 'secret' ? approvalDeadline(approval) : undefined}
      sessionLink={sessionLink}
      queue={queue}
      corner={meta}
      buttons={buttons}
      focus={handsOver ? 'card' : clickOnly ? 'deny' : 'primary'}
      enterAllows={!clickOnly}
      own={own}
      onSend={handsOver && !takesInstead() ? undefined : sendWords}
      status={status}
      error={error}
      busy={busy}
      kind={model.kind}
    >
      {command && (
        <ApprovalWords form="mono">
          <pre className="approval-detail">{unbrokenOptions(spelled(model.detail))}</pre>
        </ApprovalWords>
      )}
      <ApprovalTop visual={visual} below={handsOver && ownWords}>
        {where && <ApprovalWhere {...where} picture={rowPicture} onOpen={openPlace} />}
        {quiet.length > 0 && (
          <p className="approval-quiet">
            {quiet.map((part, index) => (
              <Fragment key={part}>
                {index > 0 && ' · '}
                <span>{spelled(part)}</span>
              </Fragment>
            ))}
          </p>
        )}
        {sentence && <ApprovalText>{sentence}</ApprovalText>}
        {outboundTarget(model)}
        {facts.length > 0 && <ApprovalFacts facts={facts} />}
        {edits?.length === 1 && <EditFileName file={edits[0]} />}
        {takesValue && secretEntry && (
          <SecretFields
            form={model.secretForm}
            length={model.secretLength}
            label={model.stepValue?.name || (model.secretForm === 'login' ? t('Password') : t('Secret value'))}
            note={valueNote(model.stepValue?.destination)}
            disabled={disabled}
            entry={entry}
          />
        )}
        {model.stepValue && !secretEntry && <p className="approval-note">{t('Enter it on your PC')}</p>}
        {model.kind === 'secret' && model.secretForm === 'otp' && secretEntry && (
          <ApprovalWay
            label={t('Do it yourself')}
            disabled={busy}
            onClick={() => void decide(BROWSER_SECRET_SELF_DECISION)}
          />
        )}
        {model.signedOut && page.importSession && api?.browserProfileImportSources && (
          <ApprovalWay
            lead={t('Signed out?')}
            label={t('Import from Chrome')}
            disabled={disabled}
            onClick={() => requestBrowserImport(page.importSession)}
          />
        )}
      </ApprovalTop>
      {model.facts && <ApprovalRaw text={model.detail} />}
      {edits && <EditDiff files={edits} />}
      {model.editable.length > 0 && (
        <ApprovalTextEditor
          text={text}
          payload={model.payload}
          disabled={disabled}
          settled={Boolean(settled)}
          onChange={setText}
        />
      )}
      {note && <p className="approval-note">{spelled(note)}</p>}
      {model.action === 'delete' && !model.unverified && (
        <p className="approval-note" data-danger="">
          {t('Skips the trash and cannot be undone')}
        </p>
      )}
      {!handsOver && ownWords}
    </ApprovalPrompt>
  );
}

/** What an approval decided, named for the one line that reports it after
 *  another device answered ("Send an email"). */
export function approvalRecordLabel(approval: Approval): string {
  const model = approvalCardModel(approval);
  if (model.kind === 'outbound') return actionLabel(model.action);
  if (model.signIn) return model.signIn.site;
  if (model.office) return model.service;
  if (model.kind === 'takeover') return t('Do it yourself');
  if (model.kind === 'secret') return t('Enter a secret');
  if (model.kind === 'permission' || model.kind === 'connector') return t('Permission request');
  return toolActionNoun(String(approval.name || '')) || t('Tool approval required');
}

// Held requests: which pending home-thread rows already settled. The row that
// settles one arrives later in the same thread; the conversation publishes the
// settled ids per session so the earlier row's card can fold away.
const heldSettled = new Map<string, ReadonlyMap<string, string>>();
const heldReaders = new Map<string, number>();
const heldListeners = new Set<() => void>();
const subscribeHeld = (listener: () => void) => {
  heldListeners.add(listener);
  return () => heldListeners.delete(listener);
};
const notifyHeld = () => {
  for (const listener of heldListeners) listener();
};

/** Retains `sessionId`'s held-settlement table while a conversation pane shows it; drops it when the last pane leaves. */
export function retainHeldSettlements(sessionId: string): () => void {
  if (!sessionId) return () => {};
  heldReaders.set(sessionId, (heldReaders.get(sessionId) ?? 0) + 1);
  let released = false;
  return () => {
    if (released) return;
    released = true;
    const remaining = (heldReaders.get(sessionId) ?? 1) - 1;
    if (remaining > 0) {
      heldReaders.set(sessionId, remaining);
      return;
    }
    heldReaders.delete(sessionId);
    if (heldSettled.delete(sessionId)) notifyHeld();
  };
}

/** Record the settled held requests of `sessionId`'s transcript (`status|device`). */
export function publishHeldSettlements(sessionId: string, items: readonly TranscriptItem[]): void {
  const next = heldSettlementsOf(items);
  const previous = heldSettled.get(sessionId) ?? NO_SETTLEMENTS;
  if (previous === next) return;
  if (previous.size === next.size && [...next].every(([key, value]) => previous.get(key) === value)) return;
  if (next.size) heldSettled.set(sessionId, next);
  else heldSettled.delete(sessionId);
  notifyHeld();
}

const NO_SETTLEMENTS: ReadonlyMap<string, string> = new Map();
/** The settled held requests of a transcript, each as its newest row states it (`status|device`), carried on from the
 *  list a frame made it from (list-carry.ts). */
const heldSettlementsOf = carriedLatest((item: TranscriptItem) => {
  const held = asRecord(item?.heldRequest);
  if (!held?.id || held.status === 'pending') return undefined;
  return [String(held.id), `${held.status}|${String(held.device || '')}`] as const;
});

function heldApproval(held: Record<string, unknown>): Approval {
  const action = String(held.action || '');
  const urlArgs = held.target ? { url: held.target } : {};
  return {
    id: String(held.id),
    name: String(held.tool || ''),
    kind: held.kind === 'outbound' ? 'outbound' : 'approval',
    reason: String(held.reason || ''),
    ...(held.account ? { account: String(held.account) } : {}),
    agentId: String(held.agentId || ''),
    remember: Array.isArray(held.remember) ? held.remember : ['once'],
    ...(held.kind === 'outbound'
      ? {
          outbound: {
            category: action,
            target: held.target,
            account: held.account,
            payload: held.payload || '',
            editable: held.editable || [],
            details: held.details || {},
          },
        }
      : { args: urlArgs }),
  };
}

/** A held request of an unattended run, in its owner's home thread: the same
 *  card with "<routine> 실행 · m:ss 남음" while it waits. */
export function HeldRequestCard({ held, sessionId }: { held: Record<string, unknown>; sessionId: string }) {
  const id = String(held.id || '');
  const settledKey = useSyncExternalStore(
    subscribeHeld,
    () => heldSettled.get(sessionId)?.get(id) ?? '',
    () => ''
  );
  const expiresAt = Number(held.expiresAt || 0);
  // Settled while this card was showing: it stays a moment, disabled, saying who answered.
  const [shownSettled, setShownSettled] = useState<{ approved: boolean; device: string } | null>(null);
  const wasPending = useRef(!settledKey);
  const decidedHere = useRef(false);
  const waiting = !settledKey && held.status === 'pending';
  const now = useNow(waiting && expiresAt > 0, expiresAt);
  const pending = waiting && (!expiresAt || expiresAt > now);
  useLayoutEffect(() => {
    if (!settledKey || !wasPending.current) return;
    wasPending.current = false;
    const [status, device] = settledKey.split('|');
    if (!device || decidedHere.current) return;
    setShownSettled({ approved: status === 'approved', device });
    const timer = window.setTimeout(() => setShownSettled(null), 4_000);
    return () => window.clearTimeout(timer);
  }, [settledKey]);
  const run = asRecord(held.run);
  const routine = String(run?.name || '') || (run?.kind === 'webhook' ? t('Webhook') : t('Schedule'));
  // Waiting, then (answered elsewhere) saying who answered, then gone: the card eases between them.
  const shown = pending ? 'pending' : shownSettled ? 'settled' : 'gone';
  return (
    <HeightSeat motionKey={shown}>
      {shown === 'gone' ? null : (
        <ApprovalCard
          approval={heldApproval(held)}
          agentMode
          settled={shownSettled}
          meta={
            expiresAt
              ? t('{{routine}} run · {{left}} left', { routine, left: clock(expiresAt - now) })
              : t('{{routine}} run', { routine })
          }
          resolve={async (decision) => {
            decidedHere.current = true;
            const accepted = await window.mixdogDesktop.resolveToolApprovalForSession(sessionId, id, decision);
            if (accepted !== true) decidedHere.current = false;
            return accepted;
          }}
        />
      )}
    </HeightSeat>
  );
}
