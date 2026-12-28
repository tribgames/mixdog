import { act } from 'react';

import { separateKey } from '../../shared/separate-window.ts';

/** The bridge to windows that are not there: it keeps which parts are out, tells the renderer of them as the main process
 *  does, and records what it was asked. */
export function fakeSeparateWindows() {
  const windows = new Map();
  /** What each window was given, or a test says it leaves with. */
  const handovers = new Map();
  const listeners = new Set();
  const calls = [];
  let carry = null;
  const emit = (event) => {
    for (const listener of [...listeners]) listener(event);
  };
  const open = (part) => {
    const key = separateKey(part);
    windows.set(key, part);
    emit({ type: 'opened', key, part });
  };
  const back = (key, place, more = {}) => {
    const part = windows.get(key);
    if (!part) return;
    windows.delete(key);
    emit({ type: 'putBack', key, part, handover: handovers.get(key) ?? {}, place, ...more });
  };
  const note = (...call) => calls.push(call);
  /** The window's own X. */
  const shut = (key) => {
    const part = windows.get(key);
    windows.delete(key);
    emit({ type: 'closed', key, part, handover: handovers.get(key) ?? {} });
  };
  /** The window goes on with `to`; `left` is what the part before it had, for one that was closed for it. */
  const become = (key, to, left) => {
    const part = windows.get(key);
    windows.delete(key);
    handovers.delete(key);
    windows.set(separateKey(to), to);
    emit({ type: 'became', key, part, to, ...(left ? { handover: left } : {}) });
  };
  return {
    shut,
    become,
    calls,
    windows,
    handovers,
    emit,
    api: {
      prepare: (part) => note('prepare', separateKey(part)),
      async begin({ part, ...rest }, handover) {
        const key = separateKey(part);
        note('begin', key, rest);
        handovers.set(key, await handover);
        if (windows.has(key)) return 'open';
        carry = key;
        open(part);
        return 'carried';
      },
      move: (point) => note('move', point),
      aimed: (key, on) => note('aimed', key, on),
      drop(place) {
        note('drop', place);
        const key = carry;
        carry = null;
        if (key && place) back(key, place);
      },
      cancel() {
        const key = carry;
        carry = null;
        if (key) {
          note('cancel');
          back(key, null, { canceled: true });
        }
      },
      async open(part, handover) {
        const key = separateKey(part);
        const given = await handover;
        note('open', key, given);
        if (windows.has(key)) return;
        handovers.set(key, given);
        open(part);
      },
      focus: (key) => note('focus', key),
      putBack: (key, place = null) => back(key, place),
      close(key, keeps = false) {
        note('close', key);
        const part = windows.get(key);
        windows.delete(key);
        if (part) emit({ type: 'closed', key, part, ...(keeps ? { handover: handovers.get(key) ?? {} } : {}) });
      },
      list: async () => [...windows].map(([key, part]) => ({ key, part })),
      on(listener) {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    },
  };
}

/** What a pointer needs of a page without a layout: elements stand where `data-box="left top width height"` says. */
export function installPointerPage(window) {
  const boxOf = (element) => (element.dataset?.box ?? '0 0 0 0').split(' ').map(Number);
  window.Element.prototype.getBoundingClientRect = function rect() {
    const [left, top, width, height] = boxOf(this);
    return { left, top, width, height, right: left + width, bottom: top + height, x: left, y: top };
  };
  window.document.elementFromPoint = (x, y) =>
    [...window.document.querySelectorAll('[data-box]')].findLast((element) => {
      const [left, top, width, height] = boxOf(element);
      return x >= left && x < left + width && y >= top && y < top + height;
    }) ?? null;
  window.Element.prototype.setPointerCapture = () => {};
  window.Element.prototype.releasePointerCapture = () => {};
  // As Chromium's: a transfer a script made keeps neither effect.
  globalThis.DataTransfer = class {
    get dropEffect() {
      return 'none';
    }
    set dropEffect(_) {}
    get effectAllowed() {
      return 'none';
    }
    set effectAllowed(_) {}
    #data = new Map();
    setData(type, value) {
      this.#data.set(type, value);
    }
    getData(type) {
      return this.#data.get(type) ?? '';
    }
    setDragImage() {}
  };
  globalThis.DragEvent = class extends window.MouseEvent {
    constructor(type, { dataTransfer = null, ...init } = {}) {
      super(type, init);
      this.dataTransfer = dataTransfer;
    }
  };
  /** One pointer, down on `target`. */
  return (target, pointerType = 'mouse') => {
    const send = (type, node, [x, y], buttons) =>
      act(async () => {
        const event = new window.MouseEvent(type, {
          bubbles: true,
          cancelable: true,
          clientX: x,
          clientY: y,
          button: type === 'pointermove' ? -1 : 0,
          buttons,
        });
        Object.assign(event, { pointerId: 1, pointerType, isPrimary: true });
        node.dispatchEvent(event);
        await new Promise((resolve) => setTimeout(resolve));
      });
    let at = [0, 0];
    return {
      async down(...point) {
        at = point;
        await send('pointerdown', target, at, 1);
      },
      async to(...point) {
        at = point;
        await send('pointermove', window.document.body, at, 1);
      },
      up: () => send('pointerup', window.document.body, at, 0),
      lose: () => send('lostpointercapture', window.document.body, at, 0),
      /** Back over the page after its release was missed. */
      async back(...point) {
        at = point;
        await send('pointermove', window.document.body, at, 0);
      },
      escape: () =>
        act(async () => {
          window.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
          await new Promise((resolve) => setTimeout(resolve));
        }),
    };
  };
}
