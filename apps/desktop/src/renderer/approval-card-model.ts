// What an approval request shows, derived from the request alone: its card
// model, the numbered decision rows and the action/scope wording
// (ApprovalCard.tsx renders them).
import type { ToolApprovalDecision } from '../shared/contract';
import { connectorById } from '../shared/core-src/runtime/shared/connector-catalog.mjs';
import { loginSiteLabel } from '../shared/login-site';
import {
  approvalEffectUnverified,
  approveClickDecision,
  permissionAllowDecision,
  permissionChoices,
} from '../shared/approval-enter-rule';
import { sentFacts } from './approval-facts';
import type { ApprovalFact } from './approval-prompt';
import type { Approval } from './desktop-types';
import { t, uiFormatLocale } from './i18n';
import { asRecord, textOf } from './text-format';
import {
  toolActivityFieldLabel,
  toolActivityMaskSecrets,
  toolActivityRedactInlineSecrets,
} from './transcript-tool-format';

function approvalText(value: unknown, preferredKey: string, tool: string): string {
  const preferred = asRecord(value)?.[preferredKey];
  return approvalReasonText((typeof preferred === 'string' ? preferred : textOf(value)).trim(), tool);
}

/** A reason the runtime itself writes (human-gate/gate.mjs constants) in the
 *  UI language; an agent's own words, or a hook rule's, stay as written. */
export function approvalReasonText(text: string, tool = ''): string {
  const hookAsked = () => t('A hook asked for your approval.');
  const known: Record<string, () => string> = {
    'This sends or posts on your behalf; it needs your approval.': () =>
      t('This sends or posts on your behalf; it needs your approval.'),
    "This agent's permission blocks this action.": () => t("This agent's permission blocks this action."),
    // tool-exec/before-hook.mjs CONNECTOR_APPROVAL_REASON.
    'This connector tool is set to ask before it runs for this agent.': () =>
      t('This connector tool is set to ask before it runs for this agent.'),
    // human-gate/run-policy.mjs AUTOMATION_GRANT_REASON.
    "Approving lets this schedule's or webhook's runs act without asking, within the bot's permissions. Payments and permanent deletes are never done in runs.":
      () =>
        t(
          "Approving lets this schedule's or webhook's runs act without asking, within the bot's permissions. Payments and permanent deletes are never done in runs."
        ),
    // policy/gate.rs DEFAULT_ASK_REASON.
    'approval requested by hook': hookAsked,
    // hook_bus/rules.rs `decision_from_rule`, hook_bus/output.rs `parse_handler_output`: an ask that gave no reason.
    [`approval requested by hook rule for ${tool}`]: hookAsked,
    'ask requested by PreToolUse hook': hookAsked,
  };
  return known[text]?.() ?? text;
}

const SWITCHES_ASKED = 'The agent wants to turn on: ';

/** The core's own card for turning saved-login switches on (setup/mod.rs `SAVED_LOGIN_SWITCHES`): its sentence, and every
 *  argument that sentence does not name. Null for any other request: an external agent writes its own reason and arguments. */
function savedLoginSwitchCard(approval: Approval, kind: string): { text: string; sends: SentDetail } | null {
  const args = asRecord(approval.args);
  if (kind !== 'approval' || approval.name !== 'setup' || approval.agent) return null;
  if (args?.action !== 'set_desktop_settings') return null;
  const reason = textOf(approval.reason).trim();
  const desktop = asRecord(args.desktop);
  if (!desktop || !reason.startsWith(SWITCHES_ASKED)) return null;
  const switches = new Map([
    ['Auto login', { key: 'browserAutoSignIn', label: t('Auto login') }],
    ['Save logins entered in chat', { key: 'saveChatLogins', label: t('Save logins entered in chat') }],
  ]);
  const named = new Map<string, string>();
  for (const name of reason.slice(SWITCHES_ASKED.length).split(', ')) {
    const entry = switches.get(name);
    if (!entry || desktop[entry.key] !== true) return null;
    named.set(entry.key, entry.label);
  }
  const { action, desktop: _desktop, ...others } = args;
  const settings = Object.entries(desktop).filter(([key]) => !named.has(key));
  const rest = { ...(settings.length ? { desktop: Object.fromEntries(settings) } : {}), ...others };
  return {
    text: t('The agent wants to turn on: {{settings}}', { settings: [...named.values()].join(', ') }),
    sends: Object.keys(rest).length ? sentJson({ action, ...rest }, 'setup') : { text: '' },
  };
}

