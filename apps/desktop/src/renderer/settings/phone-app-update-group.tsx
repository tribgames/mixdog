import { phoneAppUpdateView, useNativeAppUpdate } from '../AppUpdateBanner';
import { t } from '../i18n';
import { ResourceRow } from './capability-controls';
import { Group } from '../ui/group';
import { Button } from '../ui/primitives';

export function PhoneUpdatePanel() {
  const { bridge, state, apply } = useNativeAppUpdate();
  if (!bridge?.call) return null;
  const native = bridge.call;
  const view = phoneAppUpdateView(state, bridge.version);
  const run = (request: Promise<unknown>) => void request.then(apply).catch(() => undefined);
  return (
    <Group title={t('Update (phone app)')} description={view.note || undefined}>
      <ResourceRow title={t('Current version')} meta={view.current || t('unknown')} />
      <ResourceRow
        title={t('Latest version')}
        meta={view.latest || t('unknown')}
        actions={
          <Button disabled={view.busy} onClick={() => run(native('getAppUpdate', { check: true }))}>
            {t('Check now')}
          </Button>
        }
      />
      <ResourceRow
        title={t('Install update')}
        actions={
          <Button
            disabled={!view.install.id}
            onClick={() => run(view.install.id === 'install' ? native('installAppUpdate') : native('startAppUpdate'))}
          >
            {view.install.label}
          </Button>
        }
      />
    </Group>
  );
}
