import { type CSSProperties, useState, useSyncExternalStore } from 'react';
import {
  currentSkinTheme,
  defaultSkinPlate,
  getCustomSkinImage,
  getSkinAccent,
  getSkinId,
  getSkinPhoto,
  getSkinPlate,
  getSkinMainTransparency,
  getSkinOuterTransparency,
  resetSkin,
  setSkinAccent,
  setSkinPhoto,
  setSkinPlate,
  setSkinMainTransparency,
  setSkinOuterTransparency,
  skinVars,
  subscribeSkin,
  type SkinId,
  type SkinPlate,
} from '../desktop-skin';
import { subscribeUserTheme, userThemeBubble } from '../appearance/user-theme';
import { t } from '../i18n';
import { ACCENT_SWATCHES } from '../skin-manifest';
import { ActionButton, CompactSwitch, Group } from './capability-controls';
import type { PanelContext } from './capability-data';
import { AppearanceChoice } from './appearance-choice';
import { FontsGroup, SkinRow, ThemeFilesGroup } from './appearance-panel';
import './skin-panel.css';

/** One bundle of everything the skin page shows, so one subscription re-renders it. */
function useSkinState() {
  const read = () =>
    [
      getSkinId(),
      getSkinOuterTransparency(),
      getSkinMainTransparency(),
      getSkinPlate(),
      getSkinAccent() ?? '',
      getSkinPhoto(),
      getCustomSkinImage() ?? '',
    ].join('|');
  useSyncExternalStore(subscribeSkin, read, read);
  return {
    skin: getSkinId(),
    outerTransparency: getSkinOuterTransparency(),
    mainTransparency: getSkinMainTransparency(),
    plate: getSkinPlate(),
    accent: getSkinAccent(),
    photo: getSkinPhoto(),
    customImage: getCustomSkinImage(),
  };
}

function SkinPreview({
  id,
  previewing,
  state,
}: {
  id: SkinId;
  previewing: boolean;
  state: ReturnType<typeof useSkinState>;
}) {
  // A previewed skin shows with its own default plate: choosing it would too.
  const plate: SkinPlate = previewing ? defaultSkinPlate(id) : state.plate;
  const theme = currentSkinTheme();
  const bubble = useSyncExternalStore(
    subscribeUserTheme,
    () => userThemeBubble(theme),
    () => userThemeBubble(theme)
  );
  const vars = skinVars(
    id,
    {
      outerTransparency: state.outerTransparency,
      mainTransparency: state.mainTransparency,
      plate,
      accent: state.accent,
    },
    theme
  );
  // No skin: the bubble the transcript shows under the theme, not the active skin's.
  const style = id === 'none' ? { ...vars, '--mx-user-bubble': bubble } : vars;
  return (
    <div
      className="skin-preview"
      role="img"
      aria-label={t('Skin preview')}
      style={style as CSSProperties}
      data-photo={state.photo && id !== 'none' ? 'on' : 'off'}
      data-skin-preview={id}
    >
      {previewing && <span className="skin-preview-tag">{t('Previewing')}</span>}
      <div className="skin-preview-side">
        <div className="skin-preview-new">＋ {t('New task')}</div>
        <div className="skin-preview-item" data-on="true">
          {t('Sessions')}
        </div>
        <div className="skin-preview-item" />
        <div className="skin-preview-item" />
      </div>
      <div className="skin-preview-main">
        <div className="skin-preview-bubble" />
        <div className="skin-preview-bubble" data-me="true" />
        <div className="skin-preview-composer">
          <span />
          <span className="skin-preview-send">↑</span>
        </div>
      </div>
    </div>
  );
}

/** A row of pressed/unpressed buttons. `onPreview` gets the hovered or focused
 *  option, then null when the pointer or focus leaves it. */
