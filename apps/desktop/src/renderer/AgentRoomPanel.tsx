import { LogOut, Minus, Plus, RotateCcw, Trash2, X } from 'lucide-react';
import { useMemo, useRef, useState } from 'react';
import {
  ROOM_LIMITS,
  ROOM_MAX_MEMBERS,
  ROOM_MIN_MEMBERS,
} from '../shared/core-src/runtime/agent/orchestrator/session/agent-room.mjs';
import type { DesktopAgentRoomSummary } from '../shared/contract';
import { confirmAction } from './app-confirm';
import { RoomAvatar, RoomMemberFace, useRoomContacts } from './agent-room-parts';
import { takeAgentRoom, useAgentRoom } from './agent-room-store';
import { closeRoomTabs, resetConversation } from './agent-profile-actions';
import { usePublishDockPanelActions } from './dock-panel-actions';
import type { DockAction } from './pane-dock-chrome';
import { showLocalizedErrorToast } from './desktop-toasts';
import { t } from './i18n';
import { InitialSurface } from './InitialSurface';
import { Group, Row } from './ui/group';
import { IconButton } from './ui/primitives';
import { Switch } from './ui/switch';
import './routines.css';

type LimitKey = 'maxRounds' | 'maxMessages';

function Stepper({
  label,
  value,
  limit,
  disabled,
  onChange,
}: {
  label: string;
  value: number;
  limit: LimitKey;
  disabled: boolean;
  onChange(value: number): void;
}) {
  const { min, max } = ROOM_LIMITS[limit];
  return (
    // biome-ignore lint/a11y/useSemanticElements: a <fieldset> brings its own border and padding into the row
    <span className="agent-room-stepper" role="group" aria-label={label}>
      <IconButton
        size="sm"
        icon={<Minus size={14} aria-hidden="true" />}
        label={t('Decrease')}
        disabled={disabled || value <= min}
        onClick={() => onChange(value - 1)}
      />
      <b aria-live="polite">{value}</b>
      <IconButton
        size="sm"
        icon={<Plus size={14} aria-hidden="true" />}
        label={t('Increase')}
        disabled={disabled || value >= max}
        onClick={() => onChange(value + 1)}
      />
    </span>
  );
}

/** The room's mutations and its dock header menu (reset, leave, delete). */
function useRoomPanelActions(
  sessionId: string,
  room: DesktopAgentRoomSummary,
  leafId: string | undefined,
  active: boolean
) {
  const [busy, setBusy] = useState(false);
  const act = async (action: string, args: unknown[], take?: (answer: unknown) => void): Promise<boolean> => {
    setBusy(true);
    try {
      take?.(await window.mixdogDesktop?.agentRoomAction?.(action, args));
      return true;
    } catch (error) {
      showLocalizedErrorToast(error);
      return false;
    } finally {
      setBusy(false);
    }
  };
  const update = (patch: Record<string, unknown>) =>
    act('update', [room.id, patch], (answer) => {
      if (answer) takeAgentRoom(sessionId, answer as DesktopAgentRoomSummary);
      // A change another device made of it meanwhile may leave the catalog as it was, and then none is sent.
      window.dispatchEvent(new window.Event('mixdog:sessions-refresh'));
    });
  const closeRoom = async (action: 'leave' | 'remove') => {
    if (await act(action, [room.id])) closeRoomTabs(room.id);
  };
  const closeRoomRef = useRef(closeRoom);
  closeRoomRef.current = closeRoom;
  const running = Boolean(room.running);
  const headerActions = useMemo<DockAction[]>(
    () => [
      {
        id: 'room-reset',
        label: t('Reset conversation'),
        icon: RotateCcw,
        disabled: busy,
        onSelect: () => {
          setBusy(true);
          void resetConversation(
            {},
            {
              scope: `room:reset:${room.id}`,
              running,
              reset: async () => window.mixdogDesktop?.agentRoomAction?.('reset', [room.id]),
            }
          ).finally(() => setBusy(false));
        },
      },
      {
        id: 'room-leave',
        label: t('Leave room'),
        icon: LogOut,
        disabled: busy,
        onSelect: () => void closeRoomRef.current('leave'),
      },
      {
        id: 'room-delete',
        label: t('Delete room'),
        icon: Trash2,
        danger: true,
        separatorBefore: true,
        disabled: busy,
        onSelect: () => {
          void confirmAction(t('Delete this room and its conversation?'), {
            key: `room-delete:${room.id}`,
            danger: true,
            confirmLabel: t('Delete'),
          }).then((approved) => {
            if (approved) return closeRoomRef.current('remove');
          });
        },
      },
    ],
    [busy, running, room.id]
  );
  usePublishDockPanelActions(leafId, active, headerActions);
  return { busy, update };
}

