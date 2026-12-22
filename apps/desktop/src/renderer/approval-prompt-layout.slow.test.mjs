import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test, { after } from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';

const css = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
const registered = (css('./font-faces.css').match(/@property[^}]*\}/g) ?? []).join('\n');
// @test-input ./desktop/15-approval-prompt.css
const STYLES = [
  registered,
  css('./styles.css'),
  css('./desktop/01-tokens.css'),
  css('./desktop/02-base.css'),
  css('./desktop/15-composer.css'),
  css('./desktop/15-approval-prompt.css'),
].join('\n');

const PAGE = `
  import React from 'react';
  import { flushSync } from 'react-dom';
  import { createRoot } from 'react-dom/client';
  import { ComposerDock } from './ComposerDock.tsx';
  import { ApprovalPrompt, ApprovalPreviewRow } from './approval-prompt.tsx';
  import i18next from 'i18next';
  import german from './locales/de.json';
  import korean from './locales/ko.json';
  import { ApprovalCard } from './ApprovalCard.tsx';
  import { onBrowserPageRevealRequested } from './browser-page-request.ts';
  import { PixelIcon } from './pixel-icon.tsx';
  // What only the PC's own window has: a paired phone's page has none of it.
  const PC_ONLY = ['browserPageControl', 'browserTakeoverOpen', 'browserCredentialFill', 'provideSecretInput'];
  let pairedPhone = false;
  let tellBrowser = () => {};
  let siteIcon = '';
  let tellSite = () => {};
  window.__siteRead = (origin, icon) => {
    siteIcon = icon;
    tellSite(origin);
  };
  window.mixdogDesktop = new Proxy({}, {
    get: (_, name) => {
      // No \`sections\`: a window without the section source gets no section store (a function there is read as a source).
      if (name === 'sections' || (pairedPhone && PC_ONLY.includes(name))) return undefined;
      if (name === 'takeoverReady') return async () => true;
      if (name === 'browserPageIdentity') return async (url) => (siteIcon ? { url, favicon: siteIcon } : null);
      if (name === 'onBrowserPageIdentityChanged') return (listener) => {
        tellSite = listener;
        return () => {};
      };
      if (name === 'onBrowserTakeoverState') return (listener) => {
        tellBrowser = listener;
        return () => {};
      };
      return /^(subscribe|on[A-Z])/.test(String(name)) ? () => () => {} : async () => [];
    },
  });
  onBrowserPageRevealRequested(() => {});
  // The cards' key settle reads Date.now(): the test moves this clock past it instead of waiting.
  const realNow = Date.now;
  let skew = 0;
  Date.now = () => realNow() + skew;
  window.__advanceClock = (ms) => {
    skew += ms;
  };
  const h = React.createElement;
  const LONG_URL = 'https://publisher.unity.com/' + 'very-long-path-segment-'.repeat(12) + '?query=' + 'x'.repeat(80);
  const LONG_PATH = 'C:\\\\Project\\\\' + 'DeeplyNestedFolderName\\\\'.repeat(10) + 'UniCell_Manual_Final_v2.pdf';
  const files = (n) => Array.from({ length: n }, (_, i) =>
    h(ApprovalPreviewRow, { key: i, icon: h(PixelIcon, { name: 'file' }), main: 'file-' + i + '.pdf · 2.4 MB', sub: LONG_PATH }));
  const SCENARIOS = {
    standard: { buttons: ['Deny', 'Always allow', 'Allow just once'], preview: [h(ApprovalPreviewRow, { key: 'u', icon: h(PixelIcon, { name: 'globe' }), main: LONG_URL, sub: LONG_PATH })] },
    german: { buttons: ['Ablehnen', 'Immer erlauben für diesen Assistenten', 'Nur dieses eine Mal erlauben'], preview: [h(ApprovalPreviewRow, { key: 'm', icon: h(PixelIcon, { name: 'mail' }), main: 'assetstore@unity3d.com' })] },
    files: { buttons: ['Deny', 'Always allow', 'Allow just once'], preview: files(24) },
    danger: { buttons: ['Deny', 'Allow payment'], danger: true, preview: [h('div', { key: 'a', className: 'approval-amount' }, h('b', null, '₩ 23,100'))] },
    risky: { buttons: ['Deny', 'Always allow', 'Allow just once'], risky: true, preview: files(1) },
  };
  const card = (name) => {
    const s = SCENARIOS[name];
    return h(ApprovalPrompt, {
      key: name,
      title: 'Upload these files to the receiving site of this extremely long page title?',
      faceAgentId: 'marketer-with-a-very-long-identifier',
      tone: 'need',
      requester: '사무관의 아주 긴 이름을 가진 봇 › Worker › Reviewer › Another very long sub-agent name',
      service: 'Gmail · ' + 'connector-tool-with-a-long-name'.repeat(2),
      sessionLink: { sessionId: 's', label: 'Open session' },
      queue: '1/3',
      corner: '0:28 left',
      preview: s.preview,
      buttons: s.buttons.map((label, i) => ({
        label, deny: i === 0, tone: i === s.buttons.length - 1 ? 'primary' : undefined,
        hint: label === 'Always allow'
          ? "With Always allow, Marketer's Upload files in the browser won't ask again"
          : i > 0 && (s.danger || s.risky) ? 'Allowing takes a click; Enter does not allow.' : undefined,
        onClick: () => (window.__pressed ??= []).push(label),
      })),
      focus: s.danger || s.risky ? 'deny' : 'primary',
      enterAllows: !(s.danger || s.risky),
      onDeny: (reason) => (window.__pressed ??= []).push('deny:' + reason),
    });
  };
  const root = createRoot(document.getElementById('root'));
  window.__render = (name) => flushSync(() => root.render(h(ComposerDock, {
    sessionId: 'sess', reviewSessionId: 'sess', goalSubmissionId: '', showProjectSelector: false,
    reviewItems: [], reviewActive: true, reviewBusy: false, reviewCwd: '',
    approval: card(name),
    children: h('form', { className: 'composer', style: { height: '96px' } }),
  })));
  // The phone dock: a conversation column (transcript above, dock below) with
  // a tall email card docked over a composer that holds the input.
  const body = Array.from({ length: 14 }, (_, i) => 'Line ' + (i + 1) + ' of the message body that the agent wants to send.').join('\\n');
  const phoneCard = () => h(ApprovalPrompt, {
    title: 'Send this email?',
    faceAgentId: 'clerk',
    requester: '사무관',
    service: 'Gmail',
    queue: '1/2',
    corner: '4:32 left',
    preview: [
      h(ApprovalPreviewRow, { key: 'to', icon: h(PixelIcon, { name: 'mail' }), main: 'kim.minjun@example.com', sub: 'Sent as admin@example.com' }),
      h('div', { key: 'body', className: 'approval-text' }, body),
    ],
    buttons: [
      { label: 'Deny', deny: true },
      { label: 'Always allow', hint: "With Always allow, 사무관's Send an email won't ask again", onClick: () => (window.__pressed ??= []).push('always') },
      { label: 'Allow just once', tone: 'primary', onClick: () => (window.__pressed ??= []).push('once') },
    ],
    focus: 'primary',
    enterAllows: true,
    onDeny: () => {},
  });
  const paymentCard = () => h(ApprovalPrompt, {
    title: 'Make this payment?',
    faceAgentId: 'clerk',
    tone: 'need',
    requester: '사무관',
    service: 'shop',
    corner: '2:00 left',
    preview: h('div', { className: 'approval-amount' }, h('b', null, '₩129,000'), h('small', null, 'Shop · KRW')),
    buttons: [
      { label: 'Deny', deny: true },
      { label: 'Allow payment', tone: 'primary', hint: 'Allowing takes a click; Enter does not allow.', onClick: () => (window.__pressed ??= []).push('pay') },
    ],
    focus: 'deny',
    enterAllows: false,
    onDeny: () => {},
  });
  window.__renderPhone = (kind = 'email') => flushSync(() => root.render(h(React.Fragment, null,
    h('div', { className: 'transcript-shell', style: { flex: '1 1 0', minHeight: 0 } }),
    h(ComposerDock, {
      sessionId: 'sess', reviewSessionId: 'sess', goalSubmissionId: '', showProjectSelector: false,
      reviewItems: [], reviewActive: true, reviewBusy: false, reviewCwd: '',
      approval: h(kind === 'payment' ? paymentCard : phoneCard, { key: kind }),
      children: h('form', { className: 'composer', style: { height: '96px' } },
        h('div', { className: 'composer-input-row' }, h('textarea', { 'aria-label': 'Message' }))),
    }))));
  window.__renderDesktopShell = (withApproval = true) => flushSync(() => root.render(h('section', { className: 'conversation', style: { display: 'flex', flexDirection: 'column', height: '100vh', position: 'relative' } },
    h('div', { className: 'transcript-shell', style: { flex: '1 1 0', minHeight: 0 } }),
    h(ComposerDock, {
      sessionId: 'sess', reviewSessionId: 'sess', goalSubmissionId: '', showProjectSelector: false,
      reviewItems: [], reviewActive: true, reviewBusy: false, reviewCwd: '',
      approval: !withApproval ? null : h(ApprovalPrompt, {
        title: 'Run this command?',
        faceAgentId: 'clerk',
        requester: '사무관',
        service: 'Shell',
        preview: [
          h('div', { key: 'cmd', className: 'approval-text' }, Array.from({ length: 12 }, (_, i) => 'step_' + i + ' --flag value-' + i + ' && echo "running long shell command part ' + i + '"').join(' && ')),
        ],
        buttons: [
          { label: 'Deny', deny: true },
          { label: 'Always allow', always: true, onClick: () => (window.__pressed ??= []).push('always') },
          { label: 'Allow just once', tone: 'primary', onClick: () => (window.__pressed ??= []).push('once') },
        ],
        focus: 'primary',
        enterAllows: true,
        onDeny: (reason) => (window.__pressed ??= []).push('deny:' + reason),
      }),
      children: [
        h('form', { key: 'f', className: 'composer' }, h('div', { className: 'composer-input-row' }, h('textarea', { 'aria-label': 'Message', defaultValue: Array.from({ length: 6 }, (_, i) => 'draft line ' + i).join('\\n') })), h('div', { style: { height: '44px' } })),
        h('div', { key: 'm', className: 'composer-model-line' }, 'model line'),
      ],
    }))));
  // A card with a page: the plate's header, its preview and twelve rows.
  window.__renderSplit = () => flushSync(() => root.render(h(React.Fragment, null,
    h('div', { className: 'transcript-shell', style: { flex: '1 1 0', minHeight: 0 } }),
    h(ComposerDock, {
    sessionId: 'sess', reviewSessionId: 'sess', goalSubmissionId: '', showProjectSelector: false,
    reviewItems: [], reviewActive: true, reviewBusy: false, reviewCwd: '',
    approval: h(ApprovalPrompt, {
      title: 'Submit this form?',
      requester: '',
      head: { title: 'Shop · Sign up', address: 'shop.example.com/join' },
      visual: h('div', { className: 'page-shot', style: { width: '100%', height: '100%', background: '#fff' } }),
      preview: h('dl', { className: 'approval-fields' }, Array.from({ length: 12 }, (_, i) =>
        h('div', { key: i }, h('dt', null, 'Field ' + i), h('dd', null, 'Value ' + i)))),
      buttons: [
        { label: 'Deny', deny: true },
        { label: 'Always allow', always: true },
        { label: 'Allow just once', tone: 'primary' },
      ],
      focus: 'primary',
      enterAllows: true,
      onDeny: () => {},
    }),
    children: h('form', { className: 'composer', style: { height: '96px' } }),
  }))));
  window.__splitMeasure = () => {
    const r = (selector) => document.querySelector(selector).getBoundingClientRect();
    const rows = document.querySelector('.approval-rows');
    const scroll = document.querySelector('.approval-rows-scroll');
    const divider = getComputedStyle(rows, '::before');
    const box = (rect) => ({ top: rect.top, bottom: rect.bottom, left: rect.left, right: rect.right, width: rect.width, height: rect.height });
    return {
      plate: box(r('.approval-preview')),
      head: box(r('.approval-plate-head')),
      visual: box(r('.approval-visual')),
      rows: box(r('.approval-rows')),
      divider: divider.content === 'none' ? null : { top: Number.parseFloat(divider.top), bottom: Number.parseFloat(divider.bottom), height: Number.parseFloat(divider.height) },
      scrolls: scroll.scrollHeight > scroll.clientHeight,
      thumb: getComputedStyle(document.querySelector('.approval-sbar')).opacity,
    };
  };
  window.__renderPinnedAddress = (title, address) => flushSync(() => root.render(h(React.Fragment, null,
    h('div', { className: 'transcript-shell', style: { flex: '1 1 0', minHeight: 0 } }),
    h(ComposerDock, {
      sessionId: 'sess', reviewSessionId: 'sess', goalSubmissionId: '', showProjectSelector: false,
      reviewItems: [], reviewActive: true, reviewBusy: false, reviewCwd: '',
      approval: h(ApprovalPrompt, {
        title: 'Submit this form?',
        requester: 'Marketer',
        head: { title, address, pinAddress: true },
        preview: h('dl', { className: 'approval-fields' }, h('div', null, h('dt', null, 'Action'), h('dd', null, 'Submit'))),
        buttons: [
          { label: 'Deny', deny: true },
          { label: 'Always allow', always: true },
          { label: 'Allow just once', tone: 'primary' },
        ],
        focus: 'primary',
        enterAllows: true,
        onDeny: () => {},
      }),
      children: h('form', { className: 'composer', style: { height: '96px' } }),
    }))));
  window.__pinnedAddressMeasure = () => {
    const head = document.querySelector('.approval-plate-head');
    const title = document.querySelector('.approval-plate-title');
    const address = document.querySelector('.approval-plate-address');
    const headRect = head.getBoundingClientRect();
    const titleRect = title.getBoundingClientRect();
    const addrRect = address.getBoundingClientRect();
    const addrStyle = getComputedStyle(address);
    const titleStyle = getComputedStyle(title);
    return {
      pinned: head.hasAttribute('data-pinned-address'),
      titleTruncated: title.scrollWidth > title.clientWidth + 1,
      titleSingleLine: titleStyle.whiteSpace === 'nowrap',
      addressText: address.textContent,
      addressOverflowX: address.scrollWidth - address.clientWidth,
      addressOverflowY: address.scrollHeight - address.clientHeight,
      addressTextOverflow: addrStyle.textOverflow,
      addressWhiteSpace: addrStyle.whiteSpace,
      addressInsideHead: addrRect.left >= headRect.left - 1 && addrRect.right <= headRect.right + 1,
      addressBelowTitle: addrRect.top >= titleRect.bottom - 1,
      addressHeight: addrRect.height,
    };
  };
  // The real sign-in card at each step, docked under a transcript.
  const SIGN_INS = {
    asked: ['takeover', {}],
    open: ['takeover', { opened: true }],
    refused: ['takeover', {}],
    accounts: ['takeover', { fillId: 'f1', accounts: [{ id: 'c1', label: 'h•••3' }, { id: 'c2', label: 's•••e@example.com' }] }],
    form: ['secret', { form: 'login' }],
    code: ['secret', { form: 'otp', length: 6 }],
  };
  window.__renderSignIn = async ({ step, site, language, paired }) => {
    pairedPhone = paired;
    i18next.addResourceBundle('de', 'translation', german);
    i18next.addResourceBundle('ko', 'translation', korean);
    await i18next.changeLanguage(language);
    const [kind, asks] = SIGN_INS[step.startsWith('accounts') ? 'accounts' : step];
    const id = 'sign-in-' + step;
    const approval = { id, kind, name: 'ask_user', sessionId: 'sess',
      [kind]: { surface: 'browser', purpose: 'login', instructions: '', requestId: id, tab: 'p1', ...site, ...asks } };
    flushSync(() => root.render(h('section', { className: 'conversation', style: { display: 'flex', flexDirection: 'column', width: '100%', height: '100vh', position: 'relative' } },
      h('div', { className: 'transcript-shell', style: { flex: '1 1 0', minHeight: 0 } }),
      h(ComposerDock, {
        sessionId: 'sess', reviewSessionId: 'sess', goalSubmissionId: '', showProjectSelector: false,
        reviewItems: [], reviewActive: true, reviewBusy: false, reviewCwd: '',
        approval: h(ApprovalCard, { key: [step, language, paired, site.url].join(), approval, hostSessionId: 'sess', resolve: async () => true }),
        children: h('form', { className: 'composer', style: { height: '96px' } }),
      }))));
    if (step === 'refused') flushSync(() => tellBrowser({ sessionId: 'sess', id, opened: true, refusedProvider: 'Google' }));
    if (step.startsWith('accounts-')) flushSync(() => tellBrowser({ sessionId: 'sess', id, opened: true, inView: true }));
    if (step === 'accounts-by-hand') flushSync(() => [...document.querySelectorAll('.approval-account input')].at(-1).click());
  };
  window.__signInMeasure = () => {
    const box = (node) => {
      const { left, right, top, bottom, width, height } = node.getBoundingClientRect();
      return { left, right, top, bottom, width, height };
    };
    const rgb = (color) => {
      const paint = document.createElement('canvas').getContext('2d');
      paint.fillStyle = color;
      paint.fillRect(0, 0, 1, 1);
      return [...paint.getImageData(0, 0, 1, 1).data].slice(0, 3);
    };
    const luminance = (color) => {
      const [r, g, b] = rgb(color).map((part) => part / 255).map((part) => (part <= 0.04045 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4));
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    };
    const contrast = (one, other) => {
      const [low, high] = [luminance(one), luminance(other)].sort((a, b) => a - b);
      return (high + 0.05) / (low + 0.05);
    };
    const prompt = document.querySelector('.approval-prompt');
    const card = box(prompt);
    const shown = [...prompt.querySelectorAll('*')].filter((node) => !node.closest('[role="status"], svg') && node.getClientRects().length > 0);
    const name = (node) => node.className + ': ' + node.textContent;
    const primary = prompt.querySelector('.approval-button[data-tone="primary"]');
    const field = prompt.querySelector('.approval-control');
    return {
      step: prompt.dataset.step,
      card,
      padding: Number.parseFloat(getComputedStyle(prompt).paddingLeft),
      island: box(document.querySelector('.composer-island')),
      islandScrolls: document.querySelector('.composer-island').scrollHeight > document.querySelector('.composer-island').clientHeight + 1,
      site: box(prompt.querySelector('.approval-site')),
      buttons: [...prompt.querySelectorAll('.approval-buttons > .approval-button')].map((node) => ({ ...box(node), tone: node.dataset.tone ?? '', label: node.textContent })),
      rows: [...prompt.querySelectorAll('.approval-account, .approval-check, .approval-control')].map(box),
      outside: shown.filter((node) => box(node).left < card.left - 0.5 || box(node).right > card.right + 0.5).map(name),
      clipped: shown
        .filter((node) => node.tagName !== 'INPUT' && node.clientWidth > 0)
        .filter((node) => node.scrollWidth > node.clientWidth + 1 || node.scrollHeight > node.clientHeight + 1)
        .map(name),
      primaryContrast: contrast(getComputedStyle(primary).color, getComputedStyle(primary).backgroundColor),
      icon: box(prompt.querySelector('.approval-site-icon')),
      iconShown: Boolean(prompt.querySelector('.approval-site-icon img')),
      title: box(prompt.querySelector('.approval-title')),
      titleInk: luminance(getComputedStyle(prompt.querySelector('.approval-title')).color),
    };
  };
  window.__desktopShortMeasure = () => {
    const r = (node) => node.getBoundingClientRect();
    const pane = r(document.querySelector('.conversation'));
    const island = document.querySelector('.composer-island');
    const line = r(document.querySelector('.composer-model-line'));
    const title = document.querySelector('.approval-title');
    const who = r(document.querySelector('.approval-who'));
    const composer = r(document.querySelector('form.composer'));
    const buttons = [...document.querySelectorAll('.approval-buttons > .approval-button')];
    const hit = buttons.map((b) => {
      const box = r(b);
      const el = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
      return { inButton: Boolean(el?.closest('.approval-button')), onScreen: box.top >= pane.top && box.bottom <= pane.bottom };
    });
    return {
      viewport: innerHeight,
      fit: document.querySelector('.composer-island-slot').getAttribute('data-approval-fit') ?? '',
      island: { top: r(island).top, bottom: r(island).bottom, scrolls: island.scrollHeight > island.clientHeight + 1 },
      title: { top: r(title).top, bottom: r(title).bottom },
      who: { top: who.top, bottom: who.bottom },
      composer: composer.height,
      line: { top: line.top, bottom: line.bottom },
      buttons: buttons.map((b) => ({ top: r(b).top, bottom: r(b).bottom })),
      hit,
      sticky: getComputedStyle(document.querySelector('.approval-buttons')).position,
    };
  };  window.__phoneMeasure = () => {
    const r = (node) => node.getBoundingClientRect();
    const island = document.querySelector('.composer-island');
    const conversation = document.querySelector('.conversation');
    const preview = document.querySelector('.approval-preview');
    const prompt = document.querySelector('.approval-prompt');
    const kept = [...document.querySelectorAll('.approval-buttons > .approval-button')];
    const style = preview && getComputedStyle(preview);
    const px = (value) => Number.parseFloat(value) || 0;
    const frame = style ? px(style.paddingTop) + px(style.paddingBottom) + px(style.borderTopWidth) + px(style.borderBottomWidth) : 0;
    const amount = document.querySelector('.approval-amount b');
    const shown = preview && preview.offsetParent !== null;
    return {
      viewport: innerHeight,
      conversationTop: r(conversation).top,
      island: { top: r(island).top, bottom: r(island).bottom, overflow: island.scrollHeight - island.clientHeight },
      room: px(getComputedStyle(document.querySelector('.composer-island-slot')).getPropertyValue('--island-approval-room')),
      padBottom: px(getComputedStyle(prompt).paddingBottom),
      promptOverflow: prompt.scrollHeight - prompt.clientHeight,
      fit: document.querySelector('.composer-island-slot').getAttribute('data-approval-fit') ?? '',
      preview: shown
        ? {
            height: preview.offsetHeight,
            natural: preview.scrollHeight + px(style.borderTopWidth) + px(style.borderBottomWidth),
            threeLines: frame + 3 * px(style.lineHeight),
            amount: amount ? r(amount).top >= r(preview).top - 0.5 && r(amount).bottom <= r(preview).bottom + 0.5 : null,
          }
        : null,
      previewScrolls: (() => {
        const rows = document.querySelector('.approval-rows-scroll');
        return rows ? rows.scrollHeight > rows.clientHeight : false;
      })(),
      plateWidth: preview ? r(preview).width : 0,
      kept: kept.map((node) => ({ name: node.className || node.tagName, top: r(node).top, bottom: r(node).bottom, width: r(node).width })),
      focused: document.activeElement?.tagName,
    };
  };
  window.__shortMeasure = () => {
    const r = (node) => node.getBoundingClientRect();
    const island = document.querySelector('.composer-island');
    const title = document.querySelector('.approval-title');
    const preview = document.querySelector('.approval-preview');
    const row = preview.querySelector('.approval-preview-row');
    const buttons = [...document.querySelectorAll('.approval-buttons > .approval-button')];
    return {
      fit: document.querySelector('.composer-island-slot').getAttribute('data-approval-fit') ?? '',
      island: { top: r(island).top, bottom: r(island).bottom, scrolls: island.scrollHeight > island.clientHeight + 1 },
      title: { top: r(title).top, bottom: r(title).bottom },
      preview: { top: r(preview).top, bottom: r(preview).bottom },
      row: { top: r(row).top, bottom: r(row).bottom },
      buttons: buttons.map((b) => ({ top: r(b).top, bottom: r(b).bottom })),
      sticky: getComputedStyle(document.querySelector('.approval-buttons')).position,
    };
  };
  // Resolves once every finite animation/transition has been finished and a frame
  // has since delivered the resize observers (the dock's fit steps).
  window.__idle = async () => {
    const frames = () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    for (;;) {
      await frames();
      const running = document.getAnimations().filter((a) => a.effect && a.effect.getComputedTiming().endTime !== Infinity && a.playState !== 'finished' && a.playState !== 'idle');
      if (running.length === 0) return;
      // Jump each finite animation to its end state (firing its finish and
      // transitionend events) rather than sitting out its duration; every
      // measurement below is of the resting layout.
      for (const a of running) a.finish();
    }
  };
  window.__measure = () => {
    const box =(node) => node.getBoundingClientRect();
    const prompt = document.querySelector('.approval-prompt');
    const buttons = [...prompt.querySelectorAll('.approval-buttons > .approval-button')];
    const preview = prompt.querySelector('.approval-preview');
    // The composer row itself is hidden while the card waits: its region is the column.
    const composer = document.querySelector('.composer-region');
    const p = box(prompt);
    const outside = [...prompt.querySelectorAll('*')].filter((node) => {
      const r = box(node);
      return r.width > 0 && (r.left < p.left - 0.5 || r.right > p.right + 0.5);
    }).map((node) => node.className?.baseVal ?? node.className);
    const rows = prompt.querySelector('.approval-rows-scroll');
    return {
      card: p.width,
      composer: box(composer).width,
      cardOverflow: prompt.scrollWidth - prompt.clientWidth,
      previewOverflow: preview.scrollWidth - preview.clientWidth,
      previewWidth: box(preview).width,
      previewLeft: box(preview).left,
      previewRight: box(preview).right,
      rowsHeight: rows.clientHeight,
      rowsScroll: rows.scrollHeight > rows.clientHeight,
      thumb: getComputedStyle(prompt.querySelector('.approval-sbar')).opacity,
      buttons: buttons.map((b) => {
        const r = box(b);
        return { w: r.width, h: r.height, left: r.left, right: r.right, top: r.top, tone: b.dataset.tone || '' };
      }),
      labelsFit: buttons.every((b) => b.scrollWidth <= b.clientWidth + 0.5),
      outside,
      focused: document.activeElement?.textContent || '',
    };
  };
`;

