// The page of one part of the app in a window of its own (main/separate). The frame is painted by the HTML; this fetches the
// language, the connection and the app's sheets, then the frame, which fetches the part.
import '../process-shim';
import { setClientFailureText } from '../../../../../packages/protocol-client/src/failure-text.ts';
import { clientFailureText } from '../../main/protocol/client-failure-text';
import type { InstallTarget } from '../core-direct/install';
import { earlyUiT } from '../early-ui-i18n';

setClientFailureText((detail) => clientFailureText(detail, earlyUiT));

const self = (window as unknown as InstallTarget).mixdogDesktopHost?.separate?.self;
if (!self) throw new Error('This page shows one part of the app in a window of its own.');

void self.picture().then((source) => {
  const cover = document.getElementById('separate-cover');
  if (!source || !cover) return;
  const picture = document.createElement('img');
  // At its own size, whatever that of the window: its text stands as large as the part's.
  picture.srcset = source;
  cover.append(picture);
});

try {
  // Module-level texts pass through t() at import, so the language is there before any other module.
  await import('../i18n').then((module) => module.initUiLanguage());
  await import('../core-direct/install').then((module) => module.installDirectDesktopApi());
  await import('./frame').then((module) => module.mountSeparateFrame());
} catch (error) {
  // Without a frame there is nothing here to look at: the part goes back to the window that can show it.
  self.putBack();
  throw error;
}
