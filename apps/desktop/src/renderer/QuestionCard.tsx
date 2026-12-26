import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type MutableRefObject,
} from 'react';
import { ErrorNotice } from './ErrorNotice';
import { HeightSeat } from './transcript-height-motion';
import { t } from './i18n';
import { usePhoneSurfaceMarked } from './mobile-surface';
import { bindQuestionKeys } from './approval-focus';
import { focusCardWhenIdle, isImeKey, isTypingTarget } from './question-card-keys';
import { getQuestionConfirm } from './question-confirm-preference';
import { readerKeyFocus } from './own-scroll-writes';
import { useSurfaceActive } from './surface-activity';
import {
  buildAnswers,
  emptyDraft,
  initQuestionState,
  primaryAction,
  type Question,
  type QuestionAction,
  type QuestionDraft,
  type QuestionAnswer,
  questionDraftAnswered,
  questionReducer,
  type QuestionState,
} from './question-card-logic';
import { useConversationReleaseHold } from './conversation-release';
import { useUnsentInput } from './use-unsent-input';

type QuestionDecision = { approved: boolean; reason?: string; answers?: QuestionAnswer[] };

interface CardKeyContext {
  live: MutableRefObject<{
    advance(): void;
    choose(option: number): void;
    close(): unknown;
    questions: Question[];
  }>;
  stateRef: MutableRefObject<QuestionState>;
  rowRefs: MutableRefObject<Array<HTMLElement | null>>;
  inputRef: MutableRefObject<HTMLInputElement | null>;
  apply(action: QuestionAction): void;
}

const NUMBER_PICK = /^[1-9]$/;

/** The card's keyboard shortcuts: Esc, Enter, number picks, arrows and Space. */
function routeCardKey(event: globalThis.KeyboardEvent, { live, stateRef, rowRefs, inputRef, apply }: CardKeyContext) {
  const { advance: advanceCard, choose: chooseOption, close: closeCard, questions: all } = live.current;
  const { index: at, multi: multiFlags } = stateRef.current;
  const target = event.target;
  if (isTypingTarget(target)) return;
  // Option rows are buttons too, but Enter on them confirms the question
  // (Space or a click toggles); only other buttons keep native Enter.
  const onOption = target instanceof HTMLElement && target.classList.contains('question-option');
  const onButton = target instanceof HTMLButtonElement && !onOption;
  const optionCount = all[at].options.length;
  const multiSelect = multiFlags[at];
  const total = all.length;
  const handled = () => {
    event.preventDefault();
    event.stopPropagation();
  };
  if (event.key === 'Escape') {
    handled();
    void closeCard();
  } else if (event.key === 'Enter') {
    if (onButton) return;
    handled();
    advanceCard();
  } else if (NUMBER_PICK.test(event.key)) {
    const number = Number(event.key);
    if (number <= optionCount) {
      handled();
      chooseOption(number - 1);
    } else if (number === optionCount + 1) {
      handled();
      readerKeyFocus(inputRef.current);
    }
  } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
    handled();
    const active = rowRefs.current.indexOf(document.activeElement as HTMLElement | null);
    const step = event.key === 'ArrowDown' ? 1 : -1;
    const entry = step > 0 ? 0 : optionCount;
    const next = active < 0 ? entry : Math.min(optionCount, Math.max(0, active + step));
    readerKeyFocus(rowRefs.current[next]);
  } else if (event.key === ' ' && multiSelect && !onButton) {
    const active = rowRefs.current.indexOf(document.activeElement as HTMLElement | null);
    if (active >= 0 && active < optionCount) {
      handled();
      apply({ type: 'pick', option: active });
    }
  } else if ((event.key === 'ArrowLeft' || event.key === 'ArrowRight') && total > 1) {
    handled();
    apply({ type: 'step', delta: event.key === 'ArrowRight' ? 1 : -1 });
  }
}

