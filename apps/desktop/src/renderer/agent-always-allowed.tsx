import { useCallback, useEffect, useState, useSyncExternalStore } from 'react';
import type { DesktopApi } from '../shared/contract';
import { loginSiteLabel } from '../shared/login-site';
import { actionLabel, connectorToolLabel } from './ApprovalCard';
import { ErrorNotice, errorMessageText } from './ErrorNotice';
import { t } from './i18n';
import { createKeyedReadCache } from './keyed-read-cache';
import { subscribeSetupChanges } from './setup-change-refresh';

const NO_ITEMS: AlwaysAllowedItem[] = [];

export type AlwaysAllowedApi = Partial<Pick<DesktopApi, 'invokeCapability'>>;

export interface AlwaysAllowedItem {
  key: string;
  label: string;
  /** The capability call that turns it back to asking. */
  revoke: { capability: 'setAgentPermission' | 'setAgentConnectorToolPermission'; args: unknown[] };
}

const TOOL_ACTION_PREFIX = 'tool:';
const BROWSER_SITE_PREFIX = 'browser_site:';
const BROWSER_UPLOAD_SITE_PREFIX = 'browser_upload_site:';

/** A permission row's name: an action kind, an existing per-site browser allow
 *  (`browser_site:<origin>` for submits/posts or `browser_upload_site:<origin>`
 *  for file uploads), or the tool a hook's ask was allowed for (`tool:<name>`);
 *  a row whose allow is every agent's says so. */
function permissionLabel(row: { action: string; shared?: unknown }): string {
  const name = row.action.startsWith(TOOL_ACTION_PREFIX)
    ? connectorToolLabel(row.action.slice(TOOL_ACTION_PREFIX.length))
    : row.action.startsWith(BROWSER_UPLOAD_SITE_PREFIX)
      ? t('File uploads to {{site}}', { site: loginSiteLabel(row.action.slice(BROWSER_UPLOAD_SITE_PREFIX.length)) })
      : row.action.startsWith(BROWSER_SITE_PREFIX)
        ? t('Form submits and posts on {{site}}', {
            site: loginSiteLabel(row.action.slice(BROWSER_SITE_PREFIX.length)),
          })
        : actionLabel(row.action);
  return row.shared === true ? t('{{item}} (all conversations)', { item: name }) : name;
}

/** The host's two answers as rows: allowed action kinds and tools (those an
 *  "Always allow" saved for every agent, marked as such),
 *  then allowed connector tools. */
export function alwaysAllowedItems(agentId: string, permissions: unknown, tools: unknown): AlwaysAllowedItem[] {
  const actions = (Array.isArray(permissions) ? permissions : [])
    .filter((row) => row && row.mode === 'allow' && typeof row.action === 'string')
    .map((row) => ({
      key: `action:${row.action}`,
      label: permissionLabel(row),
      revoke: { capability: 'setAgentPermission' as const, args: [agentId, row.action, 'ask'] },
    }));
  const connectorTools = (Array.isArray(tools) ? tools : [])
    .filter((row) => row && typeof row.connector === 'string' && typeof row.tool === 'string')
    .map((row) => ({
      key: `tool:${row.connector}:${row.tool}`,
      label: connectorToolLabel(`mcp__${row.connector}__${row.tool}`),
      revoke: {
        capability: 'setAgentConnectorToolPermission' as const,
        args: [agentId, row.connector, row.tool, 'needs_approval'],
      },
    }));
  return [...actions, ...connectorTools];
}

/** The host's answer for one bot, as rows. */
async function readAlwaysAllowed(api: AlwaysAllowedApi | undefined, agentId: string): Promise<AlwaysAllowedItem[]> {
  const read = (capability: 'getAgentPermissions' | 'getAgentAlwaysAllowedTools') =>
    api?.invokeCapability?.({ capability, args: [agentId] }).then((result) => result?.value);
  const [permissions, tools] = await Promise.all([read('getAgentPermissions'), read('getAgentAlwaysAllowedTools')]);
  return alwaysAllowedItems(agentId, permissions, tools);
}

/** Each bot's rows (keyed-read-cache): its profile opens on the last read ones
 *  in its first frame and revalidates behind them, sharing a warm-up's read
 *  still in flight. */
const alwaysAllowedCache = createKeyedReadCache<AlwaysAllowedItem[]>();

/** Reads a bot's rows into that cache before its profile opens (a bot tab
 *  turning active, prefetchAgentProfile). */
export async function prefetchAlwaysAllowed(api: AlwaysAllowedApi | undefined, agentId: string): Promise<void> {
  await alwaysAllowedCache.load(agentId, () => readAlwaysAllowed(api, agentId));
}

/** The notice and busy belong to one bot: another bot starts clear, and a
 *  revoke still in flight for the previous one lands nowhere. */
export function AlwaysAllowedList(props: Parameters<typeof AlwaysAllowed>[0]) {
  return <AlwaysAllowed key={props.agentId} {...props} />;
}

function AlwaysAllowed({
  api,
  agentId,
  active = true,
}: {
  api?: AlwaysAllowedApi;
  agentId: string;
  active?: boolean;
}) {
  const subscribe = useCallback((listener: () => void) => alwaysAllowedCache.subscribe(agentId, listener), [agentId]);
  const items = useSyncExternalStore(subscribe, () => alwaysAllowedCache.peek(agentId)) ?? NO_ITEMS;
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const reader = useCallback(() => readAlwaysAllowed(api, agentId), [api, agentId]);
  useEffect(() => {
    if (!active || !agentId) return undefined;
    let live = true;
    const failed = (reason: unknown) => {
      if (live) setError(errorMessageText(reason));
    };
    setError('');
    // Each activation revalidates behind the cached rows.
    alwaysAllowedCache.load(agentId, reader).catch(failed);
    // A grant made while this list is open ("Always allow" on a card) arrives
    // through the same settings-changed broadcast every settings reader uses.
    const unsubscribe = subscribeSetupChanges(() => void alwaysAllowedCache.refresh(agentId, reader).catch(failed));
    return () => {
      live = false;
      unsubscribe();
    };
  }, [reader, active, agentId]);
  const askAgain = async (item: AlwaysAllowedItem) => {
    setBusy(true);
    setError('');
    try {
      await api?.invokeCapability?.({ capability: item.revoke.capability, args: item.revoke.args });
      await alwaysAllowedCache.refresh(agentId, reader);
    } catch (reason) {
      setError(errorMessageText(reason));
    } finally {
      setBusy(false);
    }
  };
  if (!items.length && !error) return null;
  return (
    <section className="agent-create-section agent-profile-always-allowed">
      <h3>{t('Always allowed')}</h3>
      <div className="connector-switches" data-always-allowed={agentId}>
        {error && <ErrorNotice error={error} />}
        {items.map((item) => (
          <div key={item.key} className="connector-switch-row" data-always-allowed-item={item.key}>
            <span className="connector-switch-name">{item.label}</span>
            <button
              type="button"
              className="connector-switches-link"
              disabled={busy}
              aria-label={t('Ask again: {{item}}', { item: item.label })}
              onClick={() => void askAgain(item)}
            >
              {t('Always allowed: Ask again')}
            </button>
          </div>
        ))}
      </div>
    </section>
  );
}