// The one argument that says what the call does, shown on its own the way a
// command approval shows the command; anything else falls back to the JSON.
const PRIMARY_ARG_KEYS = ['command', 'cmd', 'script', 'patch', 'file_path', 'path', 'url', 'query', 'pattern'];

/** What a call sends: its words, and what they are the JSON of when no one argument says it, or the arguments that one
 *  leaves out. */
type SentDetail = { text: string; sent?: Record<string, unknown>; rest?: Record<string, unknown> };

const sentJson = (value: unknown, tool: string): SentDetail => {
  const text = textOf(toolActivityMaskSecrets(value, tool)).trim();
  const sent = Array.isArray(value) ? null : asRecord(value);
  return sent && Object.keys(sent).length ? { text, sent } : { text };
};

function approvalDetail(args: unknown, reason: string, tool: string): SentDetail {
  const record = asRecord(args);
  const key = PRIMARY_ARG_KEYS.find((name) => typeof record?.[name] === 'string' && String(record[name]).trim());
  if (record && key) {
    const { [key]: words, ...rest } = record;
    return { text: toolActivityRedactInlineSecrets(String(words).trim(), rest), rest };
  }
  // An external agent's call carries its title, which is already the card's sentence.
  if (record && typeof record.title === 'string' && record.title.trim() === reason) {
    const { title: _shown, ...rest } = record;
    return Object.keys(rest).length ? sentJson(rest, tool) : { text: '' };
  }
  return sentJson(args, tool);
}

const folderKey = (args: Record<string, unknown> | null) => ['cwd', 'workdir'].find((key) => args?.[key]);

/** The folder a command or an edit runs in. */
export const workFolder = (approval: Approval): string => {
  const args = asRecord(approval.args);
  const key = folderKey(args);
  return key ? String(args?.[key]) : '';
};

/** Arguments of a command or an edit its words leave out; its folder, and a title that is its reason, are said already. */
export function leftOutFacts(approval: Approval, rest: Record<string, unknown>): ApprovalFact[] {
  const folder = folderKey(asRecord(approval.args));
  const reason = textOf(approval.reason).trim();
  const unsaid = Object.entries(rest).filter(
    ([key, value]) => key !== folder && !(key === 'title' && reason && String(value).trim() === reason)
  );
  return sentFacts(ownTool(approval), Object.fromEntries(unsaid), accountRow(approval));
}

/** The label of the card's own account row, where it has one. */
const accountRow = (approval: Approval): string[] =>
  approval.account || asRecord(approval.outbound)?.account ? [t('Account')] : [];

/** When a secret card lapses (its own expiry); undefined when unknown. A
 *  takeover card shows no deadline. */
export function approvalDeadline(approval: Approval): number | undefined {
  const expiresAt = Number(approval.expiresAt);
  return Number.isFinite(expiresAt) && expiresAt > 0 ? expiresAt : undefined;
}

/** "사무관 › Worker": the runtime's chain of a delegated request (its tokens
 *  'Lead' in this UI's language), or '' when it has none. */
export function approvalChainLabel(chain: unknown): string {
  const parts = Array.isArray(chain)
    ? chain.filter((part): part is string => typeof part === 'string' && part !== '')
    : [];
  const label = (part: string) => (part === 'Lead' ? t('Lead') : part);
  return parts.length > 1 ? parts.map(label).join(' › ') : '';
}

/** The action kind's name: the card title and the remember row's "<agent>의 <action>". */
export function actionLabel(action: string): string {
  const labels: Record<string, string> = {
    comment: t('Post a comment'),
    review: t('Post a review'),
    message: t('Send a message'),
    email: t('Send an email'),
    publish: t('Publish a post'),
    form: t('Send a form'),
    payment: t('Confirm payment'),
    delete: t('Confirm permanent delete'),
    trash: t('Move to Trash'),
    browser_submit: t('Submit a form in the browser'),
    browser_post: t('Click a send or post button in the browser'),
    browser_upload: t('Upload files in the browser'),
    merge: t('Merge a pull request'),
    setting: t('Change a setting'),
    remote_write: t('Send a change to an outside service'),
  };
  return labels[action] || t('Tool approval required');
}

const COMMAND_TOOLS = [
  ...['shell', 'bash', 'powershell', 'exec', 'run_command'],
  ...['bash_session', 'shell_command', 'run', 'runcommand', 'run_terminal_cmd'],
];
const EDIT_TOOLS = ['edit', 'write', 'multi_edit', 'apply_patch', 'patch', 'notebook_edit'];
const WEB_TOOLS = ['web_fetch', 'web_search', 'fetch', 'http'];

