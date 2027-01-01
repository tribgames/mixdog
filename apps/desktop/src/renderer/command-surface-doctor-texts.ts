// Every text of the Doctor card (command-surface-doctor.tsx).
import { connectorById } from '../shared/core-src/runtime/shared/connector-catalog.mjs';
import type { DoctorIssue, DoctorPart } from './command-surface-doctor-run';
import { baseConnectorId } from './connectors-model';
import { t } from './i18n';
import { providerDisplayName } from './provider-display';
import { MAIN_SUBSCRIPTIONS } from './subscription-providers';

export const DOCTOR_TEXTS = {
  title: () => t('Doctor'),
  toFix: (count: number) => t('{{count}} things to fix', { count }),
  allHealthy: () => t('Everything looks healthy'),
  fixAll: () => t('Fix all'),
  checkAgain: () => t('Diagnose again'),
  checking: () => t('Checking…'),
  healthyParts: (count: number) => t('{{count}} checks passed', { count }),
  checkedParts: (count: number) => t('{{count}} items checked', { count }),
  updateAvailable: () => t('Update available'),
  update: () => t('Update'),
};

/** The button of a problem the user has to see to. */
export const DOCTOR_BUTTONS = {
  retry: () => t('Retry'),
  signIn: () => t('Sign in'),
  choose: () => t('Choose'),
  connect: () => t('Connect'),
  change: () => t('Doctor: Change'),
  cleanUp: () => t('Clean up'),
  open: () => t('Open'),
};

/** As the Connectors list names it: a server of the catalog goes by its service ("Dropbox"), another by its own name. */
const serverName = (server: string): string => connectorById(baseConnectorId(server))?.name ?? server;

/** A problem in two to four words, what its row says once it is gone (a row without that leaves the list), and what it is
 *  about where the problem itself does not say. */
export function issueWords(issue: DoctorIssue): { problem: string; solved?: string; about?: string } {
  if (issue.fix === 'page') {
    const part = partName({ id: issue.id, label: issue.text });
    return { problem: issue.failed ? t('{{name}} check failed', { name: part }) : part };
  }
  const name = MAIN_SUBSCRIPTIONS.get(issue.target) || issue.args.provider || providerDisplayName(issue.target);
  switch (issue.id.split(':', 1)[0]) {
    case 'mcp':
      return {
        problem: t('MCP disconnected'),
        solved: t('MCP connected'),
        about: issue.args.names?.split(', ').map(serverName).join(', '),
      };
    case 'mcpSignIn': {
      const server = { name: serverName(issue.args.name || issue.target) };
      return { problem: t('{{name}} needs sign-in', server), solved: t('{{name}} connected', server) };
    }
    case 'signIn':
      return { problem: t('Sign in to {{name}} again', { name }), solved: t('Doctor: Connected') };
    case 'model':
      if (issue.text === 'Connect a provider') return { problem: t('Connect a provider') };
      return { problem: issue.args.model ? t('Chosen model unavailable') : t('No model chosen') };
    case 'localModel':
      return { problem: t('Local model not installed') };
    case 'memory':
      return { problem: t('Memory organizing stopped'), solved: t('Memory organized') };
    case 'phone':
      return { problem: t('Phone disconnected'), solved: t('Phone connected') };
    case 'automations':
      return { problem: t('Automations off'), solved: t('Automations on') };
    case 'voice':
      return { problem: t('Voice transcription not installed'), solved: t('Voice transcription installed') };
    case 'git':
      return { problem: t('Git not installed'), solved: t('Git installed') };
    case 'config':
      return issue.fix === 'repair'
        ? { problem: t('Settings file damaged'), solved: t('Settings file restored') }
        : { problem: t('Settings file unavailable') };
    case 'dataFolder':
      return { problem: t('Data folder unavailable') };
    case 'storage':
      return { problem: t('Low storage space') };
    default:
      return { problem: t(issue.text || issue.id, issue.args), solved: t('Done') };
  }
}

export function partName({ id, label }: DoctorPart): string {
  switch (id) {
    case 'mixdog':
      return t('Mixdog');
    case 'node':
      return t('Node.js');
    case 'providers':
      return t('Providers');
    case 'mcp':
      return t('MCP');
    case 'memory':
      return t('Memory');
    case 'localProvider':
      return t('Local Provider');
    case 'git':
      return t('Git');
    case 'office':
      return t('Office');
    case 'tidy':
      return t('Tidy');
    case 'browser':
      return t('Browser Use');
    case 'computer':
      return t('Computer Use');
    case 'voice':
      return t('Voice transcription');
    case 'automation':
      return t('Automations');
    case 'skills':
      return t('Skills');
    case 'plugins':
      return t('Plugins');
    case 'hooks':
      return t('Hooks');
    case 'data':
      return t('Data folder');
    case 'config':
      return t('Config file');
    case 'logs':
      return t('Logs');
    case 'sessionLog':
      return t('Session log');
    default:
      return label;
  }
}
