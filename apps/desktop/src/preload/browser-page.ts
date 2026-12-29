import { ipcRenderer, webFrame } from 'electron';

import { watchPageDrags } from './browser-drag';
import { watchPageLists } from './browser-list';
import { keepRestUnseen } from './browser-rest';

// A zoom set through webFrame is this page's own level; other pages of the site do not share it.
if (process.isMainFrame) webFrame.setZoomFactor(ipcRenderer.sendSync('mixdog-browser-page-zoom'));

keepRestUnseen(window, process.isMainFrame);
watchPageLists(ipcRenderer);
watchPageDrags(ipcRenderer);
