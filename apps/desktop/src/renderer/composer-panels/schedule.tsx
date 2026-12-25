import { Clock } from 'lucide-react';
import { t } from '../i18n';
import { IslandPanelHead } from '../IslandPanelFoot';
import type { ComposerPanelProps } from './contract';

export default function SchedulePanel({ close }: ComposerPanelProps) {
  return (
    <IslandPanelHead
      chip={
        <>
          <Clock size={14} className="composer-island-seg-icon" aria-hidden="true" />
          {t('Schedules')}
        </>
      }
      onClose={close}
    />
  );
}
