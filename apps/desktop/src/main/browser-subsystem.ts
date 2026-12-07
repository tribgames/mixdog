// Lazy-loaded boundary for the embedded Browser Use, remote screen, WebRTC and secure-desktop subsystems.
export { agentInputInFlight } from './browser/agent-input';
export { decideBrowserApproval, setBrowserApprovalHooks } from './browser/approval-dialog';
export { createBrowserApprovalGrants } from './browser/approval-grants';
export { approvalSurfaceSessionId, createApprovalRequesterResolver } from './browser/approval-requester';
export { createBrowserHost } from './browser/host';
export { browserUrlPolicyFromEnvironment } from './browser/host-policy';
export { BROWSER_PARTITION } from './browser/host-types';
export { createBrowserLoginPopup } from './browser/login-popup';
export { loginTakeoverOf } from './browser/login-takeover';
export { setPageFaultDiagnosticSink } from './browser/page-fault-diagnostics';
export { browserPageWindow } from './browser/page-window';
export { createPcAccess, pendingRevokesFile } from './pc-access';
export {
  createElectronScreenDisplays,
  createElectronScreenInputHost,
  createPillScreenIndicator,
} from './remote-screen/screen-electron';
export { createSecureDesktopAdapter } from './remote-screen/secure-desktop-adapter';
export { createSecureDesktopHelper } from './remote-screen/secure-desktop-helper';
export { createSecureDesktopClient, secureDesktopInstallerFor } from './secure-desktop';
export { createAccountAdminCheck } from './secure-desktop/account-admin';
export { shutdownCaptureImageWorker } from './capture-image-worker';
export { showRemoteScreenIndicator } from './remote-screen/screen-indicator';
