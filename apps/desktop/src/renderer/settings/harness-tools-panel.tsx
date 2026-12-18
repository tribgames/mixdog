import { useMemo } from 'react';

import { t } from '../i18n';
import { Group, ListEmpty } from './capability-controls';
import type { PanelContext } from './capability-data';
import { HarnessAccordionRow, HarnessPageShell } from './harness-shared';
import { useHarnessController } from './harness-state';
import {
  HARNESS_TOOL_GROUPS,
  type HarnessTool,
  type HarnessToolGroup,
  type InstructionFile,
} from './harness-types';
import './harness-panels-core.css';

function toolGroupTitle(group: HarnessToolGroup): string {
  switch (group) {
    case 'files':
      return t('Files and code');
    case 'execution':
      return t('Execution and tasks');
    case 'agents':
      return t('Agents and conversation');
    case 'extensions':
      return t('Extensions');
    case 'mcp':
      return t('Connected tools · MCP');
    case 'bridge':
      return t('Tool bridge');
    case 'other':
      return t('Other');
  }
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
    case 'load_tool':
      return t('Tool loading');
    case 'call_tool':
      return t('Call tool');
    default:
      return undefined;
  }
}

const TOOL_MARKER_PATTERN = /^[ \t]*<!--[ \t]*tools:[ \t]*([^>]*?)[ \t]*-->[ \t]*$/;
const HTML_COMMENT_PATTERN = /<!--[\s\S]*?-->/g;
const OMIT_DIRECTIVE_PATTERN = /\bomit:/i;
const HEADING_ONLY_PATTERN = /^#{1,6}\s+.*$/;

interface LinkedToolRuleExcerpt {
  fileId: string;
  title: string;
  blocks: string[];
}

function markerTools(line: string): string[] | null {
  const match = TOOL_MARKER_PATTERN.exec(line);
  if (!match) return null;
  return match[1]
    .split(',')
    .map((entry) => entry.trim().toLowerCase())
    .filter(Boolean);
}

function markedBlockEnd(lines: readonly string[], start: number): number {
  const indent = lines[start].search(/\S/);
  if (indent < 0) return start + 1;
  let end = start + 1;
  while (end < lines.length) {
    const line = lines[end];
    const lineIndent = line.search(/\S/);
    if (lineIndent < 0 || TOOL_MARKER_PATTERN.test(line) || lineIndent <= indent) break;
    end += 1;
  }
  return end;
}

function sanitizeExcerptBlock(lines: readonly string[]): string {
  const cleaned = lines
    .map((line) => line.replace(HTML_COMMENT_PATTERN, ''))
    .filter((line) => !OMIT_DIRECTIVE_PATTERN.test(line))
    .join('\n')
    .trim();
  if (!cleaned) return '';
  if (!cleaned.includes('\n') && HEADING_ONLY_PATTERN.test(cleaned)) return '';
  return cleaned;
}

function extractLinkedToolExcerpts(sharedFiles: readonly InstructionFile[]): Map<string, LinkedToolRuleExcerpt[]> {
  const byTool = new Map<string, Map<string, LinkedToolRuleExcerpt>>();
  for (const file of sharedFiles) {
    const lines = file.body.split(/\r?\n/);
    let index = 0;
    while (index < lines.length) {
      const tools = markerTools(lines[index]);
      if (!tools) {
        index += 1;
        continue;
      }
      index += 1;
      if (index >= lines.length) break;
      const end = markedBlockEnd(lines, index);
      const excerpt = sanitizeExcerptBlock(lines.slice(index, end));
      if (excerpt) {
        for (const toolId of new Set(tools)) {
          let perFile = byTool.get(toolId);
          if (!perFile) {
            perFile = new Map();
            byTool.set(toolId, perFile);
          }
          let entry = perFile.get(file.id);
          if (!entry) {
            entry = { fileId: file.id, title: file.label || file.id, blocks: [] };
            perFile.set(file.id, entry);
          }
          entry.blocks.push(excerpt);
        }
      }
      index = end;
    }
  }
  const result = new Map<string, LinkedToolRuleExcerpt[]>();
  for (const [toolId, perFile] of byTool) {
    result.set(toolId, [...perFile.values()]);
  }
  return result;
}

