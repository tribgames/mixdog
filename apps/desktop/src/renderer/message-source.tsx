import { MessageCircle } from 'lucide-react';
import type { ReactNode } from 'react';
import { RoomMemberFace, useRoomContacts } from './agent-room-parts';
import { t } from './i18n';
import type { MessageSender } from './message-sender';
import { followSessionLink } from './session-link-events';

/** The sender's name, which opens the session it was sent from where the row tells it. */
export function MessageSourceName({ sender, name, sign }: { sender: MessageSender; name: string; sign?: ReactNode }) {
  const words = (
    <>
      {sign}
      <span>{name}</span>
    </>
  );
  if (!sender.sessionId) return <span className="message-source-name">{words}</span>;
  return (
    <button
      type="button"
      className="message-source-name"
      data-tooltip={sender.agentId ? t('Open chat') : t('Open session')}
      data-tooltip-side="top"
      onClick={() => followSessionLink(sender.sessionId)}
    >
      {words}
    </button>
  );
}

/** What the sender is, beside its name. */
export function MessageSourceKind({ sender }: { sender: MessageSender }) {
  return <span className="message-source-kind">{sender.agentId ? t('Bot') : t('Another session')}</span>;
}

function BotSource({ sender }: { sender: MessageSender }) {
  const { label } = useRoomContacts();
  const member = label(sender.agentId);
  return (
    <>
      <MessageSourceName
        sender={sender}
        name={sender.name || member.name}
        sign={<RoomMemberFace member={member} className="message-source-face" />}
      />
      <MessageSourceKind sender={sender} />
    </>
  );
}

/** The line over a message another session or a bot sent: its sign, its name, what it is, and when it was sent. */
export function MessageSourceLine({ sender, time }: { sender: MessageSender; time: ReactNode }) {
  return (
    <div className="message-source">
      {sender.agentId ? (
        <BotSource sender={sender} />
      ) : (
        <>
          <MessageSourceName
            sender={sender}
            name={sender.name || t('Another session')}
            sign={<MessageCircle size={14} aria-hidden="true" />}
          />
          {sender.name ? <MessageSourceKind sender={sender} /> : null}
        </>
      )}
      {time}
    </div>
  );
}
