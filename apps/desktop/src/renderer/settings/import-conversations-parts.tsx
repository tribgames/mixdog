import { useState } from 'react';
import type {
  ConversationImportJob,
  ConversationImportRow,
  ConversationImportSource,
} from '../../shared/contract-import';
import { t } from '../i18n';
import type { ImportListing } from './import-conversations-hooks';
import {
  IMPORT_FAILURES_SHOWN,
  IMPORT_TIME_RANGES,
  importButtonLabel,
  importCodeMessage,
  importFailureSummary,
  importRowNotices,
  importWarningCodes,
  isRowSelected,
  projectLabel,
  toggleImportRow,
  toggleSelectAll,
  type ImportTimeRange,
} from './import-conversations-model';
import { relativeWhen } from './relative-when';
import { emptyStateHost } from '../empty-state-host';
import { Checkbox } from '../ui/checkbox';
import { Choice } from '../ui/choice';
import type { DialogProps } from '../ui/dialog';
import { SearchField } from '../ui/fields';
import { Button } from '../ui/primitives';
import { Segmented } from '../ui/segments';
import { Select } from '../ui/select';

const NEAR_END_PX = 240;

const SOURCES: ReadonlyArray<{ value: ConversationImportSource; label: string }> = [
  { value: 'codex', label: 'Codex' },
  { value: 'claude', label: 'Claude Code' },
  { value: 'cowork', label: 'Cowork' },
];

const EMPTY_TITLES: Record<ConversationImportSource, () => string> = {
  codex: () => t('No Codex conversations to import'),
  claude: () => t('No Claude Code conversations to import'),
  cowork: () => t('No Cowork conversations to import'),
};

function importHeading(job: ConversationImportJob | null, running: boolean): string {
  if (!job) return t('Import conversations');
  if (running) return t('Importing conversations');
  if (job.state === 'stopped') return t('Import stopped');
  if (job.state === 'failed') return t('Import failed');
  return t('Import finished');
}

export function ImportJobView({ job, running }: { job: ConversationImportJob; running: boolean }) {
  if (running) return <ImportProgress job={job} />;
  return <ImportSummary job={job} />;
}

export function ImportPicker({
  listing,
  busy,
  onChooseFile,
}: {
  listing: ImportListing;
  busy: boolean;
  onChooseFile(): void;
}) {
  const { showEmpty } = listing;
  return (
    <div className="settings-import">
      <ImportToolbar listing={listing} busy={busy} />
      {!showEmpty && <ImportFilters listing={listing} busy={busy} />}
      {showEmpty ? (
        <ImportEmptyState listing={listing} onChooseFile={onChooseFile} />
      ) : (
        <ImportListView listing={listing} busy={busy} />
      )}
    </div>
  );
}

function ImportToolbar({ listing, busy }: { listing: ImportListing; busy: boolean }) {
  return (
    <div className="settings-import-toolbar">
      <Segmented
        label={t('App to import from')}
        value={listing.source}
        options={SOURCES}
        disabled={busy}
        onChange={listing.selectSource}
      />
      {!listing.showEmpty && (
        <SearchField
          label={t('Search conversations')}
          value={listing.query}
          disabled={busy}
          placeholder={t('Search conversations')}
          onChange={listing.setQuery}
        />
      )}
    </div>
  );
}

function ImportFilters({ listing, busy }: { listing: ImportListing; busy: boolean }) {
  return (
    <div className="settings-import-filters">
      <Select
        label={t('Project')}
        value={listing.project}
        disabled={busy}
        options={[
          { value: '', label: t('All projects') },
          ...listing.projectOptions.map((entry) => ({
            value: entry.cwd,
            label: `${projectLabel(entry.cwd)} (${entry.count})`,
          })),
        ]}
        onChange={listing.setProject}
      />
      <Select
        label={t('Time range')}
        value={listing.range}
        disabled={busy}
        options={IMPORT_TIME_RANGES.map((entry) => ({ value: entry.value, label: entry.label() }))}
        onChange={(value) => listing.setRange(value as ImportTimeRange)}
      />
    </div>
  );
}

