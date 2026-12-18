import { ChevronRight, Plus, X } from 'lucide-react';
import { type FormEvent, type KeyboardEvent, type ReactNode, type Ref, useEffect, useId, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import type { DesktopProjectSummary } from '../../shared/contract';
import { ErrorNotice } from '../ErrorNotice';
import { t } from '../i18n';
import { registerMobileBack } from '../mobile-back';
import { isImeKey } from '../question-card-keys';
import { scrimDismiss } from '../scrim-dismiss';
import { acquireTitleBarDim } from '../titlebar-dim';
import { ActionButton, CompactSwitch, SettingsConfirmDialog } from './capability-controls';
import { FOCUSABLE_SELECTOR, openModal, portaledMenuOpen, trapTab } from './dialog-modality';
import {
  COMMON_PROJECT_INSTRUCTION_ID,
  HARNESS_PREVIEW_TIERS,
  type HarnessCategoryKey,
  type HarnessPreviewResult,
  type HarnessPreviewRole,
  type HarnessPreviewTier,
  toHarnessSlug,
} from './harness-types';
import './harness.css';

// Caller-supplied names and markdown bodies render literally; only component chrome uses `t(...)`.

export interface HarnessPreviewModelOption {
  value: string;
  label: string;
  provider?: string;
  model?: string;
}

export interface HarnessPreviewProjectOption {
  id: string;
  label: string;
}

export interface HarnessPageShellProps {
  category: HarnessCategoryKey;
  canReset?: boolean;
  busy?: boolean;
  resetTitle?: string;
  resetDescription?: string;
  onReset?: () => void | Promise<void>;
  /** Shown in place of the editor while set. */
  preview?: ReactNode;
  leadingActions?: ReactNode;
  error?: string;
  onRetry?: () => void;
  className?: string;
  children: ReactNode;
}

export function HarnessPageShell({
  category,
  canReset = true,
  busy = false,
  resetTitle,
  resetDescription,
  onReset,
  preview,
  leadingActions,
  error,
  onRetry,
  className = '',
  children,
}: HarnessPageShellProps) {
  const [resetConfirmOpen, setResetConfirmOpen] = useState(false);
  const previousCategoryRef = useRef(category);

  useEffect(() => {
    if (previousCategoryRef.current === category) return;
    previousCategoryRef.current = category;
    setResetConfirmOpen(false);
  }, [category]);

  const showingPreview = Boolean(preview);
  return (
    <div className={`harness-page ${className}`.trim()} data-harness-category={category}>
      {preview}
      <div className="harness-page-editor" hidden={showingPreview}>
        {leadingActions && <div className="harness-toolbar">{leadingActions}</div>}
        {error && <ErrorNotice failed={t("Couldn't load settings.")} error={error} role="status" onRetry={onRetry} />}
        <div className="harness-page-body">{children}</div>
        {onReset && (
          <div className="harness-footer">
            <ActionButton disabled={busy || canReset === false} onClick={() => setResetConfirmOpen(true)}>
              {t('Reset')}
            </ActionButton>
          </div>
        )}
      </div>
      {resetConfirmOpen && onReset && (
        <SettingsConfirmDialog
          portal
          options={{
            title: resetTitle ?? t('Reset to default?'),
            description: resetDescription ?? t('Built-in settings in this section return to their defaults.'),
            confirmLabel: t('Reset'),
            danger: true,
            onConfirm: () => onReset(),
          }}
          onClose={() => setResetConfirmOpen(false)}
        />
      )}
    </div>
  );
}

export interface HarnessRowRadio {
  name: string;
  checked: boolean;
  disabled?: boolean;
  label?: string;
  onSelect: () => void;
}

export interface HarnessRowToggle {
  checked: boolean;
  disabled?: boolean;
  label?: string;
  optimistic?: boolean;
  onChange: (enabled: boolean) => void;
}

export interface HarnessAccordionRowProps {
  title: string;
  code?: string;
  hint?: string;
  badges?: ReactNode;
  disabled?: boolean;
  radio?: HarnessRowRadio;
  radioPlacement?: 'start' | 'end';
  toggle?: HarnessRowToggle;
  expanded?: boolean;
  defaultExpanded?: boolean;
  onExpandedChange?: (expanded: boolean) => void;
  collapsible?: boolean;
  trailing?: ReactNode;
  leading?: ReactNode;
  articleRef?: Ref<HTMLElement>;
  dragging?: boolean;
  dropPosition?: 'before' | 'after';
  triggerLabel?: string;
  className?: string;
  children?: ReactNode;
}

export function HarnessAccordionRow({
  title,
  hint,
  code,
  badges,
  disabled = false,
  radio,
  radioPlacement = 'start',
  toggle,
  expanded,
  defaultExpanded = false,
  onExpandedChange,
  collapsible,
  trailing,
  leading,
  articleRef,
  dragging = false,
  dropPosition,
  triggerLabel,
  className = '',
  children,
}: HarnessAccordionRowProps) {
  const panelId = useId();
  const [internalExpanded, setInternalExpanded] = useState(defaultExpanded);
  const hasChildren = children !== undefined && children !== null && children !== false;
  const isCollapsible = collapsible ?? hasChildren;
  const isExpanded = isCollapsible && (expanded !== undefined ? expanded : internalExpanded);

  const toggleExpanded = () => {
    if (!isCollapsible) return;
    const next = !isExpanded;
    if (expanded === undefined) setInternalExpanded(next);
    onExpandedChange?.(next);
  };

  const radioControl = radio ? (
    <input
      type="radio"
      className="harness-choice"
      name={radio.name}
      checked={radio.checked}
      disabled={radio.disabled}
      aria-label={radio.label ?? title}
      onChange={() => radio.onSelect()}
    />
  ) : null;

  return (
    <article
      ref={articleRef}
      data-drop={dropPosition}
      className={`harness-block${disabled ? ' is-disabled' : ''}${dragging ? ' is-dragging' : ''}${className ? ` ${className}` : ''}`}
    >
      <div className="harness-row">
        {leading}
        {radioPlacement !== 'end' && radioControl}
        {isCollapsible ? (
          <button
            type="button"
            className="harness-row-trigger"
            aria-expanded={isExpanded}
            aria-controls={panelId}
            aria-label={triggerLabel}
            onClick={toggleExpanded}
          >
            <span className="harness-row-title">{title}</span>
            {code && <code className="harness-row-code">{code}</code>}
            <ChevronRight aria-hidden="true" size={14} className="harness-chevron" />
            {hint && <span className="harness-row-hint">{hint}</span>}
            {badges && <span className="harness-row-badges">{badges}</span>}
          </button>
        ) : (
          <div className="harness-row-static">
            <span className="harness-row-title">{title}</span>
            {code && <code className="harness-row-code">{code}</code>}
            {hint && <span className="harness-row-hint">{hint}</span>}
            {badges && <span className="harness-row-badges">{badges}</span>}
          </div>
        )}
        {trailing}
        {radioPlacement === 'end' && radioControl}
        {toggle && (
          <CompactSwitch
            label={toggle.label ?? title}
            checked={toggle.checked}
            disabled={toggle.disabled}
            optimistic={toggle.optimistic}
            onChange={toggle.onChange}
          />
        )}
      </div>
      {isExpanded && hasChildren && (
        <div id={panelId} className="harness-block-body">
          {children}
        </div>
      )}
    </article>
  );
}

export interface HarnessMarkdownEditorProps {
  value: string;
  onChange: (value: string) => void;
  ariaLabel: string;
  name?: string;
  placeholder?: string;
  header?: ReactNode;
  bodyLabel?: string;
  footer?: ReactNode;
  dirty: boolean;
  valid?: boolean;
  busy?: boolean;
  disabled?: boolean;
  onSave: () => void | Promise<void>;
  onCancel: () => void;
  onReset?: () => void | Promise<void>;
  canReset?: boolean;
  resetTitle?: string;
  resetDescription?: string;
  onDelete?: () => void | Promise<void>;
  deleteLabel?: string;
  deleteTitle?: string;
  deleteDescription?: string;
  rows?: number;
  className?: string;
}

export function HarnessMarkdownEditor({
  value,
  onChange,
  ariaLabel,
  name = 'harness-body',
  placeholder,
  header,
  bodyLabel,
  footer,
  dirty,
  valid = true,
  busy = false,
  disabled,
  onSave,
  onCancel,
  onReset,
  canReset = true,
  resetTitle,
  resetDescription,
  onDelete,
  deleteLabel,
  deleteTitle,
  deleteDescription,
  rows,
  className = '',
}: HarnessMarkdownEditorProps) {
  const [confirmKind, setConfirmKind] = useState<'reset' | 'delete' | null>(null);
  return (
    <div className={`harness-editor ${className}`.trim()}>
      {header && <div className="harness-editor-header">{header}</div>}
      {bodyLabel ? (
        <label className="harness-field">
          <span className="harness-field-label">{bodyLabel}</span>
          <div className="workflows-md-field harness-editor-field">
            <textarea
              name={name}
              aria-label={ariaLabel}
              value={value}
              placeholder={placeholder}
              rows={rows}
              spellCheck={false}
              disabled={disabled ?? busy}
              onChange={(event) => onChange(event.currentTarget.value)}
            />
          </div>
        </label>
      ) : (
        <div className="workflows-md-field harness-editor-field">
          <textarea
            name={name}
            aria-label={ariaLabel}
            value={value}
            placeholder={placeholder}
            rows={rows}
            spellCheck={false}
            disabled={disabled ?? busy}
            onChange={(event) => onChange(event.currentTarget.value)}
          />
        </div>
      )}
      {footer && <div className="harness-editor-header">{footer}</div>}
      <div className="harness-editor-foot">
        <div className="harness-editor-foot-left">
          {onReset && (
            <ActionButton disabled={busy || !canReset} onClick={() => setConfirmKind('reset')}>
              {t('Reset to default')}
            </ActionButton>
          )}
          {onDelete && (
            <ActionButton danger disabled={busy} onClick={() => setConfirmKind('delete')}>
              {deleteLabel ?? t('Delete')}
            </ActionButton>
          )}
        </div>
        <div className="harness-editor-foot-right">
          <ActionButton disabled={busy} onClick={onCancel}>
            {t('Cancel')}
          </ActionButton>
          <ActionButton primary disabled={!dirty || !valid || busy} onClick={() => void onSave()}>
            {t('Save')}
          </ActionButton>
        </div>
      </div>
      {confirmKind === 'reset' && onReset && (
        <SettingsConfirmDialog
          portal
          options={{
            title: resetTitle ?? t('Reset to default?'),
            description: resetDescription ?? t('This text returns to the built-in default. Your edits are removed.'),
            confirmLabel: t('Reset'),
            danger: true,
            onConfirm: () => onReset(),
          }}
          onClose={() => setConfirmKind(null)}
        />
      )}
      {confirmKind === 'delete' && onDelete && (
        <SettingsConfirmDialog
          portal
          options={{
            title: deleteTitle ?? t('Delete item?'),
            description: deleteDescription ?? t('This item will be permanently removed.'),
            confirmLabel: deleteLabel ?? t('Delete'),
            danger: true,
            onConfirm: () => onDelete(),
          }}
          onClose={() => setConfirmKind(null)}
        />
      )}
    </div>
  );
}

export interface HarnessAddButtonProps {
  ariaLabel: string;
  tooltip?: string;
  disabled?: boolean;
  onClick: () => void;
}

export function HarnessAddButton({ ariaLabel, tooltip, disabled = false, onClick }: HarnessAddButtonProps) {
  return (
    <button
      type="button"
      className="settings-action harness-add-btn"
      aria-label={ariaLabel}
      data-tooltip={tooltip ?? ariaLabel}
      disabled={disabled}
      onClick={onClick}
    >
      <Plus aria-hidden="true" size={14} />
    </button>
  );
}

export interface HarnessModalDialogProps {
  open?: boolean;
  title: string;
  onClose: () => void;
  footer?: ReactNode;
  closeLabel?: string;
  onSubmit?: () => void;
  returnFocus?: Element | null;
  portal?: boolean;
  className?: string;
  children: ReactNode;
}

function restoreFocus(opener: Element | null) {
  if (
    opener instanceof HTMLElement &&
    opener.isConnected &&
    !(opener as HTMLButtonElement).disabled &&
    !opener.closest('[inert]')
  ) {
    opener.focus();
  }
}

function HarnessModalDialogContent({
  title,
  onClose,
  footer,
  closeLabel,
  onSubmit,
  returnFocus,
  portal = true,
  className = '',
  children,
}: Omit<HarnessModalDialogProps, 'open'>) {
  const titleId = useId();
  const dialogRef = useRef<HTMLElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const openerRef = useRef<Element | null>(
    returnFocus ?? (typeof document === 'undefined' ? null : document.activeElement)
  );

  useEffect(() => {
    const host = dialogRef.current;
    const releaseModal = host ? openModal(host) : () => {};
    const firstField = bodyRef.current?.querySelector<HTMLElement>(FOCUSABLE_SELECTOR);
    (firstField ?? closeRef.current ?? host)?.focus();
    const opener = openerRef.current;
    return () => {
      releaseModal();
      restoreFocus(opener);
    };
  }, []);

  useEffect(() => acquireTitleBarDim(), []);
  useEffect(() => registerMobileBack(() => onCloseRef.current()), []);

  const handleKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const host = dialogRef.current;
    if (event.key === 'Tab' && host) {
      const controls = Array.from(host.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR));
      trapTab(event.nativeEvent, host, controls);
      return;
    }
    if (event.key !== 'Escape' || isImeKey(event.nativeEvent) || portaledMenuOpen(host)) return;
    event.preventDefault();
    event.stopPropagation();
    onCloseRef.current();
  };

  const handleSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    onSubmit?.();
  };

  const inner = (
    <>
      <header>
        <h3 id={titleId}>{title}</h3>
        <button
          ref={closeRef}
          type="button"
          aria-label={closeLabel ?? t('Close')}
          data-settings-nested-close
          onClick={onClose}
        >
          <X aria-hidden="true" size={16} />
        </button>
      </header>
      <div ref={bodyRef} className="harness-modal-body">
        {children}
      </div>
      {footer && <footer>{footer}</footer>}
    </>
  );

  const layer = (
    // biome-ignore lint/a11y/noStaticElementInteractions: scrim click-to-dismiss; Escape closes this modal unless SettingsView's capture handler handled it.
    <div className="settings-confirm-layer" {...scrimDismiss(onClose)} onKeyDown={handleKeyDown}>
      {onSubmit ? (
        <form
          ref={(node) => {
            dialogRef.current = node;
          }}
          className={`settings-confirm-dialog harness-modal-dialog ${className}`.trim()}
          role="dialog"
          aria-modal="true"
          aria-labelledby={titleId}
          data-settings-nested-dialog
          noValidate
          tabIndex={-1}
          onSubmit={handleSubmit}
        >
          {inner}
        </form>
      ) : (
        <section
          ref={dialogRef}
          className={`settings-confirm-dialog harness-modal-dialog ${className}`.trim()}
          role="dialog"
          aria-modal="true"
          aria-labelledby={titleId}
          data-settings-nested-dialog
          tabIndex={-1}
        >
          {inner}
        </section>
      )}
    </div>
  );

  return portal && typeof document !== 'undefined' && document.body ? createPortal(layer, document.body) : layer;
}

