import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import i18n from './i18n.ts';
import { SUPPORTED_UI_LANGUAGES } from '../shared/ui-language.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { localizeDreaminaCreditLimitError } from './error-notice-copy.ts';
import { errorSummary } from './ErrorNotice.tsx';
import { studioNoticeText } from './studio-composer-notice.tsx';
import { StudioGallery } from './studio-gallery.tsx';

const CREDIT_LIMIT_SAMPLES = [
  'This promotion costs more than the limit of 100 credits per generation. Nothing was spent. Raise the limit in Extensions → Connectors → Dreamina.',
  'This promotion costs up to 455 credits, above the limit of 100 credits per generation. Nothing was spent. Raise the limit in Extensions → Connectors → Dreamina.',
  'This rework costs more than the limit of 100 credits per generation. Nothing was spent. Raise the limit in Extensions → Connectors → Dreamina.',
  'This rework costs up to 220 credits, above the limit of 100 credits per generation. Nothing was spent. Raise the limit in Extensions → Connectors → Dreamina.',
  'This generation costs more than the limit of 100 credits per generation. Nothing was spent. Raise the limit in Extensions → Connectors → Dreamina.',
  'This generation costs up to 150 credits, above the limit of 100 credits per generation. Nothing was spent. Raise the limit in Extensions → Connectors → Dreamina.',
  'This transparent generation costs up to 100 credits plus background removal, which leaves no room under the limit of 100 credits per generation. Nothing was spent. Raise the limit in Extensions → Connectors → Dreamina.',
];

const galleryProps = (pending, overrides = {}) => ({
  assetUrl: () => '',
  balance: null,
  boards: [],
  openBoard: null,
  onMoveToBoard() {},
  onNewBoard() {},
  makeVideoState: () => ({ enabled: true, reason: '' }),
  onMakeVideo() {},
  onCopyPrompt() {},
  onOpenFolder() {},
  onSelectFrom() {},
  checkedIds: new Set(),
  cleanup: null,
  durations: {},
  eagerThumbnailCount: 2,
  failedThumbs: {},
  gridMotionReady: true,
  gridRef: { current: null },
  gridWidth: 700,
  hasAvailableLane: true,
  hoverId: '',
  kind: pending.kind,
  kindCounts: { [pending.kind]: 0 },
  kindsOffered: ['image', 'video', 'audio'],
  layoutSections: [
    {
      id: 'today',
      label: 'Today',
      rows: [[{ asset: pending, width: 320, height: 180 }]],
    },
  ],
  loading: false,
  localTransport: true,
  mediaForeground: true,
  narrowPane: false,
  pendingJobs: [pending],
  resultsRef: { current: null },
  rowHeight: 180,
  selectedId: '',
  selecting: false,
  thumbs: {},
  tileSize: 3,
  tileSizes: [2, 3, 4],
  visibleAssets: [],
  modelLabel: () => 'Dreamina',
  referenceActionState: () => ({ enabled: true, reason: '' }),
  onCancel() {},
  onDelete() {},
  onDismiss() {},
  onHoverEnd() {},
  onHoverStart() {},
  onKindChange() {},
  onOpen() {},
  onRegenerate() {},
  onResultsScroll() {},
  onRetry() {},
  onSave() {},
  onSelectMode() {},
  onThumbnailError() {},
  onThumbnailLoad() {},
  onThumbnailStall() {},
  onTileSizeChange() {},
  onToggleChecked() {},
  onUseAsReference() {},
  ...overrides,
});

