import { CircleCheck, CircleDashed, CircleMinus, CircleOff, CircleX, TriangleAlert } from 'lucide-react';
import { t } from './i18n';
import { record } from './record-utils';
import { resolveDesktopSlashCommand, type SettingsSection } from './slash-commands';
import { emptyStateHost } from './empty-state-host';
import { requestBuiltInFeature } from './settings/built-in-feature-request';
import { DialogFoot } from './ui/dialog';
import { Button } from './ui/primitives';

/** The core's verdicts: `absent` is a part the subsystem needs that is missing, `notApplicable` a subsystem that is not set
 * up, `notChecked` a check that did not look. */
type DoctorLevel = 'ok' | 'warn' | 'fail' | 'absent' | 'notApplicable' | 'notChecked';

/** What a row's verdict rests on: configuration it read, the running system it asked, or nothing (it did not run). */
type DoctorEvidence = 'config' | 'live' | 'none';

/** One clause of a check as the core states it: its English text, which is the catalog key, and its slots' values. */
interface DoctorPhrase {
  text: string;
  args: Record<string, string>;
}

interface DoctorCheck {
  id: string;
  label: string;
  level: DoctorLevel;
  /** `null` when the row names none (an older core's). */
  evidence: DoctorEvidence | null;
  detail: string;
  /** The detail's clauses; a core that sends none has only the English detail. */
  phrases: DoctorPhrase[];
  command: string;
  hint: string;
  hintPhrase: DoctorPhrase | null;
}

function doctorPhrase(value: unknown): DoctorPhrase | null {
  const source = record(value);
  if (typeof source.text !== 'string' || !source.text) return null;
  const args = Object.entries(record(source.args)).filter(
    (entry): entry is [string, string] => typeof entry[1] === 'string'
  );
  return { text: source.text, args: Object.fromEntries(args) };
}

const phraseText = (phrase: DoctorPhrase) => t(phrase.text, phrase.args);

interface DoctorReport {
  busy: boolean;
  checks: DoctorCheck[];
  summary: Record<DoctorLevel, number>;
}

/** Problems first, then what was not looked at, then what does not apply, then what is fine. */
const LEVELS: readonly DoctorLevel[] = ['fail', 'absent', 'warn', 'notChecked', 'notApplicable', 'ok'];

/** A level this surface does not know is a warning, never ok. */
function doctorLevel(value: unknown): DoctorLevel {
  return LEVELS.find((level) => level === value) ?? 'warn';
}

function doctorEvidence(value: unknown): DoctorEvidence | null {
  return value === 'config' || value === 'live' || value === 'none' ? value : null;
}

/** The runtime's runDoctor result: { busy } or { summary, checks }. Anything
 * else (an older runtime's text report, a failed read) is not a report. */
function doctorReport(value: unknown): DoctorReport | null {
  const source = record(value);
  const summary = Object.fromEntries(LEVELS.map((level) => [level, 0])) as Record<DoctorLevel, number>;
  if (source.busy === true) return { busy: true, checks: [], summary };
  if (!Array.isArray(source.checks)) return null;
  const checks = source.checks
    .map(record)
    .filter((entry) => typeof entry.id === 'string' && entry.id)
    .map((entry): DoctorCheck => {
      const fix = record(entry.fix);
      const level = doctorLevel(entry.level);
      summary[level] += 1;
      return {
        id: String(entry.id),
        label: String(entry.label || entry.id),
        level,
        evidence: doctorEvidence(entry.evidence),
        detail: String(entry.detail || ''),
        phrases: (Array.isArray(entry.phrases) ? entry.phrases : []).flatMap((phrase) => doctorPhrase(phrase) ?? []),
        command: typeof fix.command === 'string' ? fix.command : '',
        hint: typeof fix.hint === 'string' ? fix.hint : '',
        hintPhrase: doctorPhrase(fix.hintPhrase),
      };
    })
    // The runtime's order is kept within each level.
    .sort((a, b) => LEVELS.indexOf(a.level) - LEVELS.indexOf(b.level));
  return { busy: false, checks, summary };
}

/** The counts beside the verdict: ok, warnings and failures always, the other states when a row has them. */
const COUNTED: readonly DoctorLevel[] = ['ok', 'warn', 'fail', 'absent', 'notChecked', 'notApplicable'];
const ALWAYS_COUNTED: readonly DoctorLevel[] = ['ok', 'warn', 'fail'];

/** The verdict of the whole run: a failure, else anything missing or warned about, else a check that did not look. */
function overallLevel(summary: Record<DoctorLevel, number>): DoctorLevel {
  if (summary.fail) return 'fail';
  if (summary.absent || summary.warn) return 'warn';
  if (summary.notChecked) return 'notChecked';
  return 'ok';
}

function checkLabel(check: DoctorCheck): string {
  switch (check.id) {
    case 'mixdog':
      return t('Mixdog');
    case 'node':
      return t('Node.js');
    case 'providers':
      return t('Providers');
    case 'mcp':
      return t('MCP');
    case 'memory':
      return t('Memory');
    case 'localProvider':
      return t('Local Provider');
    case 'builtins':
      return t('Built-ins');
    case 'git':
      return t('Git');
    case 'office':
      return t('Office');
    case 'tidy':
      return t('Tidy');
    case 'browser':
      return t('Browser Use');
    case 'computer':
      return t('Computer Use');
    case 'voice':
      return t('Voice transcription');
    case 'automation':
      return t('Automations');
    case 'skills':
      return t('Skills');
    case 'plugins':
      return t('Plugins');
    case 'hooks':
      return t('Hooks');
    case 'data':
      return t('Data folder');
    case 'config':
      return t('Config file');
    case 'logs':
      return t('Logs');
    case 'sessionLog':
      return t('Session log');
    default:
      return check.label;
  }
}