/** The kind of work a built-in tool does; '' for any other tool. */
export function toolKind(name: string): 'command' | 'edit' | 'web' | '' {
  const tool = name.toLowerCase();
  if (COMMAND_TOOLS.includes(tool)) return 'command';
  if (EDIT_TOOLS.includes(tool)) return 'edit';
  return WEB_TOOLS.includes(tool) ? 'web' : '';
}

/** What a built-in tool does, in a few words ("Run a command"); '' for any other tool. */
export function toolActionNoun(name: string): string {
  const nouns = { command: t('Run a command'), edit: t('Edit files'), web: t('Network request'), '': '' };
  return nouns[toolKind(name)];
}

/** Mixdog's own setup call by its name; '' for any other tool, an external agent's of that name among them. */
/** The app's own tool a call goes to; '' for an external agent's, whose names are its own. */
const ownTool = (approval: Approval): string => (approval.agent ? '' : String(approval.name || ''));

/** The kind of work a call does. An external agent names its tools its own way: what it sends says that it is a command.
 *  `terminal` is a command of another CLI, but for the side terminal's own calls, which have an `action`. */
function callKind(approval: Approval): ReturnType<typeof toolKind> {
  const name = String(approval.name || '');
  const args = asRecord(approval.args);
  const foreign = approval.agent || (name.toLowerCase() === 'terminal' && args?.action === undefined);
  return toolKind(name) || (foreign && typeof args?.command === 'string' ? 'command' : '');
}

/** What a call sends, less what the model says a command does: a command is asked about by itself. */
function sentArgs(approval: Approval): unknown {
  const args = asRecord(approval.args);
  if (!args || callKind(approval) !== 'command') return approval.args;
  const { description: _said, ...sent } = args;
  return sent;
}

/** A tool call as the card asks about it. */
function toolQuestion(approval: Approval): string {
  const name = String(approval.name || '');
  const args = asRecord(approval.args);
  if (ownTool(approval) === 'setup') {
    if (args?.action !== 'save_automation') return t('Change this setting?');
    return args.automationKind === 'webhook' ? t('Save this webhook?') : t('Save this schedule?');
  }
  const kind = callKind(approval);
  if (kind === 'command') return t('Run this command?');
  if (kind === 'edit') return t('Edit this file?');
  if (name.toLowerCase() === 'web_search') return t('Search the web for this?');
  return kind === 'web' ? t('Send a request to this address?') : t('Run this action?');
}

/** An Office document's review: its question and the button that goes ahead. */
export function officeChoice(args: unknown): { question: string; label: string } {
  const action = String(asRecord(args)?.action || '').toLowerCase();
  if (action === 'commit') return { question: t('Save the changed document?'), label: t('Save') };
  if (action === 'rollback') return { question: t('Go back to before the changes?'), label: t('Revert') };
  return { question: t('Discard the recovered copy?'), label: t('Discard recovered copy') };
}

/** A connector tool as the card names it: `send (gmail)` for `mcp__gmail__send`. */
export function connectorToolLabel(name: string): string {
  const match = /^mcp__(.+?)__(.+)$/.exec(name);
  return match ? `${match[2]} (${match[1]})` : name;
}

/** Services the connector catalog does not carry, by the id a tool or a server has. */
const SERVICE_NAMES: Record<string, string> = { github: 'GitHub', slack: 'Slack' };

/** The service a connector belongs to as the card names it: its catalog name
 *  ("Gmail" for `gmail-2`), else the server's own name. */
function connectorName(server: string): string {
  const id = server.replace(/-\d+$/, '');
  return connectorById(id)?.name ?? SERVICE_NAMES[id] ?? server;
}

/** The app or service a tool belongs to, in plain words; never its id. */
function serviceName(tool: string): string {
  if (!tool) return '';
  const server = /^mcp__(.+?)__.+$/.exec(tool)?.[1];
  if (server) return connectorName(server);
  const kinds = { command: t('Terminal'), edit: t('Edit files'), web: t('Web'), '': '' };
  const places: Record<string, string> = {
    ...SERVICE_NAMES,
    setup: t('Settings'),
    file_access: t('Files'),
    office: t('Document'),
  };
  return kinds[toolKind(tool)] || places[tool] || toolActivityFieldLabel(tool);
}