/** The pending ask_user question, shown in the transcript where its call sits. */
export function QuestionCard({
  questions,
  resolve,
  draftsRef,
  agentMode = false,
}: {
  questions: Question[];
  /** Agent mode: the card narrows to the bubble column (question-card-keys.ts). */
  agentMode?: boolean;
  /** Kept current with the card's drafts so the composer can send them along with a reply. */
  draftsRef?: MutableRefObject<QuestionDraft[]>;
  /** true/false: recorded or refused (another device answered first; the card
   *  stays disabled until the approval leaves the snapshot). */
  resolve: (decision: QuestionDecision) => Promise<unknown>;
}) {
  // A remounted card (its row moved, the list re-keyed) resumes from the
  // parent's drafts, which belong to this approval alone.
  const [state, setState] = useState<QuestionState>(() => {
    const fresh = initQuestionState(questions);
    const kept = draftsRef?.current;
    return kept?.length === fresh.drafts.length ? { ...fresh, drafts: kept } : fresh;
  });
  // The ref is advanced with the same transition as the state, so a second
  // click or key before React re-renders still builds on the first one.
  const stateRef = useRef(state);
  // Enter / ← are keyboard hints; a touch-only phone has the buttons instead.
  const phone = usePhoneSurfaceMarked();
  if (draftsRef) draftsRef.current = stateRef.current.drafts;
  // Picks or a typed answer not sent yet keep the conversation: every card
  // answers for itself, a handed-off session's card included.
  const answered = () => stateRef.current.drafts.some(questionDraftAnswered);
  useConversationReleaseHold(answered);
  useUnsentInput(answered);
  const apply = useCallback(
    (action: QuestionAction) => {
      stateRef.current = questionReducer(stateRef.current, action);
      if (draftsRef) draftsRef.current = stateRef.current.drafts;
      setState(stateRef.current);
    },
    [draftsRef]
  );
  const { drafts, index } = state;
  const [resolving, setResolving] = useState(false);
  const [error, setError] = useState('');
  const resolvingRef = useRef(false);
  const composingRef = useRef(false);
  const cardRef = useRef<HTMLElement | null>(null);
  const rowRefs = useRef<Array<HTMLElement | null>>([]);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const question = questions[index];
  const draft = drafts[index] ?? emptyDraft();
  const multi = question.multi_select === true;
  const total = questions.length;

  const decide = useCallback(
    async (decision: QuestionDecision) => {
      if (resolvingRef.current) return;
      resolvingRef.current = true;
      setError('');
      setResolving(true);
      try {
        const accepted = await resolve(decision);
        if (accepted === 'unconfirmed') {
          resolvingRef.current = false;
          setResolving(false);
          return;
        }
        if (typeof accepted === 'boolean') return;
        setError(t('This decision could not be saved. Please try again.'));
      } catch (reason) {
        const detail = reason instanceof Error ? reason.message : String(reason || '');
        setError(
          detail
            ? t('This decision could not be saved: {{detail}}', { detail })
            : t('This decision could not be saved. Please try again.')
        );
      }
      resolvingRef.current = false;
      setResolving(false);
    },
    [resolve]
  );
  const close = useCallback(() => decide({ approved: false, reason: 'dismissed by user' }), [decide]);
  const advance = () => {
    const { drafts: current, index: at } = stateRef.current;
    const action = primaryAction(current, at);
    if (action === 'close') return void close();
    if (action === 'send') return void decide({ approved: true, answers: buildAnswers(questions, current) });
    apply({ type: 'step', delta: 1 });
  };
  // A single-select pick with no typed text is the whole answer: move on,
  // unless this device asks for an explicit Next/Send first.
  const choose = (option: number) => {
    apply({ type: 'pick', option });
    if (getQuestionConfirm()) return;
    const { drafts: current, index: at, multi: multiFlags } = stateRef.current;
    const draftNow = current[at];
    if (!multiFlags[at] && !draftNow.text.trim() && draftNow.selected.includes(option)) advance();
  };

  const live = useRef({ advance, choose, close, questions });
  live.current = { advance, choose, close, questions };
  const focusRow = (row: number) => readerKeyFocus(rowRefs.current[row]);
  // The card takes focus when nothing else holds it, so the shortcuts work at
  // once; a user already typing in the composer keeps typing there (sending
  // from it closes the question).
  useEffect(() => {
    if (cardRef.current) focusCardWhenIdle(cardRef.current);
  }, []);
  // A card in a retained or parked conversation answers no key: it would
  // otherwise outrank the shown conversation's card in the same pane.
  const surfaceActive = useSurfaceActive();
  useEffect(() => {
    const card = cardRef.current;
    if (!card || !surfaceActive) return;
    return bindQuestionKeys(card, NUMBER_PICK, (event) =>
      routeCardKey(event, { live, stateRef, rowRefs, inputRef, apply })
    );
  }, [apply, surfaceActive]);

  const moveFromInput = (event: ReactKeyboardEvent<HTMLInputElement>) => {
    if (composingRef.current || isImeKey(event.nativeEvent)) return;
    const optionCount = question.options.length;
    if (event.key === 'Enter') {
      event.preventDefault();
      advance();
    } else if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      void close();
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      focusRow(optionCount - 1);
    }
  };

  const typed = draft.text.trim().length > 0;
  const primary = primaryAction(drafts, index);
  const primaryLabel = {
    skip: t('Skip'),
    next: t('Next'),
    send: t('Send'),
    close: t('Close'),
  }[primary];
  const meta = [total > 1 ? `${index + 1}/${total}` : '', multi ? t('Multiple') : ''].filter(Boolean).join(' · ');
  const hint = [
    draft.selected.length > 0 ? t('{{count}} selected', { count: draft.selected.length }) : '',
    phone ? '' : `Enter ${primaryLabel}`,
    !phone && index > 0 ? `← ${t('Previous question')}` : '',
  ]
    .filter(Boolean)
    .join(' · ');

  return (
    // biome-ignore lint/a11y/useSemanticElements: an <article> must keep its tag; role="group" names the question region
    <article
      ref={cardRef}
      tabIndex={-1}
      className="question-card"
      role="group"
      aria-label={t('Agent question')}
      data-multi={multi || undefined}
      data-agent-mode={agentMode || undefined}
      data-asking={!resolving || undefined}
    >
      <div className="question-head">
        <span className="question-icon" aria-hidden="true">
          ?
        </span>
        <span className="question-title">
          {question.header && <strong>{question.header}</strong>}
          {meta && <span className="question-meta">{meta}</span>}
        </span>
        <button type="button" className="question-close" aria-label={t('Close question')} onClick={() => void close()}>
          ✕
        </button>
      </div>
      {/* Another question of the card, or an error coming or going, eases the card to its height. */}
      <HeightSeat motionKey={`${index}|${error ? 'error' : ''}`}>
        <div className="question-text">{question.question}</div>
        {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: the role is group or radiogroup, both of which take aria-label */}
        <div className="question-options" role={multi ? 'group' : 'radiogroup'} aria-label={t('Options')}>
          {question.options.map((option, i) => {
            const on = draft.selected.includes(i);
            return (
              // biome-ignore lint/a11y/useAriaPropsSupportedByRole: the role is checkbox or radio, both of which take aria-checked
              <button
                // biome-ignore lint/suspicious/noArrayIndexKey: options are positional and never reorder
                key={i}
                ref={(node) => {
                  rowRefs.current[i] = node;
                }}
                type="button"
                className="question-option"
                role={multi ? 'checkbox' : 'radio'}
                aria-checked={on}
                data-selected={on || undefined}
                disabled={resolving}
                onClick={() => choose(i)}
              >
                <span className="question-box" data-kind={multi ? 'check' : 'radio'} aria-hidden="true">
                  {multi && on ? '✓' : ''}
                </span>
                <span className="question-option-text">
                  <span className="question-option-label">
                    {option.label}
                    {question.recommended === i && <span className="question-rec">{t('Recommended')}</span>}
                  </span>
                  {option.description && <span className="question-option-desc">{option.description}</span>}
                </span>
                {i < 9 && <span className="question-key">{i + 1}</span>}
              </button>
            );
          })}
        </div>
        <label className="question-other" data-typed={typed || undefined}>
          <input
            ref={(node) => {
              inputRef.current = node;
              rowRefs.current[question.options.length] = node;
            }}
            type="text"
            value={draft.text}
            maxLength={4000}
            disabled={resolving}
            placeholder={t('Type your own answer')}
            aria-label={t('Type your own answer')}
            autoComplete="off"
            spellCheck={false}
            onChange={(event) => apply({ type: 'text', value: event.target.value })}
            onCompositionStart={() => {
              composingRef.current = true;
            }}
            onCompositionEnd={() => {
              composingRef.current = false;
            }}
            onBlur={() => {
              composingRef.current = false;
            }}
            onKeyDown={moveFromInput}
          />
        </label>
        {error && <ErrorNotice summary={error} />}
      </HeightSeat>
      <div className="question-foot">
        <span className="question-hint">{hint}</span>
        {index > 0 && (
          <button
            type="button"
            className="turn-changes-action question-btn"
            data-action="previous"
            disabled={resolving}
            onClick={() => apply({ type: 'step', delta: -1 })}
          >
            {t('Previous')}
          </button>
        )}
        <button
          type="button"
          className={`${primary === 'send' || primary === 'next' ? 'turn-changes-view' : 'turn-changes-action'} question-btn`}
          data-primary
          data-action={primary}
          disabled={resolving}
          onClick={advance}
        >
          {primaryLabel}
        </button>
      </div>
    </article>
  );
}
