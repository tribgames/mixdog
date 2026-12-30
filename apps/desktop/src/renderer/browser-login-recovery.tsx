import { routineLoginRequiredSite } from '../shared/core-src/runtime/agent/orchestrator/session/routine-result.mjs';
import { ApprovalWayButton } from './approval-prompt';
import { requestBrowserImport, requestBrowserPage, revealBrowserPane } from './browser-page-request';
import { t } from './i18n';

export { routineLoginRequiredSite };

const HOST = /^(?:[a-z0-9-]+\.)+[a-z]{2,}$/i;

/** "Chrome에서 가져오기": opens the session's pane with the Chrome import dialog. */
export function ChromeImportWay({ sessionId }: { sessionId: string }) {
  if (!sessionId || !window.mixdogDesktop?.browserProfileImportSources) return null;
  return <ApprovalWayButton label={t('Import from Chrome')} onClick={() => requestBrowserImport(sessionId)} />;
}

/** Sign in again on `site`'s page in the session's Browser pane. */
export function signInAgainOn(site: string, sessionId: string) {
  if (HOST.test(site)) requestBrowserPage(sessionId, `https://${site}/`);
  else revealBrowserPane(sessionId);
}
