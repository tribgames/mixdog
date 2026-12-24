import { Check, Pencil, RefreshCw } from 'lucide-react';
import { useState, type HTMLAttributes, type ReactNode } from 'react';
import { ErrorNotice, screenNoticeProps } from './ErrorNotice';
import { t } from './i18n';
import type { UsageApi } from './usage-dashboard-store';
import { ProviderIcon } from './provider-display';
import { emptyStateHost } from './empty-state-host';
import {
  poolPolicy,
  type ProviderAccount,
  type ProviderAccountSource,
  resolveAccountUsage,
  useProviderAccountPool,
} from './provider-account-pool';
import { AccountUsage } from './provider-account-usage';
import { AccountPolicyMenu } from './provider-account-policy-menu';
import { usePointerReorder } from './pointer-reorder';
import './provider-accounts.css';

export { PROVIDER_ACCOUNTS_CHANGED } from './usage-account-pools';
export {
  preloadProviderAccounts,
  type ProviderAccountPool,
  type ProviderAccountSource,
  useProviderPoolsReady,
  useProvidersWithoutAccounts,
} from './provider-account-pool';
export function ProviderAccountsList({
  api,
  provider,
  title,
  listOnly = false,
  headingProps,
  renderActions,
  headerAction,
  onChange,
  source,
}: {
  api?: UsageApi;
  /** The roster of an entry that is no provider's; absent for a provider. */
  source?: ProviderAccountSource;
  provider: string;
  title?: string;
  listOnly?: boolean;
  /** Added to the heading line (the provider's own drag, provider-reorder.ts). */
  headingProps?: HTMLAttributes<HTMLElement>;
  renderActions?(account: ProviderAccount): ReactNode;
  headerAction?: ReactNode;
  onChange?(): void;
}) {
  const { pool, pending, refreshing, error, change, refreshUsage } = useProviderAccountPool(
    api,
    provider,
    onChange,
    source
  );
  const [editing, setEditing] = useState<string | null>(null);
  const [name, setName] = useState('');
  const reorder = (from: number, to: number) => {
    if (!pool || from === to) return;
    const order = pool.accounts.map((row) => row.id);
    const [moved] = order.splice(from, 1);
    order.splice(to, 0, moved);
    void change({ order });
  };
  const commitName = (account: ProviderAccount) => {
    const next = name.trim();
    if (next && next !== account.label) void change({ rename: { id: account.id, label: next } });
    setEditing(null);
  };

  const { drag, listRef, beginDrag, moveDrag, endDrag, clearGesture, keyDown, rowStyle } =
    usePointerReorder<HTMLOListElement>({
      ids: pool ? pool.accounts.map((account) => account.id) : null,
      disabled: pending,
      onReorder: reorder,
      ignore: '.settings-resource-actions, input',
    });

  return (
    <section
      className={`provider-accounts ${listOnly ? 'is-list-only' : ''} ${drag?.moved ? 'is-dragging' : ''}`.trim()}
      data-account-provider={provider}
    >
      {title && (
        <header className="provider-accounts-heading" {...headingProps}>
          <span className="provider-accounts-icon">
            <ProviderIcon provider={provider} />
          </span>
          <b>{title}</b>
          {pool && pool.accounts.length > 0 && (
            <small>{t('{{count}} accounts', { count: pool.accounts.length })}</small>
          )}
          <span className="provider-accounts-heading-actions">
            {!listOnly && pool && pool.accounts.length > 1 && (
              <AccountPolicyMenu
                policy={poolPolicy(pool)}
                disabled={pending}
                onPolicy={(policy) => void change({ policy })}
              />
            )}
            {!listOnly && pool && pool.accounts.length > 0 && (
              <button
                type="button"
                className="provider-account-add-button provider-accounts-refresh"
                disabled={refreshing}
                aria-label={t('Refresh usage')}
                title={t('Refresh usage')}
                onClick={() => void refreshUsage()}
              >
                <RefreshCw size={16} aria-hidden="true" />
              </button>
            )}
            {headerAction}
          </span>
        </header>
      )}
      {!pool && !error && (
        <div className="provider-accounts-notice mx-empty-state" ref={emptyStateHost} role="status">
          {t('Loading…')}
        </div>
      )}
      {pool && !pool.accounts.length && (
        <div className="provider-accounts-notice mx-empty-state" ref={emptyStateHost}>
          {t('No connected accounts.')}
        </div>
      )}
      <ol className={`provider-accounts-list${drag?.moved ? ' mx-drop-zone' : ''}`} ref={listRef}>
        {pool?.accounts.map((account, index) => {
          const selected = pool.selectedId === account.id;
          const selectable = !selected && account.authenticated && !account.reauthRequired;
          const lifted = drag?.moved && drag.from === index;
          const usage = listOnly ? null : resolveAccountUsage(provider, account);
          const identity = account.email || account.identity;
          const meta = [identity !== account.label && identity, account.plan].filter(Boolean).join(' · ');
          let usageNote = '';
          if (usage && account.reauthRequired) usageNote = t('Shown after signing in again');
          else if (usage && usage.windows.length === 0) usageNote = t('Usage not checked yet');
          return (
            <li
              key={account.id}
              data-account-id={account.id}
              className={[
                selected && 'is-selected',
                lifted && 'is-lifted',
                !listOnly && account.reauthRequired && 'is-dim',
              ]
                .filter(Boolean)
                .join(' ')}
              style={rowStyle(index)}
            >
              {/* biome-ignore lint/a11y/noStaticElementInteractions: the row's own controls stay the interactive elements; the row adds only the mouse drag and Alt+arrow from whichever of them has focus. */}
              <div
                className="provider-account-row"
                data-drag-handle={pool.accounts.length > 1 && !pending ? '' : undefined}
                data-drag-invalid={pool.accounts.length > 1 && pending ? '' : undefined}
                onPointerDown={(event) => beginDrag(event, account.id)}
                onPointerMove={moveDrag}
                onPointerUp={endDrag}
                onPointerCancel={clearGesture}
                onKeyDown={(event) => keyDown(event, account.id)}
              >
                {listOnly && (
                  <button
                    type="button"
                    className="provider-account-choice"
                    disabled={pending || !account.authenticated}
                    aria-pressed={selected}
                    onClick={() => void change({ selectedId: account.id })}
                  >
                    <span>{account.label}</span>
                    {account.reauthRequired && <small>{t('Reauth required')}</small>}
                    {selected && <Check size={14} aria-label={t('Active')} />}
                  </button>
                )}
                {!listOnly && (
                  <>
                    <div className="provider-account-identity">
                      {selectable && editing !== account.id && (
                        <button
                          type="button"
                          className="provider-account-select"
                          disabled={pending}
                          aria-label={t('Use account {{name}}', { name: account.label })}
                          onClick={() => void change({ selectedId: account.id })}
                        />
                      )}
                      <div className="provider-account-copy">
                        <div className="provider-account-title">
                          {editing === account.id ? (
                            <form
                              onSubmit={(event) => {
                                event.preventDefault();
                                commitName(account);
                              }}
                            >
                              <input
                                // biome-ignore lint/a11y/noAutofocus: inline rename opens from an explicit action and should take typing at once.
                                autoFocus
                                value={name}
                                maxLength={80}
                                aria-label={t('Account name')}
                                onChange={(event) => setName(event.target.value)}
                                onInput={(event) => setName(event.currentTarget.value)}
                                onKeyDown={(event) => {
                                  if (event.key === 'Escape') {
                                    event.stopPropagation();
                                    setEditing(null);
                                  }
                                }}
                                onBlur={() => commitName(account)}
                              />
                            </form>
                          ) : source ? (
                            // Named by its source: there is no label of the user's to keep.
                            <span className="provider-account-name">
                              <b>{account.label}</b>
                            </span>
                          ) : (
                            <button
                              type="button"
                              className="provider-account-name"
                              disabled={pending}
                              aria-label={t('Rename account {{name}}', { name: account.label })}
                              title={t('Rename account')}
                              onClick={() => {
                                setEditing(account.id);
                                setName(account.label);
                              }}
                            >
                              <b>{account.label}</b>
                              <Pencil size={12} aria-hidden="true" />
                            </button>
                          )}
                          {selected && (
                            <span className="settings-status settings-status--positive">
                              <i aria-hidden="true" />
                              {t('In use')}
                            </span>
                          )}
                          {!account.reauthRequired && account.capReached && (
                            <span className="settings-status settings-status--warning">
                              <i aria-hidden="true" />
                              {t('Usage cap reached')}
                            </span>
                          )}
                          {!account.reauthRequired && !account.capReached && account.limit && (
                            <span className="settings-status settings-status--danger">
                              <i aria-hidden="true" />
                              {account.limit.scope === 'model'
                                ? t('{{name}} limit', { name: account.limit.families.join(', ') })
                                : t('Limit reached')}
                            </span>
                          )}
                          {account.reauthRequired && (
                            <span className="settings-status settings-status--danger">
                              <i aria-hidden="true" />
                              {t('Reauth required')}
                            </span>
                          )}
                        </div>
                        {meta && (
                          <small className="provider-account-meta" title={meta}>
                            {meta}
                          </small>
                        )}
                        {usageNote && <small className="provider-account-meta">{usageNote}</small>}
                      </div>
                    </div>
                    {usage && !usageNote && (
                      <AccountUsage
                        usage={usage}
                        name={account.label}
                        cap={account.usageCap ?? null}
                        disabled={pending}
                        onCap={source ? undefined : (percent) => void change({ usageCap: { id: account.id, percent } })}
                      />
                    )}
                    <div className="settings-resource-actions">
                      {selectable && (
                        <button
                          type="button"
                          className="settings-action provider-account-use"
                          disabled={pending}
                          onClick={() => void change({ selectedId: account.id })}
                        >
                          {t('Use')}
                        </button>
                      )}
                      {renderActions?.(account)}
                    </div>
                  </>
                )}
              </div>
            </li>
          );
        })}
      </ol>
      {!listOnly && pool?.accounts.some((account) => account.usageCap) && (
        <p className="provider-accounts-cap-note">
          {t('Usage is checked every few minutes, so it can pass the cap slightly.')}
        </p>
      )}
      {error && <ErrorNotice {...screenNoticeProps(error)} className="provider-accounts-error" />}
    </section>
  );
}
