import { useRef, useState } from 'react';
import type { GithubRequest } from '../../shared/contract';
import { confirmAction } from '../app-confirm';
import { t } from '../i18n';
import { ErrorNotice, rawNotice, type ScreenNotice, screenNoticeProps } from '../ErrorNotice';

type Field = {
  key: keyof GithubRequest;
  label: string;
  type?: 'area' | 'check';
  options?: string[];
  required?: boolean;
};
function fieldText(value: unknown): string {
  if (Array.isArray(value)) return value.join(', ');
  if (value && typeof value === 'object') return JSON.stringify(value, null, 2);
  return String(value ?? '');
}

const title: Field = { key: 'title', label: 'Title', required: true };
const body: Field = { key: 'body', label: 'Description', type: 'area' };
const draft: Field = { key: 'draft', label: 'Draft', type: 'check' };
const prerelease: Field = { key: 'prerelease', label: 'Pre-release', type: 'check' };
const issueFields: Field[] = [
  title,
  body,
  { key: 'labels', label: 'Labels (comma-separated)' },
  { key: 'assignees', label: 'Assignees (comma-separated)' },
];
const FIELDS: Partial<Record<GithubRequest['action'], Field[]>> = {
  'repo.create': [
    { key: 'repo', label: 'Repository (owner/name)', required: true },
    { key: 'visibility', label: 'Visibility', options: ['private', 'public'] },
    { key: 'description', label: 'Description' },
  ],
  'repo.clone': [
    { key: 'repo', label: 'Repository (owner/name)', required: true },
    { key: 'destination', label: 'New absolute directory', required: true },
  ],
  'repo.fork': [{ key: 'organization', label: 'Organization (optional)' }],
  'issue.create': issueFields,
  'issue.edit': issueFields,
  'issue.comment': [{ key: 'body', label: 'Comment', type: 'area', required: true }],
  'workflow.run': [
    { key: 'workflow', label: 'Workflow file or ID', required: true },
    { key: 'ref', label: 'Branch or tag', required: true },
    { key: 'inputs', label: 'Workflow inputs (JSON)', type: 'area' },
  ],
  'release.create': [
    { key: 'tag', label: 'Tag', required: true },
    title,
    body,
    { key: 'target', label: 'Target branch or commit (optional)' },
    draft,
    prerelease,
  ],
  'release.edit': [title, body, draft, prerelease],
};
const LABELS: Partial<Record<GithubRequest['action'], string>> = {
  'repo.create': 'Create repository',
  'repo.clone': 'Clone repository',
  'repo.fork': 'Fork repository',
  'issue.create': 'Create issue',
  'issue.edit': 'Edit issue',
  'issue.comment': 'Add comment',
  'workflow.run': 'Run workflow',
  'release.create': 'Create release',
  'release.edit': 'Edit release',
};

function buildRequest(request: GithubRequest, fields: Field[], values: Record<string, unknown>): GithubRequest {
  const next = { ...request };
  for (const field of fields) {
    const value = values[field.key];
    if (field.type === 'check') Object.assign(next, { [field.key]: value === true });
    else if (field.key === 'labels' || field.key === 'assignees') {
      const entries = Array.isArray(value)
        ? value
        : String(value || '')
            .split(',')
            .map((entry) => entry.trim())
            .filter(Boolean);
      Object.assign(next, { [field.key]: entries });
    } else if (field.key === 'inputs') {
      const inputs = value && typeof value === 'object' ? value : JSON.parse(String(value || '{}'));
      Object.assign(next, { inputs });
    } else if (value !== undefined && (String(value).trim() || field.key === 'body' || field.key === 'description')) {
      Object.assign(next, { [field.key]: String(value) });
    }
  }
  return next;
}

export function GithubActionForm({
  request,
  onSubmit,
  onClose,
}: {
  request: GithubRequest;
  onSubmit(request: GithubRequest): Promise<void>;
  onClose(): void;
}) {
  const [values, setValues] = useState<Record<string, unknown>>({
    visibility: 'private',
    draft: request.action === 'release.create',
    ...request,
  });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ScreenNotice>('');
  const sending = useRef(false);
  const fields = FIELDS[request.action] || [];
  const label = LABELS[request.action] || request.action;
  return (
    <form
      className="github-action-form"
      onSubmit={(event) => {
        event.preventDefault();
        if (sending.current) return;
        let next: GithubRequest;
        try {
          next = buildRequest(request, fields, values);
        } catch {
          setError(t('Workflow inputs must be a JSON object with string values.'));
          return;
        }
        const target = next.repo || request.repo || '';
        const warning =
          next.action === 'workflow.run' || (next.action.startsWith('release.') && next.draft !== true)
            ? `\n${t('This action may trigger a deployment.')}`
            : '';
        sending.current = true;
        void confirmAction(
          `${t(label)}\n${target}${next.number ? ` #${next.number}` : ''}${next.id ? ` #${next.id}` : ''}${warning}`
        ).then((approved) => {
          if (!approved) {
            sending.current = false;
            return;
          }
          setBusy(true);
          setError('');
          return onSubmit(next)
            .then(onClose)
            .catch((reason) => {
              setError(rawNotice(reason));
            })
            .finally(() => {
              sending.current = false;
              setBusy(false);
            });
        });
      }}
    >
      <h3>{t(label)}</h3>
      {request.repo && (
        <p className="github-target">
          {request.repo}
          {request.number ? ` #${request.number}` : ''}
        </p>
      )}
      {fields.map((field) => {
        const value = values[field.key];
        const textValue = fieldText(value);
        const change = (next: unknown) => setValues((current) => ({ ...current, [field.key]: next }));
        let control = (
          <input
            value={textValue}
            disabled={busy}
            required={field.required}
            maxLength={1000}
            onChange={(event) => change(event.currentTarget.value)}
          />
        );
        if (field.type === 'check') {
          control = (
            <input
              type="checkbox"
              checked={value === true}
              disabled={busy}
              onChange={(event) => change(event.currentTarget.checked)}
            />
          );
        } else if (field.options) {
          control = (
            <select value={textValue} disabled={busy} onChange={(event) => change(event.currentTarget.value)}>
              {field.options.map((option) => (
                <option key={option} value={option}>
                  {t(option)}
                </option>
              ))}
            </select>
          );
        } else if (field.type === 'area') {
          control = (
            <textarea
              value={textValue}
              rows={5}
              maxLength={60000}
              disabled={busy}
              required={field.required}
              onChange={(event) => change(event.currentTarget.value)}
            />
          );
        }
        return (
          // biome-ignore lint/a11y/noLabelWithoutControl: the field control is rendered through the `control` variable inside this label
          <label key={field.key}>
            <span>{t(field.label)}</span>
            {control}
          </label>
        );
      })}
      {error && <ErrorNotice {...screenNoticeProps(error)} />}
      <div className="github-actions">
        <button type="submit" disabled={busy}>
          {t(busy ? 'Working…' : label)}
        </button>
        <button type="button" disabled={busy} onClick={onClose}>
          {t('Cancel')}
        </button>
      </div>
    </form>
  );
}
