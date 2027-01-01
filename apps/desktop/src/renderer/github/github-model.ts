import type { GithubRequest } from '../../shared/contract';
import { t } from '../i18n';

export type GithubSection = 'repositories' | 'issues' | 'actions' | 'workflows' | 'releases' | 'notifications';
export const GITHUB_SECTIONS: ReadonlyArray<readonly [GithubSection, string]> = [
  ['repositories', 'Repositories'],
  ['issues', 'Issues'],
  ['actions', 'Actions'],
  ['workflows', 'Workflows'],
  ['releases', 'Releases'],
  ['notifications', 'Notifications'],
];
export const LIST_ACTIONS: Record<GithubSection, GithubRequest['action']> = {
  repositories: 'repo.list',
  issues: 'issue.list',
  actions: 'run.list',
  workflows: 'workflow.list',
  releases: 'release.list',
  notifications: 'notification.list',
};
export type GithubRecord = Record<string, unknown>;
export const githubRecord = (value: unknown): GithubRecord =>
  value && typeof value === 'object' && !Array.isArray(value) ? (value as GithubRecord) : {};
export const githubRows = (value: unknown): GithubRecord[] => (Array.isArray(value) ? value.map(githubRecord) : []);

export function githubItemTitle(item: GithubRecord): string {
  return String(
    item.full_name ||
      item.title ||
      githubRecord(item.subject).title ||
      item.display_title ||
      item.name ||
      item.tag_name ||
      item.id ||
      ''
  );
}
export function githubItemState(item: GithubRecord): string {
  return [
    item.conclusion || item.status || item.state,
    item.draft ? t('Draft') : '',
    item.prerelease ? t('Pre-release') : '',
    item.private === true ? t('Private') : '',
    item.unread === true ? t('Unread') : '',
  ]
    .filter(Boolean)
    .join(' · ');
}
export function githubItemUrl(item: GithubRecord): string {
  const url = String(item.html_url || '');
  try {
    return new URL(url).protocol === 'https:' ? url : '';
  } catch {
    return '';
  }
}
/** The commit a review or a merge goes to, and its repository. */
export interface PullRequestTarget {
  repo: string;
  hostname?: string;
  sha: string;
}

/** The head the pull request has on GitHub now. */
export async function readPullRequestTarget(
  projectPath: string,
  number: number,
  repository: { repo: string; hostname?: string } | null
): Promise<PullRequestTarget | null> {
  const result = await window.mixdogDesktop?.githubRequest?.(projectPath, {
    ...(repository && { repo: repository.repo, hostname: repository.hostname }),
    action: 'pr.view',
    number,
  });
  const sha = String(githubRecord(githubRecord(result?.data).head).sha || '');
  return result && sha ? { repo: result.repo, hostname: result.hostname, sha } : null;
}

/** Of a repository's page, or of one of its pull requests'. */
export function repositoryFromUrl(value: string): { repo: string; hostname: string } | null {
  try {
    const url = new URL(value.replace(/\/pull\/\d+.*$/, ''));
    const repo = url.pathname.replace(/^\/|\/$/g, '').replace(/\.git$/, '');
    if (url.protocol !== 'https:' || !/^[\w-]+\/[\w.-]+$/.test(repo)) return null;
    return { repo, hostname: url.hostname };
  } catch {
    return null;
  }
}
