import { Check, ChevronDown, ChevronUp } from 'lucide-react';
import { type KeyboardEvent as ReactKeyboardEvent, useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { t } from './i18n';
import { wrappedNavigationIndex } from './list-navigation';
import { closeOnUserScroll } from './menu-dismiss';
import { useMobileBack } from './mobile-back';
import { PhoneSheetHead, usePhoneSheet } from './phone-sheet';
import type { AccountPolicy } from './provider-account-pool';
import { captureRowMenuAnchor, positionRowMenu, useRowMenuClamp } from './row-menu-geometry';

const POLICY_ITEMS = "[role='menuitemradio']:not(:disabled)";

/** Header control: which account the roster sends from. */
export function AccountPolicyMenu({
  policy,
  disabled,
  onPolicy,
}: {
  policy: AccountPolicy;
  disabled: boolean;
  onPolicy(policy: AccountPolicy): void;
}) {
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const anchor = useRef<ReturnType<typeof captureRowMenuAnchor> | null>(null);
  const sheet = usePhoneSheet(open, () => setOpen(false));
  useRowMenuClamp(open && !sheet, panel);
  useMobileBack(open, () => setOpen(false));
  useEffect(() => {
    if (!open) return undefined;
    queueMicrotask(() =>
      (
        panel.current?.querySelector<HTMLButtonElement>("[aria-checked='true']") ??
        panel.current?.querySelector<HTMLButtonElement>(POLICY_ITEMS)
      )?.focus()
    );
    const dismiss = (event: PointerEvent) => {
      const target = event.target as Node;
      if (!panel.current?.contains(target) && !trigger.current?.contains(target)) setOpen(false);
    };
    const keydown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.stopPropagation();
      setOpen(false);
      trigger.current?.focus();
    };
    const close = () => setOpen(false);
    document.addEventListener('pointerdown', dismiss, true);
    document.addEventListener('keydown', keydown, true);
    window.addEventListener('resize', close);
    const stopScrollDismiss = closeOnUserScroll(close, (target) => Boolean(panel.current?.contains(target)));
    return () => {
      document.removeEventListener('pointerdown', dismiss, true);
      document.removeEventListener('keydown', keydown, true);
      window.removeEventListener('resize', close);
      stopScrollDismiss();
    };
  }, [open]);
  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'Tab') {
      setOpen(false);
      return;
    }
    const entries = [...(panel.current?.querySelectorAll<HTMLButtonElement>(POLICY_ITEMS) ?? [])];
    if (!entries.length || !['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
    const current = Math.max(0, entries.indexOf(document.activeElement as HTMLButtonElement));
    event.preventDefault();
    entries[wrappedNavigationIndex(event.key, current, entries.length, event.key === 'ArrowDown' ? 1 : -1)]?.focus();
  };
  const options: [AccountPolicy, string, string][] = [
    ['manual', t('Manual'), t('Uses only the selected account.')],
    [
      'limit',
      t('Switch at limit'),
      t(
        'Moves to the usable account with the most headroom when a limit is reached, or to the first usable one in the list if any of them has no usage reading from the past hour.',
      ),
    ],
    [
      'headroom',
      t('Most headroom first'),
      t(
        'Each new conversation starts on the usable account with the most usage left, or on the first usable one in the list if any of them has no usage reading from the past hour.',
      ),
    ],
  ];
  const current = options.find(([value]) => value === policy) ?? options[1];
  const choose = (value: AccountPolicy) => {
    setOpen(false);
    trigger.current?.focus();
    if (value !== policy) onPolicy(value);
  };
  const Chevron = open ? ChevronUp : ChevronDown;
  return (
    <>
      <button
        ref={trigger}
        type="button"
        className="settings-action provider-accounts-policy"
        disabled={disabled}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={`${t('Account switching')}: ${current[1]}`}
        onClick={(event) => {
          anchor.current = captureRowMenuAnchor(event.currentTarget);
          setOpen((value) => !value);
        }}
      >
        <span className="k">{t('Switch')}</span>
        {current[1]}
        <Chevron aria-hidden="true" />
      </button>
      {open &&
        createPortal(
          <div
            ref={panel}
            className="row-overflow-menu provider-accounts-policy-menu"
            role="menu"
            aria-label={t('Account switching')}
            onKeyDown={onKeyDown}
            data-phone-sheet={sheet ? '' : undefined}
            style={sheet ? undefined : positionRowMenu(anchor.current, 7, 1, window.innerWidth, window.innerHeight)}
          >
            {sheet && <PhoneSheetHead title={t('Account switching')} />}
            {options.map(([value, title, description]) => (
              <button
                key={value}
                type="button"
                role="menuitemradio"
                aria-checked={value === policy}
                data-account-policy={value}
                onClick={() => choose(value)}
              >
                <span className="provider-accounts-policy-check" aria-hidden="true">
                  {value === policy && <Check size={14} />}
                </span>
                <span className="provider-accounts-policy-copy">
                  <b>{title}</b>
                  <small>{description}</small>
                </span>
              </button>
            ))}
          </div>,
          document.body
        )}
    </>
  );
}
