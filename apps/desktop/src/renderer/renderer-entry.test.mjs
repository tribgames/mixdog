import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

test('Electron installs direct core after language and reaches the app without loading phone or deferred entry modules', async (t) => {
  const { window } = installTestDom(t, { globals: { navigator: { userAgent: 'Electron/43.0.0' } } });
  window.mixdogDesktopHost = {};
  const stages = [];
  const unexpectedLoads = [];
  t.mock.module('./shell-update-state.ts', {
    namedExports: {
      installShellUpdateState: () => unexpectedLoads.push('shell-update-state'),
      recoverShellBootstrap: () => unexpectedLoads.push('shell-update-state:recover'),
    },
  });
  t.mock.module('./markdown-body-loader.ts', {
    namedExports: {
      preloadMarkdownBody: () => {
        unexpectedLoads.push('markdown-body-loader');
        return Promise.resolve();
      },
    },
  });
  t.mock.module('./touch-gestures.ts', {
    namedExports: {
      installTouchGestures: () => unexpectedLoads.push('touch-gestures'),
      installKeyboardFlick: () => unexpectedLoads.push('keyboard-flick'),
    },
  });
  t.mock.module('./i18n.ts', { namedExports: { initUiLanguage: () => stages.push('language') } });
  t.mock.module('./core-direct/install.ts', {
    namedExports: { installDirectDesktopApi: () => stages.push('desktop') },
  });
  t.mock.module('./boot-session-read.ts', { namedExports: { startRestoredSessionReads() {} } });
  t.mock.module('./bootstrap.tsx', {});

  // The real phone adapter graph needs Vite's eager import.meta.glob. The
  // desktop entry must succeed in this harness without even evaluating it.
  await import('./main.tsx');
  assert.deepEqual(stages, ['language', 'desktop']);
  assert.deepEqual(unexpectedLoads, []);
});

test('remote browser keeps shell-update recovery static when a stale lazy chunk fails to load', async (t) => {
  installTestDom(t, { globals: { navigator: { userAgent: 'Mozilla/5.0 Mobile Safari' } } });
  const events = [];
  t.mock.module('./shell-update-state.ts', {
    namedExports: {
      installShellUpdateState: () => events.push('install'),
      recoverShellBootstrap: () => events.push('recover'),
    },
  });
  t.mock.module('./remote-shim.ts', {});
  t.mock.module('./mobile-surface.ts', {
    namedExports: {
      isInstalledMobileWebAppSurface: () => true,
      isMobileDeviceSurface: () => true,
    },
  });
  t.mock.module('./markdown-body-loader.ts', {
    namedExports: { preloadMarkdownBody: () => Promise.resolve() },
  });
  t.mock.module('./font-faces-styles.ts', {});
  t.mock.module('./bootstrap-styles.ts', {});
  t.mock.module('./i18n.ts', {
    namedExports: {
      initUiLanguage: () => Promise.reject(new Error('stale chunk 404')),
    },
  });

  await assert.rejects(import('./main.tsx?remote-stale-recovery'), /stale chunk 404/);
  assert.deepEqual(events, ['install', 'recover']);
});
