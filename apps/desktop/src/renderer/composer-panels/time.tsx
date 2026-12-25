import { Timer } from 'lucide-react';
import { t } from '../i18n';
import { IslandPanelHead } from '../IslandPanelFoot';
import type { ComposerPanelProps } from './contract';

export default function TimePanel({ close }: ComposerPanelProps) {
  return (
    <IslandPanelHead
      chip={
        <>
          <Timer size={14} className="composer-island-seg-icon" aria-hidden="true" />
          {t('Working time')}
        </>
      }
      onClose={close}
    />
  );
}
