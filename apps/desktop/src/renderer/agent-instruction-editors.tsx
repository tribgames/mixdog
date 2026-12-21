import { useId, useRef, useState } from 'react';
import { ErrorNotice } from './ErrorNotice';
import { t } from './i18n';
import { takingInput } from './unsent-input';

const INSTRUCTION_FILE_MAX_BYTES = 256 * 1024;
const INSTRUCTION_FILE_ACCEPT = '.md,.txt,text/markdown,text/plain';

/** The picked file's text, or a reason it cannot be loaded. */
async function readInstructionFile(file: File): Promise<{ text: string } | { error: string }> {
  if (!/\.(md|txt)$/i.test(file.name) || file.size > INSTRUCTION_FILE_MAX_BYTES) {
    return { error: t('Only .md or .txt files up to 256 KB can be loaded.') };
  }
  return { text: await file.text() };
}

function InstructionEditor({
  label,
  hint,
  value,
  placeholder,
  persona = false,
  disabled,
  ariaLabel,
  onChange,
  onReset,
}: {
  label: string;
  hint: string;
  value: string;
  placeholder?: string;
  persona?: boolean;
  disabled: boolean;
  ariaLabel: string;
  onChange(next: string): void;
  onReset?(): void;
}) {
  const id = useId();
  const picker = useRef<HTMLInputElement>(null);
  const [error, setError] = useState('');
  return (
    <div className="agent-instruction-editor" data-kind={persona ? 'persona' : 'agent'}>
      <div className="agent-instruction-head">
        <label htmlFor={id}>{label}</label>
        <code>{hint}</code>
        {onReset && (
          <button type="button" disabled={disabled} onClick={onReset}>
            {t('Reset to default')}
          </button>
        )}
        <button type="button" disabled={disabled} onClick={() => picker.current?.click()}>
          {t('Load file')}
        </button>
        <input
          ref={picker}
          type="file"
          hidden
          accept={INSTRUCTION_FILE_ACCEPT}
          aria-label={`${label} · ${t('Load file')}`}
          onChange={(event) => {
            const file = event.currentTarget.files?.[0];
            event.currentTarget.value = '';
            if (!file) return;
            void takingInput(readInstructionFile(file)).then((result) => {
              if ('error' in result) setError(result.error);
              else {
                setError('');
                onChange(result.text);
              }
            });
          }}
        />
      </div>
      <textarea
        id={id}
        className={persona ? 'agent-persona-input' : 'agent-create-instructions'}
        value={value}
        placeholder={placeholder}
        spellCheck={false}
        disabled={disabled}
        aria-label={ariaLabel}
        onChange={(event) => onChange(event.currentTarget.value)}
      />
      {error && <ErrorNotice summary={error} />}
    </div>
  );
}

export function AgentInstructionEditors({
  persona,
  body,
  disabled,
  bodyDisabled = false,
  mixy = false,
  bodyPlaceholder,
  onPersona,
  onBody,
  onResetBody,
}: {
  persona: string;
  body: string;
  disabled: boolean;
  bodyDisabled?: boolean;
  /** Mixy: its AGENT.md starts prefilled with the shipped default rules. */
  mixy?: boolean;
  /** Overrides the AGENT.md placeholder (a built-in agent's own wording). */
  bodyPlaceholder?: string;
  onPersona(next: string): void;
  onBody(next: string): void;
  /** Shown as a reset button beside Load file in the AGENT.md header when set. */
  onResetBody?(): void;
}) {
  return (
    <div className="agent-instruction-editors">
      <InstructionEditor
        persona
        label={t('Personality')}
        hint="PERSONA.md"
        ariaLabel="PERSONA.md"
        value={persona}
        placeholder={t('Describe its tone, how it addresses you, and its personality')}
        disabled={disabled}
        onChange={onPersona}
      />
      <InstructionEditor
        label={t('How it works')}
        hint="AGENT.md"
        ariaLabel="AGENT.md"
        value={body}
        placeholder={
          bodyPlaceholder ??
          (mixy
            ? t('Write how the representative bot works.')
            : t(
                'Write what it handles, the rules it keeps, and how it leaves results. Left empty, it is filled from the name and what it does.'
              ))
        }
        disabled={disabled || bodyDisabled}
        onChange={onBody}
        onReset={onResetBody}
      />
    </div>
  );
}
