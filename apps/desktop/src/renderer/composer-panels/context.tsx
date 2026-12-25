import { t } from '../i18n';
import { IslandPanelHead } from '../IslandPanelFoot';
import type { ComposerPanelProps } from './contract';

export default function ContextPanel({ close }: ComposerPanelProps) {
  return <IslandPanelHead chip={t('Context')} onClose={close} />;
}