// One bundle build and one Chrome for the file; each test gets its own page.
let shared = null;
function sharedBrowser() {
  shared ??= (async () => {
    const [script, browser] = await Promise.all([
      buildScript(),
      puppeteer.launch({
        ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
        headless: true,
      }),
    ]);
    return { script, browser };
  })();
  return shared;
}

after(async () => {
  if (shared) await (await shared).browser.close();
});

async function buildScript() {
  const bundle = await build({
    plugins: [
      {
        name: 'worker-stub',
        setup(builder) {
          builder.onResolve({ filter: /\?worker$/ }, (args) => ({ path: args.path, namespace: 'worker-stub' }));
          builder.onLoad({ filter: /.*/, namespace: 'worker-stub' }, () => ({
            contents: 'export default class {};',
            loader: 'js',
          }));
        },
      },
    ],
    stdin: { contents: PAGE, resolveDir: fileURLToPath(new URL('.', import.meta.url)), loader: 'tsx' },
    outfile: 'approval-prompt-layout.js',
    bundle: true,
    write: false,
    format: 'iife',
    jsx: 'automatic',
    logLevel: 'silent',
    loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' },
  });
  return bundle.outputFiles.find((file) => file.path.endsWith('.js')).text;
}

let sharedTab = null;

async function page(_t, { phone = false } = {}) {
  const { script, browser } = await sharedBrowser();
  sharedTab ??= await browser.newPage();
  const tab = sharedTab;
  await tab.bringToFront();
  await tab.setViewport({ width: 800, height: 600 });
  const shell = phone ? '<html data-mixdog-mobile-tabs><head><style>' : '<html><head><style>';
  const root = phone
    ? '<section class="conversation" id="root" style="display:flex;flex-direction:column;height:100vh"></section>'
    : '<div id="root"></div>';
  await tab.setContent(`<!doctype html>${shell}
    body { margin: 0; font-family: sans-serif; }
    ${STYLES}
    #root { position: fixed; right: 0; bottom: 0; left: 0; width: auto; height: 100vh; display: flex; flex-direction: column; justify-content: flex-end; }
    .composer-region { --pane-column: 800px; --pane-inset: 16px; display: flex; flex-direction: column; max-height: 100%; }
    ${phone ? '#root { position: static; justify-content: stretch; }' : ''}
  </style></head><body>${root}</body></html>`);
  await tab.addScriptTag({ content: script });
  return tab;
}

