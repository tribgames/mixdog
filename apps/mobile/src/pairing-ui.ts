import { uiLanguageForLocale } from '../../desktop/src/shared/ui-language.ts';
import { OTHER_STRINGS } from './pairing-strings.ts';

export const PREVIEW_STATES = [
  'start-empty',
  'start-with-pcs',
  'code',
  'code-error',
  'code-ratelimited',
  'waiting',
  'waiting-offline',
  'declined',
  'expired',
  'revoked',
  'network-error',
  'outdated',
  'scan-unavailable',
] as const;
export type PreviewState = (typeof PREVIEW_STATES)[number];

/** Steps the app can be on. `camera-off` is a variant of scan-unavailable. */
export type Step = 'start' | 'code' | 'waiting' | 'waiting-offline' | 'result';
export type ResultKind =
  | 'declined'
  | 'expired'
  | 'revoked'
  | 'network-error'
  | 'outdated'
  | 'scan-unavailable'
  | 'camera-off';

export const STRINGS = {
  en: {
    heading: 'Connect to PC',
    note: 'On your PC, go to Mixdog Settings > Connection > Phone.',
    scan: 'Scan QR code',
    enterCode: 'Connect with a code',
    codeHeading: 'Connect with a code',
    codeNote: 'Enter the 6-digit code shown on your PC.',
    codeLabel: '6-digit code',
    cancel: 'Cancel',
    connect: 'Connect',
    retry: 'Connect again',
    waitTitle: 'Allow it on your PC',
    waitNote: 'On {pc}, press Allow on the request.',
    waitNoteNoPc: 'Press Allow on the request shown on your PC.',
    waiting: 'Waiting…',
    connecting: 'Connecting…',
    offlineTitle: 'Waiting for your PC',
    offlineNote: 'Make sure Mixdog is running on your PC.',
    declinedTitle: 'Request declined',
    declinedSub: 'Your PC declined the request.',
    expiredTitle: 'Request expired',
    expiredSub: 'Connect again to send a new request.',
    revokedTitle: 'You were disconnected',
    revokedSub: 'Your PC disconnected this device.',
    networkTitle: 'Connection failed',
    networkSub: 'Check your internet connection.',
    outdatedTitle: 'Codes unavailable',
    outdatedSub: "Codes aren't available on this server yet. Use the QR code instead.",
    scanUnavailableTitle: "QR scanning isn't available",
    scanUnavailableSub: 'Connect with a code instead.',
    cameraOffTitle: 'Camera access is off',
    cameraOffSub: 'Allow it in Settings or connect with a code.',
    codeInvalid: 'The code is wrong or has expired.',
    codeLimited: 'Too many attempts. Try again in {s} seconds.',
    updateGet: 'Download update',
    updateLater: 'Later',
    updateAvailable: 'Mixdog {v} is available.',
    updateBusy: 'Updating to Mixdog {v}…',
    updateInstall: 'Install',
    updateDownloadedText: 'Mixdog {v} is ready. Install to finish updating.',
    updateDownloadingText: 'Downloading Mixdog {v}…',
    updateDownloadingBtn: 'Downloading…',
    updateInstallingBtn: 'Installing…',
    updateFailedText: "Couldn't download Mixdog {v}. Check your network connection and try again.",
    updateRetry: 'Try again',
    updateBrowser: 'Get in browser',
    notLink: "That's not a Mixdog QR code.",
    installQr: 'That QR code is for installing the app. Enter the code shown on your PC.',
    preparing: 'Preparing the QR scanner… try again in a moment.',
    scanFailed: "Couldn't scan the QR code. Connect with a code instead.",
    pickHeading: 'Choose a PC',
    pickNote: 'Tap the PC to connect to, or add another one.',
    pcLast: 'Last used',
    pcOnline: 'Online',
    pcOffline: 'Offline',
    forget: 'Forget',
    forgetPc: 'Forget {pc}',
  },
  ko: {
    heading: 'PC에 연결',
    note: 'PC의 Mixdog에서 설정 > 연결 > 휴대폰으로 이동하세요.',
    scan: 'QR 코드 스캔',
    enterCode: '코드로 연결',
    codeHeading: '코드로 연결',
    codeNote: 'PC에 표시된 6자리 코드를 입력하세요.',
    codeLabel: '6자리 코드',
    cancel: '취소',
    connect: '연결',
    retry: '다시 연결',
    waitTitle: 'PC에서 허용하세요',
    waitNote: '{pc}에 표시된 요청에서 허용을 누르세요.',
    waitNoteNoPc: 'PC에 표시된 요청에서 허용을 누르세요.',
    waiting: '기다리는 중…',
    connecting: '연결 중…',
    offlineTitle: 'PC를 기다리는 중',
    offlineNote: 'PC에서 Mixdog이 실행 중인지 확인하세요.',
    declinedTitle: '요청이 거절되었습니다',
    declinedSub: 'PC에서 요청을 거절했습니다.',
    expiredTitle: '요청이 만료되었습니다',
    expiredSub: '다시 연결해 새 요청을 보내세요.',
    revokedTitle: '연결이 해제되었습니다',
    revokedSub: 'PC에서 이 기기의 연결을 해제했습니다.',
    networkTitle: '연결하지 못했습니다',
    networkSub: '인터넷 연결을 확인하세요.',
    outdatedTitle: '코드를 사용할 수 없습니다',
    outdatedSub: '이 서버에서는 아직 코드를 사용할 수 없습니다. QR 코드를 사용해 주세요.',
    scanUnavailableTitle: 'QR 스캔을 사용할 수 없습니다',
    scanUnavailableSub: '대신 코드로 연결해 주세요.',
    cameraOffTitle: '카메라 권한이 꺼져 있습니다',
    cameraOffSub: '설정에서 허용하거나 코드로 연결해 주세요.',
    codeInvalid: '코드가 올바르지 않거나 만료되었습니다.',
    codeLimited: '시도 횟수가 너무 많습니다. {s}초 후에 다시 시도해 주세요.',
    updateGet: '업데이트 다운로드',
    updateLater: '나중에',
    updateAvailable: 'Mixdog {v} 버전을 사용할 수 있습니다.',
    updateBusy: 'Mixdog {v} 버전으로 업데이트하는 중…',
    updateInstall: '설치',
    updateDownloadedText: 'Mixdog {v} 버전이 준비되었습니다. 설치해서 업데이트를 완료하세요.',
    updateDownloadingText: 'Mixdog {v} 버전을 다운로드하는 중…',
    updateDownloadingBtn: '다운로드 중…',
    updateInstallingBtn: '설치 중…',
    updateFailedText: 'Mixdog {v} 버전을 다운로드할 수 없습니다. 네트워크 연결을 확인하고 다시 시도해 주세요.',
    updateRetry: '다시 시도',
    updateBrowser: '브라우저로 받기',
    notLink: 'Mixdog QR 코드가 아닙니다.',
    installQr: '이 QR 코드는 앱 설치용입니다. PC에 표시된 코드를 입력해 주세요.',
    preparing: 'QR 스캐너를 준비 중입니다… 잠시 후 다시 시도해 주세요.',
    scanFailed: 'QR 코드를 스캔할 수 없습니다. 대신 코드로 연결해 주세요.',
    pickHeading: 'PC 선택',
    pickNote: '연결할 PC를 누르거나 다른 PC를 추가하세요.',
    pcLast: '마지막으로 사용',
    pcOnline: '온라인',
    pcOffline: '오프라인',
    forget: '지우기',
    forgetPc: '{pc} 지우기',
  },
};
export type Strings = typeof STRINGS.en;

