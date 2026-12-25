import type { IpcRenderer } from 'electron';

import {
  BROWSER_LIST_CHANNEL,
  type BrowserFramePlace,
  type BrowserListAnswer,
  type BrowserListBox,
  type BrowserListOption,
  type BrowserListReport,
  type BrowserListRequest,
} from '../shared/browser-list';

type Field = HTMLSelectElement | HTMLInputElement;

interface Shown {
  id: number;
  field: Field;
  options: HTMLOptionElement[];
  /** What was told of them, and the values they give. */
  told: string;
  box: BrowserListBox;
  /** Its options may differ from those told. */
  stale: boolean;
  end(): void;
}

const MAX_OPTIONS = 2_000;
const MAX_TEXT = 300;
/** How often a list is compared with the page while it is open: Chromium announces neither its end nor a move. */
const WATCH_MS = 100;
/** The keys of a choice are kept from the page no longer than this, should their end never be told. */
const KEYS_MS = 10_000;
/** The engine gives a choice's events in a task of their own. */
const CHOICE_MS = 300;
/** The arrow a field with suggestions has at its end. */
const ARROW_PX = 24;
const SUGGESTING = new Set(['text', 'search', 'url', 'tel', 'email', 'number']);

/** The element with the focus, through open shadow roots. */
function focused(): Element | null {
  let element = document.activeElement;
  while (element?.shadowRoot?.activeElement) element = element.shadowRoot.activeElement;
  return element;
}

const clip = (text: string): string => text.trim().slice(0, MAX_TEXT);

function boxOf(field: Element): BrowserListBox {
  // An element nobody can see stands nowhere.
  if (!field.checkVisibility({ visibilityProperty: true })) return { x: 0, y: 0, width: 0, height: 0 };
  const { left, top, width, height } = field.getBoundingClientRect();
  const view = window.visualViewport;
  return { x: left - (view?.offsetLeft ?? 0), y: top - (view?.offsetTop ?? 0), width, height };
}

/** Where the document of the frame with the focus stands in this one. */
function framePlace(): BrowserFramePlace | null {
  const frame = focused();
  if (!(frame instanceof HTMLIFrameElement)) return null;
  const box = boxOf(frame);
  const style = getComputedStyle(frame);
  const scaleX = box.width / (frame.offsetWidth || 1);
  const scaleY = box.height / (frame.offsetHeight || 1);
  return {
    x: box.x + (frame.clientLeft + Number.parseFloat(style.paddingLeft)) * scaleX,
    y: box.y + (frame.clientTop + Number.parseFloat(style.paddingTop)) * scaleY,
    width: (frame.clientWidth - Number.parseFloat(style.paddingLeft) - Number.parseFloat(style.paddingRight)) * scaleX,
    height:
      (frame.clientHeight - Number.parseFloat(style.paddingTop) - Number.parseFloat(style.paddingBottom)) * scaleY,
    scaleX,
    scaleY,
  };
}

/** A `<select>` whose list the engine has open outside the page. A list box and one the page draws itself have none. */
const isOpen = (field: Element | null): field is HTMLSelectElement =>
  field instanceof HTMLSelectElement &&
  field.matches(':open') &&
  !field.multiple &&
  field.size <= 1 &&
  getComputedStyle(field).appearance !== 'base-select';

const groupOf = (option: HTMLOptionElement): HTMLOptGroupElement | null =>
  option.parentElement instanceof HTMLOptGroupElement ? option.parentElement : null;
const isDisabled = (option: HTMLOptionElement): boolean => option.disabled || groupOf(option)?.disabled === true;
const isListed = (option: HTMLOptionElement): boolean => {
  const group = groupOf(option);
  return getComputedStyle(option).display !== 'none' && (!group || getComputedStyle(group).display !== 'none');
};
const listed = (select: HTMLSelectElement): HTMLOptionElement[] => [...select.options].filter(isListed);
const isRtl = (field: Field): boolean => getComputedStyle(field).direction === 'rtl';

function describeOptions(options: HTMLOptionElement[]): BrowserListOption[] {
  let last: HTMLOptGroupElement | null = null;
  return options.map((option) => {
    const group = groupOf(option);
    const starts = group !== last;
    last = group;
    const before = (starts && group ? group : option).previousElementSibling;
    return {
      label: clip(option.label),
      ...(starts && group ? { group: clip(group.label) } : {}),
      ...(before instanceof HTMLHRElement ? { separator: true as const } : {}),
      ...(isDisabled(option) ? { disabled: true as const } : {}),
    };
  });
}

