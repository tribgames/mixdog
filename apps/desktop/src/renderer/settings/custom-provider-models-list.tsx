import { X } from 'lucide-react';

import { t } from '../i18n';
import { TextField } from '../ui/fields';
import { Fold, Row } from '../ui/group';
import { Button, IconButton } from '../ui/primitives';

export interface CustomModel {
  id: string;
  name?: string;
  contextWindow?: number;
  maxOutputTokens?: number;
  hidden?: boolean;
  manual?: boolean;
}

/** "Add models manually": the model id field, the provider's models (the
 *  discovered rows, then the manual ids they lack), per-model Edit for a
 *  discovered row and Remove for a manual id, and Refresh models. */
export function CustomProviderModelsList({
  open,
  editable,
  rows,
  models,
  modelDraft,
  disabled,
  onToggle,
  onDraftChange,
  onAdd,
  onEdit,
  onRemove,
  onRefresh,
}: {
  open: boolean;
  /** An existing provider: its discovered rows are listed, editable and refreshable. */
  editable: boolean;
  rows: CustomModel[];
  models: CustomModel[];
  modelDraft: string;
  disabled: boolean;
  onToggle(open: boolean): void;
  onDraftChange(draft: string): void;
  onAdd(): void;
  onEdit(id: string): void;
  onRemove(model: CustomModel): void;
  onRefresh(): void;
}) {
  const listed = editable ? [...rows, ...models.filter((model) => !rows.some((row) => row.id === model.id))] : models;
  return (
    <Fold
      title={t('Add models manually')}
      description={t('Optional. Leave empty to discover models automatically.')}
      open={open}
      onToggle={onToggle}
    >
      <Row title={t('Model ID')} layout="auto">
        <TextField
          width={260}
          value={modelDraft}
          disabled={disabled}
          autoComplete="off"
          onChange={onDraftChange}
          onKeyDown={(event) => {
            if (event.key === 'Enter' && !event.nativeEvent.isComposing) {
              event.preventDefault();
              onAdd();
            }
          }}
        />
        <Button aria-label={t('Add model')} disabled={disabled || !modelDraft.trim()} onClick={onAdd}>
          {t('Add')}
        </Button>
      </Row>
      {listed.map((model) => {
        const explicit = models.find((item) => item.id === model.id);
        return (
          <Row key={model.id} title={model.id} description={model.hidden ? t('Hidden') : undefined} layout="auto">
            {editable && rows.some((row) => row.id === model.id) && (
              <Button
                disabled={disabled}
                aria-label={t('Edit model {{name}}', { name: model.id })}
                onClick={() => onEdit(model.id)}
              >
                {t('Edit')}
              </Button>
            )}
            {explicit && (
              <IconButton
                icon={<X size={16} aria-hidden="true" />}
                label={t('Remove {{name}}', { name: model.id })}
                disabled={disabled}
                onClick={() => onRemove(explicit)}
              />
            )}
          </Row>
        );
      })}
      {editable && (
        <Row title={t('Refresh models')} titleHidden layout="auto">
          <Button disabled={disabled} onClick={onRefresh}>
            {t('Refresh models')}
          </Button>
        </Row>
      )}
    </Fold>
  );
}