/** The card's one-line question for an action kind ("이 메일을 보낼까요?"). */
export function actionQuestion(action: string): string {
  const questions: Record<string, string> = {
    comment: t('Post this comment?'),
    review: t('Post this review?'),
    message: t('Send this message?'),
    email: t('Send this email?'),
    publish: t('Publish this?'),
    form: t('Submit this form?'),
    payment: t('Make this payment?'),
    delete: t('Delete these permanently?'),
    trash: t('Move these emails to Trash?'),
    browser_submit: t('Submit this form?'),
    browser_post: t('Send or post this?'),
    browser_upload: t('Upload these files?'),
    merge: t('Merge this pull request?'),
    setting: t('Change this setting?'),
    remote_write: t('Send this change to an outside service?'),
  };
  return questions[action] || t('Run this action?');
}

/** What the scope line says "Always allow" changes. */
export function alwaysAllowScope(agent: string, action: string): string {
  return t("With Always allow, {{agent}}'s {{action}} won't ask again", { agent, action });
}

/** What the scope line says "Always allow on this site" changes on a browser submit/post card. */
export function alwaysAllowSiteScope(agent: string, site: string): string {
  return t("With Always allow on this site, {{agent}}'s form submits and posts on {{site}} won't ask again", {
    agent,
    site,
  });
}

/** What the scope line says "Always allow on this site" changes on a browser upload card. */
export function alwaysAllowUploadSiteScope(agent: string, site: string): string {
  return t("With Always allow on this site, {{agent}}'s file uploads to {{site}} won't ask again", {
    agent,
    site,
  });
}

/** What the scope line says "Allow for this conversation" changes on a browser card. */
export function sessionAllowScope(agent: string, action: string): string {
  return t("In this conversation, {{agent}}'s {{action}} won't ask again, on any site", { agent, action });
}

/** What the scope line says "Allow for this conversation" changes on a per-site browser submit/post card. */
export function sessionAllowSiteScope(agent: string, site: string): string {
  return t("In this conversation, {{agent}}'s form submits and posts on {{site}} won't ask again", { agent, site });
}

/** What the scope line says "Allow for this conversation" changes on a per-site browser upload card. */
export function sessionAllowUploadSiteScope(agent: string, site: string): string {
  return t("In this conversation, {{agent}}'s file uploads to {{site}} won't ask again", { agent, site });
}

function sessionAllowToolScope(tool: string): string {
  return t(
    "{{tool}} won't ask again in this conversation until you close, delete, or reset it, change its agent, or restart the app.",
    { tool }
  );
}

/** What the scope line says "Allow for this agent" changes: this one tool, for
 *  this agent in every conversation, listed (and revocable) in its permissions. */
function agentAllowToolScope(agent: string, tool: string): string {
  return t("{{tool}} won't ask again for {{agent}}, in any conversation", { agent, tool });
}

/** What the scope line says "Always allow" changes: this one tool, for every
 *  agent, listed (and revocable) in each agent's permissions. */
function sharedAllowScope(tool: string): string {
  return t("{{tool}} won't ask again for any agent, in any conversation", { tool });
}

function sessionAllowCategoryScope(action: string): string {
  return t(
    "{{action}} from any tool won't ask again in this conversation until you close, delete, or reset it, change its agent, or restart the app.",
    { action }
  );
}

/** What the scope line says "Allow for this agent" changes for a category grant:
 *  every tool of that action category for this agent, in any conversation. */
function agentAllowCategoryScope(agent: string, action: string): string {
  return t("{{action}} from any tool won't ask again for {{agent}}, in any conversation", { agent, action });
}

function sharedAllowCategoryScope(action: string): string {
  return t("{{action}} from any tool won't ask again for any agent, in any conversation", { action });
}

function actionText(action: string): string {
  const texts: Record<string, string> = {
    comment: t('Posts the comment below.'),
    review: t('Posts the review below.'),
    message: t('Sends the message below.'),
    email: t('Sends the email below.'),
    publish: t('Publishes the post below.'),
    form: t('Submits the form below.'),
    payment: t('Makes the payment below.'),
    delete: t('Permanently deletes the items below.'),
    trash: t('Moves the emails below to Trash.'),
  };
  return texts[action] || '';
}

export function mailAccountNote(action: string, account: string | undefined): string | undefined {
  if (!account) return undefined;
  return action === 'trash' ? t('Mail in {{account}}', { account }) : t('Sent as {{account}}', { account });
}

