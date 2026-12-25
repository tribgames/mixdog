import { MessagesSquare } from 'lucide-react';
import { t } from '../i18n';
import { IslandPanelHead } from '../IslandPanelFoot';
import type { ComposerPanelProps } from './contract';

export default function OthersPanel({ close }: ComposerPanelProps) {
  return (
    <IslandPanelHead
      chip={
        <>
          <MessagesSquare size={14} className="composer-island-seg-icon" aria-hidden="true" />
          {t('Other conversations')}
        </>
      }
      onClose={close}
    />
  );
}