function RoomPanelBody({
  sessionId,
  room,
  leafId,
  active,
}: {
  sessionId: string;
  room: DesktopAgentRoomSummary;
  leafId?: string;
  active: boolean;
}) {
  const { contacts, label } = useRoomContacts(true, room.memberNames);
  const [adding, setAdding] = useState(false);
  const { busy, update } = useRoomPanelActions(sessionId, room, leafId, active);
  const members = room.members.map(label);
  const invitable = contacts.filter((contact) => !room.members.includes(contact.agentId));
  return (
    <div className="agent-profile agent-room-panel-body">
      <div className="agent-profile-hero">
        <span className="agent-profile-face">
          <RoomAvatar members={members} className="agent-profile-avatar" />
        </span>
        <b className="agent-profile-name">{room.name}</b>
        <p className="agent-profile-description">{t('{{count}} members', { count: members.length })}</p>
      </div>
      <Group
        title={`${t('Members')} ${members.length}`}
        actions={
          <IconButton
            size="sm"
            icon="plus"
            label={t('Invite bots')}
            aria-expanded={adding}
            disabled={busy || members.length >= ROOM_MAX_MEMBERS || invitable.length === 0}
            onClick={() => setAdding((open) => !open)}
          />
        }
      >
        {members.map((member) => (
          <Row key={member.id} size="sm" layout="auto" title={member.name} leading={<RoomMemberFace member={member} />}>
            <IconButton
              size="sm"
              icon={<X size={14} aria-hidden="true" />}
              label={t('Remove {{name}}', { name: member.name })}
              disabled={busy || members.length <= ROOM_MIN_MEMBERS}
              onClick={() => update({ members: room.members.filter((id) => id !== member.id) })}
            />
          </Row>
        ))}
        {adding && (
          <div className="agent-room-picks">
            {invitable.map((contact) => (
              <button
                key={contact.agentId}
                type="button"
                className="agent-room-pick"
                disabled={busy}
                onClick={() => {
                  setAdding(false);
                  void update({ members: [...room.members, contact.agentId] });
                }}
              >
                <RoomMemberFace member={label(contact.agentId)} />
                {contact.name}
              </button>
            ))}
          </div>
        )}
      </Group>
      <Group title={t('Safety limits')}>
        <Row
          size="sm"
          layout="auto"
          title={t('Turns per message')}
          description={t('After you speak once, the bots go around at most this many times.')}
        >
          <Stepper
            label={t('Turns per message')}
            value={room.maxRounds}
            limit="maxRounds"
            disabled={busy}
            onChange={(value) => update({ maxRounds: value })}
          />
        </Row>
        <Row
          size="sm"
          layout="auto"
          title={t('Replies at a time')}
          description={t('Past this number, the room stops and asks whether to continue.')}
        >
          <Stepper
            label={t('Replies at a time')}
            value={room.maxMessages}
            limit="maxMessages"
            disabled={busy}
            onChange={(value) => update({ maxMessages: value })}
          />
        </Row>
        <Row
          size="sm"
          layout="auto"
          title={t("See each other's work")}
          description={t('On: bots also see the tool results the others got.')}
        >
          <Switch checked={room.shareTools} disabled={busy} onChange={(value) => update({ shareTools: value })} />
        </Row>
      </Group>
    </div>
  );
}

export function AgentRoomPanel({
  sessionId,
  active,
  leafId,
}: {
  sessionId: string;
  active: boolean;
  /** The pane whose dock header carries this panel's ⋯ actions. */
  leafId?: string;
}) {
  const room = useAgentRoom(sessionId);
  return (
    <div className="agent-room-panel" hidden={!active || undefined}>
      {room ? <RoomPanelBody sessionId={sessionId} room={room} leafId={leafId} active={active} /> : <InitialSurface />}
    </div>
  );
}