/** The screens' strings for a system locale; a language with no table reads English. */
export function stringsFor(locale: string): Strings {
  const language = uiLanguageForLocale(locale);
  if (language === 'ko') return STRINGS.ko;
  return (language && OTHER_STRINGS[language]) || STRINGS.en;
}

export interface ScreenState {
  step: Step;
  result?: ResultKind;
  /** Inline message under the subtitle (start) or the input (code). */
  error?: string;
  /** Mirrors the native update state; `percent` while downloading. */
  update?: { version: string; phase: UpdatePhase; percent?: number };
  /** The PC being waited on, when its name is known. */
  pc?: string;
  /** A code is being redeemed: the input and button wait for the answer. */
  busy?: boolean;
  /** The PCs saved on this phone, most recent first; the start step lists them. */
  pcs?: SavedPc[];
  /** URL of the saved PC being opened from the list: the rows wait for it. */
  opening?: string;
  /** URL of the saved PC the user is being asked to confirm forgetting. */
  forgetting?: string;
}

export interface SavedPc {
  url: string;
  name: string;
  /** The PC the app opened last. */
  last: boolean;
  /** Whether it is online now; absent while unknown. */
  online?: boolean;
}

export type UpdatePhase = 'available' | 'downloading' | 'downloaded' | 'installing' | 'failed';