export function amountText(details: Record<string, string>): string {
  const amount = Number(details.amount);
  const currency = details.currency || '';
  if (details.amount && Number.isFinite(amount) && /^[A-Z]{3}$/.test(currency)) {
    try {
      return new Intl.NumberFormat(uiFormatLocale(), { style: 'currency', currency }).format(amount);
    } catch {}
  }
  return [details.amount, currency].filter(Boolean).join(' ');
}

export function sizeText(value: string): string {
  const bytes = Number(value);
  if (!value || !Number.isFinite(bytes)) return value;
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let size = bytes;
  let unit = 0;
  while (size >= 1024 && unit < units.length - 1) {
    size /= 1024;
    unit += 1;
  }
  return `${unit ? size.toFixed(1) : size}${units[unit]}`;
}

export type CardRow = {
  label: string;
  desc?: string;
  /** What the row sends; `secret` hands the typed value over,
   *  `reimport` opens the Chrome import and leaves the card open. */
  decision: ToolApprovalDecision | 'secret' | 'reimport' | 'open';
  /** The card's edited text rides this decision (edit-and-approve). */
  edits?: boolean;
  /** Shown but not choosable yet (a takeover's Done until the agent has stopped). */
  disabled?: boolean;
};

/** What a browser secret's bound field is: every one is a step of a sign-in (handoff.rs `SIGN_IN_FORMS`). */
const SIGN_IN_FORMS = ['login', 'password', 'new-password', 'otp'];

const plainWord = (text: string) =>
  text
    .normalize('NFKC')
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]/gu, '');

/** The site's own name as its page's title carries it: the part that reads as the host does, or what stands beside
 *  "Log in" in a two-part title. The host otherwise: any other title may name the page, not the site. */
function signInSiteName(url: string, pageTitle: string): string {
  const site = loginSiteLabel(url);
  const parts = pageTitle
    .split(/\s+[-–—|·•:»]+\s+/)
    .map((part) => part.trim())
    .filter(Boolean);
  const host = plainWord(site.split('.')[0]);
  const own = parts.find((part) => plainWord(part) === host);
  if (own) return own;
  const signIn = ['Log in', 'Login', 'Sign in', t('Log in'), t('Sign in')].map(plainWord);
  const others = parts.filter((part) => !signIn.includes(plainWord(part)));
  return parts.length === 2 && others.length === 1 ? others[0] : site;
}

/** The sign-in a request asks for, or null: a browser takeover made for one, or a browser secret whose page is known. */
function signInRequest(kind: string, request: Record<string, unknown> | null) {
  const text = (key: string) => (typeof request?.[key] === 'string' ? String(request[key]).trim() : '');
  const secret = kind === 'secret';
  if (secret ? text('surface') === 'computer' || !SIGN_IN_FORMS.includes(text('form')) : text('purpose') !== 'login') {
    return null;
  }
  const url = text('url') || text('origin');
  let host: string;
  try {
    host = new URL(url).host;
  } catch {
    return null;
  }
  const site = signInSiteName(url, text('pageTitle'));
  let title = t('Sign in to {{site}}', { site });
  if (secret && text('form') === 'otp') title = t('Enter the {{site}} verification code', { site });
  if (secret && text('form') === 'new-password') title = t('Set a new password for {{site}}', { site });
  return {
    /** The page's own host, whatever its title calls the site. */
    host,
    site,
    title,
    tab: text('tab'),
    /** The user already chose to open the page (the secret card this takeover follows). */
    opened: request?.opened === true,
    /** The core can go on from this secret card as a takeover of its page (one that cannot names neither). */
    handsOver: secret && Boolean(text('url') || text('tab')),
  };
}