export function Segmented<T extends string>({
  label,
  value,
  options,
  disabled,
  onChange,
  onPreview,
}: {
  label: string;
  value: T;
  options: ReadonlyArray<{ value: T; label: string }>;
  disabled?: boolean;
  onChange(value: T): void;
  onPreview?(value: T | null): void;
}) {
  return (
    // biome-ignore lint/a11y/useSemanticElements: a fieldset's default border and padding would change the segmented control; only the group role is wanted
    <div className="skin-seg" role="group" aria-label={label}>
      {options.map((option) => (
        <button
          type="button"
          key={option.value}
          aria-pressed={option.value === value}
          data-value={option.value}
          disabled={disabled}
          onClick={() => onChange(option.value)}
          onPointerEnter={onPreview && (() => onPreview(option.value))}
          onPointerLeave={onPreview && (() => onPreview(null))}
          onFocus={onPreview && (() => onPreview(option.value))}
          onBlur={onPreview && (() => onPreview(null))}
        >
          {option.label}
        </button>
      ))}
    </div>
  );
}

function TransparencySlider({
  label,
  value,
  onChange,
}: {
  label: string;
  value: number;
  onChange(value: number): void;
}) {
  return (
    <div className="skin-slider">
      <input
        type="range"
        min={0}
        max={100}
        step={1}
        value={value}
        aria-label={label}
        aria-valuetext={`${value}%`}
        onChange={(event) => onChange(Number(event.currentTarget.value))}
      />
      <output className="skin-slider-value">{value}%</output>
    </div>
  );
}

export function SkinPanel(_props: Partial<PanelContext>) {
  const state = useSkinState();
  const [hover, setHover] = useState<string | null>(null);
  const previewId = hover ?? state.skin;
  const previewing = hover !== null && hover !== state.skin;

  const active = state.skin !== 'none';

  return (
    <>
      <SkinPreview id={previewId} previewing={previewing} state={state} />
      <Group
        title={t('Appearance')}
        description={t('Saved on this device only. Other devices keep their own skin.')}
        actions={<ActionButton onClick={resetSkin}>{t('Reset to defaults')}</ActionButton>}
      >
        <AppearanceChoice onPreview={setHover} />
      </Group>
      {active && (
        <Group title={t('Fine tuning')}>
          <SkinRow
            title={t('Panel color')}
            description={t('Color of sidebar and message panels.')}
          >
            <Segmented<SkinPlate>
              label={t('Panel color')}
              value={state.plate}
              options={[
                { value: 'light', label: t('Light glass') },
                { value: 'dark', label: t('Dark glass') },
                { value: 'tint', label: t('Picture color') },
              ]}
              onChange={setSkinPlate}
            />
          </SkinRow>
          <SkinRow
            title={t('Outer panels transparency')}
            description={t('Transparency of the frame, sidebar, and side dock.')}
          >
            <TransparencySlider
              label={t('Outer panels transparency')}
              value={state.outerTransparency}
              onChange={setSkinOuterTransparency}
            />
          </SkinRow>
          <SkinRow
            title={t('Main panel transparency')}
            description={t('Transparency of the conversation area and cards.')}
          >
            <TransparencySlider
              label={t('Main panel transparency')}
              value={state.mainTransparency}
              onChange={setSkinMainTransparency}
            />
          </SkinRow>
          <SkinRow
            title={t('Accent color')}
            description={t('Colors New task, send buttons, and input border.')}
          >
            {/* biome-ignore lint/a11y/useSemanticElements: a fieldset's default border and padding would change the swatch row; only the group role is wanted */}
            <div className="skin-swatches" role="group" aria-label={t('Accent color')}>
              <button
                type="button"
                className="skin-swatch-auto"
                aria-pressed={state.accent === null}
                onClick={() => setSkinAccent(null)}
              >
                {t('From the picture')}
              </button>
              {ACCENT_SWATCHES.map((swatch) => (
                <button
                  type="button"
                  key={swatch.color}
                  className="skin-swatch"
                  style={{ background: swatch.color }}
                  aria-label={t(swatch.label)}
                  aria-pressed={state.accent === swatch.color}
                  data-color={swatch.color}
                  onClick={() => setSkinAccent(swatch.color)}
                />
              ))}
            </div>
          </SkinRow>
          <SkinRow title={t('Background photo')} description={t('Turn off to keep the colors and hide the picture.')}>
            <CompactSwitch
              label={t('Background photo')}
              checked={state.photo}
              optimistic={false}
              onChange={setSkinPhoto}
            />
          </SkinRow>
        </Group>
      )}
      <ThemeFilesGroup />
      <FontsGroup />
    </>
  );
}