export interface Action {
  id:
    | 'scan'
    | 'enter-code'
    | 'cancel'
    | 'connect'
    | 'retry'
    | 'update-get'
    | 'update-retry'
    | 'update-browser'
    | 'update-later';
  label: string;
  primary: boolean;
}

export interface View {
  title: string;
  sub: string;
  /** The part of `sub` shown bold (the PC name). */
  subBold?: string;
  extra: 'update' | 'code' | 'wait' | 'pcs' | 'none';
  error: string;
  /** Buttons top to bottom: the primary first, then text buttons. */
  actions: Action[][];
}

/** Whether Android Back should be handled inside the bundled pairing screen
 *  rather than leaving it (back to a PC page or the launcher). */
export function pairingBackAction(state: ScreenState): 'close-forget' | 'dismiss-update' | 'cancel' | null {
  if (state.forgetting) return 'close-forget';
  if (state.step === 'start') {
    if (state.update) return 'dismiss-update';
    return state.opening ? 'cancel' : null;
  }
  return 'cancel';
}

const act = (id: Action['id'], label: string, primary: boolean): Action => ({ id, label, primary });

function updateActions(phase: UpdatePhase, s: Strings): Action[][] {
  const later = [act('update-later', s.updateLater, false)];
  if (phase === 'failed') {
    return [[act('update-retry', s.updateRetry, true)], [act('update-browser', s.updateBrowser, false)], later];
  }
  const label = {
    available: s.updateGet,
    downloaded: s.updateInstall,
    downloading: s.updateDownloadingBtn,
    installing: s.updateInstallingBtn,
  }[phase];
  return [[act('update-get', label, true)], later];
}

function resultView(
  result: ResultKind | undefined,
  base: { readonly extra: 'none'; readonly error: string },
  s: Strings
): View {
  const retry = [[act('retry', s.retry, true)], [act('cancel', s.cancel, false)]];
  switch (result) {
    case 'declined':
      return { ...base, title: s.declinedTitle, sub: s.declinedSub, actions: retry };
    case 'expired':
      return { ...base, title: s.expiredTitle, sub: s.expiredSub, actions: retry };
    case 'revoked':
      return { ...base, title: s.revokedTitle, sub: s.revokedSub, actions: retry };
    case 'outdated':
      return {
        ...base,
        title: s.outdatedTitle,
        sub: s.outdatedSub,
        actions: [[act('scan', s.scan, true)], [act('cancel', s.cancel, false)]],
      };
    case 'scan-unavailable':
    case 'camera-off': {
      const camera = result === 'camera-off';
      return {
        ...base,
        title: camera ? s.cameraOffTitle : s.scanUnavailableTitle,
        sub: camera ? s.cameraOffSub : s.scanUnavailableSub,
        actions: [[act('enter-code', s.enterCode, true)], [act('cancel', s.cancel, false)]],
      };
    }
    default:
      return { ...base, title: s.networkTitle, sub: s.networkSub, actions: retry };
  }
}

/** What each step shows. Title, subtitle and actions exist for every step. */
export function viewFor(state: ScreenState, s: Strings): View {
  const base = { extra: 'none', error: state.error ?? '' } as const;
  if (state.step === 'start' && !state.update && state.pcs?.length) {
    return {
      ...base,
      title: s.pickHeading,
      sub: s.pickNote,
      extra: 'pcs',
      actions: state.opening
        ? [[act('cancel', s.cancel, false)]]
        : [[act('scan', s.scan, false)], [act('enter-code', s.enterCode, false)]],
    };
  }
  if (state.step === 'start') {
    return {
      ...base,
      title: s.heading,
      sub: s.note,
      extra: state.update ? 'update' : 'none',
      actions: state.update
        ? updateActions(state.update.phase, s)
        : [[act('scan', s.scan, true)], [act('enter-code', s.enterCode, false)]],
    };
  }
  if (state.step === 'code') {
    return {
      ...base,
      title: s.codeHeading,
      sub: s.codeNote,
      extra: 'code',
      actions: [[act('connect', s.connect, true)], [act('cancel', s.cancel, false)]],
    };
  }
  if (state.step === 'waiting-offline') {
    return {
      ...base,
      extra: 'wait',
      title: s.offlineTitle,
      sub: s.offlineNote,
      actions: [[act('cancel', s.cancel, false)]],
    };
  }
  if (state.step === 'waiting') {
    return {
      ...base,
      extra: 'wait',
      title: s.waitTitle,
      sub: state.pc ? s.waitNote.replace('{pc}', state.pc) : s.waitNoteNoPc,
      subBold: state.pc,
      actions: [[act('cancel', s.cancel, false)]],
    };
  }
  return resultView(state.result, base, s);
}

