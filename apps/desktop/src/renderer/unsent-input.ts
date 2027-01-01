// What the user has put in on this page and neither sent nor saved. A page that failed to start never reloads itself over
// it, and an update is not offered while its reload would lose some of it: all but composer text the reload shows again.
// Fields, open dialogs and an open file chooser are read from the document; a part that keeps input anywhere else
// registers a check.
type TextField = HTMLInputElement | HTMLTextAreaElement;

/** Values that are picked, not typed: the control's owner takes them at once. */
const PICKED_TYPES = new Set(['checkbox', 'color', 'file', 'radio', 'range']);
const DIALOGS = '[role="dialog"], [role="alertdialog"], dialog[open]';
/** Marks a field whose owner stores its text as the page goes. */
const KEPT_FIELD = 'data-text-kept';

const checks = new Set<() => boolean>();
const keptChecks = new Set<() => boolean>();
const typedFields = new Set<TextField>();
let choosing: HTMLInputElement | undefined;
let watched: Document | undefined;
/** What a field, its focus or a file chooser changes without a change of the document. */
const FIELD_EVENTS = ['input', 'change', 'cancel', 'click', 'pointerdown', 'keydown', 'focusin', 'focusout'];
const checkFollowers = new Set<() => void>();

/** Counts a part's input as unsent whenever `holds()` answers so; answers the removal. */
export function holdsUnsentInput(holds: () => boolean): () => void {
  checks.add(holds);
  for (const follower of checkFollowers) follower();
  return () => {
    checks.delete(holds);
    for (const follower of checkFollowers) follower();
  };
}

/** The same for input that comes back after a reload. */
export function holdsKeptInput(holds: () => boolean): void {
  keptChecks.add(holds);
}

/** Counts what `work` is still taking in (a picked file being read) as unsent until it ends. */
export async function takingInput<T>(work: Promise<T>): Promise<T> {
  const release = holdsUnsentInput(() => true);
  try {
    return await work;
  } finally {
    release();
  }
}

function isTextField(node: unknown): node is TextField {
  return node instanceof HTMLTextAreaElement || node instanceof HTMLInputElement;
}

/** Text the user typed, not merely focus: a phone leaves focus parked in the composer when the app goes to the background,
 *  and an empty composer loses nothing. An editor's own field is not asked, nor the rich Markdown editor, which is no
 *  field: their file says whether it is unsaved. */
function holdsTypedText(field: TextField): boolean {
  return !PICKED_TYPES.has(field.type) && !field.closest('.monaco-editor') && field.value.trim().length > 0;
}

/** Whether a reload now would lose input. */
export function reloadLosesInput(): boolean {
  return holdsInput(false);
}

export function hasUnsentInput(): boolean {
  return holdsInput(true);
}

/** Calls `ask` `wait` ms after something an answer may rest on has changed, whatever follows until then: the checks
 *  themselves only answer, but none changes what the page shows without a change of the document. */
export function followUnsentInput(ask: () => void, wait: number): () => void {
  let timer = 0;
  const changed = (): void => {
    page.disconnect();
    timer ||= window.setTimeout(() => {
      timer = 0;
      follow();
      ask();
    }, wait);
  };
  const page = new window.MutationObserver(changed);
  const follow = (): void =>
    page.observe(document.documentElement, {
      attributes: true,
      characterData: true,
      childList: true,
      subtree: true,
    });
  follow();
  checkFollowers.add(changed);
  for (const type of FIELD_EVENTS) window.addEventListener(type, changed, true);
  return () => {
    window.clearTimeout(timer);
    page.disconnect();
    checkFollowers.delete(changed);
    for (const type of FIELD_EVENTS) window.removeEventListener(type, changed, true);
  };
}

function holdsInput(keptToo: boolean): boolean {
  if (typeof document === 'undefined') return false;
  // A chooser answers its own field: one that is gone takes no file.
  if (choosing?.isConnected) return true;
  const counts = (field: TextField): boolean => (keptToo || !field.hasAttribute(KEPT_FIELD)) && holdsTypedText(field);
  const active = document.activeElement;
  if (isTextField(active) && counts(active)) return true;
  for (const field of typedFields) if (field.isConnected && counts(field)) return true;
  for (const holds of checks) if (holds()) return true;
  if (keptToo) for (const holds of keptChecks) if (holds()) return true;
  // Kept-mounted dialogs (model picker, settings) stay in the document hidden.
  for (const dialog of document.querySelectorAll(DIALOGS)) if (drawn(dialog)) return true;
  return false;
}

/** `checkVisibility` lays nothing out; an older Safari has only its boxes to tell. */
function drawn(element: Element): boolean {
  return element.checkVisibility?.() ?? element.getClientRects().length > 0;
}

function typedIn({ target }: Event): void {
  if (!isTextField(target) || typedFields.has(target)) return;
  for (const known of typedFields) if (!known.isConnected) typedFields.delete(known);
  typedFields.add(target);
}

function fileChooserAsked({ target }: Event): void {
  // Android puts the page in the background while its chooser is open.
  if (target instanceof HTMLInputElement && target.type === 'file') choosing = target;
}

/** The chooser has answered (whoever takes the file holds it while reading), or the page is in use again. */
function fileChooserDone(): void {
  choosing = undefined;
}

/** Follows the document's own input from here on. boot.js, which can import nothing, asks through the global. */
export function installUnsentInputWatch(): void {
  if (typeof document === 'undefined' || watched === document) return;
  watched = document;
  typedFields.clear();
  choosing = undefined;
  window.addEventListener('input', typedIn, true);
  window.addEventListener('click', fileChooserAsked, true);
  for (const type of ['cancel', 'change', 'pointerdown', 'keydown']) {
    window.addEventListener(type, fileChooserDone, true);
  }
  (window as Window & { mixdogHasUnsentInput?: () => boolean }).mixdogHasUnsentInput = hasUnsentInput;
}
