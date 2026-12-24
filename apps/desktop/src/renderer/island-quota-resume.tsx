import { type ReactNode, useEffect, useState } from 'react';
import { t } from './i18n';
import { IslandPanelFoot } from './IslandPanelFoot';
import { usePhoneSurfaceMarked } from './mobile-surface';
import { MxIcon } from './MxIcon';
import { quotaRemainingLabel, quotaResetLabel } from './quota-continue';

/** A quota-stopped turn that resumes by itself at the reset time. */
export type ComposerIslandQuotaResume = {
  /** Model the turn resumes in, display name. */
  model: string;
  /** Epoch ms of the resume. */
  resetAt: number;
  /** Drop the reservation; the session stays stopped. */
  onCancel(): void;
};

function QuotaPanelFrame({
  label,
  icon,
  title,
  note,
  children,
}: {
  label: string;
  icon: 'warning' | 'clock';
  title: string;
  note: string;
  children: ReactNode;
}) {
  return (
    <section className="composer-island-panel composer-island-quota" aria-label={label}>
      <div className="composer-island-pbody">
        <p className="composer-island-ptitle">
          <MxIcon name={icon} size={16} />
          {title}
        </p>
        <p className="composer-island-pnote">{note}</p>
      </div>
      <IslandPanelFoot className="composer-island-pfoot" end={children} />
    </section>
  );
}

/** Time left until `resetAt`, refreshed once a minute; '' without a reset. */
export function useQuotaRemaining(resetAt: number | null): string {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (resetAt === null) return undefined;
    setNow(Date.now());
    const timer = window.setInterval(() => setNow(Date.now()), 60_000);
    return () => window.clearInterval(timer);
  }, [resetAt]);
  return resetAt === null ? '' : quotaRemainingLabel(resetAt, now);
}

/** A narrow island keeps the time of the sentence, on a PC with what it is the time of (composer-island-layout.ts); its
 *  name keeps the whole of it, whatever the width shows. */
export function ResumeSegment({
  resume,
  expanded,
  onClick,
}: {
  resume: ComposerIslandQuotaResume;
  expanded: boolean;
  onClick(): void;
}) {
  const time = quotaResetLabel(resume.resetAt);
  const text = t('Resumes in {{model}} at {{time}}', { model: resume.model, time });
  const remaining = useQuotaRemaining(resume.resetAt);
  const phone = usePhoneSurfaceMarked();
  return (
    <button
      type="button"
      className="composer-island-seg composer-island-seg-warning composer-island-seg-resume"
      aria-expanded={expanded}
      aria-label={remaining ? `${text}, ${remaining}` : text}
      title={text}
      onClick={onClick}
    >
      <MxIcon name="clock" size={16} />
      <span className="composer-island-seg-text">{text}</span>
      <span className="composer-island-seg-time">{phone ? time : t('Resumes at {{time}}', { time })}</span>
      <span className="composer-island-seg-sub">{remaining}</span>
    </button>
  );
}

export function ResumePanel({ resume }: { resume: ComposerIslandQuotaResume }) {
  const time = quotaResetLabel(resume.resetAt);
  return (
    <QuotaPanelFrame
      label={t('Waiting to resume')}
      icon="clock"
      title={t('Resumes automatically at {{time}} in {{model}}', { time, model: resume.model })}
      note={t('{{remaining}} left. The reservation is kept even if you close and reopen the app.', {
        remaining: quotaRemainingLabel(resume.resetAt),
      })}
    >
      <button type="button" className="composer-island-button" onClick={resume.onCancel}>
        {t('Cancel resume')}
      </button>
    </QuotaPanelFrame>
  );
}