test('every Dreamina credit-limit wording translates in all supported languages and keeps numbers', async () => {
  try {
    for (const { value: language } of SUPPORTED_UI_LANGUAGES) {
      if (language !== 'en') {
        const catalog = JSON.parse(readFileSync(new URL(`./locales/${language}.json`, import.meta.url), 'utf8'));
        i18n.addResourceBundle(language, 'translation', catalog);
      }
      await i18n.changeLanguage(language);
      for (const sample of CREDIT_LIMIT_SAMPLES) {
        const localized = localizeDreaminaCreditLimitError(sample);
        assert.ok(localized?.summary && localized.recovery, `${language}: ${sample}`);
        assert.ok(localized.summary.includes('100'), `${language}: limit preserved in ${localized.summary}`);
        if (language !== 'en') {
          await i18n.changeLanguage('en');
          const english = localizeDreaminaCreditLimitError(sample);
          await i18n.changeLanguage(language);
          assert.notEqual(localized.summary, english.summary, `${language}: summary translated`);
          assert.notEqual(localized.recovery, english.recovery, `${language}: recovery translated`);
        }
      }
    }
    assert.equal(localizeDreaminaCreditLimitError('Dreamina could not start the promotion: server error'), null);
    // An older core message pointing to Settings → Connectors still localizes to Extensions → Connectors.
    await i18n.changeLanguage('en');
    const legacy = localizeDreaminaCreditLimitError(
      'This promotion costs up to 455 credits, above the limit of 100 credits per generation. Nothing was spent. Raise the limit in Settings → Connectors → Dreamina.'
    );
    assert.equal(legacy?.recovery, 'Raise the limit in Extensions → Connectors → Dreamina.');
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('failed Studio tile shows localized Dreamina credit-limit copy as an action error, keeps Retry and offers Change limit', async () => {
  const { restore } = installTestDom(null, {
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator', 'HTMLElement', 'MutationObserver', 'Event'],
  });
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const ko = JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8'));
  i18n.addResourceBundle('ko', 'translation', ko);

  try {
    let retried = null;
    const failedPromotion = {
      id: 'job-promote-1',
      status: 'failed',
      kind: 'video',
      lane: 'dreamina',
      model: 'edit:promote',
      progress: 0,
      assetId: null,
      error:
        'This promotion costs up to 455 credits, above the limit of 100 credits per generation. Nothing was spent. Raise the limit in Extensions → Connectors → Dreamina.',
      errorCode: 'MEDIA_CREDIT_LIMIT',
      request: {
        lane: 'dreamina',
        kind: 'video',
        model: 'edit:promote',
        prompt: 'draft clip',
        options: { resolution: '1080p' },
        references: [],
      },
    };

    await i18n.changeLanguage('en');
    await act(async () => {
      root.render(
        React.createElement(
          StudioGallery,
          galleryProps(failedPromotion, {
            onRetry: (entry) => {
              retried = entry.id;
            },
          })
        )
      );
    });

    const notice = host.querySelector('.studio-tile--failed .error-notice');
    assert.ok(notice, 'failed tile renders an ErrorNotice');
    assert.equal(notice.getAttribute('data-severity'), 'action');
    assert.doesNotMatch(notice.textContent, /Something went wrong|Try again/);
    assert.match(notice.textContent, /Full render up to 455 credits \(limit 100\)\. Nothing spent\./);
    assert.doesNotMatch(notice.textContent, /Extensions → Connectors → Dreamina/);

    const retryButton = [...notice.querySelectorAll('button')].find((button) => button.textContent.includes('Retry'));
    assert.ok(retryButton, 'Retry stays available so raising the limit lets the user retry');
    await act(async () => {
      retryButton.click();
    });
    assert.equal(retried, 'job-promote-1');

    let connectorsOpened = 0;
    window.addEventListener('mixdog:open-connectors', () => {
      connectorsOpened += 1;
    });
    const changeLimit = [...notice.querySelectorAll('button')].find((button) => button.textContent === 'Change limit');
    assert.ok(changeLimit, 'the tile offers to change the limit');
    await act(async () => {
      changeLimit.click();
    });
    assert.equal(connectorsOpened, 1, 'Change limit opens Extensions → Connectors');

    // In another UI language, the tile renders the credit-limit wording in that language instead of generic copy.
    const failedRework = {
      ...failedPromotion,
      id: 'job-rework-1',
      model: 'edit:upscale',
      error:
        'This rework costs more than the limit of 250 credits per generation. Nothing was spent. Raise the limit in Extensions → Connectors → Dreamina.',
    };
    await i18n.changeLanguage('ko');
    await act(async () => {
      root.render(React.createElement(StudioGallery, galleryProps(failedRework)));
    });
    const koNotice = host.querySelector('.studio-tile--failed .error-notice');
    assert.ok(koNotice);
    assert.equal(koNotice.getAttribute('data-severity'), 'action');
    assert.doesNotMatch(koNotice.textContent, /문제가 발생했습니다|Something went wrong/);
    assert.match(koNotice.textContent, /250 크레딧/);
    assert.doesNotMatch(koNotice.textContent, /익스텐션 → 커넥터 → Dreamina/);
    const koRetry = [...koNotice.querySelectorAll('button')].find((button) => button.textContent.includes(ko.Retry));
    assert.ok(koRetry, 'localized Retry button stays visible');

    // One-line composer notice and errorSummary also localize wrapped IPC credit-limit rejections.
    const wrapped = new Error(
      "Error invoking remote method 'startMediaJob': Error: This generation costs up to 455 credits, above the limit of 100 credits per generation. Nothing was spent. Raise the limit in Extensions → Connectors → Dreamina."
    );
    assert.match(errorSummary(wrapped), /455 크레딧.*한도 100.*익스텐션 → 커넥터 → Dreamina/);
    assert.match(studioNoticeText({ error: wrapped }).text, /455 크레딧.*익스텐션 → 커넥터 → Dreamina/);
  } finally {
    await i18n.changeLanguage('en');
    await act(async () => root.unmount());
    restore();
  }
});

test('a timed-out Studio tile says so in the UI language, with the core text behind its details', async () => {
  const { restore } = installTestDom(null, {
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator', 'HTMLElement', 'MutationObserver', 'Event'],
  });
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const ko = JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8'));
  i18n.addResourceBundle('ko', 'translation', ko);
  try {
    await i18n.changeLanguage('ko');
    const timedOut = {
      id: 'job-timed-out',
      status: 'failed',
      kind: 'image',
      lane: 'dreamina',
      model: 'm',
      progress: 0,
      assetId: null,
      error: 'The generation timed out: Dreamina gave no result in time.',
      errorCode: 'MEDIA_TIMEOUT',
    };
    await act(async () => root.render(React.createElement(StudioGallery, galleryProps(timedOut))));
    const notice = host.querySelector('.studio-tile--failed .error-notice');
    assert.equal(notice.querySelector('.error-notice-summary').textContent, ko['Timed out']);
    assert.equal(notice.querySelector('.error-notice-recovery'), null);
    assert.ok(
      [...notice.querySelectorAll('button')].some((button) => button.textContent.includes(ko['Show details'])),
      notice.textContent
    );
  } finally {
    await i18n.changeLanguage('en');
    await act(async () => root.unmount());
    restore();
  }
});
