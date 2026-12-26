import { useState } from 'react';
import { RotateCcw, Square, Trash2, X } from 'lucide-react';
import { localizeDiskCriticalError } from '../error-notice-copy';
import { t } from '../i18n';
import { localizeCodedError } from '../localized-error';
import { record } from '../record-utils';
import type { RecordValue } from './capability-data';
import { SettingsConfirmDialog } from './capability-controls';
import type { LocalProviderActions } from './local-provider-actions';
import { LocalProviderContext, contextSize } from './local-provider-context';
import {
  installationActive,
  installationPercent,
  localProviderFileSize,
  localProviderInstallations,
  runtimeLineJob,
} from './local-provider-status';
import { IconButton } from '../ui/primitives';
import { Table, type TableColumn } from '../ui/table';

type Confirmation = Parameters<typeof SettingsConfirmDialog>[0]['options'];
type Tone = 'ok' | 'warn' | 'bad' | undefined;

/** One table row: an installed model, a model with an installation job, or
 *  the runtime download. Installing and failed work sits in the same list as
 *  the installed models, marked by its status. */
interface LocalProviderTableRow {
  key: string;
  model: RecordValue | null;
  job: RecordValue | null;
}

const OPEN_JOB_STATES = ['running', 'cancelling', 'paused', 'failed'];

export function localProviderTableRows(status: RecordValue): LocalProviderTableRow[] {
  const models = Array.isArray(status.models) ? status.models.map(record) : [];
  const jobs = localProviderInstallations(status).filter((job) => OPEN_JOB_STATES.includes(String(job.state)));
  const rows: LocalProviderTableRow[] = [];
  const runtime = jobs.find((job) => job.phase === 'runtime' && !runtimeLineJob(job));
  if (runtime) rows.push({ key: 'runtime', model: null, job: runtime });
  for (const model of models) {
    const own = jobs.filter((job) => job.phase !== 'runtime' && job.modelId === model.id);
    const job = own.find(installationActive) || own[0] || null;
    if (model.installed === true || model.present === true || job) rows.push({ key: String(model.id), model, job });
  }
  return rows;
}

function rowState(row: LocalProviderTableRow, status: RecordValue, inUse: boolean): { label: string; tone: Tone } {
  const { model, job } = row;
  if (job) {
    if (job.state === 'cancelling') return { label: t('Stopping download…'), tone: undefined };
    if (installationActive(job)) {
      if (job.phase === 'verify') return { label: t('Verifying…'), tone: undefined };
      const percent = installationPercent(job);
      return {
        label: percent === null ? t('Installing…') : t('Installing {{percent}}%', { percent }),
        tone: undefined,
      };
    }
    if (job.state === 'paused') return { label: t('Paused'), tone: 'warn' };
    return { label: job.phase === 'verify' ? t('Integrity check failed') : t('Installation failed'), tone: 'bad' };
  }
  if (model?.installed !== true) return { label: t('Needs repair'), tone: 'warn' };
  if (record(model.verification).valid === false) return { label: t('Integrity check failed'), tone: 'bad' };
  if (inUse && status.starting) return { label: t('Loading model…'), tone: undefined };
  if (inUse) return { label: t('Running'), tone: 'ok' };
  return { label: t('Installed'), tone: undefined };
}

function rowMeta(row: LocalProviderTableRow): string {
  const { model, job } = row;
  if (job?.state === 'paused') return t('Paused · downloaded files are kept');
  // A failure speaks through its status; its message is the cell's tooltip.
  if (job?.state === 'failed') return localProviderFileSize(model?.sizeBytes);
  if (job && installationActive(job)) {
    const received = localProviderFileSize(job.receivedBytes);
    const total = localProviderFileSize(job.totalBytes || model?.sizeBytes);
    return received && total ? `${received} / ${total}` : '';
  }
  if (!model) return '';
  const vram = localProviderFileSize(model.estimatedVramBytes);
  return [localProviderFileSize(model.sizeBytes), vram ? `VRAM ~${vram}` : ''].filter(Boolean).join(' · ');
}

const failureText = (job: RecordValue) => {
  const text = String(job.error || t('Failed')).replace(/^\[local-provider\]\s*/, '');
  return localizeCodedError({ code: job.errorCode, details: job }) || (localizeDiskCriticalError(text) ?? text);
};

/** The model's name, or what an installation without one is for. */
const nameOf = ({ model }: LocalProviderTableRow) => (model ? String(model.name || model.id) : t('Runtime'));

const inUseBy = ({ model }: LocalProviderTableRow, status: RecordValue) =>
  Boolean(model) && status.activeModel === String(model?.id) && (status.running === true || status.starting === true);

function Progress({ job, name }: { job: RecordValue; name: string }) {
  const percent = installationPercent(job);
  return (
    <span
      className="local-provider-progress"
      role="progressbar"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={percent ?? undefined}
      aria-valuetext={job.phase === 'verify' ? t('Verifying {{name}}…', { name }) : t('Installing {{name}}…', { name })}
      data-indeterminate={percent === null ? 'true' : undefined}
    >
      <i style={percent === null ? undefined : { width: `${percent}%` }} />
    </span>
  );
}

