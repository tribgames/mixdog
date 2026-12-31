import { type HTMLAttributes, type ReactNode, useLayoutEffect, useRef, useState } from 'react';

// The primitives render their string props literally. Call sites localize
// app-authored copy with t(...); custom names and content stay untouched.
import { t } from '../i18n';
import { isImeKey } from '../question-card-keys';

import type { SettingsConfirmation } from './capability-data';
import { emptyStateHost } from '../empty-state-host';
import { Chip } from '../ui/chip';
import { Dialog } from '../ui/dialog';
import { TextField } from '../ui/fields';
import { Row } from '../ui/group';
import { Select } from '../ui/select';
import { Switch } from '../ui/switch';

/** A setting that is on or off. */
export function ToggleRow({
  title,
  description,
  showDescription = false,
  checked,
  disabled,
  optimistic,
  onChange,
}: {
  title: string;
  description?: string;
  /** Render `description` under the title. Off by default: existing pages pass one that stays hidden. */
  showDescription?: boolean;
  checked: boolean;
  disabled?: boolean;
  optimistic?: boolean;
  /** As the `Switch`'s: give back the save's promise and the press shows while it runs. */
  onChange(value: boolean): unknown;
}) {
  return (
    <Row title={title} description={showDescription ? description : undefined} layout="auto">
      <Switch checked={checked} disabled={disabled} optimistic={optimistic} onChange={onChange} />
    </Row>
  );
}

/** A setting out of a list. */
export function SelectRow({
  title,
  description,
  showDescription = false,
  value,
  disabled,
  options,
  onChange,
}: {
  title: string;
  description?: ReactNode;
  /** Render `description` under the title. Off by default: existing pages pass one that stays hidden. */
  showDescription?: boolean;
  value: string;
  disabled?: boolean;
  options: ReadonlyArray<{ value: string; label: string }>;
  onChange(value: string): void;
}) {
  const normalized = options.some((entry) => entry.value === value)
    ? options
    : [{ value, label: value || t('Select…') }, ...options];
  return (
    <Row title={title} description={showDescription ? description : undefined}>
      <Select value={value} disabled={disabled} options={normalized} onChange={onChange} />
    </Row>
  );
}

/** A typed setting, saved as the field is left or by Enter; Escape takes the edit back. */
export function AutoSaveRow({
  title,
  value,
  name,
  placeholder,
  required = false,
  disabled,
  actions,
  onSave,
  onInput,
}: {
  title: string;
  value: string;
  name: string;
  placeholder?: string;
  required?: boolean;
  disabled?: boolean;
  actions?: ReactNode;
  onSave(value: string): void;
  /** Every edit as typed (a live preview); saving still waits for blur / Enter. */
  onInput?(value: string): void;
}) {
  const commit = (input: HTMLInputElement) => {
    if (input.value === value) return;
    if (required && !input.reportValidity()) return;
    onSave(input.value);
  };
  return (
    <Row title={title} layout={actions ? 'auto' : 'value'}>
      <TextField
        key={value}
        name={name}
        width={actions ? 160 : undefined}
        defaultValue={value}
        placeholder={placeholder}
        required={required}
        disabled={disabled}
        onChange={onInput}
        onBlur={(event) => commit(event.currentTarget)}
        onKeyDown={(event) => {
          if (event.key === 'Enter' && !isImeKey(event.nativeEvent)) {
            event.preventDefault();
            event.currentTarget.blur();
          } else if (event.key === 'Escape') {
            event.preventDefault();
            event.currentTarget.value = value;
            // A programmatic reset fires no input event: report the restored text.
            onInput?.(value);
            event.currentTarget.blur();
          }
        }}
      />
      {actions}
    </Row>
  );
}

