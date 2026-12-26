import { useRef, useState } from 'react';
import { t } from './i18n';
import { type ControlSize, Field } from './ui/field';
import { TextArea } from './ui/fields';
import { Row } from './ui/group';
import { Button } from './ui/primitives';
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
  file,
  value,
  placeholder,
  rows,
  size,
  disabled,
  onChange,
  onReset,
}: {
  label: string;
  /** The file it is kept in. */
  file: string;
  value: string;
  placeholder?: string;
  rows: number;
  size: ControlSize;
  disabled: boolean;
  onChange(next: string): void;
  onReset?(): void;
}) {
  const picker = useRef<HTMLInputElement>(null);
  const [error, setError] = useState('');
  const actions = (
    <>
      {onReset && (
        <Button variant="quiet" size={size} disabled={disabled} onClick={onReset}>
          {t('Reset to default')}
        </Button>
      )}
      <Button variant="quiet" size={size} disabled={disabled} onClick={() => picker.current?.click()}>
        {t('Load file')}
      </Button>
      <input
        ref={picker}
        type="file"
        hidden
        accept={INSTRUCTION_FILE_ACCEPT}
        aria-label={`${label} · ${t('Load file')}`}
        onChange={(event) => {
          const picked = event.currentTarget.files?.[0];
          event.currentTarget.value = '';
          if (!picked) return;
          void takingInput(readInstructionFile(picked)).then((result) => {
            if ('error' in result) setError(result.error);
            else {
              setError('');
              onChange(result.text);
            }
          });
        }}
      />
    </>
  );
  const text = (
    <TextArea
      size={size}
      rows={rows}
      value={value}
      placeholder={placeholder}
      spellCheck={false}
      disabled={disabled}
      onChange={onChange}
    />
  );
  if (size === 'sm') {
    return (
      <Field label={label} note={file} error={error}>
        {text}
        <div className="agent-instruction-actions">{actions}</div>
      </Field>
    );
  }
  return (
    <Row title={label} description={file} layout="wide" side={actions} error={error}>
      {text}
    </Row>
  );
}

/** PERSONA.md and AGENT.md: two lines of a `Group`, or (`sm`) two fields of a side panel. */
export function AgentInstructionEditors({
  persona,
  body,
  disabled,
  bodyDisabled = false,
  mixy = false,
  size = 'md',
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
  size?: ControlSize;
  /** Overrides the AGENT.md placeholder (a built-in agent's own wording). */
  bodyPlaceholder?: string;
  onPersona(next: string): void;
  onBody(next: string): void;
  /** Shown as a reset button beside Load file in the AGENT.md header when set. */
  onResetBody?(): void;
}) {
  return (
    <>
      <InstructionEditor
        label={t('Personality')}
        file="PERSONA.md"
        rows={4}
        size={size}
        value={persona}
        placeholder={t('Describe its tone, how it addresses you, and its personality')}
        disabled={disabled}
        onChange={onPersona}
      />
      <InstructionEditor
        label={t('How it works')}
        file="AGENT.md"
        rows={size === 'sm' ? 8 : 11}
        size={size}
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
    </>
  );
}
