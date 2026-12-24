import { ArrowLeft } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import { emptyStateHost } from '../empty-state-host';
import { ErrorNotice } from '../ErrorNotice';
import { errorMessage } from '../editor-pane-session-errors';
import { t } from '../i18n';
import { registerMobileBack } from '../mobile-back';
import { copyTextToClipboard } from '../text-format';
import { ActionButton } from './capability-controls';
import { count as formatCount } from './capability-data';
import { buildPreviewStages, renderHighlightedPrompt } from './harness-shared';
import type { HarnessPreviewOptions, HarnessPreviewResult, HarnessPreviewTool } from './harness-types';

const PART_SEPARATOR = '\n\n---\n\n';

function toolSection(heading: string, tools: ReadonlyArray<HarnessPreviewTool>): string {
  const bodies = tools.map((tool) =>
    JSON.stringify({ name: tool.name, description: tool.description, inputSchema: tool.inputSchema }, null, 2)
  );
  return `# ${heading}\n\n${bodies.join('\n\n')}`;
}

export interface HarnessSystemPreviewProps {
  fetchPreview: (options?: HarnessPreviewOptions) => Promise<HarnessPreviewResult | null>;
  onBack: () => void;
}

export function HarnessSystemPreview({ fetchPreview, onBack }: HarnessSystemPreviewProps) {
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

  const runPreview = useCallback(async () => {
    const seq = ++requestSeqRef.current;
    setLoading(true);
    setError('');
    setCopied(false);
    setManualCopyVisible(false);
    try {
      const result = await fetchPreview({ role: 'lead' });
      if (!mountedRef.current || seq !== requestSeqRef.current) return;
      setPreview(result);
    } catch (reason) {
      if (!mountedRef.current || seq !== requestSeqRef.current) return;
      setPreview(null);
      setError(errorMessage(reason));
    } finally {
      if (mountedRef.current && seq === requestSeqRef.current) setLoading(false);
    }
  }, [fetchPreview]);

  useEffect(() => {
    void runPreview();
  }, [runPreview]);

  useEffect(() => {
    if (!manualCopyVisible) return;
    fallbackCopyRef.current?.focus();
    fallbackCopyRef.current?.select();
  }, [manualCopyVisible]);

  const stages = useMemo(() => (preview ? buildPreviewStages(preview) : []), [preview]);
  const activeText = useMemo(() => {
    if (!preview) return '';
    const parts = [
      preview.text || stages.flatMap((stage) => stage.entries.map((entry) => entry.content)).join(PART_SEPARATOR),
    ];
    if (preview.tools.immediate.length > 0) parts.push(toolSection(t('Provided immediately'), preview.tools.immediate));
    if (preview.tools.deferred.length > 0) parts.push(toolSection(t('Load when needed'), preview.tools.deferred));
    return parts.filter((part) => part.trim()).join(PART_SEPARATOR);
  }, [preview, stages]);
  const charCount = Array.from(activeText).length;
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
          {t('Preview')}
        </h2>
      </div>
      <div className="harness-system-preview-bar">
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
        <p className="harness-preview-status mx-empty-state" ref={emptyStateHost} role="status">
          {t('Loading preview…')}
        </p>
      )}
      {error && (
        <ErrorNotice failed={t("Couldn't load preview.")} error={error} onRetry={() => void runPreview()} alone />
      )}
      {empty && (
        <div className="mx-empty-state" ref={emptyStateHost}>
          <div className="harness-preview-empty">
            <p>{t('The assembled prompt is empty.')}</p>
            <ActionButton onClick={onBack}>{t('Back to editing')}</ActionButton>
          </div>
        </div>
      )}
      {!empty && !error && Boolean(activeText) && (
        <pre className="harness-preview-code harness-system-preview-code">{renderHighlightedPrompt(activeText)}</pre>
      )}
    </section>
  );
}
