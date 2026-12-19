import { ArrowDown, ArrowUp } from 'lucide-react';
import { useMemo, useRef, useState } from 'react';

import { t } from '../i18n';
import { OpenSelect } from '../OpenSelect';
import { Group, ListEmpty } from './capability-controls';
import type { PanelContext } from './capability-data';
import { HarnessAccordionRow, HarnessPageShell } from './harness-shared';
import { useHarnessController } from './harness-state';
import { sharedRuleTitle } from './harness-system-panel';
import {
  defaultToolLoading,
  effectiveToolLoading,
  HARNESS_TOOL_CLASSES,
  HARNESS_TOOL_GROUPS,
  type HarnessTool,
  type HarnessToolClass,
  type HarnessToolLoading,
  hasClassToolLoading,
  type InstructionFile,
  isToolDisabled,
  isToolDisabledForClass,
} from './harness-types';
import './harness-panels-core.css';

const LOADING_SECTIONS: readonly HarnessToolLoading[] = ['eager', 'deferred'];

function toolClassLabel(toolClass: HarnessToolClass): string {
  switch (toolClass) {
    case 'lead':
      return t('Leads');
    case 'bot':
      return t('Bots');
    case 'agent':
      return t('Agents');
    case 'readonlyAgent':
      return t('Read-only agents');
  }
}

function loadingSectionTitle(loading: HarnessToolLoading): string {
  return loading === 'eager' ? t('Default') : t('Deferred');
}

function builtinToolTitle(id: string): string | undefined {
  switch (id.toLowerCase()) {
    case 'find':
      return t('Find path');
    case 'grep':
      return t('Content search');
    case 'glob':
      return t('Pattern search');
    case 'list':
      return t('Folder list');
    case 'read':
      return t('Read file');
    case 'code_graph':
      return t('Code structure analysis');
    case 'explore':
      return t('Code exploration');
    case 'apply_patch':
      return t('Apply patch · GPT');
    case 'edit':
      return t('Edit · other models');
    case 'shell':
      return t('Execute command');
    case 'task':
      return t('Background task');
    case 'todo':
      return t('Task plan');
    case 'goal':
      return t('Goal management');
    case 'skill':
      return t('Skill');
    case 'setup':
      return t('Settings management');
    case 'agent':
      return t('Sub-agents');
    case 'session':
      return t('Session management');
    case 'ask_user':
      return t('Ask user');
    case 'handoff_user':
      return t('Hand off control to user');
    case 'react':
      return t('Message reaction · bots only');
    case 'memory':
      return t('Save memory');
    case 'recall':
      return t('History recall');
    case 'web_search':
      return t('Web search');
    case 'web_fetch':
      return t('Read web page');
    case 'worktree':
      return t('Worktree');
    case 'browser':
      return t('Browser automation');
    case 'browser_devtools':
      return t('Developer tools');
    case 'computer':
      return t('Computer action');
    case 'terminal':
      return t('Terminal');
    case 'office':
      return t('Document work');
    case 'media':
      return t('Images and video');
    case 'tidy':
      return t('Tidy code');
    case 'visualize':
      return t('Visualize');
    default:
      return undefined;
  }
}

const HTML_COMMENT_PATTERN = /<!--[\s\S]*?-->/g;
const OMIT_DIRECTIVE_PATTERN = /\bomit:/i;
const HEADING_PATTERN = /^#{1,6}\s+/;

interface LinkedToolRuleExcerpt {
  fileId: string;
  title: string;
  text: string;
}

function ruleExcerpt(body: string): string {
  return body
    .split(/\r?\n/)
    .filter((line) => !HEADING_PATTERN.test(line) && !OMIT_DIRECTIVE_PATTERN.test(line))
    .map((line) => line.replace(HTML_COMMENT_PATTERN, ''))
    .join('\n')
    .trim();
}

function linkedToolExcerpts(sharedFiles: readonly InstructionFile[]): Map<string, LinkedToolRuleExcerpt[]> {
  const byTool = new Map<string, LinkedToolRuleExcerpt[]>();
  for (const file of sharedFiles) {
    if (!file.tools?.length) continue;
    const text = ruleExcerpt(file.body);
    if (!text) continue;
    for (const tool of new Set(file.tools.map((name) => name.toLowerCase()))) {
      const entry = { fileId: file.id, title: sharedRuleTitle(file), text };
      const list = byTool.get(tool);
      if (list) list.push(entry);
      else byTool.set(tool, [entry]);
    }
  }
  return byTool;
}

