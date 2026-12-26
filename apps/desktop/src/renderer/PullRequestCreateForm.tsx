// New pull request form. Fully controlled: the pane owns the field state and
// the create/push flow.
import { GitPullRequestArrow } from 'lucide-react';
import { t } from './i18n';
import { SourceControlErrorNotice } from './SourceControlErrorNotice';
import { createSubmitLabel } from './pull-requests-model';
import { Checkbox } from './ui/checkbox';
import { Choice } from './ui/choice';
import { Field, FieldNote } from './ui/field';
import { TextArea, TextField } from './ui/fields';
import { Button } from './ui/primitives';
import { Select } from './ui/select';

export function PullRequestCreateForm({
  currentBranch,
  title,
  body,
  base,
  draft,
  baseBranchNames,
  prUrl,
  createHint,
  error,
  creating,
  submitDisabled,
  onTitleChange,
  onBodyChange,
  onBaseChange,
  onDraftChange,
  onSubmit,
  onCancel,
  onAuthenticationHelp,
}: {
  currentBranch: string;
  title: string;
  body: string;
  base: string;
  draft: boolean;
  baseBranchNames: string[];
  prUrl: string;
  createHint: string;
  error: string;
  /** True while the create action is running. */
  creating: boolean;
  submitDisabled: boolean;
  onTitleChange: (value: string) => void;
  onBodyChange: (value: string) => void;
  onBaseChange: (value: string) => void;
  onDraftChange: (value: boolean) => void;
  onSubmit: () => void;
  onCancel: () => void;
  onAuthenticationHelp: () => void;
}) {
  return (
    <form
      className="dock-pr-create"
      onSubmit={(event) => {
        event.preventDefault();
        onSubmit();
      }}
    >
      <header>
        <GitPullRequestArrow size={16} aria-hidden="true" />
        <span>
          <b>{t('New pull request')}</b>
          <small>
            {currentBranch} → {base || 'base'}
          </small>
        </span>
      </header>
      <Field label={t('Title')}>
        <TextField
          size="sm"
          label={t('Pull request title')}
          value={title}
          maxLength={1024}
          autoFocus
          onChange={onTitleChange}
        />
      </Field>
      <Field label={t('Description')}>
        <TextArea
          size="sm"
          label={t('Pull request description')}
          rows={6}
          value={body}
          placeholder={t('Description (optional)')}
          onChange={onBodyChange}
        />
      </Field>
      <Field label={t('Base')}>
        <Select
          size="sm"
          label={t('Pull request base branch')}
          value={base}
          options={baseBranchNames.map((branch) => ({ value: branch, label: branch }))}
          onChange={onBaseChange}
        />
      </Field>
      <Choice control={<Checkbox checked={draft} onChange={onDraftChange} />}>{t('Create as draft')}</Choice>
      {!prUrl && <FieldNote>{createHint || t('The branch will be pushed before creation.')}</FieldNote>}
      {error && (
        <SourceControlErrorNotice
          error={error}
          className="dock-pr-create-error"
          onAuthenticationHelp={onAuthenticationHelp}
          authenticationHelpLabel={t('GitHub CLI help')}
        />
      )}
      <footer>
        <Button variant="quiet" size="sm" onClick={onCancel} disabled={creating}>
          {t('Cancel')}
        </Button>
        <Button variant="primary" size="sm" type="submit" busy={creating} disabled={submitDisabled}>
          {createSubmitLabel(creating, prUrl, draft)}
        </Button>
      </footer>
    </form>
  );
}