const near = (a, b) => Math.abs(a - b) <= 0.75;
const idle = (tab) => tab.evaluate(() => window.__idle());
// The card answers keys once its settle window (KEY_SETTLE_MS, approval-prompt.tsx) is over: a minute on the
// page's clock is past it, whatever its length.
const keysOpen = (tab) => tab.evaluate(() => window.__advanceClock(60_000));

test('the docked card never breaks: buttons at their own width, right-aligned under the plate, never wider than the composer', async (t) => {
  const tab = await page(t);
  // 900 dropped: no breakpoint lies between 900 and 1400 (the composer column
  // is capped at 800px either way), so it repeated the 1400 layout.
  for (const width of [1400, 600, 360]) {
    for (const scenario of ['standard', 'german', 'files', 'danger']) {
      await tab.setViewport({ width, height: 900 });
      await tab.evaluate((name) => window.__render(name), scenario);
      await idle(tab);
      const m = await tab.evaluate(() => window.__measure());
      const label = `${scenario} @${width}px ${JSON.stringify(m)}`;
      assert.ok(m.card <= m.composer + 0.5, `${label}: card ${m.card} ≤ composer ${m.composer}`);
      assert.ok(m.cardOverflow <= 0, `${label}: no horizontal overflow in the card`);
      assert.ok(m.previewOverflow <= 0, `${label}: long URLs and paths wrap inside the plate`);
      assert.deepEqual(m.outside, [], `${label}: nothing pokes out of the card`);
      assert.ok(m.labelsFit, `${label}: no label spills out of its button`);
      assert.ok(
        m.buttons.every((b) => b.h === 30),
        `${label}: 30px buttons`
      );
      assert.ok(
        m.buttons.every((b) => b.left >= m.previewLeft - 0.5 && b.right <= m.previewRight + 0.5),
        `${label}: the buttons stay under the plate`
      );
      assert.ok(near(m.buttons.at(-1).right, m.previewRight), `${label}: the primary ends on the plate's right edge`);
      if (width === 1400) {
        assert.equal(new Set(m.buttons.map((b) => Math.round(b.top))).size, 1, `${label}: one row`);
        const natural = m.buttons.map((b) => Math.round(b.w));
        assert.ok(new Set(natural).size > 1, `${label}: each button as wide as its label ${natural}`);
      }
      if (scenario === 'files') {
        assert.ok(m.rowsScroll, `${label}: many files scroll inside the plate`);
        assert.ok(m.rowsHeight <= 4 * 28 + 0.5, `${label}: four lines of rows`);
        assert.equal(m.thumb, '1', `${label}: the overlay thumb shows while the rows scroll`);
      }
      if (scenario === 'danger') assert.match(m.focused, /^Deny/, `${label}: focus starts on Deny`);
    }
  }
});