/** A preview state as a screen state. */
export function stateForPreview(name: PreviewState, s: Strings): ScreenState {
  switch (name) {
    case 'start-empty':
      return { step: 'start' };
    case 'start-with-pcs':
      return {
        step: 'start',
        pcs: [
          {
            url: 'https://relay.example/d/0a1b2c3d4e5f60718293a4b5c6d7e8f9/',
            name: 'Home PC',
            last: true,
            online: false,
          },
          {
            url: 'https://relay.example/d/f9e8d7c6b5a4938271605f4e3d2c1b0a/',
            name: 'Office PC',
            last: false,
            online: true,
          },
        ],
      };
    case 'code':
      return { step: 'code' };
    case 'code-error':
      return { step: 'code', error: s.codeInvalid };
    case 'code-ratelimited':
      return { step: 'code', error: s.codeLimited.replace('{s}', '42') };
    case 'waiting':
      return { step: 'waiting', pc: 'Home PC' };
    case 'waiting-offline':
      return { step: 'waiting-offline' };
    default:
      return { step: 'result', result: name };
  }
}

/** `?mxPairingPreview=<state>`, honored only when the debug flag is set. */
export function previewFromLocation(search: string, storage: Pick<Storage, 'getItem'> | null): PreviewState | null {
  try {
    if (storage?.getItem('mixdog.debug.pairingPreview') !== '1') return null;
    const name = new URLSearchParams(search).get('mxPairingPreview');
    return PREVIEW_STATES.find((state) => state === name) ?? null;
  } catch {
    return null;
  }
}

export interface Hooks {
  onAction(id: Action['id']): void;
  onCodeInput(digits: string): void;
  /** A saved PC was tapped. */
  onOpenHost(url: string): void;
  /** A saved PC's trash button was tapped. */
  onForgetHost(url: string): void;
}

export interface RenderInput {
  view: View;
  state: ScreenState;
  strings: Strings;
  /** The raw code text kept across re-renders. */
  codeValue: string;
}

const el = (doc: Document, tag: string, className = '', text = ''): HTMLElement => {
  const node = doc.createElement(tag);
  if (className) node.className = className;
  if (text) node.textContent = text;
  return node;
};

function actionButton(
  doc: Document,
  action: Action,
  disabled: boolean,
  hooks: Hooks,
  label?: string
): HTMLButtonElement {
  const button = el(doc, 'button', `mxp-btn${action.primary ? '' : ' sec'}`) as HTMLButtonElement;
  button.type = 'button';
  button.dataset.action = action.id;
  button.disabled = disabled;
  button.append(doc.createTextNode(label ?? action.label));
  button.addEventListener('click', () => hooks.onAction(action.id));
  return button;
}

/** Six boxes over ONE real input: paste, backspace and one-time-code
 *  autofill all act on the input; the boxes only show its digits. */
function codeEntry(root: HTMLElement, input: RenderInput, hooks: Hooks): { otp: HTMLElement; focus: () => void } {
  const doc = root.ownerDocument;
  const otp = el(doc, 'div', 'mxp-otp');
  const boxes = Array.from({ length: 6 }, () => el(doc, 'span', 'mxp-digit'));
  const field = el(doc, 'input', 'mxp-code') as HTMLInputElement;
  field.id = 'code';
  field.type = 'text';
  field.inputMode = 'numeric';
  field.autocomplete = 'one-time-code';
  field.setAttribute('aria-label', input.strings.codeLabel);
  field.value = input.codeValue;
  field.disabled = Boolean(input.state.busy);
  const paint = (): void => {
    const digits = field.value;
    boxes.forEach((box, i) => {
      box.textContent = digits[i] ?? '';
      box.classList.toggle('on', doc.activeElement === field && i === Math.min(digits.length, 5));
    });
  };
  let last = input.codeValue.length;
  field.addEventListener('input', () => {
    const digits = field.value.replace(/\D/gu, '').slice(0, 6);
    field.value = digits;
    paint();
    hooks.onCodeInput(digits);
    const connect = root.querySelector<HTMLButtonElement>('[data-action="connect"]');
    if (connect) connect.disabled = digits.length !== 6;
    const filled = digits.length === 6 && last < 6;
    last = digits.length;
    if (filled) hooks.onAction('connect');
  });
  field.addEventListener('focus', paint);
  field.addEventListener('blur', paint);
  field.addEventListener('keydown', (event) => {
    if (event.key === 'Enter' && field.value.length === 6) hooks.onAction('connect');
  });
  otp.append(...boxes, field);
  paint();
  return {
    otp,
    focus: () => {
      field.focus();
      paint();
    },
  };
}