/** Everything a request kind shows, derived from the request alone. */
export function approvalCardModel(approval: Approval) {
  const kind = String(approval.kind || 'approval');
  const args = asRecord(approval.args);
  const outbound = kind === 'outbound' ? asRecord(approval.outbound) : null;
  const action = String(outbound?.category || '');
  const detailRecord = asRecord(outbound?.details) ?? {};
  const details = Object.fromEntries(Object.entries(detailRecord).map(([key, value]) => [key, String(value ?? '')]));
  const office =
    String(approval.name || '').toLowerCase() === 'office' &&
    ['commit', 'rollback', 'discard'].includes(String(args?.action || '').toLowerCase());
  const takeover = asRecord(approval.takeover);
  const secret = asRecord(approval.secret);
  const scopes = asRecord(approval.permission)?.scopes;
  // An external agent's call (mixdog-acp): its own title is the reason, and an untitled one is worded here.
  const agentLabel = kind === 'approval' ? String(asRecord(approval.agent)?.label || '').trim() : '';
  const untitledAgentCall =
    agentLabel && approval.untitled === true ? t('{{agent}} asks to run a tool', { agent: agentLabel }) : '';
  let title = t('Run this action?');
  const switchCard = savedLoginSwitchCard(approval, kind);
  let text =
    switchCard?.text ||
    approvalText(approval.reason, 'message', String(approval.name || '')) ||
    untitledAgentCall ||
    t('Review this tool request before continuing.');
  if (outbound) {
    title = actionLabel(action);
    text = actionText(action) || text;
  } else if (office) {
    title = officeChoice(approval.args).question;
  } else if (kind === 'takeover') {
    title = t('Please do this step yourself');
    text = String(takeover?.instructions || '') || t('The agent needs you to do this step yourself.');
  } else if (kind === 'secret') {
    const form = String(secret?.form || '');
    const digits = Number(secret?.length) || 6;
    if (form === 'otp') {
      title = t('Enter the {{n}}-digit verification code', { n: digits });
      text = t('Enter the code you received.');
    } else {
      title = t('Please enter the secret value');
      text = t('Type the value for {{field}}. It goes straight into the field and the agent never sees it.', {
        field: String(secret?.field || secret?.target || ''),
      });
    }
  } else if (kind === 'permission' || kind === 'connector') {
    title = t('Allow this permission?');
  } else if (kind === 'approval') {
    title = toolQuestion(approval);
  }
  const connector = connectorChange(kind === 'connector' ? asRecord(approval.connector) : null);
  // A secret and a hand-over are about a page or a window, not a tool.
  let toolId = ['secret', 'takeover'].includes(kind) ? '' : String(approval.name || '');
  if (connector) toolId = `mcp__${connector.server}__${connector.tool}`;
  const unverified = approvalEffectUnverified(approval);
  if (unverified) text = t('This was read from the command alone. Check the command before you allow it.');
  const signIn = signInRequest(kind, kind === 'secret' ? secret : takeover);
  let sends: SentDetail = { text: '' };
  if (switchCard) sends = switchCard.sends;
  else if (kind === 'approval' && !office) sends = approvalDetail(sentArgs(approval), text, ownTool(approval));
  // A shell command's outbound ask (a `gh` write) is approved as the command it runs, shown read-only like any command.
  else if (details.command) {
    const { command: _words, ...rest } = asRecord(sentArgs(approval)) ?? {};
    sends = { text: toolActivityRedactInlineSecrets(details.command.trim(), rest), rest };
  }
  return {
    kind,
    action,
    office,
    /** A takeover's surface: 'browser' or 'computer'. */
    surface: String(takeover?.surface || ''),
    signIn,
    /** The window a takeover is about (requests.mjs): a browser page ID, or a
     *  computer window id and app; for a future "창 보기" that focuses it. */
    takeoverTarget:
      kind === 'takeover'
        ? {
            label: String(takeover?.target || ''),
            tab: String(takeover?.tab || ''),
            windowId: String(takeover?.windowId || ''),
            app: String(takeover?.app || ''),
          }
        : null,
    title: signIn?.title ?? title,
    text,
    /** The raw id behind the service's name: a tooltip, never the card's words. */
    toolId,
    /** The app or service the request reaches, by its own name. */
    service: agentLabel || serviceName(toolId),
    /** The tool the call is for, whatever the card (an outbound card shows its action instead of the tool). */
    callName: String(approval.name || ''),
    /** The external agent whose call this is ('' for Mixdog's own tools): the card's service. */
    agentLabel,
    /** The external agent offers no single-call option: approval is always lasting. */
    lastingOnly: kind === 'approval' && approval.lastingOnly === true,
    detail: sends.text,
    /** What `detail` is the JSON of, as names and values; null when `detail` is words of its own (a command, a path). */
    facts: sends.sent ? sentFacts(ownTool(approval), sends.sent, accountRow(approval)) : null,
    /** What `detail` leaves out of the call when it is one of its arguments. */
    leftOut: leftOutFacts(approval, sends.rest ?? {}),
    // A secret's site is its title; its target is never repeated under it.
    target: String(outbound?.target || ''),
    account: String(outbound?.account || ''),
    /** The connector account a connector tool call runs as (top-level `account`). */
    requestAccount: outbound?.account ? '' : String(approval.account || ''),
    payload: String(outbound?.payload || ''),
    editable: Array.isArray(outbound?.editable) ? outbound.editable.map(String) : [],
    details,
    /** The action was read from the command alone: what and how much it touches is not known, so nothing counts it. */
    unverified,
    remember: Array.isArray(approval.remember) && approval.remember.includes('agent'),
    /** "Allow for this conversation" is offered (requests.mjs: only for an action kind that can be remembered). */
    rememberSession: Array.isArray(approval.remember) && approval.remember.includes('session'),
    /** "Always allow" is offered: a saved allow of every agent's (requests.mjs). */
    rememberShared: Array.isArray(approval.remember) && approval.remember.includes('always'),
    /** What every remembered choice covers: an action category or `tool:<identity>`. */
    grantAction: typeof approval.grantAction === 'string' ? approval.grantAction : '',
    secretId: String(secret?.requestId || ''),
    /** The bound field (requests.mjs SECRET_FORMS): 아이디 + 비밀번호 for a
     *  sign-in, the code boxes for a one-time code ('' = one password box). */
    secretForm: kind === 'secret' ? String(secret?.form || '') : '',
    secretLength: Math.min(10, Math.max(4, Number(secret?.length) || 6)),
    /** A login takeover's saved logins for its origin (masked labels). */
    accounts: (Array.isArray(takeover?.accounts) ? takeover.accounts : [])
      .map(asRecord)
      .filter((account): account is Record<string, unknown> => Boolean(account?.id && account.label))
      .map((account) => ({ id: String(account.id), label: String(account.label) })),
    /** The page those logins may go into, bound when the takeover was made. */
    fillId: String(takeover?.fillId || ''),
    scopes: (Array.isArray(scopes) ? scopes : [])
      .map(asRecord)
      .filter((scope): scope is Record<string, unknown> => Boolean(scope?.id)),
    /** A bot's widening of one connector tool (requests.mjs kind `connector`):
     *  the tool, its level now, the level asked for and the levels offered. */
    connector,
  };
}