export function HarnessToolsPanel(context: PanelContext) {
  const controller = useHarnessController(context, { loadTools: true });

  const groupedTools = useMemo(() => {
    const byGroup = new Map<HarnessToolGroup, HarnessTool[]>();
    for (const tool of controller.tools) {
      const list = byGroup.get(tool.group);
      if (list) list.push(tool);
      else byGroup.set(tool.group, [tool]);
    }
    return HARNESS_TOOL_GROUPS.flatMap((group) => {
      const items = byGroup.get(group);
      return items?.length ? [{ group, title: toolGroupTitle(group), items }] : [];
    });
  }, [controller.tools]);

  const sharedFiles = controller.filesFor('shared');
  const linkedExcerpts = useMemo(() => extractLinkedToolExcerpts(sharedFiles), [sharedFiles]);

  const canReset =
    controller.meta.disabledTools.length > 0 ||
    controller.meta.disabledBlocks.some((key) => key.startsWith('tools/'));

  return (
    <HarnessPageShell
      category="tools"
      canReset={canReset}
      busy={controller.busy}
      resetTitle={t('Reset {{label}}', { label: t('Tool use') })}
      resetDescription={t('All tools are turned back on.')}
      onReset={async () => {
        await controller.resetCategory('tools');
      }}
      error={controller.error}
      onRetry={() => void controller.reload()}
    >
      {groupedTools.length === 0 ? (
        <Group>
          <ListEmpty
            text={controller.loadingTools || controller.loading ? t('Loading tools…') : t('No tools available.')}
          />
        </Group>
      ) : (
        groupedTools.map(({ group, title, items }) => (
          <Group key={group} title={title}>
            {items.map((tool) => {
              const isWebFetch = tool.id.toLowerCase() === 'web_fetch';
              const excerpts = linkedExcerpts.get(tool.id.toLowerCase()) ?? [];
              const hasDetails = isWebFetch || excerpts.length > 0;
              const localizedTitle = group !== 'mcp' && group !== 'other' ? builtinToolTitle(tool.id) : undefined;
              const badges = tool.featureBlocked ? (
                <span className="settings-status settings-status--warning">{t('Feature off')}</span>
              ) : undefined;
              return (
                <HarnessAccordionRow
                  key={tool.id}
                  title={localizedTitle ?? tool.id}
                  code={localizedTitle ? tool.id : undefined}
                  className={localizedTitle ? 'harness-core-tool-row' : 'harness-core-tool-row harness-core-tool-row--id'}
                  badges={badges}
                  disabled={tool.disabled}
                  collapsible={hasDetails}
                  trailing={tool.automatic ? <span className="harness-badge-muted">{t('Automatic')}</span> : undefined}
                  toggle={
                    tool.automatic
                      ? undefined
                      : {
                          label: localizedTitle ? `${localizedTitle} · ${tool.id}` : tool.id,
                          checked: !tool.disabled,
                          disabled: controller.busy,
                          optimistic: false,
                          onChange: (enabled) => void controller.toggleTool(tool.id, enabled),
                        }
                  }
                >
                  {hasDetails ? (
                    <div className="harness-core-tool-details">
                      {isWebFetch && (
                        <p className="harness-core-tool-note">{t('Also applies to local_fetch and image_fetch')}</p>
                      )}
                      {excerpts.map((source) => (
                        <div key={source.fileId} className="harness-core-tool-source">
                          <p className="harness-core-tool-source-title">{source.title}</p>
                          {source.blocks.map((block, blockIndex) => (
                            // biome-ignore lint/suspicious/noArrayIndexKey: read-only static excerpts from one rule file that never reorder.
                            <p key={blockIndex} className="harness-core-tool-excerpt">
                              {block}
                            </p>
                          ))}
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