test('a narrow pane (split view, side panel open) wraps the buttons inside the card at desktop media width', async (t) => {
  const tab = await page(t);
  await tab.setViewport({ width: 1400, height: 900 });
  await tab.evaluate(() => {
    document.querySelector('#root').style.right = `${1400 - 360}px`;
  });
  await tab.evaluate(() => window.__render('german'));
  await idle(tab);
  const m = await tab.evaluate(() => window.__measure());
  assert.ok(m.card <= 360);
  assert.ok(
    m.buttons.every((b) => b.left >= m.previewLeft - 0.5 && b.right <= m.previewRight + 0.5),
    'every button inside the plate width'
  );
  assert.ok(m.labelsFit, 'no label cut');
  assert.deepEqual(m.outside, []);
  assert.equal(m.cardOverflow, 0);
});

test('a card with a page: desktop splits the plate, the preview left and the rows right at one height, a short inset hairline between', async (t) => {
  const tab = await page(t);
  await tab.setViewport({ width: 1400, height: 900 });
  await tab.evaluate(() => window.__renderSplit());
  await idle(tab);
  const m = await tab.evaluate(() => window.__splitMeasure());
  const at = JSON.stringify(m);
  assert.ok(m.visual.right <= m.rows.left + 0.5, `${at}: the preview on the left, the rows on the right`);
  assert.ok(near(m.visual.width, m.plate.width * 0.55 - 20), `${at}: the preview fills the left 55% less its inset`);
  assert.ok(near(m.visual.height, (m.visual.width * 9) / 16), `${at}: the preview at 16:9`);
  assert.ok(
    near(m.rows.top, m.head.bottom + 0.5) || near(m.rows.top, m.head.bottom),
    `${at}: the rows start under the header`
  );
  assert.ok(near(m.rows.bottom, m.plate.bottom), `${at}: the rows cell as tall as the preview's`);
  assert.ok(m.scrolls && m.thumb === '1', `${at}: twelve rows scroll inside, under the overlay thumb`);
  assert.ok(m.divider, `${at}: a divider`);
  assert.ok(
    m.divider.top >= 8 && m.divider.bottom >= 8,
    `${at}: it stops short of the header line and the bottom edge`
  );
  assert.ok(m.divider.height < m.rows.height - 16, `${at}: so it never runs the full height`);
});