function LevelIcon({ level, size = 16 }: { level: DoctorLevel; size?: number }) {
  if (level === 'fail') return <CircleX size={size} aria-hidden="true" />;
  if (level === 'warn') return <TriangleAlert size={size} aria-hidden="true" />;
  if (level === 'absent') return <CircleOff size={size} aria-hidden="true" />;
  if (level === 'notApplicable') return <CircleMinus size={size} aria-hidden="true" />;
  if (level === 'notChecked') return <CircleDashed size={size} aria-hidden="true" />;
  return <CircleCheck size={size} aria-hidden="true" />;
}

function levelName(level: DoctorLevel): string {
  switch (level) {
    case 'fail':
      return t('Failed');
    case 'warn':
      return t('Warning');
    case 'absent':
      return t('Missing');
    case 'notApplicable':
      return t('Not applicable');
    case 'notChecked':
      return t('Not checked');
    default:
      return t('Passing');
  }
}

function evidenceName(evidence: DoctorEvidence): string {
  if (evidence === 'config') return t('Read from configuration');
  if (evidence === 'live') return t('Live probe');
  return t('Not run');
}

/** The settings page a check's fix command opens on the desktop, if any. */
function fixSection(check: DoctorCheck): SettingsSection | null {
  if (!check.command.startsWith('/')) return null;
  // The core's command names the terminal's provider list; the local model controls are a built-in of the Extensions page.
  if (check.id === 'localProvider') return 'plugins';
  return resolveDesktopSlashCommand(check.command.slice(1))?.settingsRow ?? null;
}

/**
 * /doctor — one card: the overall verdict and per-level counts on top, then
 * one row per check (problems first) with the settings page that fixes it.
 */
export function DoctorBody({
  value,
  running,
  onRerun,
  onOpenSettings,
}: {
  value: unknown;
  running: boolean;
  onRerun: () => void;
  onOpenSettings?: (section: SettingsSection) => void;
}) {
  const report = doctorReport(value);
  const overall: DoctorLevel = report ? overallLevel(report.summary) : 'ok';
  let headline = t('Everything looks healthy');
  if (overall === 'fail') headline = t('Problems found');
  else if (overall === 'warn') headline = t('Some checks need attention');
  else if (overall === 'notChecked') headline = t('Some checks were not run');

  return (
    <div className="doctor-surface">
      {!report && (
        <p className="doctor-surface-note mx-empty-state" ref={emptyStateHost}>
          {t('No data available.')}
        </p>
      )}
      {report?.busy && (
        <p className="doctor-surface-note mx-empty-state" ref={emptyStateHost} role="status">
          {t('Another command is running. Try again when it finishes.')}
        </p>
      )}
      {report && !report.busy && (
        <>
          <div className="doctor-surface-summary" data-level={overall}>
            <LevelIcon level={overall} size={20} />
            <strong>{headline}</strong>
            <span className="doctor-surface-counts">
              {COUNTED.filter((level) => ALWAYS_COUNTED.includes(level) || report.summary[level] > 0).map((level) => (
                <span key={level} data-level={level} title={levelName(level)}>
                  <LevelIcon level={level} size={14} />
                  {report.summary[level]}
                </span>
              ))}
            </span>
          </div>
          <ul className="doctor-surface-list">
            {report.checks.map((check) => {
              const section = fixSection(check);
              const hint =
                (check.hintPhrase ? phraseText(check.hintPhrase) : check.hint) || (!section && check.command) || '';
              const detail = check.phrases.length ? check.phrases.map(phraseText).join(' · ') : check.detail;
              return (
                <li
                  key={check.id}
                  className="doctor-check"
                  data-level={check.level}
                  data-evidence={check.evidence ?? undefined}
                >
                  <LevelIcon level={check.level} />
                  <div className="doctor-check-text">
                    <span className="doctor-check-label">{checkLabel(check)}</span>
                    <span className="doctor-check-detail">{detail}</span>
                    <span className="doctor-check-evidence">
                      {check.evidence
                        ? `${levelName(check.level)} · ${evidenceName(check.evidence)}`
                        : levelName(check.level)}
                    </span>
                    {hint && <span className="doctor-check-hint">{hint}</span>}
                  </div>
                  {section && onOpenSettings && (
                    <button
                      type="button"
                      className="doctor-check-fix"
                      onClick={() => {
                        if (check.id === 'localProvider') requestBuiltInFeature('localProvider');
                        onOpenSettings(section);
                      }}
                    >
                      {t('Open')}
                    </button>
                  )}
                </li>
              );
            })}
          </ul>
        </>
      )}
      <DialogFoot>
        <Button variant="primary" disabled={running} onClick={onRerun}>
          {running ? t('Checking…') : t('Run diagnostics again')}
        </Button>
      </DialogFoot>
    </div>
  );
}