export function HarnessModalDialog({ open = true, ...props }: HarnessModalDialogProps) {
  if (!open) return null;
  return <HarnessModalDialogContent {...props} />;
}

export function previewRoleLabel(role: HarnessPreviewRole): string {
  switch (role) {
    case 'lead':
      return t('Lead');
    case 'bot':
      return t('Bot');
    case 'mixy':
      return 'Mixy';
    case 'agent':
      return t('Agent');
    case 'explorer':
      return t('Explorer');
  }
}

export function previewTierLabel(tier: HarnessPreviewTier): string {
  switch (tier) {
    case 'base':
      return t('Base rules');
    case 'stable':
      return t('Skills and tools');
    case 'core':
      return t('Conversation rules');
    case 'request-end':
      return t('Model rules');
  }
}

export function renderHighlightedPrompt(text: string): ReactNode[] {
  const regex = /(\{\{[a-z0-9_]+\}\})/gi;
  const parts: ReactNode[] = [];
  let lastIndex = 0;
  for (const match of text.matchAll(regex)) {
    const start = match.index ?? 0;
    if (start > lastIndex) parts.push(text.slice(lastIndex, start));
    parts.push(
      <span key={start} className="harness-preview-token">
        {match[0]}
      </span>
    );
    lastIndex = start + match[0].length;
  }
  if (lastIndex < text.length) parts.push(text.slice(lastIndex));
  return parts;
}

