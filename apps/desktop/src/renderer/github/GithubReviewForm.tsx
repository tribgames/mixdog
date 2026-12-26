import { useEffect, useRef, useState } from 'react';
import type { GithubRequest } from '../../shared/contract';
import { confirmAction } from '../app-confirm';
import { t } from '../i18n';
import { ErrorNotice } from '../ErrorNotice';
import { Field } from '../ui/field';
import { TextArea } from '../ui/fields';
import { Button } from '../ui/primitives';
import { Select } from '../ui/select';
import { githubRecord, repositoryFromUrl } from './github-model';
import './github.css';

export function GithubReviewForm({
  projectPath,
  number,
  url = '',
  active,
  onSubmitted,
}: {
  projectPath: string;
  number: number;
  url?: string;
  active: boolean;
  onSubmitted(): void;
}) {
  const [body, setBody] = useState('');
  const [event, setEvent] = useState<NonNullable<GithubRequest['event']>>('COMMENT');
  const [target, setTarget] = useState<{ repo: string; hostname?: string; sha: string } | null>(null);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const sending = useRef(false);
  useEffect(() => {
    if (!active) return;
    let live = true;
    setTarget(null);
    const repository = repositoryFromUrl(url.replace(/\/pull\/\d+.*$/, ''));
    void window.mixdogDesktop
      .githubRequest?.(projectPath, { ...repository, action: 'pr.view', number })
      .then((result) => {
        if (live)
          setTarget({
            repo: result.repo,
            hostname: result.hostname,
            sha: String(githubRecord(githubRecord(result.data).head).sha || ''),
          });
      })
      .catch((reason) => {
        if (live) setError(String(reason.message || reason));
      });
    return () => {
      live = false;
    };
  }, [projectPath, number, url, active]);
  return (
    <form
      className="github-action-form"
      onSubmit={(submit) => {
        submit.preventDefault();
        if (sending.current || !target?.sha || !window.mixdogDesktop.githubRequest) return;
        const githubRequest = window.mixdogDesktop.githubRequest.bind(window.mixdogDesktop);
        sending.current = true;
        void confirmAction(`${t('Submit review')}\n${target.repo} #${number}\n${event}`).then((approved) => {
          if (!approved) {
            sending.current = false;
            return;
          }
          setBusy(true);
          setError('');
          return githubRequest(projectPath, {
            action: 'pr.review',
            repo: target.repo,
            hostname: target.hostname,
            number,
            sha: target.sha,
            event,
            body,
          })
            .then(() => {
              setBody('');
              onSubmitted();
            })
            .catch((reason) => {
              setError(String(reason.message || reason));
            })
            .finally(() => {
              sending.current = false;
              setBusy(false);
            });
        });
      }}
    >
      <h3>{t('Submit review')}</h3>
      <Field label={t('Review')}>
        <Select
          size="sm"
          value={event}
          disabled={busy}
          options={[
            { value: 'COMMENT', label: t('Comment') },
            { value: 'APPROVE', label: t('Approve') },
            { value: 'REQUEST_CHANGES', label: t('Request changes') },
          ]}
          onChange={(next) => setEvent(next)}
        />
      </Field>
      <Field label={t('Comment')}>
        <TextArea
          size="sm"
          rows={4}
          value={body}
          maxLength={60000}
          required={event !== 'APPROVE'}
          disabled={busy}
          onChange={setBody}
        />
      </Field>
      {error && <ErrorNotice error={error} />}
      <div className="github-form-actions">
        <Button variant="primary" size="sm" type="submit" disabled={busy || !active || !target?.sha}>
          {t(busy ? 'Working…' : 'Submit review')}
        </Button>
      </div>
    </form>
  );
}
