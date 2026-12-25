import { Folder } from 'lucide-react';
import { t } from '../i18n';
import { IslandPanelHead } from '../IslandPanelFoot';
import type { ComposerPanelProps } from './contract';

export default function ProjectPanel({ close }: ComposerPanelProps) {
  return (
    <IslandPanelHead
      chip={
        <>
          <Folder size={14} className="composer-island-seg-icon" aria-hidden="true" />
          {t('Project')}
        </>
      }
      onClose={close}
    />
  );
}
