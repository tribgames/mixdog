import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import { t } from '../i18n';
import { Group } from './capability-controls';
import type { PanelContext } from './capability-data';
import { HarnessAccordionRow, HarnessMarkdownEditor, HarnessPageShell } from './harness-shared';
import { type HarnessController, useHarnessController } from './harness-state';
import type { InstructionFile } from './harness-types';
import { InstructionBadges } from './instruction-editor';
import './harness-panels-flow-roles.css';

const ROLE_GROUPS = [
  { title: () => t('Lead and bots'), ids: ['lead'] },
  { title: () => t('Sub-agents'), ids: ['agent'] },
] as const;

// InstructionBadges narrows group to legacy tabs; it only reads modified and problem.
function toBadgeFile(file: InstructionFile) {
  return { ...file, group: 'delegation' as const };
}

function roleFileTitle(item: InstructionFile): string {
  switch (item.id) {
    case 'lead':
      return item.label === 'Lead' || !item.label ? t('Common rules') : item.label;
    case 'agent':
      return item.label === 'Agent' || !item.label ? t('Common rules') : item.label;
    default:
      return item.label || item.id;
  }
}

function RoleInstructionRow({ item, controller }: { item: InstructionFile; controller: HarnessController }) {
  const title = roleFileTitle(item);
  const disabled = controller.isBlockDisabled('role', item.id);
  const [expanded, setExpanded] = useState(false);
  const [body, setBody] = useState(item.body);
  const [base, setBase] = useState(() => ({ body: item.body, revision: item.revision }));

  const mountedRef = useRef(true);
  const itemRef = useRef(item);
  itemRef.current = item;
  const syncAfterRef = useRef<InstructionFile | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const adopt = useCallback((next: InstructionFile) => {
    setBody(next.body);
    setBase({ body: next.body, revision: next.revision });
  }, []);

  const syncWithLatest = useCallback(
    (before: InstructionFile) => {
      if (itemRef.current !== before) {
        syncAfterRef.current = null;
        adopt(itemRef.current);
      } else {
        syncAfterRef.current = before;
      }
    },
    [adopt]
  );

  useEffect(() => {
    if (syncAfterRef.current) {
      if (item === syncAfterRef.current) return;
      syncAfterRef.current = null;
      adopt(item);
      return;
    }
    if (item.revision === base.revision && item.body === base.body) return;
    if (!expanded || body.trim() === base.body.trim()) adopt(item);
  }, [adopt, base.body, base.revision, body, expanded, item]);
  const handleExpandedChange = (next: boolean) => {
    syncAfterRef.current = null;
    if (next) adopt(itemRef.current);
    setExpanded(next);
  };

  const handleSave = async () => {
    const before = itemRef.current;
    const outcome = await controller.saveInstruction({
      group: 'role',
      id: item.id,
      body,
      expectedRevision: base.revision || undefined,
    });
    if (!mountedRef.current) return;
    if (outcome.ok && outcome.value) {
      syncAfterRef.current = null;
      adopt(outcome.value);
    } else if (!outcome.ok && outcome.conflict) {
      syncWithLatest(before);
    }
  };

  const handleReset = async () => {
    const before = itemRef.current;
    const outcome = await controller.resetInstruction('role', item.id, base.revision || undefined);
    if (!mountedRef.current) return;
    if (outcome.ok && outcome.value) {
      syncAfterRef.current = null;
      adopt(outcome.value);
    } else if (!outcome.ok && outcome.conflict) {
      syncWithLatest(before);
    }
  };

  return (
    <HarnessAccordionRow
      title={title}
      badges={<InstructionBadges file={toBadgeFile(item)} />}
      disabled={disabled}
      expanded={expanded}
      onExpandedChange={handleExpandedChange}
      toggle={{
        checked: !disabled,
        disabled: controller.busy,
        optimistic: false,
        onChange: (enabled) => void controller.toggleBlock('role', item.id, enabled),
      }}
    >
      <HarnessMarkdownEditor
        name={`role-body-${item.id}`}
        ariaLabel={t('{{name}} instructions', { name: title })}
        value={body}
        onChange={setBody}
        dirty={body.trim() !== base.body.trim()}
        valid={Boolean(body.trim())}
        busy={controller.busy}
        onSave={handleSave}
        onCancel={() => {
          syncAfterRef.current = null;
          setExpanded(false);
        }}
        onReset={handleReset}
        canReset={item.userOverride}
        resetTitle={t('Reset to default?')}
        resetDescription={t('{{name}} instructions return to the built-in text. Your edits are removed.', {
          name: title,
        })}
      />
    </HarnessAccordionRow>
  );
}

export function HarnessRolesPanel(context: PanelContext) {
  const controller = useHarnessController(context);
  const [resetNonce, setResetNonce] = useState(0);

  const groups = useMemo(
    () =>
      ROLE_GROUPS.map(({ title, ids }) => ({
        title: title(),
        files: ids.map((id) => controller.fileFor('role', id)).filter((file): file is InstructionFile => Boolean(file)),
      })).filter(({ files }) => files.length > 0),
    [controller]
  );

  const roleFiles = controller.filesFor('role');
  const canReset =
    roleFiles.some((file) => file.userOverride || controller.isBlockDisabled('role', file.id)) ||
    (controller.meta.order.role?.length ?? 0) > 0;

  const handleResetCategory = useCallback(async () => {
    const result = await controller.resetCategory('roles');
    if (result) setResetNonce((value) => value + 1);
  }, [controller]);

  return (
    <HarnessPageShell
      category="roles"
      canReset={canReset}
      busy={controller.busy}
      onReset={handleResetCategory}
      error={controller.error}
      onRetry={() => void controller.reload()}
    >
      {groups.map(({ title, files }) => (
        <Group key={title} title={title}>
          {files.map((item) => (
            <RoleInstructionRow key={`role:${item.id}:${resetNonce}`} item={item} controller={controller} />
          ))}
        </Group>
      ))}
    </HarnessPageShell>
  );
}
