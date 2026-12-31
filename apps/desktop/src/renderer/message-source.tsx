import { MessageCircle } from 'lucide-react';
import type { ReactNode } from 'react';
import { RoomMemberFace, useRoomContacts } from './agent-room-parts';
import { t } from './i18n';
import type { MessageSender } from './message-sender';
import { followSessionLink } from './session-link-events';

/** The sender's sign and name, which open the session it was sent from where the row tells it. A name the line cuts is
 *  whole in the tooltip. */
function SourceName({ sender, name, sign }: { sender: MessageSender; name: string; sign: ReactNode }) {
  const sentBy = t('Sent by {{name}}', { name });
  if (!sender.sessionId)
    return (
      <span className="message-source-name" data-tooltip={name} data-tooltip-side="top">
        {sign}
        <span aria-hidden="true">{name}</span>
        <span className="sr-only">{sentBy}</span>
      </span>
    );
  const open = sender.agentId ? t('Open chat') : t('Open session');
  return (
    <button
      type="button"
      className="message-source-name"
      aria-label={`${sentBy}, ${open}`}
      data-tooltip={`${name} · ${open}`}
      data-tooltip-side="top"
      onClick={() => followSessionLink(sender.sessionId)}
    >
      {sign}
      <span>{name}</span>
    </button>
  );
}

function BotName({ sender }: { sender: MessageSender }) {
  const { label } = useRoomContacts();
  const member = label(sender.agentId);
  return (
    <SourceName
      sender={sender}
      name={sender.name || member.name}
      sign={<RoomMemberFace member={member} className="message-source-face" />}
    />
  );
}

/** The tag over a message another session or a bot sent: a speech bubble or the bot's face, and the name. */
export function MessageSourceTag({ sender }: { sender: MessageSender }) {
  return (
    <div className="message-source">
      {sender.agentId ? (
        <BotName sender={sender} />
      ) : (
        <SourceName
          sender={sender}
          name={sender.name || t('Session')}
          sign={<MessageCircle size={12} aria-hidden="true" />}
        />
      )}
    </div>
  );
}
