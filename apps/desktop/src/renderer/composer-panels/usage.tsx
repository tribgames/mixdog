import { CircleGauge } from 'lucide-react';
import { t } from '../i18n';
import { IslandPanelHead } from '../IslandPanelFoot';
import type { ComposerPanelProps } from './contract';

export default function UsagePanel({ close }: ComposerPanelProps) {
  return (
    <IslandPanelHead
      chip={
        <>
          <CircleGauge size={14} className="composer-island-seg-icon" aria-hidden="true" />
          {t('Usage')}
        </>
      }
      onClose={close}
    />
  );
}