function connectorChange(connector: Record<string, unknown> | null) {
  if (!connector) return null;
  return {
    server: String(connector.server || ''),
    tool: String(connector.tool || ''),
    from: String(connector.from || ''),
    requested: String(connector.requested || ''),
    choices: (Array.isArray(connector.choices) ? connector.choices : []).map(String),
  };
}

/** A connector tool's permission level as the UI names it. */
function connectorLevelLabel(level: string): string {
  if (level === 'auto') return t('Auto');
  if (level === 'needs_approval') return t('Needs approval');
  return t('Disabled');
}

/** The connector card's sentence: which bot, which connector and tool, the
 *  level now and the one asked for. */
export function connectorChangeText(
  agentName: string,
  change: NonNullable<ReturnType<typeof connectorChange>>
): string {
  return t("{{agent}} wants to change {{service}}'s {{tool}} permission from '{{from}}' to '{{to}}'", {
    agent: agentName,
    service: connectorName(change.server),
    tool: change.tool,
    from: connectorLevelLabel(change.from),
    to: connectorLevelLabel(change.requested),
  });
}

type CardModel = ReturnType<typeof approvalCardModel>;

/** The numbered one-click rows of a card, in order (1–n). */
export function approvalCardRows(
  model: CardModel,
  {
    agentName,
    officeLabel,
    reimport = false,
    controlReady = true,
    secretEntry = true,
    openPage = false,
    openScreen = false,
  }: {
    agentName: string;
    officeLabel: string;
    reimport?: boolean;
    controlReady?: boolean;
    secretEntry?: boolean;
    /** A browser panel can show the takeover's page ("Open"). */
    openPage?: boolean;
    /** This phone can show the PC's whole screen: a computer takeover's "Open". */
    openScreen?: boolean;
  }
): CardRow[] {
  const cancel: CardRow = { label: t('Cancel'), decision: { approved: false } };
  const deny: CardRow = { ...cancel, label: t('Approval: Deny') };
  if (model.kind === 'takeover') {
    // The agent is stopped as the card appears; until that has finished
    // (commands refused, in-flight work drained) Done cannot be chosen.
    return [
      { label: t('Done'), decision: { approved: true, response: 'done' }, disabled: !controlReady },
      // The page the takeover is about, in this device's browser panel.
      ...(openPage && model.surface === 'browser' ? [{ label: t('Open'), decision: 'open' as const }] : []),
      // The PC's whole screen, full-screen on a paired phone.
      ...(openScreen && model.surface === 'computer' ? [{ label: t('Open'), decision: 'open' as const }] : []),
      // An expired sign-in can also come back from Chrome (the existing importer).
      ...(reimport && model.surface === 'browser'
        ? [{ label: t('Import again from Chrome'), decision: 'reimport' as const }]
        : []),
      cancel,
    ];
  }
  if (model.kind === 'secret') {
    // A client that cannot hand a value to this PC (a paired phone) never
    // takes one: the value is typed on the PC, and Cancel answers here.
    if (!secretEntry) return [{ label: t('Cancel'), decision: { approved: false, response: 'skip' } }];
    if (model.secretForm === 'otp') {
      return [
        { label: t('Enter'), decision: 'secret' },
        { label: t('Do it yourself'), decision: { approved: false, response: 'skip', reason: 'self' } },
        { label: t('Cancel'), decision: { approved: false, response: 'skip' } },
      ];
    }
    return [
      { label: t('Enter'), decision: 'secret' },
      { label: t('Skip'), decision: { approved: false, response: 'skip' } },
    ];
  }
  if (model.kind === 'connector') {
    // The person picks the level, whatever the bot asked: Allow sets the tool
    // to needs_approval, Always allow to auto (that tool's level, no
    // remembered grant). Each is a click on this card (shared/approval-enter-rule.ts).
    const choices = model.connector?.choices ?? [];
    return [
      ...(choices.includes('needs_approval')
        ? [{ label: t('Allow'), decision: { ...approveClickDecision(), scope: 'needs_approval' } }]
        : []),
      ...(choices.includes('auto')
        ? [{ label: t('Always allow'), decision: { ...approveClickDecision(), scope: 'auto' } }]
        : []),
      deny,
    ];
  }
  if (model.kind === 'permission') {
    const { always, once } = permissionChoices(model.scopes);
    return [
      ...(once ? [{ label: t('Allow just once'), decision: permissionAllowDecision(once) }] : []),
      ...(always ? [{ label: t('Always allow'), decision: permissionAllowDecision(always) }] : []),
      deny,
    ];
  }
  if (model.office) {
    return [
      // response 'approve': this card's own click (remote-session-methods.ts
      // refuses a bare Allow for a click-only approval).
      { label: officeLabel, decision: approveClickDecision() },
      { label: t('Keep editing'), decision: { approved: false } },
    ];
  }
  if (model.unverified) {
    return [{ label: t('Allow just once'), decision: approveClickDecision() }, deny];
  }
  if (model.action === 'payment') {
    return [{ label: t('Allow payment'), decision: approveClickDecision() }, deny];
  }
  if (model.action === 'delete') {
    return [
      {
        label: t('Delete {{n}} permanently', { n: model.details.count || '1' }),
        decision: approveClickDecision(),
      },
      deny,
    ];
  }
  // Each remembered choice names what is stored: the action category (for any
  // tool of that category) for a category grant, or the one tool (`tool:<id>`
  // or the card's tool) for a tool grant.
  const isToolGrant = model.grantAction.startsWith('tool:');
  const grantCategory = isToolGrant ? '' : model.grantAction || model.action;
  const grantTool = isToolGrant ? model.grantAction.slice('tool:'.length) : model.callName;
  const categoryName = grantCategory ? actionLabel(grantCategory) : '';
  const toolName = connectorToolLabel(grantTool);
  return [
    ...(!model.lastingOnly ? [{ label: t('Allow just once'), decision: { approved: true }, edits: true }] : []),
    ...(model.rememberSession
      ? [
          {
            label: t('Allow for this conversation'),
            desc: categoryName ? sessionAllowCategoryScope(categoryName) : sessionAllowToolScope(toolName),
            decision: { approved: true, remember: 'session' as const },
            edits: true,
          },
        ]
      : []),
    ...(model.remember
      ? [
          {
            label: t('Allow for this agent'),
            desc: categoryName
              ? agentAllowCategoryScope(agentName, categoryName)
              : agentAllowToolScope(agentName, toolName),
            decision: { approved: true, remember: 'agent' as const },
            edits: true,
          },
        ]
      : []),
    ...(model.rememberShared
      ? [
          {
            label: t('Always allow'),
            desc: categoryName
              ? sharedAllowCategoryScope(categoryName)
              : model.agentLabel
                ? agentAllowToolScope(model.agentLabel, toolName)
                : sharedAllowScope(toolName),
            decision: { approved: true, remember: 'always' as const },
            edits: true,
          },
        ]
      : []),
    deny,
  ];
}
