import { ArrowLeft, ChevronRight } from 'lucide-react';
import { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';

import type { DesktopProjectSummary } from '../../shared/contract';
import { ErrorNotice } from '../ErrorNotice';
import { OpenSelect } from '../OpenSelect';
import { errorMessage } from '../editor-pane-session-errors';
import { t } from '../i18n';
import { registerMobileBack } from '../mobile-back';
import { isImeKey } from '../question-card-keys';
import { copyTextToClipboard } from '../text-format';
import { ActionButton } from './capability-controls';
import { count as formatCount } from './capability-data';
import {
  type HarnessPreviewModelOption,
  type HarnessPreviewProjectOption,
  buildPreviewStages,
  normalizeProjectOptions,
  previewRoleLabel,
  previewTierLabel,
  renderHighlightedPrompt,
} from './harness-shared';
import {
  HARNESS_PREVIEW_ROLES,
  type HarnessPreviewOptions,
  type HarnessPreviewResult,
  type HarnessPreviewRole,
} from './harness-types';

const PART_SEPARATOR = '\n\n---\n\n';
const PROMPT_CATEGORY = 'prompt';
const TOOLS_CATEGORY = 'tools';
const ALL_SUBCATEGORY = 'all';

interface SubcategoryOption {
  value: string;
  label: string;
  groupLabel?: string;
  separatorBefore?: boolean;
}

export interface HarnessSystemPreviewProps {
  fetchPreview: (options?: HarnessPreviewOptions) => Promise<HarnessPreviewResult | null>;
  models?: ReadonlyArray<HarnessPreviewModelOption>;
  projects?: ReadonlyArray<HarnessPreviewProjectOption | DesktopProjectSummary>;
  initialRole?: HarnessPreviewRole;
  onBack: () => void;
}

export function HarnessSystemPreview({
  fetchPreview,
  models,
  projects,
  initialRole = 'lead',
  onBack,
}: HarnessSystemPreviewProps) {
  const optionsId = useId();
  const [optionsOpen, setOptionsOpen] = useState(false);
  const [role, setRole] = useState<HarnessPreviewRole>(initialRole);
  const [selectedModel, setSelectedModel] = useState('');
  const [modelDraft, setModelDraft] = useState('');
  const [appliedModel, setAppliedModel] = useState('');
  const [projectId, setProjectId] = useState('');
  const [category, setCategory] = useState(PROMPT_CATEGORY);
  const [subcategory, setSubcategory] = useState(ALL_SUBCATEGORY);
  const [preview, setPreview] = useState<HarnessPreviewResult | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [copied, setCopied] = useState(false);
  const [manualCopyVisible, setManualCopyVisible] = useState(false);

  const requestSeqRef = useRef(0);
  const mountedRef = useRef(true);
  const onBackRef = useRef(onBack);
  onBackRef.current = onBack;
  const headingRef = useRef<HTMLHeadingElement>(null);
  const fallbackCopyRef = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    mountedRef.current = true;
    headingRef.current?.focus({ preventScroll: true });
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => registerMobileBack(() => onBackRef.current()), []);

  const hasModelOptions = Boolean(models && models.length > 0);
  const scopeDisabled = role === 'bot' || role === 'mixy' || role === 'explorer';
  const resolvedModel = useMemo<{ provider?: string; model?: string }>(() => {
    if (hasModelOptions && models) {
      if (!selectedModel) return {};
      const match = models.find((option) => option.value === selectedModel);
      return {
        ...(match?.provider ? { provider: match.provider } : {}),
        model: match?.model ?? selectedModel,
      };
    }
    return appliedModel ? { model: appliedModel } : {};
  }, [appliedModel, hasModelOptions, models, selectedModel]);

  const roleOptions = useMemo(
    () => HARNESS_PREVIEW_ROLES.map((value) => ({ value, label: previewRoleLabel(value) })),
    []
  );
  const modelOptions = useMemo(
    () => [{ value: '', label: t('Default model') }, ...(models ?? []).map(({ value, label }) => ({ value, label }))],
    [models]
  );
  const projectOptions = useMemo(
    () => [
      { value: '', label: t('Common') },
      ...normalizeProjectOptions(projects).map(({ id, label }) => ({ value: id, label })),
    ],
    [projects]
  );

  const runPreview = useCallback(async () => {
    const seq = ++requestSeqRef.current;
    setLoading(true);
    setError('');
    setCopied(false);
    setManualCopyVisible(false);
    try {
      const result = await fetchPreview({
        role,
        ...(resolvedModel.provider ? { provider: resolvedModel.provider } : {}),
        ...(resolvedModel.model ? { model: resolvedModel.model } : {}),
        ...(!scopeDisabled && projectId ? { projectId } : {}),
      });
      if (!mountedRef.current || seq !== requestSeqRef.current) return;
      setPreview(result);
    } catch (reason) {
      if (!mountedRef.current || seq !== requestSeqRef.current) return;
      setPreview(null);
      setError(errorMessage(reason));
    } finally {
      if (mountedRef.current && seq === requestSeqRef.current) setLoading(false);
    }
  }, [fetchPreview, projectId, resolvedModel.model, resolvedModel.provider, role, scopeDisabled]);

  useEffect(() => {
    void runPreview();
  }, [runPreview]);

  useEffect(() => {
    if (!manualCopyVisible) return;
    fallbackCopyRef.current?.focus();
    fallbackCopyRef.current?.select();
  }, [manualCopyVisible]);

  const stages = useMemo(() => (preview ? buildPreviewStages(preview) : []), [preview]);
  const immediateTools = preview?.tools.immediate ?? [];
  const deferredTools = preview?.tools.deferred ?? [];
  const hasTools = immediateTools.length > 0 || deferredTools.length > 0;

  const categoryOptions = useMemo(() => {
    const options: Array<{ value: string; label: string }> = [{ value: PROMPT_CATEGORY, label: t('System prompt') }];
    for (const stage of stages) options.push({ value: stage.tier, label: previewTierLabel(stage.tier) });
    if (hasTools) options.push({ value: TOOLS_CATEGORY, label: t('Tools') });
    return options;
  }, [hasTools, stages]);

  const activeCategory = categoryOptions.some((option) => option.value === category) ? category : PROMPT_CATEGORY;

  const subcategoryModel = useMemo(() => {
    const options: SubcategoryOption[] = [];
    const texts = new Map<string, string>();
    if (!preview) return { options, texts };

    const add = (option: SubcategoryOption, text: string) => {
      options.push(option);
      texts.set(option.value, text);
    };

    if (activeCategory === TOOLS_CATEGORY) {
      const immediateLabel = t('Provided immediately');
      const deferredLabel = t('Load when needed');
      for (const [index, tool] of immediateTools.entries()) {
        add(
          { value: `tool:${tool.name}`, label: tool.name, ...(index === 0 ? { groupLabel: immediateLabel } : {}) },
          JSON.stringify({ name: tool.name, description: tool.description, inputSchema: tool.inputSchema }, null, 2)
        );
      }
      for (const [index, tool] of deferredTools.entries()) {
        add(
          {
            value: `tool:${tool.name}`,
            label: tool.name,
            ...(index === 0 ? { groupLabel: deferredLabel, separatorBefore: immediateTools.length > 0 } : {}),
          },
          JSON.stringify({ name: tool.name, description: tool.description, inputSchema: tool.inputSchema }, null, 2)
        );
      }
      return { options, texts };
    }

    if (activeCategory === PROMPT_CATEGORY) {
      const fullText = preview.text || stages.flatMap((stage) => stage.entries.map((entry) => entry.content)).join(PART_SEPARATOR);
      add({ value: ALL_SUBCATEGORY, label: t('All') }, fullText);
      for (const stage of stages) {
        add(
          { value: stage.tier, label: previewTierLabel(stage.tier) },
          stage.entries.map((entry) => entry.content).join(PART_SEPARATOR)
        );
      }
      return { options, texts };
    }

    const stage = stages.find((entry) => entry.tier === activeCategory);
    if (stage) {
      add(
        { value: ALL_SUBCATEGORY, label: t('All') },
        stage.entries.map((entry) => entry.content).join(PART_SEPARATOR)
      );
      for (const entry of stage.entries) {
        add({ value: entry.key, label: entry.label || entry.key }, entry.content);
      }
    }
    return { options, texts };
  }, [activeCategory, deferredTools, immediateTools, preview, stages]);

  const activeSubcategory = subcategoryModel.texts.has(subcategory)
    ? subcategory
    : (subcategoryModel.options[0]?.value ?? '');
  const activeText = subcategoryModel.texts.get(activeSubcategory) ?? '';
  const charCount =
    activeCategory === PROMPT_CATEGORY && activeSubcategory === ALL_SUBCATEGORY && preview?.totalChars
      ? preview.totalChars
      : Array.from(activeText).length;
  const empty = !loading && !error && !activeText.trim();

  const handleCopy = async () => {
    if (!activeText) return;
    try {
      await copyTextToClipboard(activeText);
      if (!mountedRef.current) return;
      setManualCopyVisible(false);
      setCopied(true);
    } catch {
      if (!mountedRef.current) return;
      setCopied(false);
      setManualCopyVisible(true);
    }
  };

  return (
    <section className="harness-preview harness-system-preview" aria-label={t('Preview')}>
      <div className="harness-preview-head harness-system-preview-head">
        <button type="button" className="harness-system-preview-back" aria-label={t('Back')} onClick={onBack}>
          <ArrowLeft aria-hidden="true" size={16} />
        </button>
        <h2 ref={headingRef} className="harness-system-preview-title" tabIndex={-1}>
          <button
            type="button"
            className="harness-system-preview-toggle"
            aria-controls={optionsId}
            aria-expanded={optionsOpen}
            title={t('Role, model, and scope')}
            onClick={() => setOptionsOpen((open) => !open)}
          >
            <span>{t('Preview')}</span>
            <ChevronRight aria-hidden="true" size={14} className="harness-chevron" />
          </button>
        </h2>
      </div>
      <div id={optionsId} className="harness-system-preview-options" hidden={!optionsOpen}>
        <OpenSelect
          className="settings-select"
          ariaLabel={t('Preview role')}
          value={role}
          options={roleOptions}
          onChange={(next) => setRole(next as HarnessPreviewRole)}
        />
        {hasModelOptions ? (
          <OpenSelect
            className="settings-select"
            ariaLabel={t('Preview model')}
            value={selectedModel}
            options={modelOptions}
            onChange={setSelectedModel}
          />
        ) : (
          <input
            type="text"
            name="preview-model"
            className="harness-input"
            aria-label={t('Preview model')}
            placeholder={t('Model')}
            value={modelDraft}
            onChange={(event) => setModelDraft(event.currentTarget.value)}
            onBlur={() => setAppliedModel(modelDraft.trim())}
            onKeyDown={(event) => {
              if (event.key === 'Enter' && !isImeKey(event.nativeEvent)) {
                event.preventDefault();
                setAppliedModel(modelDraft.trim());
              }
            }}
          />
        )}
        <OpenSelect
          className="settings-select"
          ariaLabel={t('Preview scope')}
          value={projectId}
          disabled={scopeDisabled}
          options={projectOptions}
          onChange={setProjectId}
        />
      </div>
      <div className="harness-system-preview-bar">
        <div className="harness-system-preview-filters">
          <OpenSelect
            className="settings-select"
            ariaLabel={t('Category')}
            value={activeCategory}
            disabled={loading && !preview}
            options={categoryOptions}
            onChange={(next) => {
              setCategory(next);
              setSubcategory('');
              setCopied(false);
              setManualCopyVisible(false);
            }}
          />
          <OpenSelect
            className="settings-select"
            ariaLabel={t('Subcategory')}
            value={activeSubcategory}
            disabled={(loading && !preview) || subcategoryModel.options.length === 0}
            options={subcategoryModel.options}
            onChange={(next) => {
              setSubcategory(next);
              setCopied(false);
              setManualCopyVisible(false);
            }}
          />
        </div>
        <div className="harness-preview-actions">
          {!error && preview && (
            <p className="harness-preview-meta">{t('{{count}} chars', { count: formatCount(charCount) })}</p>
          )}
          <ActionButton disabled={loading || !activeText} onClick={() => void handleCopy()}>
            {copied ? t('Copied') : t('Copy')}
          </ActionButton>
        </div>
      </div>
      {manualCopyVisible && activeText && (
        <textarea
          ref={fallbackCopyRef}
          className="harness-textarea harness-preview-copy-fallback"
          aria-label={t('Prompt text for manual copy')}
          value={activeText}
          readOnly
        />
      )}
      {loading && !preview && (
        <p className="harness-preview-status" role="status">
          {t('Loading preview…')}
        </p>
      )}
      {error && <ErrorNotice failed={t("Couldn't load preview.")} error={error} onRetry={() => void runPreview()} />}
      {empty && (
        <div className="harness-preview-empty">
          <p>{t('The assembled prompt is empty.')}</p>
          <ActionButton onClick={onBack}>{t('Back to editing')}</ActionButton>
        </div>
      )}
      {!empty && !error && Boolean(activeText) && (
        <pre className="harness-preview-code harness-system-preview-code">{renderHighlightedPrompt(activeText)}</pre>
      )}
    </section>
  );
}