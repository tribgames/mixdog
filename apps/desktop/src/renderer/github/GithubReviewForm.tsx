import { useRef, useState } from 'react';
import type { GithubRequest } from '../../shared/contract';
import { confirmAction } from '../app-confirm';
import { t } from '../i18n';
import { ErrorNotice } from '../ErrorNotice';
import { Field } from '../ui/field';
import { TextArea } from '../ui/fields';
import { Button } from '../ui/primitives';
import { Select } from '../ui/select';
import { type PullRequestTarget, readPullRequestTarget } from './github-model';
import './github.css';

export function GithubReviewForm({
  projectPath,
  number,
  target,
  reload,
}: {
  projectPath: string;
  number: number;
  /** The commit on the screen; null while that is not known. */
  target: PullRequestTarget | null;
  /** Reads the pull request again: the review is sent, or was not as there is another head by now. */
  reload(): void;
}) {
  const [body, setBody] = useState('');
  const [event, setEvent] = useState<NonNullable<GithubRequest['event']>>('COMMENT');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const sending = useRef(false);
  return (
    <form
      className="github-action-form"
      onSubmit={(submit) => {
        submit.preventDefault();
        if (sending.current || !target || !window.mixdogDesktop.githubRequest) return;
        const githubRequest = window.mixdogDesktop.githubRequest.bind(window.mixdogDesktop);
        sending.current = true;
        void confirmAction(`${t('Submit review')}\n${target.repo} #${number}\n${event}`).then((approved) => {
          if (!approved) {
            sending.current = false;
            return;
          }
          setBusy(true);
          setError('');
          // GitHub takes a review of an older commit, so the head is asked for right before.
          return readPullRequestTarget(projectPath, number, target)
            .then(async (head) => {
              if (head?.sha !== target.sha) return reload();
              await githubRequest(projectPath, {
                action: 'pr.review',
                repo: target.repo,
                hostname: target.hostname,
                number,
                sha: target.sha,
                event,
                body,
              });
              setBody('');
              reload();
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
        <Button variant="primary" size="sm" type="submit" disabled={busy || !target}>
          {t(busy ? 'Working…' : 'Submit review')}
        </Button>
      </div>
    </form>
  );
}