function ImportEmptyState({ listing, onChooseFile }: { listing: ImportListing; onChooseFile(): void }) {
  const sourceName = SOURCES.find((entry) => entry.value === listing.source)?.label ?? '';
  return (
    <div className="settings-import-empty mx-empty-state" ref={emptyStateHost}>
      <b>{EMPTY_TITLES[listing.source]()}</b>
      <p>{t('No conversations were found in:')}</p>
      <code>{listing.list?.searchedRoot}</code>
      <p>{t('If you use {{app}} somewhere else, choose a file yourself.', { app: sourceName })}</p>
      <Button onClick={onChooseFile}>{t('Choose file…')}</Button>
    </div>
  );
}

function ImportListView({ listing, busy }: { listing: ImportListing; busy: boolean }) {
  const { list, rows, selection, setSelection, pinned, allState, selectableCount, settled, canSelectAll } = listing;
  const pinnedLocked = (id: string) => id === pinned?.id && selection.all;
  const firstLoad = listing.loading && !list;

  return (
    <>
      <div className="settings-import-select-all">
        <Choice
          control={
            <Checkbox
              checked={allState === 'all'}
              mixed={allState === 'mixed'}
              disabled={busy || !canSelectAll || selectableCount === 0}
              onChange={() => setSelection((current) => toggleSelectAll(current, selectableCount))}
            />
          }
        >
          {t('Select all conversations')}
        </Choice>
        <span className="settings-import-count">
          {list ? t('{{count}} conversations', { count: list.matchedCount }) : ''}
        </span>
      </div>
      {/* biome-ignore lint/a11y/useSemanticElements: a <fieldset> does not scroll as an overflow container in Chromium, and this list pages in rows on scroll. */}
      <div
        role="group"
        className="settings-import-list"
        aria-label={t('Conversations')}
        aria-busy={listing.loading || listing.loadingMore}
        onScroll={(event) => {
          const el = event.currentTarget;
          if (el.scrollHeight - el.scrollTop - el.clientHeight < NEAR_END_PX) listing.loadMore();
        }}
      >
        {rows.map((row) => (
          <ImportRow
            key={row.id}
            row={row}
            checked={isRowSelected(selection, row) && !pinnedLocked(row.id)}
            disabled={busy || !settled || pinnedLocked(row.id)}
            onToggle={() => setSelection((current) => toggleImportRow(current, row))}
          />
        ))}
        {list && rows.length === 0 && list.complete && (
          <p className="settings-import-note mx-empty-state" ref={emptyStateHost}>
            {t('No conversations match your filters.')}
          </p>
        )}
        {firstLoad && (
          <p className="settings-import-note mx-empty-state" ref={emptyStateHost}>
            {t('Loading…')}
          </p>
        )}
        {listing.loadingMore && !firstLoad && <p className="settings-import-note">{t('Loading…')}</p>}
        {listing.listError && (
          <p
            className={`settings-import-note${rows.length ? '' : ' mx-empty-state'}`}
            ref={rows.length ? undefined : emptyStateHost}
            role="alert"
          >
            {t('Conversations could not be listed.')}
          </p>
        )}
      </div>
      <p className="settings-import-note settings-import-scanning" role="status">
        {listing.scanning ? t('Still scanning…') : ''}
      </p>
    </>
  );
}

function ImportRow({
  row,
  checked,
  disabled,
  onToggle,
}: {
  row: ConversationImportRow;
  checked: boolean;
  disabled: boolean;
  onToggle(): void;
}) {
  return (
    // biome-ignore lint/a11y/noLabelWithoutControl: the Checkbox inside is the control
    <label
      className="settings-import-item"
      title={row.warnings.length ? row.warnings.map(importCodeMessage).join('\n') : undefined}
    >
      <Checkbox checked={checked} disabled={disabled} onChange={onToggle} />
      <span className="settings-import-item-title">
        {row.starred && (
          <span role="img" aria-label={t('Imported: Starred')} title={t('Imported: Starred')}>
            ★{' '}
          </span>
        )}
        {row.title || t('Untitled session')}
      </span>
      <span className="settings-import-item-time">{relativeWhen(row.modifiedAt)}</span>
      <span className="settings-import-item-meta">
        <span className="settings-import-item-path" title={row.cwd ?? undefined}>
          {row.cwd ?? '—'}
        </span>
        {row.messageCount !== null && <span>· {t('{{count}} messages', { count: row.messageCount })}</span>}{' '}
      </span>
      {importRowNotices(row).map((notice) => (
        <span key={notice} className="settings-import-item-notice">
          {notice}
        </span>
      ))}
    </label>
  );
}

