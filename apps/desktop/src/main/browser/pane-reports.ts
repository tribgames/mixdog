import type { BrowserIpcHost } from '../ipc-browser';
import type { BrowserHost } from './host-types';

type Reports = Pick<BrowserHost, 'releaseSession' | 'setGuestActive' | 'browserPanelShown'>;

/** What the panes tell the browser without waiting for an answer: a page no longer looked at, a panel folded, a tab
 *  closed. A window reports these as it hides and goes, so also after its browser went: then there is nobody to tell. */
export function browserPaneReports(browser: {
  gone(): boolean;
  neverStarted(): boolean;
  ready(): Promise<Reports>;
}): Pick<BrowserIpcHost, keyof Reports> {
  const nobody = (starts: boolean): boolean => browser.gone() || (!starts && browser.neverStarted());
  return {
    releaseSession: async (...args) => {
      if (nobody(false)) return;
      (await browser.ready()).releaseSession(...args);
    },
    setGuestActive: async (...args) => {
      if (nobody(args[2])) return;
      (await browser.ready()).setGuestActive(...args);
    },
    browserPanelShown: async (...args) => {
      if (nobody(args[1])) return;
      (await browser.ready()).browserPanelShown(...args);
    },
  };
}
