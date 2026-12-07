// Lazy-loaded boundary for the Computer Use host, bridge, overlay and permission subsystems.
export { createComputerHost } from './computer';
export { setForegroundLeaseLibrary } from './computer/backend/foreground-lock-host';
export { createBridgeServer as createComputerBridge } from './computer/bridge/bridge-server';
export { readDisplays } from './computer/host/display-reads';
export { readComputerPermissions, requestComputerPermissions } from './computer/host/permission-reads';
export { assertPublicComputerRequest } from './computer/host/request-policy';
export { bindSavedLoginOwner } from './computer/host/saved-login-owner';
export { electronWindowForNativeId } from './computer/observation/window-handles';
export { createComputerUseOverlay } from './computer/overlay';
export { confirmComputerTurnsStopped } from './computer/overlay/stop-turns';
export { shutdownCaptureImageWorker } from './capture-image-worker';
