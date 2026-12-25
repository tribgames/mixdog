import { Package } from 'lucide-react';
import { t } from '../i18n';
import { IslandPanelHead } from '../IslandPanelFoot';
import type { ComposerPanelProps } from './contract';

export default function OutputsPanel({ close }: ComposerPanelProps) {
  return (
    <IslandPanelHead
      chip={
        <>
          <Package size={14} className="composer-island-seg-icon" aria-hidden="true" />
          {t('Outputs')}
        </>
      }
      onClose={close}
    />
  );
}
