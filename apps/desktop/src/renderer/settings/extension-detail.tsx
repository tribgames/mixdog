import { ChevronRight } from 'lucide-react';
import { type ReactNode, useMemo } from 'react';

import type { DesktopProjectSummary } from '../../shared/contract';
import { hostPlatform } from '../core-direct/host-platform';
import { t } from '../i18n';
import { contextMenuRowProps } from '../ScmContextMenu';
import { record } from '../record-utils';
import { useSidebarReferences } from '../sidebar-reference-cache';
import { SidebarResourceTitle, type SidebarResourceTagTone } from '../sidebar-resource-row';
import { Chip } from '../ui/chip';
import { AtEnd } from '../ui/field';
import { Row } from '../ui/group';
import { Button } from '../ui/primitives';
import { Select } from '../ui/select';
import type { CapabilityApi, PanelContext, RecordValue } from './capability-data';

/** The end of a list row: what is in use opens its card, what is not is added. Either is as wide as the wider word. */
export function UseButton({ used, disabled, onClick }: { used: boolean; disabled?: boolean; onClick(): void }) {
  const [word, other] = used ? [t('In use'), t('Add')] : [t('Add'), t('In use')];
  return (
    <Button size="sm" variant={used ? 'quiet' : 'secondary'} disabled={disabled} onClick={onClick}>
      <span className="extensions-use" data-other={other}>
        {word}
      </span>
    </Button>
  );
}

/** One list row for every extension kind — built-in feature, plugin, skill,
 *  MCP server: icon, title line, one-line description. The row has no switch;
 *  enabling lives in the detail dialog. A disabled entry only dims its icon so
 *  the list still reads as one column. */
export function ExtensionRow({
  icon,
  title,
  description,
  status,
  used,
  enabled,
  busy,
  onOpen,
  onMenu,
  dataAttributes,
}: {
  icon: ReactNode;
  title: string;
  description: string;
  /** Short status note next to the title line; absent when normal/enabled. */
  status?: { label: string; tone?: SidebarResourceTagTone } | null;
  /** Ends the row in "In use" or "Add" instead of the chevron. */
  used?: boolean;
  enabled: boolean;
  busy: boolean;
  onOpen(): void;
  /** Opens the row's context menu at a viewport point. */
  onMenu?(point: { x: number; y: number }): void;
  dataAttributes?: Record<`data-${string}`, string>;
}) {
  return (
    <div className="connectors-row">
      <button
        type="button"
        className="schedules-row utilities-row extensions-row extensions-row-open"
        data-extension-row={title}
        data-enabled={enabled ? 'true' : 'false'}
        aria-label={title}
        data-tooltip={description || undefined}
        disabled={busy}
        onClick={onOpen}
        {...(onMenu ? contextMenuRowProps(onMenu) : undefined)}
        {...dataAttributes}
      >
        <span className="extensions-row-icon sidebar-resource-icon" aria-hidden="true">
          {icon}
        </span>
        <span className="schedules-row-copy utilities-row-copy">
          <SidebarResourceTitle label={title} tag={status} />
          <small>{description}</small>
        </span>
        {used === undefined && <ChevronRight className="utilities-row-chevron" size={16} aria-hidden="true" />}
      </button>
      {used !== undefined && (
        <span className="connectors-row-action">
          <UseButton used={used} disabled={busy} onClick={onOpen} />
        </span>
      )}
    </div>
  );
}

export const CHIP_TONES = { ok: 'ok', warn: 'warn', danger: 'bad', off: undefined, muted: undefined } as const;

/** The state of an extension beside its dialog's title. */
export function ExtensionStatus({ status }: { status?: { label: string; tone: ExtensionItemTone } }) {
  if (!status) return null;
  return (
    <span className="extensions-status" role="status">
      <Chip dot tone={CHIP_TONES[status.tone]}>
        {status.label}
      </Chip>
    </span>
  );
}

/** The sections of an extension's dialog. It tells them its own width: in a narrow one a row's controls go under it. */
export function ExtensionBody({ children }: { children: ReactNode }) {
  return <div className="extensions-dialog-body">{children}</div>;
}

type ExtensionScopeKind = 'skills' | 'mcp' | 'plugins';

const PROJECT_KEYS = ['projects'] as const;

/** Section head (title, optional count, optional one-line note), then its
 *  body on the shared rhythm. One that folds is a `Fold`. */
export function ExtensionSection({
  title,
  count,
  description,
  action,
  children,
  dataAttributes,
}: {
  title: string;
  count?: number;
  description?: string;
  /** Head-line control on the trailing edge (an add button, a refresh). */
  action?: ReactNode;
  children: ReactNode;
  dataAttributes?: Record<`data-${string}`, string>;
}) {
  return (
    <section className="extensions-section" {...dataAttributes}>
      <div className="extensions-section-head">
        <div>
          <h3>
            <span>{title}</span>
            {typeof count === 'number' ? <em>{count}</em> : null}
          </h3>
          {description ? <p className="extensions-section-note">{description}</p> : null}
        </div>
        {action ?? null}
      </div>
      {children}
    </section>
  );
}

export type ExtensionItemTone = 'ok' | 'off' | 'warn' | 'muted' | 'danger';

/** The card of item rows. */
export function ExtensionItemList({ children }: { children: ReactNode }) {
  return <div className="settings-group-body">{children}</div>;
}

/** One contained item: a plugin's skill or MCP server, a model, a GitHub
 *  account line, or a setting whose control sits on its trailing edge. */