interface PreviewStageEntry {
  key: string;
  label?: string;
  content: string;
}

interface PreviewStageGroup {
  tier: HarnessPreviewTier;
  entries: PreviewStageEntry[];
  chars: number;
}

export function buildPreviewStages(preview: HarnessPreviewResult): PreviewStageGroup[] {
  const byTier = new Map<HarnessPreviewTier, PreviewStageEntry[]>();
  for (const tier of HARNESS_PREVIEW_TIERS) byTier.set(tier, []);

  if (preview.sections.length > 0) {
    for (const [index, section] of preview.sections.entries()) {
      if (!section.content) continue;
      byTier.get(section.tier)?.push({
        key: section.id ? `${section.id}-${index}` : `${section.tier}-${index}`,
        label: section.label || undefined,
        content: section.content,
      });
    }
  } else {
    const blockPairs: ReadonlyArray<readonly [HarnessPreviewTier, string]> = [
      ['base', preview.blocks.base],
      ['stable', preview.blocks.stable],
      ['core', preview.blocks.core],
      ['request-end', preview.blocks.requestEnd],
    ];
    for (const [tier, content] of blockPairs) {
      if (content) byTier.get(tier)?.push({ key: tier, content });
    }
  }

  const requestEndEntries = byTier.get('request-end');
  if (requestEndEntries && requestEndEntries.length === 0 && preview.tailReminders.length > 0) {
    for (const [index, reminder] of preview.tailReminders.entries()) {
      requestEndEntries.push({
        key: reminder.id ? `tail-${reminder.id}-${index}` : `tail-${index}`,
        label: reminder.label || undefined,
        content: reminder.text,
      });
    }
  }

  const groups: PreviewStageGroup[] = [];
  for (const tier of HARNESS_PREVIEW_TIERS) {
    const entries = byTier.get(tier) ?? [];
    if (entries.length === 0) continue;
    groups.push({
      tier,
      entries,
      chars: entries.reduce((sum, entry) => sum + entry.content.length, 0),
    });
  }
  return groups;
}

export function normalizeProjectOptions(
  projects?: ReadonlyArray<HarnessPreviewProjectOption | DesktopProjectSummary>
): HarnessPreviewProjectOption[] {
  if (!projects?.length) return [];
  const seen = new Set<string>([COMMON_PROJECT_INSTRUCTION_ID]);
  const out: HarnessPreviewProjectOption[] = [];
  for (const entry of projects) {
    const id = 'id' in entry ? entry.id.trim() : toHarnessSlug(entry.name);
    if (!id || seen.has(id)) continue;
    seen.add(id);
    const label = 'id' in entry ? entry.label || id : entry.alias || entry.name || id;
    out.push({ id, label });
  }
  return out;
}