export function SettingsConfirmDialog({
  options,
  onClose,
  returnFocus,
}: {
  options: SettingsConfirmation;
  /** Where focus goes on close; defaults to the element focused on open. */
  returnFocus?: Element | null;
  onClose(): void;
}) {
  const { input, onConfirm } = options;
  const [text, setText] = useState(input?.value ?? '');
  const field = useRef<HTMLInputElement>(null);
  useLayoutEffect(() => field.current?.select(), []);
  return (
    <Dialog
      size="question"
      title={options.title}
      text={options.description}
      closeLabel={t('Close confirmation')}
      opener={returnFocus}
      onClose={onClose}
      cancel={onConfirm ? undefined : false}
      main={
        onConfirm ? { label: options.confirmLabel ?? t('Continue'), danger: options.danger } : { label: t('Close') }
      }
      onSubmit={() => {
        onClose();
        void onConfirm?.(input ? text : undefined);
      }}
    >
      {input && (
        <TextField
          ref={field}
          name="confirm-input"
          label={input.label}
          value={text}
          maxLength={input.maxLength}
          onChange={setText}
        />
      )}
    </Dialog>
  );
}

type SettingsStatusTone = 'positive' | 'warning' | 'danger' | 'neutral';

const CHIP_TONE = { positive: 'ok', warning: 'warn', danger: 'bad', neutral: undefined } as const;

export function settingsStatus(value: string): { label: string; tone: SettingsStatusTone } {
  const text = value.replace(/[_-]+/g, ' ').trim();
  const label = text ? `${text.charAt(0).toUpperCase()}${text.slice(1)}` : 'Unknown';
  const normalized = label.toLowerCase();
  if (/(failed|error|invalid|missing|rejected|expired|reauth required)/.test(normalized))
    return { label, tone: 'danger' };
  if (/(pending|installing|checking|starting|connecting|updating|running update)/.test(normalized)) {
    return { label, tone: 'warning' };
  }
  if (/(not connected|disabled|off|stopped|unknown|idle)/.test(normalized)) return { label, tone: 'neutral' };
  if (/(connected|enabled|ready|detected|complete|installed|running|active|on|saved|^set$)/.test(normalized)) {
    return { label, tone: 'positive' };
  }
  return { label, tone: 'neutral' };
}

export function ResourceRow({
  title,
  meta,
  status,
  selected = false,
  actions,
  className = '',
  plainStatus = false,
  badges,
  rowProps,
}: {
  title: string;
  description?: string;
  meta?: string;
  status?: string;
  /** Extra badges after the status (e.g. Modified). */
  badges?: ReactNode;
  selected?: boolean;
  actions?: ReactNode;
  className?: string;
  /** Status as plain muted text (green only when positive) instead of a pill. */
  plainStatus?: boolean;
  /** Added to the row itself (a provider's own drag, provider-reorder.ts). */
  rowProps?: HTMLAttributes<HTMLElement>;
}) {
  let state: ReturnType<typeof settingsStatus> | null = null;
  if (status) state = settingsStatus(status);
  else if (selected) state = settingsStatus('Active');
  return (
    <div className={`settings-resource ${className}`.trim()} aria-current={selected ? 'true' : undefined} {...rowProps}>
      <div>
        <div className="settings-resource-title">
          <b>{title}</b>
          {state && plainStatus && (
            <span className={`settings-status-text settings-status-text--${state.tone}`}>{t(state.label)}</span>
          )}
          {state && !plainStatus && (
            <Chip tone={CHIP_TONE[state.tone]} dot>
              {t(state.label)}
            </Chip>
          )}
          {badges}
        </div>
        {meta && <small className="settings-resource-meta">{meta}</small>}
      </div>
      <div className="settings-resource-control">
        {actions && <div className="settings-resource-actions">{actions}</div>}
      </div>
    </div>
  );
}

export function Empty({ text }: { text: string }) {
  return <p className="settings-empty">{text}</p>;
}

/** `loading`: the line holds its place unseen for the shared loader delay, so a
 *  list that lands quickly never flashes it. */
export function ListEmpty({ text, loading = false }: { text: string; loading?: boolean }) {
  return (
    <p
      className={`settings-empty settings-empty-list mx-empty-state${loading ? ' mx-loading-delayed' : ''}`}
      ref={emptyStateHost}
      role={loading ? 'status' : undefined}
    >
      {text}
    </p>
  );
}

/** A panel's cold-open stand-in: a line in the middle of the page that waits
 *  out the shared loader delay. */
export function SettingsPanelPlaceholder({ label }: { label: string }) {
  return (
    <div className="settings-panel-placeholder mx-empty-state" ref={emptyStateHost} role="status" aria-busy="true">
      <span className="mx-loading-delayed">{label}</span>
    </div>
  );
}