/** The suggestions the engine itself would show for what is typed: values or labels that contain it. */
function suggestions(field: HTMLInputElement): HTMLOptionElement[] {
  const typed = field.value.toLowerCase();
  return [...(field.list?.querySelectorAll('option') ?? [])]
    .filter(
      (option) =>
        option.value &&
        !isDisabled(option) &&
        (option.value.toLowerCase().includes(typed) || option.label.toLowerCase().includes(typed))
    )
    .slice(0, MAX_OPTIONS);
}

const suggests = (field: Element | undefined | null): field is HTMLInputElement =>
  field instanceof HTMLInputElement &&
  field.list !== null &&
  SUGGESTING.has(field.type) &&
  !field.multiple &&
  !field.readOnly &&
  !field.disabled;

/** The options a field offers now, and what the host is told of them. */
function offered(field: Field): { options: HTMLOptionElement[]; described: BrowserListOption[]; told: string } {
  const select = field instanceof HTMLSelectElement;
  const options = (select ? listed(field) : suggestions(field)).slice(0, MAX_OPTIONS);
  const described = select
    ? describeOptions(options)
    : options.map((option) => ({
        label: clip(option.value),
        ...(option.label !== option.value ? { detail: clip(option.label) } : {}),
      }));
  return { options, described, told: JSON.stringify([described, options.map(({ value }) => value)]) };
}

/** Tells the host of this document's open list and carries its choice out. All of it lives in the preload's own world:
 *  the page neither sees nor reaches it, and its elements stay as they are. */
