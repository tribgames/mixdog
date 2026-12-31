import { Check, Code, File, FileText, Film, Image, Shapes, SlidersHorizontal, X } from 'lucide-react';
import type { ComponentType } from 'react';

import {
  formatVisualizeTime,
  type VisualizeCommentIcon,
  visualizeCommentIcon,
} from '../shared/visualize-comment-kinds';
import { t } from './i18n';
import {
  clearVisualizeTweaks,
  removeVisualizePin,
  requestVisualizePinOpen,
  setVisualizeChoice,
  useVisualizeFeedback,
  type VisualizeChoice,
  type VisualizeFeedback,
  visualizeChoiceKey,
  visualizeFeedbackPending,
  type VisualizePinImage,
} from './visualize-feedback-store';
import { revealVisualizeTab } from './visualize-store';
import './visualize-feedback.css';

export type VisualizeFeedbackCard =
  | {
      type: 'pin';
      id: string;
      tabId: string;
      /** The pin's number, the same as in the panel. */
      n: number;
      label: string;
      note: string;
      /** Data URL of the crop; absent: the icon and label stand in. */
      image?: string;
      icon: VisualizeCommentIcon;
      /** A video pin's time on the thumbnail. */
      time?: string;
    }
  | {
      type: 'choice';
      choice: VisualizeChoice;
      label: string;
      /** Data URL of the picked option's thumbnail; absent: a check mark stands in. */
      image?: string;
    }
  | { type: 'tweaks'; value: string; color?: string; bar: string };

