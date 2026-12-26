import { useRef, useState } from 'react';
import { isSshConnectionWindow } from '../desktop-connection';
import { record } from '../record-utils';
import { isRemoteHostRenderer } from '../remote-ui-projection';
import type { PanelContext } from './capability-data';
import { DESKTOP_PET_SCALES, type DesktopPetOption } from '../../shared/desktop-pet';
import {
  resetDesktopPetPosition,
  setDesktopPetEnabled,
  setDesktopPetOption,
  setDesktopPetScale,
  useDesktopPetConfig,
} from '../desktop-pet-publisher';
import { t } from '../i18n';
import { useMixyCreated } from '../mixy-first';
import { BotHandoffLimitRow } from './bot-handoff-limit-setting';
import { BotIdleCompactRow } from './bot-idle-compact-setting';
import { SelectRow, ToggleRow } from './capability-controls';
import { Group } from '../ui/group';
import { Button } from '../ui/primitives';

const SCALE_OPTIONS = DESKTOP_PET_SCALES.map((scale) => ({ value: String(scale), label: `${scale}%` }));

function DesktopPetToggle() {
  const config = useDesktopPetConfig();
  // The same answer the Bots page and the overlay use (mixy-first.tsx).
  const created = useMixyCreated(window.mixdogDesktop);
  const inFlight = useRef(false);
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState(false);
  async function save(action: () => Promise<void>) {
    if (inFlight.current) return;
    inFlight.current = true;
    setSaving(true);
    try {
      await action();
      setFailed(false);
    } catch {
      setFailed(true);
    } finally {
      inFlight.current = false;
      setSaving(false);
    }
  }
  if (!config) return null;
  // No representative bot: the overlay cannot appear, so nothing here can
  // change; the stored setting is left as it is.
  const missing = created === false;
  const off = !config.enabled || missing || saving;
  const option = (name: DesktopPetOption) => (on: boolean) => save(() => setDesktopPetOption(name, on));
  let position = 'free';
  if (config.pinned) position = 'pinned';
  else if (config.pinnedHere) position = 'pinnedHere';
  else if (config.onScreen) position = 'onScreen';
  return (
    <Group
      title={t('Representative bot overlay')}
      description={
        missing
          ? t('Create the representative bot to use the overlay.')
          : t('Always overlay the representative bot on your screen.')
      }
      actions={
        <Button disabled={off} onClick={() => void save(resetDesktopPetPosition)}>
          {t('Reset position')}
        </Button>
      }
    >
      {failed && <p role="alert">{t('Could not save overlay settings. Try again.')}</p>}
      <ToggleRow
        title={t('Show on screen')}
        checked={config.enabled}
        disabled={missing || saving}
        onChange={(enabled) => save(() => setDesktopPetEnabled(enabled))}
      />
      <SelectRow
        title={t('Position')}
        value={position}
        disabled={off}
        options={[
          { value: 'pinned', label: t('Pin above the message box') },
          { value: 'pinnedHere', label: t('Pin here') },
          { value: 'free', label: t('Free in the app window') },
          { value: 'onScreen', label: t('Free on screen') },
        ]}
        onChange={(value) => {
          if (value === position) return;
          const name = (value === 'free' ? position : value) as DesktopPetOption;
          void option(name)(value !== 'free');
        }}
      />
      <ToggleRow
        title={t('Keep above other windows')}
        checked={config.keepAbove}
        disabled={off}
        onChange={option('keepAbove')}
      />
      <ToggleRow
        title={t('Collapse bubble')}
        checked={config.collapsed}
        disabled={off}
        onChange={option('collapsed')}
      />
      <ToggleRow
        title={t('Auto-advance long replies')}
        checked={config.autoAdvance}
        disabled={off}
        onChange={option('autoAdvance')}
      />
      <ToggleRow
        title={t('Close replies automatically')}
        checked={config.autoClose}
        disabled={off}
        onChange={option('autoClose')}
      />
      <SelectRow
        title={t('Size')}
        value={String(config.scale)}
        disabled={off}
        options={SCALE_OPTIONS}
        onChange={(value) => void save(() => setDesktopPetScale(Number(value)))}
      />
    </Group>
  );
}

/** The Bots page: bot behavior on every surface, the overlay options only in
 *  this PC's own desktop window (the overlay is a window on this PC). */
export function BotsPanel({ data, pending, save }: PanelContext) {
  const busy = Boolean(pending);
  return (
    <>
      <Group title={t('Bot activity')}>
        <ToggleRow
          title={t('Reactions')}
          description={t('Bots can react to your messages with an emoji when it fits.')}
          checked={record(data.reactions).reactions !== false}
          disabled={busy}
          onChange={(enabled) => save('setReactionsEnabled', [enabled])}
        />
        <BotHandoffLimitRow disabled={busy} />
        <BotIdleCompactRow disabled={busy} />
      </Group>
      {!isRemoteHostRenderer() && !isSshConnectionWindow() && <DesktopPetToggle />}
    </>
  );
}