function subtitle(doc: Document, view: View): HTMLElement {
  const sub = el(doc, 'p', 'mxp-sub');
  const bold = view.subBold;
  const at = bold ? view.sub.indexOf(bold) : -1;
  if (!bold || at < 0) {
    sub.textContent = view.sub;
    return sub;
  }
  sub.append(view.sub.slice(0, at), el(doc, 'b', '', bold), view.sub.slice(at + bold.length));
  return sub;
}

function pcMetaText(pc: SavedPc, busy: boolean, s: Strings): string {
  if (busy) return s.connecting;
  const parts: string[] = [];
  if (pc.last) parts.push(s.pcLast);
  if (pc.online !== undefined) parts.push(pc.online ? s.pcOnline : s.pcOffline);
  return parts.join(' · ');
}

const forgetLabel = (name: string, s: Strings): string => s.forgetPc.replace('{pc}', () => name);

const TRASH_ICON =
  '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M10 11v6M14 11v6M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6M3 6h18M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/></svg>';

function pcRow(doc: Document, pc: SavedPc, input: RenderInput, hooks: Hooks): HTMLElement {
  const opening = Boolean(input.state.opening);
  const busy = input.state.opening === pc.url;
  const row = el(doc, 'div', 'mxp-step mxp-pc-row');
  row.classList.toggle('last', pc.last);
  row.classList.toggle('waiting', opening && !busy);
  const open = el(doc, 'button', 'mxp-pc') as HTMLButtonElement;
  open.type = 'button';
  open.dataset.action = 'open-pc';
  open.dataset.url = pc.url;
  open.disabled = opening;
  open.classList.toggle('busy', busy);
  if (busy) open.setAttribute('aria-busy', 'true');
  const meta = pcMetaText(pc, busy, input.strings);
  open.append(el(doc, 'span', 'mxp-pc-name', pc.name));
  if (meta) open.append(el(doc, 'span', 'mxp-pc-meta', meta));
  open.addEventListener('click', () => hooks.onOpenHost(pc.url));
  const forget = el(doc, 'button', 'mxp-pc-forget') as HTMLButtonElement;
  forget.type = 'button';
  forget.dataset.action = 'forget-pc';
  forget.dataset.url = pc.url;
  forget.disabled = opening;
  forget.setAttribute('aria-label', forgetLabel(pc.name, input.strings));
  forget.innerHTML = TRASH_ICON;
  forget.addEventListener('click', () => hooks.onForgetHost(pc.url));
  row.append(open, forget);
  return row;
}

/** Ask before a saved PC is forgotten. The layer is a sibling of `root`, so a
 *  repaint of the list under it (a late online state, an update offer) neither
 *  closes it nor takes its focus. Returns what closes it unanswered. */
export function openForgetDialog(
  root: HTMLElement,
  pc: { url: string; name: string },
  s: Strings,
  hooks: { onClose(): void; onForget(): void }
): () => void {
  const doc = root.ownerDocument;
  const layer = el(doc, 'div', 'mxp-dialog-layer');
  const dialog = el(doc, 'section', 'mxp-dialog');
  const title = el(doc, 'h2', '', forgetLabel(pc.name, s));
  title.id = 'forget-title';
  dialog.setAttribute('role', 'alertdialog');
  dialog.setAttribute('aria-modal', 'true');
  dialog.setAttribute('aria-labelledby', title.id);
  const close = (): void => {
    doc.removeEventListener('keydown', onKeyDown);
    layer.remove();
    root.removeAttribute('inert');
    hooks.onClose();
    root.querySelector<HTMLElement>(`[data-action="forget-pc"][data-url="${pc.url}"]`)?.focus();
  };
  const onKeyDown = (event: KeyboardEvent): void => {
    if (event.key === 'Escape') close();
  };
  const button = (
    action: string,
    className: string,
    label: string,
    onClick: (event: MouseEvent) => void
  ): HTMLElement => {
    const node = el(doc, 'button', className, label) as HTMLButtonElement;
    node.type = 'button';
    node.dataset.action = action;
    node.addEventListener('click', onClick);
    return node;
  };
  const cancel = button('cancel', '', s.cancel, close);
  const footer = el(doc, 'footer');
  footer.append(
    cancel,
    button('forget', 'danger', s.forget, (event) => {
      // A double tap on a trash button lands its second tap here.
      if (event.detail > 1) return;
      close();
      hooks.onForget();
    })
  );
  dialog.append(title, footer);
  layer.append(dialog);
  layer.addEventListener('click', (event) => {
    if (event.target === layer) close();
  });
  doc.addEventListener('keydown', onKeyDown);
  root.setAttribute('inert', '');
  root.after(layer);
  cancel.focus();
  return close;
}