const COLOR = /^(?:#[0-9a-f]{3,8}|(?:rgb|hsl)a?\([^)]*\))$/i;

const dataUrl = (image: VisualizePinImage): string => `data:${image.mimeType};base64,${image.data}`;

/** The cards for the queue: its pins in order, one per pick, then one for the tweaks. */
function visualizeFeedbackCards(value: VisualizeFeedback): VisualizeFeedbackCard[] {
  const cards: VisualizeFeedbackCard[] = value.pins.map((pin, index) => ({
    type: 'pin',
    id: pin.id,
    tabId: pin.tabId,
    n: index + 1,
    label: pin.label,
    note: pin.note,
    ...(pin.image ? { image: dataUrl(pin.image) } : {}),
    icon: visualizeCommentIcon(pin.paneKind),
    ...(pin.target.type === 'region' && pin.target.time !== undefined
      ? { time: formatVisualizeTime(pin.target.time) }
      : {}),
  }));
  for (const choice of value.choices) {
    cards.push({
      type: 'choice',
      choice,
      label: choice.label || choice.choice,
      ...(choice.image ? { image: dataUrl(choice.image) } : {}),
    });
  }
  const changes = value.tweaks.flatMap((set) => set.changes);
  if (changes.length) {
    const first = changes[0].value.trim();
    cards.push({
      type: 'tweaks',
      value: changes.length > 1 ? `${first} +${changes.length - 1}` : first,
      ...(COLOR.test(first) ? { color: first } : {}),
      bar: changes.map((change) => change.id).join(', '),
    });
  }
  return cards;
}

const ICONS: Record<VisualizeCommentIcon, ComponentType<{ size?: number; 'aria-hidden'?: boolean }>> = {
  code: Code,
  'file-text': FileText,
  file: File,
  image: Image,
  shapes: Shapes,
  film: Film,
};

function RemoveButton({ label, disabled, onClick }: { label: string; disabled: boolean; onClick(): void }) {
  return (
    <button type="button" className="attachment-card-remove" aria-label={label} disabled={disabled} onClick={onClick}>
      <X size={12} aria-hidden={true} />
    </button>
  );
}

/** The composer's cards for the session's queued pins, picks and tweaks. `locked`: none is taken out. */
export function VisualizeFeedbackCards({ sessionId, locked }: { sessionId?: string; locked: boolean }) {
  const value = useVisualizeFeedback(sessionId);
  if (!sessionId || !visualizeFeedbackPending(value)) return null;
  const open = (card: Extract<VisualizeFeedbackCard, { type: 'pin' }>) => {
    revealVisualizeTab(sessionId, card.tabId);
    requestVisualizePinOpen(sessionId, card.id);
  };
  return (
    // biome-ignore lint/a11y/useSemanticElements: a fieldset's default border and padding would change the card row; only the group role is wanted
    <div className="composer-attachments visualize-feedback-cards" role="group" aria-label={t('Visualize feedback')}>
      {visualizeFeedbackCards(value).map((card) => {
        if (card.type === 'pin') {
          const Icon = ICONS[card.icon];
          return (
            <div
              key={card.id}
              className="attachment-card visualize-card"
              data-tooltip={`${card.label}\n${card.note}`}
              data-visualize-card="pin"
            >
              <span className="visualize-card-number">{card.n}</span>
              <button
                type="button"
                className="attachment-card-file visualize-card-open"
                aria-label={t('Open pin {{number}}', { number: String(card.n) })}
                onClick={() => open(card)}
              >
                <span className={`visualize-card-clip${card.image ? '' : ' is-fallback'}`}>
                  {card.image ? (
                    <img src={card.image} alt="" draggable={false} />
                  ) : (
                    <>
                      <Icon size={18} aria-hidden={true} />
                      <span className="visualize-card-label">{card.label}</span>
                    </>
                  )}
                  {card.time ? <span className="visualize-card-time">{card.time}</span> : null}
                </span>
                <span className="attachment-card-bar">
                  <span className="attachment-card-name">{card.note}</span>
                </span>
              </button>
              <RemoveButton
                label={t('Remove pin {{number}}', { number: String(card.n) })}
                disabled={locked}
                onClick={() => removeVisualizePin(sessionId, card.id)}
              />
            </div>
          );
        }
        if (card.type === 'choice') {
          return (
            <div
              key={visualizeChoiceKey(card.choice)}
              className="attachment-card visualize-card"
              data-tooltip={card.label}
              data-visualize-card="choice"
            >
              <span className="visualize-card-number is-choice">
                <Check size={12} strokeWidth={3} aria-hidden={true} />
              </span>
              <div className="attachment-card-file">
                <span className={`visualize-card-clip${card.image ? '' : ' is-fallback'}`}>
                  {card.image ? (
                    <img src={card.image} alt="" draggable={false} />
                  ) : (
                    <>
                      <Check size={18} aria-hidden={true} />
                      <span className="visualize-card-label">{t('Chosen design')}</span>
                    </>
                  )}
                </span>
                <span className="attachment-card-bar">
                  <span className="attachment-card-name">{card.label}</span>
                </span>
              </div>
              <RemoveButton
                label={t('Remove chosen design')}
                disabled={locked}
                onClick={() => setVisualizeChoice(sessionId, card.choice, false)}
              />
            </div>
          );
        }
        return (
          <div
            key={card.type}
            className="attachment-card visualize-card is-mini"
            data-tooltip={[card.value, card.bar].filter(Boolean).join('\n')}
            data-visualize-card={card.type}
          >
            <div className="attachment-card-file">
              <span className="visualize-card-clip is-mini">
                <span className="visualize-card-kind">
                  <SlidersHorizontal size={12} aria-hidden={true} />
                  {t('Tweaks')}
                </span>
                <span className="visualize-card-value">
                  {card.color ? <span className="visualize-card-swatch" style={{ background: card.color }} /> : null}
                  {card.value}
                </span>
              </span>
              <span className="attachment-card-bar">
                <span className="attachment-card-name">{card.bar}</span>
              </span>
            </div>
            <RemoveButton
              label={t('Remove tweaks')}
              disabled={locked}
              onClick={() => clearVisualizeTweaks(sessionId)}
            />
          </div>
        );
      })}
    </div>
  );
}
