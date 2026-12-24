import { act } from 'react';

const items = () => [...document.querySelectorAll('.dock-scm-context-menu [role="menuitem"]')];

/** The open tab menu's items as [label, enabled]; none while no menu is open. */
export const tabMenuItems = () => items().map((item) => [item.textContent, !item.disabled]);

export const openTabMenu = (tab) =>
  act(async () => {
    tab.dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  });

/** Opens the menu from the keyboard, focus on the tab button. */
export const pressTabMenuKey = (button, init = { key: 'F10', shiftKey: true }) =>
  act(async () => {
    button.dispatchEvent(new window.KeyboardEvent('keydown', { ...init, bubbles: true, cancelable: true }));
  });

export const pickTabMenu = (label) =>
  act(async () =>
    items()
      .find((item) => item.textContent === label)
      .click()
  );
