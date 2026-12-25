import { act } from 'react';

const dataTransfer = () => ({ setData() {}, getData: () => '', setDragImage() {}, effectAllowed: '', dropEffect: '' });

/** Dispatches the drag event `type` at `target`, and answers it. */
export const fire = (window, target, type, init = {}) => {
  const event = new window.Event(type, { bubbles: true, cancelable: true });
  Object.assign(event, { dataTransfer: dataTransfer(), clientX: 5, clientY: 5, relatedTarget: null, ...init });
  target.dispatchEvent(event);
  return event;
};

/** A session row's drag begins; the sections and folders take it once its dragstart is over. */
export const startDrag = (window, target) =>
  act(async () => {
    fire(window, target, 'dragstart');
    await new Promise((resolve) => setTimeout(resolve));
  });