function updateText(update: NonNullable<ScreenState['update']>, s: Strings): string {
  const pct = update.percent === undefined ? '' : ` ${update.percent}%`;
  return {
    available: s.updateAvailable,
    downloading: `${s.updateDownloadingText}${pct}`,
    downloaded: s.updateDownloadedText,
    installing: s.updateBusy,
    failed: s.updateFailedText,
  }[update.phase].replace('{v}', update.version);
}

function actionsFooter(doc: Document, input: RenderInput, hooks: Hooks): HTMLElement {
  const footer = el(doc, 'footer', 'mxp-actions');
  const updateBusy = input.state.update?.phase === 'downloading' || input.state.update?.phase === 'installing';
  for (const action of input.view.actions.flat()) {
    const disabled =
      (action.id === 'connect' && (input.codeValue.length !== 6 || Boolean(input.state.busy))) ||
      (action.id === 'update-get' && updateBusy);
    const label = action.id === 'connect' && input.state.busy ? input.strings.connecting : undefined;
    footer.append(actionButton(doc, action, disabled, hooks, label));
  }
  return footer;
}

/** Replace `root`'s content with the layout for `input`. */
export function renderPairing(
  root: HTMLElement,
  input: RenderInput,
  hooks: Hooks,
  logoSrc = './mixdog-logo-titanium.svg'
): void {
  const doc = root.ownerDocument;
  const { view } = input;
  root.textContent = '';
  root.className = `mxp-screen${view.extra === 'code' ? ' mxp-code-step' : ''}`;
  const col = el(doc, 'div', 'mxp-col');
  const main = el(doc, 'main', 'mxp-main');
  const block = el(doc, 'div', 'mxp-block');
  const vis = el(doc, 'div', 'mxp-vis');
  const logo = el(doc, 'img', 'mxp-logo') as HTMLImageElement;
  logo.src = logoSrc;
  logo.alt = '';
  logo.draggable = false;
  vis.append(logo);
  block.append(vis, el(doc, 'h1', 'mxp-title', view.title), subtitle(doc, view));
  const extra = el(doc, 'div', 'mxp-extra');
  let focusCode: (() => void) | null = null;
  if (view.extra === 'code') {
    const entry = codeEntry(root, input, hooks);
    extra.append(entry.otp);
    focusCode = entry.focus;
  }
  if (view.error) {
    const error = el(doc, 'p', 'mxp-error', view.error);
    error.setAttribute('role', 'alert');
    extra.append(error);
  }
  if (view.extra === 'pcs') {
    block.classList.add('pcs');
    for (const pc of input.state.pcs ?? []) extra.append(pcRow(doc, pc, input, hooks));
  }
  if (view.extra === 'wait') {
    const row = el(doc, 'p', 'mxp-wait');
    row.append(el(doc, 'i', 'mxp-spinner'), doc.createTextNode(input.strings.waiting));
    extra.append(row);
  }
  if (view.extra === 'update' && input.state.update) {
    extra.append(el(doc, 'p', 'mxp-fine', updateText(input.state.update, input.strings)));
  }
  block.append(extra);
  main.append(block);
  col.append(main, actionsFooter(doc, input, hooks));
  root.append(col);
  focusCode?.();
}

/** Keep the code form above the on-screen keyboard: the visual viewport shrinks
 *  while the layout viewport does not, and the gap becomes the bottom inset. */
export function trackKeyboardInset(root: HTMLElement, win: Window = window): () => void {
  const viewport = win.visualViewport;
  if (!viewport) return () => undefined;
  const update = (): void => {
    const inset = Math.max(0, Math.round(win.innerHeight - viewport.height - viewport.offsetTop));
    root.style.setProperty('--mxp-kb', `${inset}px`);
  };
  viewport.addEventListener('resize', update);
  viewport.addEventListener('scroll', update);
  update();
  return () => {
    viewport.removeEventListener('resize', update);
    viewport.removeEventListener('scroll', update);
  };
}
