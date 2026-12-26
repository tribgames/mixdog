import { useCallback, useEffect, useRef, useState } from 'react';
import type { GithubRequest, GithubResult } from '../../shared/contract';
import { confirmAction } from '../app-confirm';
import { t } from '../i18n';
import { ErrorNotice, rawNotice, type ScreenNotice, screenNoticeProps } from '../ErrorNotice';
import { useSurfaceActive } from '../surface-activity';
import { GithubActionForm } from './GithubActionForm';
import { GithubDetail } from './GithubDetail';
import {
  LIST_ACTIONS,
  githubItemState,
  githubItemTitle,
  githubRecord,
  githubRows,
  repositoryFromUrl,
  type GithubRecord,
  type GithubSection,
} from './github-model';
import { emptyStateHost } from '../empty-state-host';
import { Field } from '../ui/field';
import { TextField } from '../ui/fields';
import { Button } from '../ui/primitives';
import { Select } from '../ui/select';
import './github.css';

export function GithubPanel({
  projectPath,
  repositoryUrl,
  section,
}: {
  projectPath: string;
  repositoryUrl: string;
  section: GithubSection;
}) {
  const api = window.mixdogDesktop;
  const active = useSurfaceActive();
  const target = repositoryFromUrl(repositoryUrl);
  const [repo, setRepo] = useState(target?.repo || '');
  const [repoDraft, setRepoDraft] = useState(target?.repo || '');
  const [hostname, setHostname] = useState(target?.hostname || 'github.com');
  const [hostDraft, setHostDraft] = useState(target?.hostname || 'github.com');
  const [items, setItems] = useState<GithubRecord[]>([]);
  const [page, setPage] = useState(1);
  const [hasMore, setHasMore] = useState(false);
  const [state, setState] = useState<'open' | 'closed' | 'all'>('open');
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<ScreenNotice>('');
  const [notice, setNotice] = useState('');
  const [refresh, setRefresh] = useState(0);
  const [detail, setDetail] = useState<GithubRecord | null>(null);
  const [comments, setComments] = useState<GithubRecord[]>([]);
  const [commentPage, setCommentPage] = useState(1);
  const [moreComments, setMoreComments] = useState(false);
  const [form, setForm] = useState<GithubRequest | null>(null);
  const [busy, setBusy] = useState(false);
  const [logs, setLogs] = useState<string | null>(null);
  const epoch = useRef(0);
  const sending = useRef(false);
  const repoRef = useRef(repo);

  // biome-ignore lint/correctness/useExhaustiveDependencies: api is the window bridge; listing it keeps the request callback tied to the bridge it calls
  const request = useCallback(
    (input: GithubRequest): Promise<GithubResult> => {
      if (!api.githubRequest) return Promise.reject(new Error(t('GitHub needs an app restart to finish updating.')));
      return api.githubRequest(projectPath, {
        ...(!input.action.startsWith('notification.') && input.action !== 'repo.list' && repoRef.current
          ? { repo: repoRef.current }
          : {}),
        hostname,
        ...input,
      });
    },
    [api, projectPath, hostname]
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: section, repo and hostname are reset triggers; the body only clears state
  useEffect(() => {
    setDetail(null);
    setForm(null);
    setLogs(null);
    setError('');
    setNotice('');
  }, [section, repo, hostname]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: repo, hostname and refresh are reload triggers (request reads them through refs/closure); the list must refetch when they change
  useEffect(() => {
    if (!active) {
      ++epoch.current;
      return;
    }
    const generation = ++epoch.current;
    setLoading(true);
    setError('');
    const input: GithubRequest = {
      action: LIST_ACTIONS[section],
      page,
      limit: 30,
      ...(section === 'issues' ? { state } : {}),
    };
    void request(input)
      .then((result) => {
        if (generation !== epoch.current) return;
        setItems(githubRows(result.data));
        setHasMore(result.hasMore === true);
        if (!repoRef.current && result.repo) {
          repoRef.current = result.repo;
          setRepoDraft(result.repo);
          // No additional list request just to confirm an inferred repository.
        }
      })
      .catch((reason) => {
        if (generation === epoch.current) {
          setError(rawNotice(reason));
          setItems([]);
        }
      })
      .finally(() => {
        if (generation === epoch.current) setLoading(false);
      });
    return () => {
      ++epoch.current;
    };
  }, [active, page, repo, hostname, request, section, state, refresh]);

  const open = async (item: GithubRecord) => {
    const generation = ++epoch.current;
    setLoading(true);
    setError('');
    setLogs(null);
    setForm(null);
    try {
      let next = item;
      let nextComments: GithubResult | null = null;
      if (section === 'issues') {
        const results = await Promise.all([
          request({ action: 'issue.view', number: Number(item.number) }),
          request({ action: 'issue.comments', number: Number(item.number), limit: 30, page: 1 }),
        ]);
        next = githubRecord(results[0].data);
        nextComments = results[1];
      } else if (section === 'repositories' || section === 'actions' || section === 'releases') {
        let viewRequest: GithubRequest = { action: 'release.view', id: Number(item.id) };
        if (section === 'repositories') viewRequest = { action: 'repo.view', repo: String(item.full_name) };
        else if (section === 'actions') viewRequest = { action: 'run.view', id: Number(item.id) };
        const result = await request(viewRequest);
        next = githubRecord(result.data);
      }
      if (generation !== epoch.current) return;
      setDetail(next);
      setComments(githubRows(nextComments?.data));
      setCommentPage(1);
      setMoreComments(nextComments?.hasMore === true);
    } catch (reason) {
      if (generation === epoch.current) setError(rawNotice(reason));
    } finally {
      if (generation === epoch.current) setLoading(false);
    }
  };
  const mutate = async (input: GithubRequest) => {
    if (sending.current) throw new Error(t('Another GitHub action is still running.'));
    sending.current = true;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      await request(input);
      setNotice(t('GitHub action completed.'));
      setDetail(null);
      setLogs(null);
      setRefresh((value) => value + 1);
    } finally {
      sending.current = false;
      setBusy(false);
    }
  };
  const action = (input: GithubRequest, label: string, danger = false) => {
    const warning = input.action === 'run.rerun' ? `\n${t('This action may trigger a deployment.')}` : '';
    void confirmAction(
      `${label}\n${repoRef.current}${input.number ? ` #${input.number}` : ''}${input.id ? ` #${input.id}` : ''}${warning}`,
      { danger }
    ).then((approved) => {
      if (approved) return mutate(input).catch((reason) => setError(rawNotice(reason)));
    });
  };
  const beginForm = (input: GithubRequest) => {
    if (!repoRef.current && !['repo.create', 'repo.clone'].includes(input.action)) {
      setError(t('Choose a repository before making changes.'));
      return;
    }
    setForm({ repo: repoRef.current || undefined, hostname, ...input });
    setLogs(null);
  };
  const loadLogs = async () => {
    if (!detail) return;
    setBusy(true);
    setError('');
    const generation = epoch.current;
    try {
      const result = await request({ action: 'run.logs', id: Number(detail.id) });
      if (generation === epoch.current) setLogs(String(result.data || '').slice(0, 100000));
    } catch (reason) {
      if (generation === epoch.current) setError(rawNotice(reason));
    } finally {
      setBusy(false);
    }
  };
  const loadMoreComments = (issue: GithubRecord) => {
    setBusy(true);
    const generation = epoch.current;
    void request({
      action: 'issue.comments',
      number: Number(issue.number),
      page: commentPage + 1,
      limit: 30,
    })
      .then((result) => {
        if (generation !== epoch.current) return;
        setComments((current) => [...current, ...githubRows(result.data)]);
        setCommentPage((value) => value + 1);
        setMoreComments(result.hasMore === true);
      })
      .catch((reason) => {
        if (generation === epoch.current) setError(rawNotice(reason));
      })
      .finally(() => setBusy(false));
  };
  return (
    <div className="github-panel">
      <form
        className="github-target-form"
        onSubmit={(event) => {
          event.preventDefault();
          repoRef.current = repoDraft.trim();
          setPage(1);
          setRepo(repoDraft.trim());
          setHostname(hostDraft.trim() || 'github.com');
        }}
      >
        <Field label={t('Repository (owner/name)')}>
          <TextField
            size="sm"
            value={repoDraft}
            placeholder={t('Current Project')}
            disabled={busy}
            onChange={setRepoDraft}
          />
        </Field>
        <Field label={t('GitHub host')}>
          <TextField size="sm" value={hostDraft} disabled={busy} onChange={setHostDraft} />
        </Field>
        <div className="github-form-actions">
          <Button size="sm" type="submit" disabled={busy}>
            {t('Apply')}
          </Button>
        </div>
      </form>
      <div className="github-actions">
        <Button
          size="sm"
          disabled={busy || loading}
          onClick={() => {
            setDetail(null);
            setRefresh((value) => value + 1);
          }}
        >
          {t('Refresh')}
        </Button>
        {section === 'repositories' && (
          <>
            <Button size="sm" disabled={busy} onClick={() => beginForm({ action: 'repo.create', repo: '' })}>
              {t('Create repository')}
            </Button>
            <Button size="sm" disabled={busy} onClick={() => beginForm({ action: 'repo.clone' })}>
              {t('Clone repository')}
            </Button>
          </>
        )}
        {section === 'issues' && (
          <>
            <Select
              size="sm"
              width={96}
              label={t('Issue state')}
              value={state}
              disabled={busy}
              options={[
                { value: 'open', label: t('State: Open') },
                { value: 'closed', label: t('Closed') },
                { value: 'all', label: t('All') },
              ]}
              onChange={(value) => {
                setPage(1);
                setState(value);
                setDetail(null);
              }}
            />
            <Button size="sm" disabled={busy} onClick={() => beginForm({ action: 'issue.create' })}>
              {t('Create issue')}
            </Button>
          </>
        )}
        {section === 'releases' && (
          <Button size="sm" disabled={busy} onClick={() => beginForm({ action: 'release.create' })}>
            {t('Create release')}
          </Button>
        )}
        {section === 'workflows' && (
          <Button size="sm" disabled={busy} onClick={() => beginForm({ action: 'workflow.run' })}>
            {t('Run workflow')}
          </Button>
        )}
      </div>
      {error && <ErrorNotice {...screenNoticeProps(error)} alone={!form && !detail && items.length === 0} />}
      {notice && <p role="status">{notice}</p>}
      {loading && (
        <p className="mx-empty-state" ref={emptyStateHost} role="status">
          {t('Loading…')}
        </p>
      )}
      {form && (
        <GithubActionForm
          key={`${form.action}:${form.id || form.number || ''}`}
          request={form}
          onSubmit={mutate}
          onClose={() => setForm(null)}
        />
      )}
      {!form && detail && (
        <>
          <GithubDetail
            section={section}
            item={detail}
            comments={comments}
            busy={busy}
            onAction={action}
            onForm={beginForm}
            onLogs={() => void loadLogs()}
            onClose={() => {
              ++epoch.current;
              setDetail(null);
              setLogs(null);
            }}
          />
          {moreComments && (
            <Button size="sm" disabled={busy} onClick={() => loadMoreComments(detail)}>
              {t('Load more comments')}
            </Button>
          )}
          {logs !== null && (
            <section>
              <h4>{t('Logs (up to 100,000 characters)')}</h4>
              <pre className="github-logs">{logs || t('No logs available.')}</pre>
            </section>
          )}
        </>
      )}
      {!form && !detail && (
        <>
          {!loading && !error && items.length === 0 && (
            <p className="mx-empty-state" ref={emptyStateHost}>
              {t('No items on this page.')}
            </p>
          )}
          {items.length > 0 && (
            // biome-ignore lint/a11y/useSemanticElements: the list container must stay a div; role="list" gives it list semantics
            <div className="github-list" role="list">
              {items.map((item) => (
                // biome-ignore lint/a11y/noInteractiveElementToNoninteractiveRole: the item button must keep its tag; role="listitem" keeps the list structure
                // biome-ignore lint/a11y/useSemanticElements: the item must stay a button; role="listitem" keeps the list structure
                <button
                  type="button"
                  className="github-item"
                  role="listitem"
                  key={String(item.id)}
                  disabled={busy || loading}
                  onClick={() => void open(item)}
                >
                  <b>{githubItemTitle(item)}</b>
                  <small>
                    {item.number ? `#${item.number} · ` : ''}
                    {githubItemState(item)}
                    {item.head_branch ? ` · ${item.head_branch}` : ''}
                  </small>
                </button>
              ))}
            </div>
          )}
          <div className="github-actions">
            <Button size="sm" disabled={busy || loading || page <= 1} onClick={() => setPage((value) => value - 1)}>
              {t('Previous')}
            </Button>
            <span>{t('Page {{page}}', { page })}</span>
            <Button size="sm" disabled={busy || loading || !hasMore} onClick={() => setPage((value) => value + 1)}>
              {t('Next')}
            </Button>
          </div>
        </>
      )}
    </div>
  );
}