test('phone: a card with a page shows the preview on top at 16:9 and the rows below, across the plate', async (t) => {
  const tab = await page(t, { phone: true });
  await tab.setViewport({ width: 412, height: 915 });
  await tab.evaluate(() => window.__renderSplit());
  await idle(tab);
  const m = await tab.evaluate(() => window.__splitMeasure());
  const at = JSON.stringify(m);
  assert.ok(m.visual.bottom <= m.rows.top + 0.5, `${at}: the preview above the rows`);
  assert.ok(near(m.visual.height, (m.visual.width * 9) / 16), `${at}: 16:9`);
  assert.ok(near(m.visual.width, m.plate.width - 20), `${at}: across the plate less its inset`);
  assert.equal(m.divider, null, `${at}: no side divider`);
});

test('an Enter held since before the card appeared never presses its focused allow as it repeats; a fresh Enter does', async (t) => {
  const tab = await page(t);
  await tab.setViewport({ width: 1400, height: 900 });
  await tab.evaluate(() => {
    window.__pressed = [];
    document.activeElement?.blur();
  });
  const kb = tab.keyboard;
  await kb.down('Enter');
  try {
    await tab.evaluate(() => window.__render('standard'));
    await idle(tab);
    await keysOpen(tab);
    const focused = await tab.evaluate(
      () => document.activeElement?.querySelector('.approval-button-label')?.textContent
    );
    assert.equal(focused, 'Allow just once', 'the allow took focus under the held key');
    // Each further down of a held key is an auto-repeat.
    for (let round = 0; round < 5; round += 1) await kb.down('Enter');
    assert.deepEqual(await tab.evaluate(() => window.__pressed), [], 'the repeating Enter pressed nothing');
  } finally {
    await kb.up('Enter');
  }
  await kb.press('Enter');
  assert.deepEqual(await tab.evaluate(() => window.__pressed), ['Allow just once'], 'a new press allows');
});

test('a click-only allow (payment, delete, unconfirmed receiver, outside file) ignores Enter and Space; a click allows', async (t) => {
  const tab = await page(t);
  await tab.setViewport({ width: 1400, height: 900 });
  for (const [scenario, allows] of [
    ['danger', ['Allow payment']],
    ['risky', ['Always allow', 'Allow just once']],
  ]) {
    await tab.evaluate((name) => {
      window.__pressed = [];
      window.__render(name);
    }, scenario);
    await idle(tab);
    await keysOpen(tab);
    const focused = () =>
      tab.evaluate(() => document.activeElement?.querySelector('.approval-button-label')?.textContent);
    assert.equal(await focused(), 'Deny', `${scenario}: focus starts on Deny`);
    // Rapid key sequences on the focused allow, each sent as one burst so
    // no timer runs between its events: Enter then Space, Space then Enter,
    // Space held (auto-repeat), Enter held, and the two overlapping.
    const kb = tab.keyboard;
    const BURSTS = [
      [
        ['down', 'Enter'],
        ['up', 'Enter'],
        ['down', 'Space'],
        ['up', 'Space'],
      ],
      [
        ['down', 'Space'],
        ['up', 'Space'],
        ['down', 'Enter'],
        ['up', 'Enter'],
      ],
      [
        ['down', 'Space'],
        ['down', 'Space'],
        ['down', 'Space'],
        ['up', 'Space'],
      ],
      [
        ['down', 'Enter'],
        ['down', 'Enter'],
        ['up', 'Enter'],
      ],
      [
        ['down', 'Enter'],
        ['down', 'Space'],
        ['up', 'Enter'],
        ['up', 'Space'],
      ],
      [
        ['down', 'Space'],
        ['down', 'Enter'],
        ['up', 'Space'],
        ['up', 'Enter'],
      ],
    ];
    for (const label of allows) {
      while ((await focused()) !== label) await tab.keyboard.press('Tab');
      for (let round = 0; round < 50; round += 1) {
        for (const burst of BURSTS) await Promise.all(burst.map(([kind, key]) => kb[kind](key)));
        await kb.press('Enter');
        await kb.press('Space');
        assert.equal(await focused(), label, `${scenario}: focus stays on ${label} (round ${round})`);
        assert.deepEqual(
          await tab.evaluate(() => window.__pressed),
          [],
          `${scenario}: Tab to ${label} + Enter/Space never allows (round ${round})`
        );
      }
    }
    await idle(tab);
    assert.deepEqual(await tab.evaluate(() => window.__pressed), [], `${scenario}: nor a late click`);
    for (const label of allows) {
      const box = await tab.evaluate((text) => {
        const node = [...document.querySelectorAll('.approval-button')].find((b) => b.textContent.startsWith(text));
        const r = node.getBoundingClientRect();
        return { x: r.x + r.width / 2, y: r.y + r.height / 2 };
      }, label);
      await tab.mouse.click(box.x, box.y);
    }
    assert.deepEqual(await tab.evaluate(() => window.__pressed), allows, `${scenario}: a click allows`);
    // An assistive-tech activation (a click with detail 0 and no key before it) allows.
    await tab.evaluate(() => {
      window.__pressed = [];
      [...document.querySelectorAll('.approval-button[data-pointer-only]')].at(-1).click();
    });
    assert.deepEqual(
      await tab.evaluate(() => window.__pressed),
      allows.slice(-1),
      `${scenario}: element.click() allows`
    );
    // 거부 keeps its keyboard access: Enter on it denies at once, no reason
    // screen (once the card has settled after the decisions above).
    await tab.evaluate(() => {
      window.__pressed = [];
      document.querySelector('.approval-button[data-deny]').focus();
    });
    await keysOpen(tab);
    await tab.keyboard.press('Enter');
    assert.deepEqual(await tab.evaluate(() => window.__pressed), ['deny:'], `${scenario}: Deny by key`);
    assert.equal(
      await tab.evaluate(() => document.querySelector('.approval-deny, textarea[aria-label="What to do instead"]')),
      null,
      `${scenario}: no reason screen`
    );
  }
});

