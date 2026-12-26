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
import { Segmented } from '../ui/segments';
import type { PanelContext } from './capability-data';
import { AppearanceChoice } from './appearance-choice';
import { FontsGroup, ThemeFilesGroup } from './appearance-panel';
import './skin-panel.css';
import { ChipButton } from '../ui/chip';
import { Group, Row } from '../ui/group';
import { Button } from '../ui/primitives';
import { Slider } from '../ui/slider';
import { Switch } from '../ui/switch';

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

const percent = (value: number) => `${value}%`;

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
        actions={<Button onClick={resetSkin}>{t('Reset to defaults')}</Button>}
      >
        <AppearanceChoice onPreview={setHover} />
      </Group>
      {active && (
        <Group title={t('Fine tuning')}>
          <Row title={t('Panel color')} description={t('Color of sidebar and message panels.')} layout="auto">
            <Segmented<SkinPlate>
              value={state.plate}
              options={[
                { value: 'light', label: t('Light glass') },
                { value: 'dark', label: t('Dark glass') },
                { value: 'tint', label: t('Picture color') },
              ]}
              onChange={setSkinPlate}
            />
          </Row>
          <Row
            title={t('Outer panels transparency')}
            description={t('Transparency of the frame, sidebar, and side dock.')}
          >
            <Slider value={state.outerTransparency} format={percent} onChange={setSkinOuterTransparency} />
          </Row>
          <Row title={t('Main panel transparency')} description={t('Transparency of the conversation area and cards.')}>
            <Slider value={state.mainTransparency} format={percent} onChange={setSkinMainTransparency} />
          </Row>
          <Row
            title={t('Accent color')}
            description={t('Colors New task, send buttons, and input border.')}
            layout="auto"
          >
            {/* biome-ignore lint/a11y/useSemanticElements: a fieldset's default border and padding would change the swatch row; only the group role is wanted */}
            <div className="skin-swatches" role="group" aria-label={t('Accent color')}>
              <ChipButton pressed={state.accent === null} onChange={() => setSkinAccent(null)}>
                {t('From the picture')}
              </ChipButton>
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
          </Row>
          <Row title={t('Background photo')} layout="auto">
            <Switch checked={state.photo} optimistic={false} onChange={setSkinPhoto} />
          </Row>
        </Group>
      )}
      <ThemeFilesGroup />
      <FontsGroup />
    </>
  );
}
