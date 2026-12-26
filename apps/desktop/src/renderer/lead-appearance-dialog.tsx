// "Appearance" of the Leads: the bots' own pixel-face picker (kind, accessory,
// colour) over the one face every Lead row wears. A pick applies at once.
import { AgentAvatar, AgentAvatarPicker } from './agent-avatar';
import { t } from './i18n';
import { setLeadAvatar, useLeadAvatar } from './lead-avatar-store';
import './lead-appearance.css';
import { Dialog } from './ui/dialog';
import { Button } from './ui/primitives';

export function LeadAppearanceDialog({ onClose }: { onClose(): void }) {
  const avatar = useLeadAvatar();
  return (
    <Dialog
      size="small"
      title={t('Appearance')}
      onClose={onClose}
      main={{ label: t('Close'), onClick: onClose }}
      cancel={false}
      left={
        <Button variant="quiet" onClick={() => setLeadAvatar(null)}>
          {t('Reset')}
        </Button>
      }
    >
      <div className="lead-appearance-hero" data-lead-appearance>
        <span className="lead-appearance-face">
          <AgentAvatar agentId="lead" avatar={avatar} className="agent-contact-mascot" />
        </span>
        <b>{t('Leads')}</b>
      </div>
      <AgentAvatarPicker value={avatar} onChange={setLeadAvatar} />
    </Dialog>
  );
}