// The order in which a short room reclaims space before the preview gets
// smaller than readable (fitDockedApproval, ComposerIsland.tsx).
const FIT_ORDER = ['row', 'compact', 'scroll'];
// The least room a docked card keeps clear above it (ComposerIsland.tsx).
const APPROVAL_TOP_GAP = 8;

test('the trimmed card: the neutral island edge, no text lines under it, the scope and click notes as tooltips', async (t) => {
  const tab = await page(t);
  await tab.setViewport({ width: 1400, height: 900 });
  for (const theme of ['dark', 'light']) {
    await tab.evaluate((name) => {
      if (name === 'light') document.documentElement.setAttribute('data-mixdog-theme', 'light');
      else document.documentElement.removeAttribute('data-mixdog-theme');
    }, theme);
    for (const scenario of ['standard', 'danger', 'risky']) {
      await tab.evaluate((name) => window.__render(name), scenario);
      await idle(tab);
      const m = await tab.evaluate(async () => {
        const island = document.querySelector('.composer-island');
        const prompt = document.querySelector('.approval-prompt');
        const probe = document.createElement('div');
        probe.className = 'composer-island';
        document.body.append(probe);
        const neutral = getComputedStyle(probe).boxShadow;
        probe.remove();
        return {
          mode: island.dataset.mode,
          edge: getComputedStyle(island).boxShadow,
          neutral,
          promptBorder: getComputedStyle(prompt).borderTopWidth,
          lines: prompt.querySelectorAll('.approval-reason, .approval-note, .approval-scope').length,
          buttons: [...prompt.querySelectorAll('.approval-buttons > .approval-button')].map((b) => ({
            label: b.querySelector('.approval-button-label').textContent,
            title: b.title,
            described: (b.getAttribute('aria-describedby') || '')
              .split(' ')
              .filter(Boolean)
              .map((id) => {
                const node = document.getElementById(id);
                const r = node.getBoundingClientRect();
                return { text: node.textContent, seen: r.width > 1 && r.height > 1 };
              }),
          })),
          face: prompt.querySelector('.approval-face, .approval-need-dot'),
        };
      });
      const at = `${scenario} ${theme} ${JSON.stringify(m)}`;
      assert.equal(m.mode, 'approval');
      assert.equal(m.edge, m.neutral, `${at}: the approval island keeps the neutral edge, no amber ring`);
      assert.equal(m.promptBorder, '0px', `${at}: docked, the card draws no border of its own`);
      assert.equal(m.lines, 0, `${at}: no reason, note or scope line`);
      assert.equal(m.face, null, `${at}: title, plate and buttons only: no face above the title`);
      const always = m.buttons.find((b) => b.label === 'Always allow');
      if (always) assert.match(always.title, /won't ask again/, `${at}: the scope is the tooltip of Always allow`);
      for (const button of m.buttons) {
        if (button.label !== 'Always allow') {
          assert.ok(button.title === button.label || /click/.test(button.title), `${at}: ${button.label} title`);
        }
      }
      if (scenario !== 'standard') {
        const allow = m.buttons.at(-1);
        assert.equal(allow.title, 'Allowing takes a click; Enter does not allow.');
        assert.deepEqual(
          allow.described,
          [{ text: 'Allowing takes a click; Enter does not allow.', seen: false }],
          `${at}: the click note is the allow's hidden accessible description`
        );
      }
    }
  }
  // Off the dock (a floating or held card) the frame is the neutral border.
  await tab.evaluate(() => document.documentElement.removeAttribute('data-mixdog-theme'));
  await idle(tab);
  const floating = await tab.evaluate(() => {
    const prompt = document.querySelector('.approval-prompt').cloneNode(true);
    document.body.append(prompt);
    const probe = document.createElement('div');
    probe.style.borderColor = 'var(--mx-border-muted)';
    document.body.append(probe);
    const style = getComputedStyle(prompt);
    const result = {
      width: style.borderTopWidth,
      color: style.borderTopColor,
      neutral: getComputedStyle(probe).borderTopColor,
    };
    prompt.remove();
    probe.remove();
    return result;
  });
  assert.equal(floating.width, '1px');
  assert.equal(floating.color, floating.neutral, 'a floating card has the neutral border');
});

test('phone: on a very short viewport (keyboard up) nothing overlaps: title, the recipient row and the buttons stay apart, the island scrolls if it must', async (t) => {
  const tab = await page(t, { phone: true });
  const settle = () => idle(tab);
  for (const [width, height] of [
    [375, 376],
    [390, 400],
  ]) {
    await tab.setViewport({ width, height });
    await tab.evaluate(() => window.__renderPhone('email'));
    await settle();
    const m = await tab.evaluate(() => window.__shortMeasure());
    if (process.env.APPROVAL_SHOTS)
      await tab.screenshot({ path: `${process.env.APPROVAL_SHOTS}/short-${width}x${height}.png` });
    const at = `${width}×${height} ${JSON.stringify(m)}`;
    const first = m.buttons[0];
    assert.ok(m.title.bottom <= m.preview.top + 0.5, `${at}: the title sits above the preview`);
    assert.ok(m.preview.bottom <= first.top + 0.5, `${at}: the buttons never cover the preview`);
    assert.ok(
      m.row.bottom <= m.preview.bottom + 0.5 && m.row.top >= m.preview.top - 0.5,
      `${at}: the recipient row shows whole`
    );
    assert.ok(m.title.top >= m.island.top - 0.5, `${at}: the title is not cut off at the top`);
    if (m.island.scrolls)
      assert.equal(m.sticky, 'static', `${at}: a scrolling island does not float the buttons over the content`);
    else assert.ok(first.bottom <= m.island.bottom + 0.5, `${at}: the buttons are on screen`);
  }
});

test('phone: the docked card keeps its buttons on screen (411×806, and 470px / 400px with the keyboard)', async (t) => {
  const tab = await page(t, { phone: true });
  const settle = () => idle(tab);
  const check = (m, label) => {
    const at = `${label} ${JSON.stringify(m)}`;
    assert.ok(
      m.island.top >= m.conversationTop + APPROVAL_TOP_GAP - 0.5,
      `${at}: the island stays in the pane, a gap clear of its top edge`
    );
    assert.ok(m.island.overflow <= 1, `${at}: nothing is clipped or scrolled away in the island`);
    assert.ok(m.promptOverflow <= 1, `${at}: nothing spills out of the card`);
    for (const node of m.kept) {
      // Inside the island, above the card's own bottom padding.
      assert.ok(
        node.top >= m.island.top - 0.5 &&
          node.bottom <= m.island.bottom - m.padBottom + 0.5 &&
          node.bottom <= m.viewport,
        `${at}: ${node.name} is visible, the card's bottom padding kept`
      );
    }
    if (m.preview) {
      // The approved content stays readable: three lines, or all of it.
      assert.ok(
        m.preview.height >= Math.min(m.preview.natural, m.preview.threeLines) - 0.5,
        `${at}: the preview stays readable`
      );
      if (m.preview.amount !== null) assert.ok(m.preview.amount, `${at}: the amount shows whole`);
    }
    const fit = m.fit ? m.fit.split(' ') : [];
    assert.deepEqual(fit, FIT_ORDER.slice(0, fit.length), `${at}: space is reclaimed in the defined order`);
    assert.ok(!fit.includes('scroll'), `${at}: the card fits without scrolling`);
    // One row of equal buttons across the card.
    assert.equal(new Set(m.kept.map((node) => Math.round(node.top))).size, 1, `${at}: one row`);
    assert.ok(
      m.kept.every((node) => near(node.width, m.kept[0].width)),
      `${at}: equal widths`
    );
    const across = m.kept.reduce((sum, node) => sum + node.width, 0) + 8 * (m.kept.length - 1);
    assert.ok(near(across, m.plateWidth), `${at}: the buttons span the plate's width`);
  };
  for (const height of [806, 470, 400]) {
    await tab.setViewport({ width: 411, height });
    await tab.evaluate(() => window.__renderPhone('payment'));
    await settle();
    const pay = await tab.evaluate(() => window.__phoneMeasure());
    assert.equal(pay.kept.length, 2, 'two buttons');
    check(pay, `payment ${height}px`);
    if (height === 806) assert.equal(pay.fit, '', 'a tall room reclaims nothing');
    await tab.evaluate(() => window.__renderPhone('email'));
    await settle();
    const m = await tab.evaluate(() => window.__phoneMeasure());
    assert.equal(m.kept.length, 3, 'three buttons');
    check(m, `${height}px`);
    assert.ok(m.previewScrolls, `${height}px: the tall preview gives way first and scrolls`);
  }
});

test('desktop: in a short pane (1200×340, 1200×300) the approval card never sits under the model line and the buttons are hit-testable', async (t) => {
  const tab = await page(t);
  const settle = () => idle(tab);
  for (const height of [340, 300, 280]) {
    await tab.setViewport({ width: 1200, height });
    await tab.evaluate(() => window.__renderDesktopShell());
    await settle();
    const m = await tab.evaluate(() => window.__desktopShortMeasure());
    if (process.env.APPROVAL_SHOTS)
      await tab.screenshot({ path: `${process.env.APPROVAL_SHOTS}/desktop-short-${height}.png` });
    const at = `1200×${height} ${JSON.stringify(m)}`;
    const fit = m.fit ? m.fit.split(' ') : [];
    assert.deepEqual(fit, FIT_ORDER.slice(0, fit.length), `${at}: any space reclaimed in the defined order`);
    assert.ok(m.island.top >= 0, `${at}: the island stays inside the pane`);
    assert.ok(m.island.bottom <= m.line.top + 0.5, `${at}: the island ends above the model line`);
    for (const [i, hit] of m.hit.entries()) {
      assert.ok(hit.onScreen && hit.inButton, `${at}: button ${i} is visible and hit-testable`);
      assert.ok(m.buttons[i].bottom <= m.line.top + 0.5, `${at}: button ${i} is not under the model line`);
    }
  }
});
test('desktop: a waiting card takes the composer row; the composer is back with its draft once the card is answered', async (t) => {
  const tab = await page(t);
  const settle = () => idle(tab);
  await tab.setViewport({ width: 1200, height: 800 });
  await tab.evaluate(() => window.__renderDesktopShell(false));
  await settle();
  await tab.evaluate(() => {
    document.querySelector('form.composer textarea').value = 'my unsent draft';
  });
  const composer = () =>
    tab.evaluate(() => {
      const form = document.querySelector('form.composer');
      return { shown: form.getClientRects().length > 0, draft: form.querySelector('textarea').value };
    });
  await tab.evaluate(() => window.__renderDesktopShell(true));
  await settle();
  assert.deepEqual(await composer(), { shown: false, draft: 'my unsent draft' }, 'hidden while the card waits');
  await tab.evaluate(() => window.__renderDesktopShell(false));
  await settle();
  assert.deepEqual(await composer(), { shown: true, draft: 'my unsent draft' }, 'back with its draft');
});

test('a card that docks while the user types takes none of their keys; it answers keys once they Tab to it', async (t) => {
  const tab = await page(t);
  await tab.setViewport({ width: 1200, height: 800 });
  await tab.evaluate(() => {
    window.__pressed = [];
    window.__renderDesktopShell(false);
  });
  await idle(tab);
  await tab.focus('form.composer textarea');
  await tab.keyboard.type(' still typing');
  const draft = await tab.evaluate(() => document.querySelector('form.composer textarea').value);
  // The card docks mid-sentence and the composer row hides under the caret.
  await tab.evaluate(() => window.__renderDesktopShell(true));
  await idle(tab);
  await keysOpen(tab);
  await tab.keyboard.type(' more');
  await tab.keyboard.press('Enter');
  await tab.keyboard.press('Escape');
  await idle(tab);
  assert.deepEqual(await tab.evaluate(() => window.__pressed), [], 'keys meant for the chat answer nothing');
  assert.equal(
    await tab.evaluate(() => document.activeElement?.closest('.approval-prompt') ?? null),
    null,
    'the card took no focus on its own'
  );
  assert.equal(
    await tab.evaluate(() => document.querySelector('form.composer textarea').value),
    draft,
    'the draft keeps what was typed up to the card'
  );
  // Coming to the card on purpose hands it the keys.
  await tab.keyboard.press('Tab');
  assert.ok(
    await tab.evaluate(() => Boolean(document.activeElement?.closest('.approval-prompt'))),
    'Tab reaches the card'
  );
  await tab.keyboard.press('Escape');
  assert.deepEqual(await tab.evaluate(() => window.__pressed), ['deny:'], 'Esc on the card denies');
  // Answered: the composer is back, its draft intact.
  await tab.evaluate(() => window.__renderDesktopShell(false));
  await idle(tab);
  assert.deepEqual(
    await tab.evaluate(() => {
      const field = document.querySelector('form.composer textarea');
      return { shown: field.getClientRects().length > 0, value: field.value };
    }),
    { shown: true, value: draft }
  );
});

const SITES = [
  { url: 'https://forum.example.com/login', pageTitle: 'Community Forum | Login' },
  { url: 'https://anmeldung.sehrlangerunternehmensnameohnebindestriche.example.com/login' },
];
const SIGN_IN_STEPS = [
  ...['asked', 'open', 'refused', 'form', 'code'],
  // Saved accounts; with the page already in view; and 다른 계정 입력 picked there.
  ...['accounts', 'accounts-in-view', 'accounts-by-hand'],
];
const DONE = { en: 'Done', de: 'Fertig', ko: '완료' };

/** Every step at each size, in English, German (long labels) and Korean (short ones), on a site with a short name and one with none but a long host. */
async function eachSignIn(tab, { sizes, paired, shot }, check) {
  for (const [width, height] of sizes) {
    await tab.setViewport({ width, height });
    for (const language of ['en', 'de', 'ko']) {
      for (const step of SIGN_IN_STEPS) {
        for (const site of SITES) {
          // A paired phone never types a secret or holds a saved login; its touch sizes hold wherever they show.
          const phone = paired && ['asked', 'open', 'refused'].includes(step);
          await tab.evaluate((scene) => window.__renderSignIn(scene), { step, site, language, paired: phone });
          await idle(tab);
          const m = await tab.evaluate(() => window.__signInMeasure());
          if (process.env.APPROVAL_SHOTS && site === SITES[0])
            await tab.screenshot({
              path: `${process.env.APPROVAL_SHOTS}/sign-in-${shot}-${step}-${width}x${height}-${language}.png`,
            });
          const at = `${step} ${width}×${height} ${language} ${JSON.stringify(m)}`;
          assert.equal(m.step, step.startsWith('accounts') ? 'accounts' : step, at);
          if (step.startsWith('accounts-')) assert.equal(m.buttons[1].label, DONE[language], at);
          assert.ok(m.card.left >= 0 && m.card.right <= width, `${at}: the card is inside the pane`);
          assert.deepEqual([m.outside, m.clipped], [[], []], `${at}: nothing is cut or leaves the card`);
          assert.deepEqual(
            m.buttons.map((button) => button.tone),
            [...Array(m.buttons.length - 1).fill(''), 'primary'],
            `${at}: one filled button, the last`
          );
          const [first] = m.buttons;
          for (const [i, button] of m.buttons.entries()) {
            assert.ok(near(button.width, first.width), `${at}: equal widths`);
            assert.ok(near(button.top, first.top) && near(button.height, first.height), `${at}: one row`);
            if (i > 0) assert.ok(button.left > m.buttons[i - 1].right, `${at}: left to right, apart`);
          }
          assert.ok(near(m.buttons.at(-1).right, m.card.right - m.padding), `${at}: the filled button is rightmost`);
          assert.ok(m.island.top >= -0.5 && m.buttons.at(-1).bottom <= height, `${at}: the buttons stay in view`);
          check(m, at, { width, height, step, site });
        }
      }
    }
  }
}

test('the sign-in card at every step: buttons of one width, 80px at least, beside the site while there is room and under it in a narrow pane; nothing clips, German included', async (t) => {
  const tab = await page(t);
  const sizes = [
    [1160, 740],
    [620, 640],
    [360, 640],
    [320, 640],
  ];
  await eachSignIn(tab, { sizes, paired: false, shot: 'pc' }, (m, at, { width, step, site }) => {
    // A pane of the least width has no room for three such buttons: they share it.
    if (width > 320) assert.ok(m.buttons[0].width >= 80, `${at}: a button's least width`);
    assert.ok(m.buttons[0].height >= 30, `${at}: a button's least height`);
    const beside = m.buttons[0].left >= m.site.right && m.buttons[0].top < m.site.bottom;
    if (width === 1160 && site === SITES[0])
      assert.equal(beside, ['asked', 'open', 'refused'].includes(step), `${at}: beside the site, under what is typed`);
    if (width <= 360) assert.equal(beside, false, `${at}: under the site`);
  });
});

test('the sign-in card on a phone: every touch target 40px, the buttons share the card’s width, the keyboard up or not', async (t) => {
  const tab = await page(t, { phone: true });
  const sizes = [
    [390, 844],
    [390, 508],
    [360, 640],
    [360, 400],
  ];
  await eachSignIn(tab, { sizes, paired: true, shot: 'phone' }, (m, at) => {
    for (const target of [...m.buttons, ...m.rows]) assert.ok(target.height >= 40, `${at}: a finger's height`);
    assert.ok(near(m.buttons[0].left, m.card.left + m.padding), `${at}: the buttons span the card`);
  });
});

test('a title that names the host stands alone, centred beside the icon, in a card of the same height; the icon that comes later moves nothing', async (t) => {
  const icon = `data:image/svg+xml;base64,${btoa('<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"/>')}`;
  for (const phone of [false, true]) {
    const tab = await page(t, { phone });
    await tab.setViewport({ width: phone ? 390 : 1160, height: 740 });
    const measure = async (site) => {
      await tab.evaluate((shown) => window.__renderSignIn(shown), {
        step: 'asked',
        site,
        language: 'ko',
        paired: false,
      });
      await idle(tab);
      return tab.evaluate(() => window.__signInMeasure());
    };
    const lined = await measure(SITES[0]);
    const alone = await measure({ url: 'https://quasarzone.com/login' });
    const middle = (box) => (box.top + box.bottom) / 2;
    const at = JSON.stringify({ phone, alone, lined });
    assert.ok(near(middle(alone.title), middle(alone.icon)), `${at}: centred beside the icon`);
    assert.ok(near(alone.card.height, lined.card.height), `${at}: as tall as with a line`);
    assert.equal(alone.iconShown, false);
    await tab.evaluate((read) => window.__siteRead('https://quasarzone.com', read), icon);
    await tab.waitForFunction(() => document.querySelector('.approval-site-icon img')?.complete);
    await idle(tab);
    const later = await tab.evaluate(() => window.__signInMeasure());
    assert.deepEqual({ ...later, iconShown: false }, alone, `${at}: nothing moved`);
  }
});

test('the sign-in card in the dark and the light theme: its text turns with the theme, the filled button stays readable', async (t) => {
  const tab = await page(t);
  await tab.setViewport({ width: 1160, height: 740 });
  const scene = { step: 'open', site: SITES[0], language: 'en', paired: false };
  const ink = {};
  for (const theme of ['dark', 'light']) {
    await tab.evaluate((name) => document.documentElement.setAttribute('data-mixdog-theme', name), theme);
    await tab.evaluate((shown) => window.__renderSignIn(shown), scene);
    await idle(tab);
    const m = await tab.evaluate(() => window.__signInMeasure());
    ink[theme] = m.titleInk;
    assert.ok(m.primaryContrast >= 4.5, `${theme}: ${m.primaryContrast}`);
  }
  assert.ok(ink.dark > 0.5 && ink.light < 0.1, JSON.stringify(ink));
});

test('a long page title and a pinned page address each stay on one truncating line at desktop and phone widths', async (t) => {
  const tab = await page(t);
  const longTitle =
    'Exclusive Limited-Time Checkout Confirmation Offer With Extra Promotional Banner Text To Spoof A Long Page Title That Never Ends';
  const realAddress = 'secure-checkout.payments-bank.example/confirm/order-42/with/a/very/long/path/segment';
  for (const [width, height] of [
    [1200, 800],
    [375, 667],
    [340, 600],
  ]) {
    await tab.setViewport({ width, height });
    await tab.evaluate((args) => window.__renderPinnedAddress(args.longTitle, args.realAddress), {
      longTitle,
      realAddress,
    });
    await idle(tab);
    const m = await tab.evaluate(() => window.__pinnedAddressMeasure());
    const at = `${width}×${height} ${JSON.stringify(m)}`;
    assert.equal(m.pinned, true, `${at}: head marks pinned address`);
    assert.equal(m.titleSingleLine, true, `${at}: title stays single-line`);
    assert.equal(m.titleTruncated, true, `${at}: long title truncates`);
    assert.equal(m.addressText, realAddress, `${at}: real address text intact`);
    assert.equal(m.addressTextOverflow, 'ellipsis', `${at}: address truncates with ellipsis`);
    assert.equal(m.addressWhiteSpace, 'nowrap', `${at}: address stays on one line`);
    assert.equal(m.addressInsideHead, true, `${at}: real address stays inside plate bounds`);
    assert.equal(m.addressBelowTitle, true, `${at}: real address sits on its own row below the title`);
    assert.ok(m.addressHeight > 0 && m.addressHeight <= 32, `${at}: address stays one line high`);
  }
});
