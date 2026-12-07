// Settings → Display → Composer: the composer style row and its live preview,
// built like Settings → Theme's: hovering or focusing a style changes only the
// preview; pressing it applies the style.
import { useState, useSyncExternalStore } from 'react';
import {
  getComposerStyle,
  setComposerStyle,
  subscribeComposerStyle,
  type ComposerStyle,
} from '../composer-style-preference';
import { readoutVariants, usageReadoutParts } from '../composer-usage-readout';
import { t } from '../i18n';
import { Group } from './capability-controls';
import type { PanelContext } from './capability-data';
import { Segmented } from './skin-panel';
import './composer-style-preview.css';

// Sample figures: the preview shows the layout, not this device's usage
// (27.4M tokens, 87 tok/s, a 98.1% cache hit).
const SAMPLE_TOTALS = {
  input: 518_700,
  cacheRead: 26_781_300,
  cacheWrite: 0,
  output: 100_000,
  speedOutputTokens: 87_000,
  speedMs: 1_000_000,
};

/** The usage readout in the composer's own words, or (`icons`) its narrow
 *  icon form, which a phone's line takes beside the route label. */
function UsageSample({ icons = false }: { icons?: boolean }) {
  const [worded, iconForm] = readoutVariants(usageReadoutParts(SAMPLE_TOTALS));
  return (
    <span className="csp-usage">
      {(icons ? iconForm : worded).map((item) => {
        const Icon = item.icon === 'dot' ? null : item.icon;
        return (
          <span key={item.label} className="csp-usage-item">
            {Icon && <Icon size={9} aria-hidden="true" />}
            {item.text}
            {item.separator && <span className="csp-usage-sep">·</span>}
          </span>
        );
      })}
    </span>
  );
}

// The built-in workflow's own name, which the composer shows untranslated.
const BUILTIN_WORKFLOW = 'Default';

function RouteSample() {
  return (
    <span className="csp-route">
      <svg viewBox="0 0 16 16" width="10" height="10" aria-hidden="true">
        <g fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round">
          <circle cx="8" cy="3.5" r="1.8" />
          <circle cx="3.5" cy="12.5" r="1.8" />
          <circle cx="12.5" cy="12.5" r="1.8" />
          <path d="M8 5.3v2.7M8 8L4.6 10.9M8 8l3.4 2.9" />
        </g>
      </svg>
      <span className="csp-workflow">{BUILTIN_WORKFLOW} · </span>
      {t('Swarm')}
    </span>
  );
}

function ModelSample() {
  return (
    <span className="csp-model">
      {t('Model')} <span className="csp-effort">High</span>
      <svg viewBox="0 0 16 16" width="8" height="8" aria-hidden="true">
        <path d="M4 6l4 4 4-4" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
      </svg>
    </span>
  );
}

/** The two-row card: the typing band (empty in a conversation), then +, the
 *  model and send. */
function CardSample() {
  return (
    <div className="csp-card">
      <div className="csp-band" />
      <div className="csp-row">
        <span className="csp-plus">＋</span>
        <ModelSample />
        <span className="csp-gauge" />
        <span className="csp-actions">
          <span className="csp-send">↑</span>
        </span>
      </div>
    </div>
  );
}

function ComposerStylePreview({ style }: { style: ComposerStyle }) {
  const route = style === 'detail';
  const simple = style === 'simple';
  return (
    <div className="csp" role="img" aria-label={t('Composer style preview')} data-style={style}>
      <div className="csp-frame">
        <span className="csp-caption">PC</span>
        <div className="csp-pc">
          <div className="csp-bubble" data-me="true" />
          <div className="csp-bubble" />
          <div className="csp-bar">
            <span className="csp-plus">＋</span>
            <span className="csp-input" />
            <span className="csp-send">↑</span>
          </div>
          <div className="csp-line">
            {!simple && <UsageSample />}
            <span className="csp-controls">
              {route && <RouteSample />}
              {route && <span className="csp-divider" />}
              <ModelSample />
              <span className="csp-gauge" />
            </span>
          </div>
        </div>
      </div>
      <div className="csp-frame">
        <span className="csp-caption">{t('Phone')}</span>
        <div className="csp-phone">
          <div className="csp-bubble" data-me="true" />
          <div className="csp-bubble" />
          <CardSample />
          {/* Simple's phone card has no line, but keeps its room: the previewed
              style must never change the preview's height, or the style control
              below it would move out from under a hovering pointer. */}
          <div className="csp-under" data-centred={route ? undefined : ''} data-spacer={simple ? '' : undefined}>
            {!simple && <UsageSample icons={route} />}
            {route && <RouteSample />}
          </div>
        </div>
      </div>
    </div>
  );
}

/** The Composer group: the preview, then the style row. Saved on this device. */
export function ComposerStyleGroup({ pending }: Pick<PanelContext, 'pending'>) {
  const style = useSyncExternalStore<ComposerStyle>(subscribeComposerStyle, getComposerStyle, () => 'detail');
  const [hover, setHover] = useState<ComposerStyle | null>(null);
  return (
    <Group title={t('Composer')}>
      <ComposerStylePreview style={hover ?? style} />
      <div className="mixdog-settings__row">
        <div className="mixdog-settings__copy">
          <span className="mixdog-settings__row-title">{t('Composer style')}</span>
          <span className="mixdog-settings__row-desc">{t('Choose how many controls appear in the composer.')}</span>
        </div>
        <div className="settings-row-control">
          <Segmented<ComposerStyle>
            label={t('Composer style')}
            value={style}
            disabled={Boolean(pending)}
            options={[
              { value: 'simple', label: t('Simple') },
              { value: 'basic', label: t('Normal') },
              { value: 'detail', label: t('Detailed') },
            ]}
            onChange={setComposerStyle}
            onPreview={setHover}
          />
        </div>
      </div>
    </Group>
  );
}