export function HarnessToolsPanel(context: PanelContext) {
  const controller = useHarnessController(context, { loadTools: true });
  const [toolClass, setToolClass] = useState<HarnessToolClass>('lead');
  const movedToolRef = useRef<string | null>(null);
  const classLabel = toolClassLabel(toolClass);
  const classOptions = HARNESS_TOOL_CLASSES.map((value) => ({ value, label: toolClassLabel(value) }));
  const meta = controller.meta;
  const classHasOwnList =
    meta.classDisabledTools[toolClass] !== undefined || hasClassToolLoading(meta, controller.tools, toolClass);

  // Tools without a loading for the class (automatic, or fixed off for it) sit in neither section.
  const sections = useMemo(() => {
    const groupRank = (tool: HarnessTool) => HARNESS_TOOL_GROUPS.indexOf(tool.group);
    const ordered = [...controller.tools].sort((left, right) => groupRank(left) - groupRank(right));
    return LOADING_SECTIONS.flatMap((loading) => {
      const items = ordered.filter((tool) => effectiveToolLoading(meta, tool, toolClass) === loading);
      return items.length ? [{ loading, items }] : [];
    });
  }, [controller.tools, meta, toolClass]);

  const sharedFiles = controller.filesFor('shared');
  const linkedExcerpts = useMemo(() => linkedToolExcerpts(sharedFiles), [sharedFiles]);

  const canReset =
    meta.disabledTools.length > 0 ||
    Object.keys(meta.classDisabledTools).length > 0 ||
    hasClassToolLoading(meta, controller.tools) ||
    meta.disabledBlocks.some((key) => key.startsWith('tools/'));

  return (
    <HarnessPageShell
      category="tools"
      className="harness-core-tools-page"
      canReset={canReset}
      busy={controller.busy}
      resetTitle={t('Reset {{label}}', { label: t('Tool use') })}
      resetDescription={t('All tools are turned back on and loading returns to the defaults.')}
      onReset={async () => {
        await controller.resetCategory('tools');
      }}
      error={controller.error}
      onRetry={() => void controller.reload()}
      note={t('Changes apply to new conversations.')}
      leadingActions={
        <>
          <OpenSelect
            className="settings-select"
            ariaLabel={t('Session type')}
            value={toolClass}
            options={classOptions}
            onChange={(next) => {
              const picked = HARNESS_TOOL_CLASSES.find((value) => value === next);
              if (picked) setToolClass(picked);
            }}
          />
          {classHasOwnList && (
            <button
              type="button"
              className="settings-action"
              aria-label={t('Reset {{label}}', { label: classLabel })}
              disabled={controller.busy}
              onClick={() => void controller.resetClassTools(toolClass)}
            >
              {t('Reset')}
            </button>
          )}
        </>
      }
    >
      {sections.length === 0 ? (
        <Group>
          <ListEmpty
            loading={controller.loadingTools || controller.loading}
            text={controller.loadingTools || controller.loading ? t('Loading tools…') : t('No tools available.')}
          />
        </Group>
      ) : (
        sections.map(({ loading, items }) => (
          <Group key={loading} title={loadingSectionTitle(loading)}>
            {items.map((tool) => {
              const isWebFetch = tool.id.toLowerCase() === 'web_fetch';
              const excerpts = linkedExcerpts.get(tool.id.toLowerCase()) ?? [];
              const hasDetails = isWebFetch || excerpts.length > 0;
              const localizedTitle =
                tool.group !== 'mcp' && tool.group !== 'other' ? builtinToolTitle(tool.id) : undefined;
              const locked = tool.featureBlocked;
              const disabled = isToolDisabledForClass(meta, toolClass, tool.id);
              const changed =
                !locked &&
                (disabled !== isToolDisabled(meta, tool.id) || loading !== defaultToolLoading(tool, toolClass));
              const checked = locked ? false : !disabled;
              const controlsDisabled = controller.busy || controller.loadingTools || Boolean(controller.toolsError);
              const badges =
                locked || changed ? (
                  <>
                    {locked && <span className="settings-status settings-status--warning">{t('Feature off')}</span>}
                    {changed && (
                      <span className="settings-status harness-core-tool-changed">
                        <i aria-hidden="true" />
                        {t('Changed')}
                      </span>
                    )}
                  </>
                ) : undefined;
              const toolLabel = localizedTitle ? `${localizedTitle} · ${tool.id}` : tool.id;
              const target: HarnessToolLoading = loading === 'eager' ? 'deferred' : 'eager';
              const moveText = target === 'deferred' ? t('Move to Deferred') : t('Move to Default');
              const MoveIcon = target === 'deferred' ? ArrowDown : ArrowUp;
              return (
                <HarnessAccordionRow
                  key={tool.id}
                  title={localizedTitle ?? tool.id}
                  code={localizedTitle ? tool.id : undefined}
                  className={
                    localizedTitle ? 'harness-core-tool-row' : 'harness-core-tool-row harness-core-tool-row--id'
                  }
                  badges={badges}
                  disabled={locked || disabled}
                  collapsible={hasDetails}
                  toggle={{
                    label: `${classLabel} · ${toolLabel}`,
                    checked,
                    disabled: controlsDisabled || locked,
                    hideInactive: locked,
                    optimistic: false,
                    accessory: (
                      <button
                        type="button"
                        className="mx-icon-button harness-core-tool-move"
                        aria-label={`${toolLabel} · ${moveText}`}
                        data-tooltip={moveText}
                        disabled={controlsDisabled || locked || disabled}
                        ref={(node) => {
                          if (node && !node.disabled && movedToolRef.current === tool.id) {
                            movedToolRef.current = null;
                            node.focus();
                          }
                        }}
                        onClick={() => {
                          movedToolRef.current = tool.id;
                          void controller.setClassToolLoading(toolClass, tool.id, target);
                        }}
                      >
                        <MoveIcon aria-hidden="true" size={16} strokeWidth={1.5} />
                      </button>
                    ),
                    onChange: (enabled) => void controller.toggleClassTool(toolClass, tool.id, enabled),
                  }}
                >
                  {hasDetails ? (
                    <div className="harness-core-tool-details">
                      {isWebFetch && (
                        <p className="harness-core-tool-note">{t('Also applies to local_fetch and image_fetch')}</p>
                      )}
                      {excerpts.map((source) => (
                        <div key={source.fileId} className="harness-core-tool-source">
                          <p className="harness-core-tool-source-title">{source.title}</p>
                          <p className="harness-core-tool-excerpt">{source.text}</p>
                        </div>
                      ))}
                    </div>
                  ) : undefined}
                </HarnessAccordionRow>
              );
            })}
          </Group>
        ))
      )}
    </HarnessPageShell>
  );
}