function ImportProgress({ job }: { job: ConversationImportJob }) {
  const current = job.current?.title;
  return (
    <div className="settings-import-progress">
      <div className="settings-import-progress-line">
        <b>
          {job.processed} / {job.total}
        </b>
      </div>
      <div
        className="settings-import-bar"
        role="progressbar"
        aria-label={t('Import progress')}
        aria-valuemin={0}
        aria-valuemax={job.total}
        aria-valuenow={job.processed}
      >
        <i style={{ width: `${job.total ? Math.min(100, (job.processed / job.total) * 100) : 0}%` }} />
      </div>
      {current ? <small>{current}</small> : null}
    </div>
  );
}

function ImportSummary({ job }: { job: ConversationImportJob }) {
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(new Set());
  const toggleExpanded = (code: string) =>
    setExpanded((current) => {
      const next = new Set(current);
      if (!next.delete(code)) next.add(code);
      return next;
    });
  const failures = importFailureSummary(job, expanded);
  const warnings = importWarningCodes(job);
  return (
    <div className="settings-import-result">
      {(job.imported > 0 || !job.errorCode) && <b>{t('Imported {{count}} conversations', { count: job.imported })}</b>}
      {job.errorCode && (
        <p className="settings-import-error" role="alert">
          {importCodeMessage(job.errorCode)}
        </p>
      )}
      <ul>
        {job.skippedAlreadyImported > 0 && (
          <li>{t('Skipped {{count}} already imported', { count: job.skippedAlreadyImported })}</li>
        )}
        {job.failed > 0 && <li>{t('{{count}} could not be imported', { count: job.failed })}</li>}
        {failures.map((entry) => (
          <li key={`failure:${entry.code}`}>
            {importCodeMessage(entry.code)} ({entry.count})
            <ul className="settings-import-failed">
              {entry.records.map((record) => (
                <li key={record.candidateId}>{record.label}</li>
              ))}
            </ul>
            {entry.count > IMPORT_FAILURES_SHOWN && (
              <Button variant="quiet" size="sm" onClick={() => toggleExpanded(entry.code)}>
                {expanded.has(entry.code) ? t('Show less') : `${t('Show all')} (${entry.count})`}
              </Button>
            )}
          </li>
        ))}
        {warnings.map((code) => (
          <li key={`warning:${code}`}>{importCodeMessage(code)}</li>
        ))}
      </ul>
    </div>
  );
}

/** The dialog's title, words and buttons at each stage of an import. */
export function importFrame({
  batchJob,
  running,
  showEmpty,
  selectedCount,
  canContinue,
  busy,
  onStop,
  onViewChats,
  onStart,
}: {
  batchJob: ConversationImportJob | null;
  running: boolean;
  showEmpty: boolean;
  selectedCount: number;
  canContinue: boolean;
  busy: boolean;
  onStop(): void;
  onViewChats(): void;
  onStart(): void;
}): Pick<DialogProps, 'title' | 'text' | 'left' | 'cancel'> & {
  main?: { label: string; disabled?: boolean; busy?: boolean; onClick(): void };
} {
  const title = importHeading(batchJob, running);
  if (batchJob && running) {
    const stopping = batchJob.state === 'stopping';
    return {
      title,
      text: t('Keeps running in the background if you close this'),
      left: (
        <Button variant="quiet" disabled={stopping} onClick={onStop}>
          {stopping ? t('Stopping…') : t('Stop')}
        </Button>
      ),
      cancel: t('Close'),
    };
  }
  if (batchJob) {
    const text = batchJob.byProject
      .filter((entry) => entry.imported > 0)
      .map((entry) => t('{{project}} {{number}}', { project: projectLabel(entry.projectPath), number: entry.imported }))
      .join(' · ');
    return batchJob.imported > 0
      ? { title, text, cancel: false, main: { label: t('View chats'), onClick: onViewChats } }
      : { title, text, cancel: t('Close') };
  }
  if (showEmpty) return { title, cancel: t('Close') };
  return {
    title,
    text: t('Only messages and short tool notes are copied; the original files stay unchanged.'),
    main: {
      label: busy ? t('Importing…') : importButtonLabel(selectedCount, canContinue),
      busy,
      disabled: selectedCount === 0,
      onClick: onStart,
    },
  };
}
