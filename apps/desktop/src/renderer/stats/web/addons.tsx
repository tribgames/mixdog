// Stands in the web page's build for stats-addons.tsx and connector-login-dialogs.tsx, which switch things on in the app:
// nobody's app is there, so no row has anything to press.
export { connectorName, extensionName } from '../stats-addon-names';

export const useStatsExtensions = () => ({ stateOf: () => undefined, adding: '', add: async () => undefined });
export const useConnectorServers = () => ({ servers: null, googleClient: true });
export const ConnectorAct = () => null;
export const ConnectorLoginDialogs = () => null;
