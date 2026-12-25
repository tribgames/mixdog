import { Palette } from 'lucide-react';
import { t } from '../i18n';
import { IslandPanelHead } from '../IslandPanelFoot';
import type { ComposerPanelProps } from './contract';

export default function StudioPanel({ close }: ComposerPanelProps) {
  return (
    <IslandPanelHead
      chip={
        <>
          <Palette size={14} className="composer-island-seg-icon" aria-hidden="true" />
          {t('Studio')}
        </>
      }
      onClose={close}
    />
  );
}
