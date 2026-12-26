// Name/value pair rows shared by the MCP server editor and the custom
// provider's HTTP headers, and the row <-> record helpers.
import { t } from '../i18n';
import { record } from '../record-utils';
import { Entries, Entry } from '../ui/entries';
import { TextField } from '../ui/fields';
import { WordedError } from '../worded-error';

export type PairRow = { key: string; value: string };

export function pairRows(value: unknown): PairRow[] {
  return Object.entries(record(value)).map(([key, entry]) => ({ key, value: String(entry ?? '') }));
}

/** The rows as a record; blank rows are skipped, a value without a key or a repeated key throws. */
export function pairRecord(values: PairRow[], field: string): Record<string, string> {
  const result: Record<string, string> = {};
  for (const row of values) {
    const key = row.key.trim();
    const value = row.value;
    if (!key && !value.trim()) continue;
    if (!key) throw new WordedError(t('{{field}} contains a value without a key.', { field }));
    if (Object.hasOwn(result, key)) {
      throw new WordedError(t('{{field}} contains duplicate key "{{key}}".', { field, key }));
    }
    result[key] = value;
  }
  return result;
}

/** The editable rows (one empty row when there are none) and the add button. */
export function PairRows({
  values,
  keyPlaceholder,
  valuePlaceholder,
  busy,
  onChange,
  removeLabel,
  invalid,
}: {
  values: PairRow[];
  keyPlaceholder: string;
  valuePlaceholder: string;
  busy: boolean;
  onChange(values: PairRow[]): void;
  /** The remove button's accessible name; default "Remove". */
  removeLabel?(row: PairRow): string;
  /** Marks the row's name input invalid. */
  invalid?(row: PairRow): boolean;
}) {
  const visible = values.length ? values : [{ key: '', value: '' }];
  const edit = (index: number, field: keyof PairRow, text: string) =>
    onChange(visible.map((entry, rowIndex) => (rowIndex === index ? { ...entry, [field]: text } : { ...entry })));
  return (
    <Entries
      addLabel={t('Add')}
      disabled={busy}
      onAdd={() =>
        onChange([
          ...visible.filter((row, index) => row.key || row.value || index < values.length),
          { key: '', value: '' },
        ])
      }
    >
      {visible.map((row, index) => (
        <Entry
          // biome-ignore lint/suspicious/noArrayIndexKey: rows are key/value pairs edited by position and never reorder.
          key={index}
          removeLabel={removeLabel ? removeLabel(row) : t('Remove')}
          disabled={busy || (!row.key && !row.value && values.length === 0)}
          onRemove={() => onChange(visible.filter((_, rowIndex) => rowIndex !== index))}
        >
          <TextField
            label={keyPlaceholder}
            value={row.key}
            placeholder={keyPlaceholder}
            disabled={busy}
            spellCheck={false}
            invalid={invalid?.(row) ? true : undefined}
            onChange={(value) => edit(index, 'key', value)}
          />
          <TextField
            label={valuePlaceholder}
            value={row.value}
            placeholder={valuePlaceholder}
            disabled={busy}
            spellCheck={false}
            onChange={(value) => edit(index, 'value', value)}
          />
        </Entry>
      ))}
    </Entries>
  );
}