export function watchPageLists(ipc: Pick<IpcRenderer, 'on' | 'send'>): void {
  let shown: Shown | null = null;
  let last = 0;
  /** The keys of a choice are on their way to the engine's list: one that misses it is not the page's. */
  let keys: { timer: number; field: Field; option: HTMLOptionElement | null; given: boolean } | null = null;
  let putting = false;
  /** The change of a suggestion is told at once; the engine's own, as the field is left, would be a second. */
  let told: { field: HTMLInputElement; value: string } | null = null;

  const report = (message: BrowserListReport) => ipc.send(BROWSER_LIST_CHANNEL, message);

  function close(): void {
    if (!shown) return;
    shown.end();
    report({ type: 'closed', id: shown.id });
    shown = null;
  }

  function show(field: Field): void {
    const { options, described, told } = offered(field);
    shown?.end();
    if (!options.length) {
      close();
      return;
    }
    last += 1;
    const source = field instanceof HTMLSelectElement ? field : field.list!;
    const changed = new MutationObserver(() => {
      opened.stale = true;
    });
    changed.observe(source, { subtree: true, childList: true, attributes: true, characterData: true });
    const scrolled = ({ target }: Event) => {
      if (target !== field && target instanceof Node && target.contains(field)) report({ type: 'scrolled' });
    };
    document.addEventListener('scroll', scrolled, true);
    const timer = window.setInterval(watch, WATCH_MS);
    const opened: Shown = {
      id: last,
      field,
      options,
      told,
      box: boxOf(field),
      stale: false,
      end() {
        window.clearInterval(timer);
        changed.disconnect();
        document.removeEventListener('scroll', scrolled, true);
      },
    };
    shown = opened;
    const select = field instanceof HTMLSelectElement;
    report({
      type: 'open',
      id: last,
      kind: select ? 'select' : 'suggestions',
      box: opened.box,
      options: described,
      selected: select ? options.indexOf(field.selectedOptions[0]) : -1,
      ...(isRtl(field) ? { rtl: true } : {}),
    });
  }

  /** The person was shown just these options. */
  function isAsTold({ field, options, told }: Shown): boolean {
    const now = offered(field);
    return now.told === told && now.options.every((option, index) => option === options[index]);
  }

  function watch(): void {
    if (!shown || keys) return;
    const { field, box } = shown;
    if (!field.isConnected || (field instanceof HTMLSelectElement ? !isOpen(field) : focused() !== field)) {
      close();
      return;
    }
    if (shown.stale) {
      shown.stale = false;
      if (!isAsTold(shown)) {
        show(field);
        return;
      }
    }
    const now = boxOf(field);
    if (now.x === box.x && now.y === box.y && now.width === box.width && now.height === box.height) return;
    shown.box = now;
    report({ type: 'moved', id: shown.id, box: now });
  }

  /** The engine opens a list as its answer to the event, once every listener had it. */
  function look(event: Event): void {
    if (!event.isTrusted || keys || putting) return;
    // One that just ended may be opened again by this very event.
    watch();
    const [target] = event.composedPath();
    const field = target instanceof Element ? target : null;
    if (suggests(field)) {
      if (event.type === 'mousedown') {
        const { clientX } = event as MouseEvent;
        const { left, right } = field.getBoundingClientRect();
        const onArrow = isRtl(field) ? clientX <= left + ARROW_PX : clientX >= right - ARROW_PX;
        if (focused() !== field && !onArrow) return;
      } else if (event.type === 'keydown') {
        const { key } = event as KeyboardEvent;
        if (key === 'Escape' || key === 'Enter') close();
        if ((key !== 'ArrowDown' && key !== 'ArrowUp') || shown) return;
      } else if (event.type !== 'input') return;
      setTimeout(() => {
        if (!event.defaultPrevented && focused() === field) show(field);
      });
      return;
    }
    if (event.type === 'input') return;
    setTimeout(() => {
      const select = [
        field?.closest('select'),
        focused(),
        // A page's own button may open one.
        event.type === 'click' ? document.querySelector('select:open') : null,
      ].find((candidate) => isOpen(candidate ?? null)) as HTMLSelectElement | undefined;
      if (select && shown?.field !== select) show(select);
    });
  }
  for (const type of ['mousedown', 'click', 'keydown', 'input']) window.addEventListener(type, look, true);

  function release(): void {
    if (keys) window.clearTimeout(keys.timer);
    keys = null;
  }
  const swallow = (event: Event) => {
    if (!keys || !event.isTrusted) return;
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  for (const type of ['keydown', 'keypress', 'keyup']) window.addEventListener(type, swallow, true);
  window.addEventListener(
    'change',
    (event) => {
      if (!event.isTrusted) return;
      if (keys?.field === event.target) keys.given = true;
      if (told?.field !== event.target) return;
      if (told?.value === told?.field.value) event.stopImmediatePropagation();
      told = null;
    },
    true
  );
  window.addEventListener('pagehide', close);

  /** The value goes in as typed text does, so the page hears trusted input. */
  function put(field: HTMLInputElement, value: string): void {
    if (field.value === value) return;
    putting = true;
    try {
      field.select();
      document.execCommand('insertText', false, value);
      if (field.value !== value) {
        field.value = value;
        field.dispatchEvent(new Event('input', { bubbles: true }));
      }
      field.dispatchEvent(new Event('change', { bubbles: true }));
      told = { field, value: field.value };
    } finally {
      putting = false;
    }
  }

  function choose(id: number, index: number | null): BrowserListAnswer {
    if (shown?.id !== id) return { taken: false };
    const { field, options } = shown;
    const option = index === null ? null : options[index];
    if (option === undefined || (option && isDisabled(option))) return { taken: false };
    // The page changed its options since: the person chose from others, and sees these first.
    if (option && !isAsTold(shown)) {
      show(field);
      return { taken: false };
    }
    if (field instanceof HTMLInputElement) {
      close();
      if (option) put(field, option.value);
      return { taken: true, keys: null };
    }
    if (!isOpen(field)) {
      close();
      return { taken: option === null, keys: null };
    }
    const chosen = option && !option.selected ? option : null;
    keys = { timer: window.setTimeout(release, KEYS_MS), field, option: chosen, given: false };
    if (!chosen) return { taken: true, keys: ['Escape'] };
    const stops = listed(field).filter((stop) => !isDisabled(stop));
    const at = stops.indexOf(chosen);
    const fromEnd = stops.length - 1 - at;
    const way =
      at <= fromEnd
        ? ['Home', ...new Array<string>(at).fill('ArrowDown')]
        : ['End', ...new Array<string>(fromEnd).fill('ArrowUp')];
    return { taken: true, keys: [...way, 'Enter'] };
  }

  async function settle(): Promise<void> {
    const end = Date.now() + CHOICE_MS;
    while (keys?.option && !keys.given && Date.now() < end) await new Promise((next) => setTimeout(next, 10));
    const choice = keys;
    release();
    close();
    // The engine's list was gone, or the platform shows one that takes no such keys.
    if (!choice?.option || choice.given || choice.option.selected) return;
    choice.option.selected = true;
    choice.field.dispatchEvent(new Event('input', { bubbles: true }));
    choice.field.dispatchEvent(new Event('change', { bubbles: true }));
  }

  let around: AbortController | null = null;
  function place(): BrowserFramePlace | null {
    around?.abort();
    around = new AbortController();
    const once = { capture: true, once: true, signal: around.signal };
    document.addEventListener('scroll', () => report({ type: 'scrolled' }), once);
    return framePlace();
  }

  ipc.on(BROWSER_LIST_CHANNEL, async (_event, ask: number, request: BrowserListRequest) => {
    let answer: unknown = null;
    if (request.type === 'place') answer = place();
    else if (request.type === 'choose') answer = choose(request.id, request.index);
    else await settle();
    report({ type: 'answer', ask, answer });
  });
}