export function ExtensionItemRow({
  icon,
  title,
  description,
  descriptionTitle,
  status,
  tone = 'muted',
  fault,
  control,
  dataAttributes,
}: {
  icon?: ReactNode;
  title: string;
  description?: string;
  descriptionTitle?: string;
  status?: string;
  tone?: ExtensionItemTone;
  /** What failed last, said under the item without replacing its state. */
  fault?: string;
  /** Trailing control (switch, select, or action) so the setting or bundled
   *  item is handled without leaving the card. */
  control?: ReactNode;
  dataAttributes?: Record<`data-${string}`, string>;
}) {
  // Same anatomy as the Settings dialog's resource row: title with its status pill on one line, the meta line under it,
  // and the control on the trailing edge.
  return (
    <div className="extensions-item" data-tone={tone} data-extension-item={title} {...dataAttributes}>
      {icon ? (
        <span className="extensions-item-icon" aria-hidden="true">
          {icon}
        </span>
      ) : null}
      <span className="extensions-item-copy">
        <span className="extensions-item-title">
          <b>{title}</b>
          {status ? (
            <Chip dot tone={CHIP_TONES[tone]}>
              {status}
            </Chip>
          ) : null}
        </span>
        {description ? <small title={descriptionTitle || undefined}>{description}</small> : null}
        {fault ? (
          <small className="extensions-item-fault" role="status">
            {fault}
          </small>
        ) : null}
      </span>
      {control ? (
        <span className="extensions-item-trailing">
          <AtEnd>{control}</AtEnd>
        </span>
      ) : null}
    </div>
  );
}

/** Muted guidance line inside a section; `danger` for a blocking condition. */
export function ExtensionNote({
  children,
  tone,
  role,
  title,
}: {
  children: ReactNode;
  tone?: 'danger';
  role?: 'status';
  title?: string;
}) {
  return (
    <p className="extensions-note" data-tone={tone} role={role} title={title}>
      {children}
    </p>
  );
}

export function ExtensionFacts({ facts }: { facts: ReadonlyArray<readonly [string, ReactNode]> }) {
  const visible = facts.filter(([, value]) => value);
  if (!visible.length) return null;
  return (
    <dl className="settings-group-body extensions-dialog-facts">
      {visible.map(([label, value]) => (
        <div key={label}>
          <dt>{t(label)}</dt>
          <dd>{value}</dd>
        </div>
      ))}
    </dl>
  );
}

export function samePath(left: string, right: string): boolean {
  const caseless = hostPlatform() !== 'linux';
  const norm = (value: string) => {
    const path = value.replace(/[\\/]+/g, '/').replace(/\/+$/, '');
    return caseless ? path.toLowerCase() : path;
  };
  return norm(left) === norm(right);
}

export function projectDisplayName(project: DesktopProjectSummary): string {
  return String(project.alias || project.name || project.path.split(/[\\/]/).pop() || project.path);
}

const SHARED_SCOPE = '';

/** "Applies to": one dropdown choosing Shared (every project) or a single
 *  project from the catalog. Saves on change through `setExtensionScope`; the
 *  list re-reads from the refreshed status, so `scope` is the source of truth
 *  between edits. A legacy multi-project scope shows its first project and
 *  collapses to that one on the next change. */
export function ExtensionScopeField({
  api,
  run,
  kind,
  name,
  scope,
  inheritedScope,
  inheritedFrom,
  currentPath,
  busy,
}: {
  api: CapabilityApi;
  run: PanelContext['run'];
  kind: ExtensionScopeKind;
  name: string;
  scope: string[] | null;
  inheritedScope?: string[] | null;
  inheritedFrom?: string;
  currentPath?: string;
  busy: boolean;
}) {
  const references = useSidebarReferences(api, PROJECT_KEYS);
  const projects = references.values.projects ?? [];
  const current = scope?.[0] ?? SHARED_SCOPE;
  const options = useMemo(() => {
    const catalog = projects.map((project) => ({
      value: project.path,
      label: samePath(project.path, String(currentPath || ''))
        ? `${projectDisplayName(project)} · ${t('Current project')}`
        : projectDisplayName(project),
    }));
    // A scoped path missing from the catalog still shows, so the field never
    // silently reports "Shared" for an entry that is in fact limited.
    if (current && !catalog.some((option) => samePath(option.value, current))) {
      catalog.unshift({ value: current, label: current.split(/[\\/]/).pop() || current });
    }
    return [{ value: SHARED_SCOPE, label: t('Shared (all projects)') }, ...catalog];
  }, [projects, current, currentPath]);
  const matched = options.find((option) => option.value !== SHARED_SCOPE && samePath(option.value, current));
  const value = current ? (matched?.value ?? current) : SHARED_SCOPE;
  const inheritedCount = inheritedScope?.length ?? 0;
  const inherited =
    inheritedCount > 0 &&
    t('Also limited by plugin {{name}} to {{count}} projects.', { name: inheritedFrom || '', count: inheritedCount });
  return (
    <Row
      title={t('Applies to')}
      description={
        <>
          {value ? t('Only available in the selected project.') : t('Applies to every project.')}
          {inherited && ` ${inherited}`}
        </>
      }
    >
      <Select
        value={value}
        disabled={busy || (references.loading && !projects.length)}
        options={options}
        onChange={(next) => {
          void run('setExtensionScope', [kind, name, next ? [next] : []]);
        }}
      />
    </Row>
  );
}

/** Scope props straight off a decorated status row. */
export function scopeOf(row: RecordValue): { scope: string[] | null; inheritedScope: string[] | null } {
  const scope = Array.isArray(row.scope) ? row.scope.map(String) : null;
  const inheritedScope = Array.isArray(row.inheritedScope) ? row.inheritedScope.map(String) : null;
  return {
    scope: scope?.length ? scope : null,
    inheritedScope: inheritedScope?.length ? inheritedScope : null,
  };
}

export function currentProjectPath(data: Record<string, unknown>): string {
  return String(record(data.skills).cwd || '');
}
