import { ArrowLeft, ArrowRight, Star } from 'lucide-react';
import { t } from '../i18n';
import { Button } from '../ui/primitives';

function progressBarState(index: number, step: number): string {
  if (index === step) return ' active';
  return index < step ? ' complete' : '';
}

/** The clickable progress bars (one per step) and the "n of m" count. */
export function OnboardingProgress({
  steps,
  step,
  busy,
  onGo,
}: {
  steps: ReadonlyArray<{ id: string; label(): string }>;
  step: number;
  busy: boolean;
  onGo(index: number): void;
}) {
  return (
    <nav aria-label={t('Setup progress')}>
      {steps.map((entry, index) => (
        <button
          key={entry.id}
          type="button"
          title={entry.label()}
          className={`onboarding-progress-bar${progressBarState(index, step)}`}
          aria-label={t('Go to step {{step}}: {{label}}', { step: index + 1, label: entry.label() })}
          aria-current={index === step ? 'step' : undefined}
          disabled={busy}
          onClick={() => onGo(index)}
        />
      ))}
      <span className="onboarding-progress-count">
        {t('Setup: {{current}} of {{total}}', {
          current: step + 1,
          total: steps.length,
        })}
      </span>
    </nav>
  );
}

/** Skip, Back, and Next — or Back, Start, and Star + Start (until already
 *  starred) on the last step. */
export function OnboardingFooter({
  step,
  stepCount,
  busy,
  loading,
  starred,
  onSkip,
  onBack,
  onNext,
  onFinish,
  onStarAndFinish,
}: {
  step: number;
  stepCount: number;
  busy: boolean;
  loading: boolean;
  starred: boolean;
  onSkip(trigger: HTMLButtonElement): void;
  onBack(): void;
  onNext(): void;
  onFinish(): void;
  onStarAndFinish(): void;
}) {
  const isFinal = step === stepCount - 1;
  const starStartLabel = `${t('Star')} + ${t('Start')}`;
  return (
    <footer className={isFinal ? 'onboarding-footer-final' : undefined}>
      {!isFinal && (
        <Button variant="quiet" disabled={busy} onClick={(event) => onSkip(event.currentTarget)}>
          {t('Skip setup')}
        </Button>
      )}
      <div>
        {step > 0 && (
          <Button icon={<ArrowLeft size={14} aria-hidden="true" />} disabled={busy} onClick={onBack}>
            {t('Back')}
          </Button>
        )}
        {!isFinal ? (
          <Button variant="primary" disabled={loading || busy} onClick={onNext}>
            {t('Next')}
            <ArrowRight size={14} aria-hidden="true" />
          </Button>
        ) : (
          <>
            <span className="onboarding-footer-gap" />
            <Button variant={starred ? 'primary' : 'secondary'} disabled={loading || busy} onClick={onFinish}>
              {t('Start')}
            </Button>
            {!starred && (
              <Button
                variant="primary"
                icon={<Star size={14} fill="none" aria-hidden="true" />}
                aria-label={`${starStartLabel} (${t('GitHub')})`}
                disabled={loading || busy}
                onClick={(event) => {
                  // Ignore the follow-up click of a double-click started on the previous step's Next button.
                  if (event.detail > 1) return;
                  onStarAndFinish();
                }}
              >
                {starStartLabel}
              </Button>
            )}
          </>
        )}
      </div>
    </footer>
  );
}
