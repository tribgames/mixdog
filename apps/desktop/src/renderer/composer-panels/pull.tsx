import { GitPullRequest } from 'lucide-react';
import { t } from '../i18n';
import { IslandPanelHead } from '../IslandPanelFoot';
import type { ComposerPanelProps } from './contract';

export default function PullPanel({ close }: ComposerPanelProps) {
  return (
    <IslandPanelHead
      chip={
        <>
          <GitPullRequest size={14} className="composer-island-seg-icon" aria-hidden="true" />
          {t('Pull request')}
        </>
      }
      onClose={close}
    />
  );
}