function RowActions({
  row,
  status,
  actions,
  confirm,
}: {
  row: LocalProviderTableRow;
  status: RecordValue;
  actions: LocalProviderActions;
  confirm(options: Confirmation): void;
}) {
  const { model, job } = row;
  const id = model ? String(model.id) : '';
  const name = nameOf(row);
  const inUse = inUseBy(row, status);
  // A loaded model with no request in flight is unloaded by the deletion itself.
  const answering = inUse && (Number(status.activeRequests) > 0 || Number(status.queuedRequests) > 0);
  const phase = String(job?.phase || '');
  const requestDelete = async () => {
    const receipt = record(await actions.details(id));
    if (!receipt.confirmationToken || !Array.isArray(receipt.files)) return;
    const paths = receipt.files
      .map(record)
      .map((file) => String(file.path))
      .join('\n');
    confirm({
      title: t('Delete model?'),
      danger: true,
      confirmLabel: t('Delete'),
      description: [
        name,
        paths,
        t('Permanently deletes these files. Recovery requires downloading the model again.'),
        ...(inUse ? [t('The loaded model is unloaded first.')] : []),
      ].join('\n'),
      onConfirm: () => actions.deleteModel(String(receipt.confirmationToken)),
    });
  };
  const requestDiscard = () =>
    confirm({
      title: t('Discard installation?'),
      danger: true,
      confirmLabel: t('Discard'),
      description: `${name}\n${
        phase === 'verify'
          ? t('Removes this failed check from the list. Model files are not changed.')
          : t(
              'Removes this installation and deletes its partially downloaded files. Installing again starts the download over.'
            )
      }`,
      onConfirm: () => actions.discard(phase, id || undefined),
    });
  if (job && installationActive(job)) {
    return (
      <IconButton
        size="sm"
        icon={<Square size={14} aria-hidden="true" />}
        label={phase === 'verify' ? t('Stop') : t('Stop download')}
        disabled={actions.busy || job.state === 'cancelling' || !job.jobId}
        onClick={() => actions.cancel(String(job.jobId))}
      />
    );
  }
  if (job) {
    return (
      <>
        <IconButton
          size="sm"
          icon={<RotateCcw size={16} aria-hidden="true" />}
          label={job.state === 'paused' ? t('Resume installation') : t('Retry')}
          disabled={actions.busy}
          onClick={() => actions.resume(phase, id || undefined)}
        />
        <IconButton
          size="sm"
          icon={<X size={16} aria-hidden="true" />}
          label={t('Discard')}
          disabled={actions.busy}
          onClick={requestDiscard}
        />
      </>
    );
  }
  return model ? (
    <IconButton
      size="sm"
      icon={<Trash2 size={16} aria-hidden="true" />}
      label={t('Delete')}
      disabled={actions.busy || answering}
      onClick={() => void requestDelete()}
    />
  ) : null;
}

const isUsable = ({ model, job }: LocalProviderTableRow) =>
  Boolean(model) && !job && model?.installed === true && record(model.verification).valid !== false;

/** Models and their installation work in one table. */
export function LocalProviderTable({
  rows,
  status,
  actions,
}: {
  rows: LocalProviderTableRow[];
  status: RecordValue;
  actions: LocalProviderActions;
}) {
  const [confirmation, setConfirmation] = useState<Confirmation | null>(null);
  const stateOf = (row: LocalProviderTableRow) => rowState(row, status, inUseBy(row, status));
  const columns: TableColumn<LocalProviderTableRow>[] = [
    {
      id: 'model',
      kind: 'name',
      label: t('Model'),
      value: nameOf,
      title: nameOf,
      sub: (row) => {
        const meta = rowMeta(row);
        const active = row.job && installationActive(row.job);
        if (!meta && !active) return null;
        return (
          <>
            {meta}
            {active && row.job && <Progress job={row.job} name={nameOf(row)} />}
          </>
        );
      },
    },
    {
      id: 'status',
      kind: 'status',
      label: t('Status'),
      value: (row) => stateOf(row).label,
      tone: (row) => stateOf(row).tone,
      title: ({ job }) => (job?.state === 'failed' ? failureText(job) : undefined),
    },
    {
      id: 'context',
      kind: 'action',
      label: t('Context'),
      under: true,
      value: (row) =>
        isUsable(row) && row.model ? (
          <LocalProviderContext model={row.model} actions={actions} />
        ) : (
          contextSize(row.model?.contextWindow)
        ),
    },
    {
      id: 'actions',
      kind: 'action',
      label: t('Actions'),
      quiet: true,
      value: (row) => <RowActions row={row} status={status} actions={actions} confirm={setConfirmation} />,
    },
  ];
  return (
    <>
      <Table
        label={t('Models')}
        columns={columns}
        rows={rows}
        rowKey={(row) => row.key}
        rowData={(row) => ({ 'data-extension-item': nameOf(row) })}
      />
      {confirmation && <SettingsConfirmDialog options={confirmation} onClose={() => setConfirmation(null)} />}
    </>
  );
}
