import type { DesktopApi, DesktopGithubCliAccount, DesktopGithubCliStatus } from '../../shared/contract';
import { t } from '../i18n';
import { recordDesktopStatus } from './desktop-status-cache';

export async function installGitCli(api: Pick<DesktopApi, 'installGitCli' | 'gitCliStatus'>) {
  const next = await api.installGitCli?.();
  if (!next?.installed) throw new Error(t('Git installation did not complete.'));
  return recordDesktopStatus(api, 'gitCli', next);
}

type GitPanelApi = Partial<Pick<DesktopApi, 'githubCliStatus' | 'githubCliAccount'>>;

interface GitPanelInfo {
  status: DesktopGithubCliStatus | null;
  account: DesktopGithubCliAccount | null;
}

interface GitPanelInfoCacheEntry {
  value?: GitPanelInfo;
  promise?: Promise<GitPanelInfo | null>;
}

const gitPanelInfoCache = new WeakMap<object, GitPanelInfoCacheEntry>();

function cacheEntry(host: object): GitPanelInfoCacheEntry {
  let entry = gitPanelInfoCache.get(host);
  if (!entry) {
    entry = {};
    gitPanelInfoCache.set(host, entry);
  }
  return entry;
}

export function getCachedGitPanelInfo(host: GitPanelApi | undefined): GitPanelInfo | undefined {
  return host ? gitPanelInfoCache.get(host)?.value : undefined;
}

/** Panel actions (connect/disconnect/install) publish their fresh
 *  results here so the next open paints them without waiting for a probe. */
export function patchCachedGitPanelInfo(host: GitPanelApi | undefined, patch: Partial<GitPanelInfo>): void {
  if (!host) return;
  const entry = cacheEntry(host);
  entry.value = {
    status: null,
    account: null,
    ...entry.value,
    ...patch,
  };
}

export function preloadGitPanelInfo(host: GitPanelApi | undefined): Promise<GitPanelInfo | null> {
  const githubCliStatus = host?.githubCliStatus;
  if (!host || !githubCliStatus) return Promise.resolve(null);
  const entry = cacheEntry(host);
  if (entry.promise) return entry.promise;
  entry.promise = (async (): Promise<GitPanelInfo> => {
    // A failed probe keeps the last known value — a transient gh/IPC hiccup
    // must not blank an already-painted card.
    const status = await githubCliStatus.call(host).catch(() => entry.value?.status ?? null);
    let account: DesktopGithubCliAccount | null = null;
    if (status?.authenticated && host.githubCliAccount) {
      account = await host.githubCliAccount().catch(() => entry.value?.account ?? null);
    }
    entry.value = {
      status: status ?? null,
      account: account ?? null,
    };
    return entry.value;
  })().finally(() => {
    entry.promise = undefined;
  });
  return entry.promise;
}
