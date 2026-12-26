import { t } from './i18n';
import { Dialog } from './ui/dialog';
import { updaterBusyNotice } from './use-desktop-updater';

export * from './desktop-toasts';
export { InlineErrors } from './ErrorNotice';

export function DesktopUpdateDialog({
  version,
  busyTasks,
  onCancel,
  onConfirm,
}: {
  version: string;
  /** Set once an install was held back: running agent tasks (null = unknown). */
  busyTasks?: number | null;
  onCancel(): void;
  onConfirm(confirmed: boolean): void;
}) {
  const held = busyTasks !== undefined;
  return (
    <Dialog
      size="question"
      title={t('Install Mixdog {{version}}?', { version })}
      text={
        held
          ? updaterBusyNotice(busyTasks)
          : t('Mixdog will close while the update is installed, then reopen automatically.')
      }
      closeLabel={t('Close update confirmation')}
      onClose={onCancel}
      main={{
        label: held ? t('Install anyway') : t('Install and restart'),
        interrupts: true,
        onClick: () => onConfirm(held),
      }}
      data-desktop-update-dialog=""
    />
  );
}
