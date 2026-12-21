// The language helpers and the small recovery catalog are prepended by i18n:sync.
// Resolve outside the installed-app branch: browser tabs and Electron need the
// same preference when the main application bundle cannot boot.
var mixdogStoredLanguage;
try {
  mixdogStoredLanguage = localStorage.getItem(UI_LANGUAGE_STORAGE_KEY);
} catch (error) {}
var mixdogUiLanguage = selectUiLanguage(
  mixdogStoredLanguage,
  navigator.languages && navigator.languages.length ? navigator.languages : [navigator.language]
);
document.documentElement.lang = mixdogUiLanguage;
function bootT(key) {
  return (BOOT_UI_CATALOGS[mixdogUiLanguage] || {})[key] || key;
}

var mixdogSurface = null;
if (!/Electron/i.test(navigator.userAgent)) {
  mixdogSurface = readSurfaceProbe(navigator, window);
  const mixdogViewport = document.querySelector('meta[name="viewport"]');
  if (mixdogViewport) {
    mixdogViewport.setAttribute(
      'content',
      'width=device-width, initial-scale=1.0, minimum-scale=1.0, maximum-scale=1.0, user-scalable=no, viewport-fit=cover, interactive-widget=resizes-content'
    );
  }
  const mixdogLayoutWidth = Number(window.innerWidth) || Number(document.documentElement.clientWidth) || 0;
  if (usesPhoneLayout(mixdogSurface, mixdogLayoutWidth)) {
    document.documentElement.dataset.mixdogMobileTabs = '';
    if (isIosDevice(mixdogSurface)) document.documentElement.dataset.mixdogIosWeb = '';
  }
}

// First-paint theme: resolve the stored preference before any CSS evaluates.
// Pin the dark default before reading storage: the document also accepts light,
// so Android can otherwise show light system chrome until the app mounts.
document.documentElement.style.colorScheme = 'dark';
var mixdogLight = false;
try {
  const mixdogThemePref = localStorage.getItem('mixdog.desktop-theme-preference');
  mixdogLight =
    mixdogThemePref === 'white' ||
    (mixdogThemePref === 'system' && window.matchMedia && window.matchMedia('(prefers-color-scheme: light)').matches);
  // Match App's default: only an explicit System choice follows the OS.
  // Fresh profiles and the retired Gray preference both start dark.
  if (mixdogLight) {
    document.documentElement.dataset.mixdogTheme = 'light';
    document.documentElement.style.colorScheme = 'light';
  }
} catch (error) {
  /* default dark */
}

var mixdogBootSig = '';
try {
  const mixdogSigHost = document.getElementById('mixdog-first-screen');
  const mixdogSigLinks =
    mixdogSigHost && mixdogSigHost.content ? mixdogSigHost.content.querySelectorAll('link[rel="modulepreload"]') : [];
  let mixdogSigHash = 0;
  for (let mixdogSigIndex = 0; mixdogSigIndex < mixdogSigLinks.length; mixdogSigIndex += 1) {
    const mixdogSigHref = mixdogSigLinks[mixdogSigIndex].getAttribute('href') || '';
    for (let mixdogSigChar = 0; mixdogSigChar < mixdogSigHref.length; mixdogSigChar += 1) {
      mixdogSigHash = (mixdogSigHash * 31 + mixdogSigHref.charCodeAt(mixdogSigChar)) | 0;
    }
  }
  if (mixdogSigLinks.length) mixdogBootSig = String(mixdogSigHash);
} catch (error) {
  /* an unreadable hint list is a build nothing is recorded for */
}
window.mixdogBootSig = mixdogBootSig;
window.mixdogThemeInputs = () => {
  var preference = '';
  var userTheme = '';
  var systemLight = false;
  try {
    preference = localStorage.getItem('mixdog.desktop-theme-preference') || '';
    userTheme = localStorage.getItem('mixdog.desktop.user-theme.v1') || '';
    systemLight = Boolean(window.matchMedia && window.matchMedia('(prefers-color-scheme: light)').matches);
  } catch (error) {
    /* unreadable storage resolves like a fresh profile */
  }
  return preference + '|' + (systemLight ? '1' : '0') + '|' + userTheme;
};
var mixdogSkinned = false;
var mixdogUserThemed = false;
try {
  const mixdogBootRaw = localStorage.getItem('mixdog.desktop.skin-boot.v1');
  const mixdogBoot = mixdogBootRaw ? JSON.parse(mixdogBootRaw) : null;
  const mixdogBootSkin = mixdogBoot && mixdogBoot.skin;
  const mixdogBootTheme = mixdogBoot && mixdogBoot.userTheme;
  let mixdogBootPicture = '';
  let mixdogBootAttributes = null;
  let mixdogBootVars = null;
  let mixdogBootImage = null;
  let mixdogBootValid =
    Boolean(mixdogBoot) &&
    mixdogBoot.v === 1 &&
    mixdogBoot.sig === mixdogBootSig &&
    mixdogBoot.inputs === window.mixdogThemeInputs() &&
    Boolean(mixdogBootSkin || mixdogBootTheme);
  if (mixdogBootValid && mixdogBootSkin) {
    mixdogBootAttributes = mixdogBootSkin.attributes;
    mixdogBootVars = mixdogBootSkin.vars;
    mixdogBootImage = mixdogBootSkin.image;
    mixdogBootValid =
      Boolean(mixdogBootAttributes) &&
      typeof mixdogBootAttributes['data-mixdog-skin'] === 'string' &&
      Boolean(mixdogBootVars) &&
      Object.keys(mixdogBootAttributes).every(
        (name) => /^data-mixdog-skin(-plate|-photo)?$/.test(name) && typeof mixdogBootAttributes[name] === 'string'
      ) &&
      Object.keys(mixdogBootVars).every(
        (name) => /^--mx-skin-[a-z0-9-]+$/.test(name) && typeof mixdogBootVars[name] === 'string'
      );
    if (mixdogBootValid && mixdogBootImage) {
      if (typeof mixdogBootImage.url === 'string') {
        mixdogBootValid = /^url\("[^"\\]*"\)$/.test(mixdogBootImage.url);
        mixdogBootPicture = mixdogBootImage.url;
      } else {
        // A custom picture stays under its own key (a data URL too large to copy).
        const mixdogBootCustom =
          mixdogBootImage.custom === 'mixdog.desktop.skin-custom-image.v1'
            ? localStorage.getItem(mixdogBootImage.custom)
            : null;
        mixdogBootValid = Boolean(mixdogBootCustom);
        mixdogBootPicture = 'url("' + mixdogBootCustom + '")';
      }
    }
  }
  if (mixdogBootValid && mixdogBootTheme) {
    mixdogBootValid =
      typeof mixdogBootTheme.id === 'string' && typeof mixdogBootTheme.css === 'string' && mixdogBootTheme.id !== '';
  }
  if (mixdogBootValid) {
    const mixdogBootRoot = document.documentElement;
    // The appearance the recorded values were computed for (a single-appearance
    // user theme can differ from the stored preference).
    if (mixdogBoot.themeId === 'basic' || mixdogBoot.themeId === 'light') {
      mixdogLight = mixdogBoot.themeId === 'light';
      mixdogBootRoot.dataset.mixdogTheme = mixdogBoot.themeId;
      mixdogBootRoot.style.colorScheme = mixdogLight ? 'light' : 'dark';
    }
    if (mixdogBootSkin) {
      for (var mixdogBootName in mixdogBootAttributes) {
        mixdogBootRoot.setAttribute(mixdogBootName, mixdogBootAttributes[mixdogBootName]);
      }
      for (var mixdogBootVar in mixdogBootVars) {
        mixdogBootRoot.style.setProperty(mixdogBootVar, mixdogBootVars[mixdogBootVar]);
      }
      if (mixdogBootPicture) {
        mixdogBootRoot.style.setProperty('--mx-skin-image', mixdogBootPicture);
        // Fetch and decode the picture now, not when the bundle's CSS first asks for it.
        const mixdogPictureImage = new Image();
        mixdogPictureImage.src = mixdogBootPicture.slice(5, -2);
        if (mixdogPictureImage.decode) mixdogPictureImage.decode().catch(() => {});
        window.mixdogBootPictureImage = mixdogPictureImage;
      }
      // The picture needs its plates in the SAME frame: until the app mounts
      // (#root is empty) the frame and veil plates are drawn over it here. The
      // boot cover (19-studio.css) wears the identical wash once it exists.
      const mixdogWashSheet = document.createElement('style');
      mixdogWashSheet.id = 'mixdog-boot-skin';
      mixdogWashSheet.textContent =
        'html[data-mixdog-skin] body::after{content:"";position:fixed;z-index:-1;inset:0;pointer-events:none;opacity:0;' +
        'background:linear-gradient(var(--mx-skin-veil),var(--mx-skin-veil)),var(--mx-skin-frame)}' +
        'html[data-mixdog-skin] body:has(> #root:empty)::after{opacity:1}';
      document.head.appendChild(mixdogWashSheet);
      mixdogSkinned = true;
    }
    if (mixdogBootTheme) {
      mixdogBootRoot.dataset.mixdogUserTheme = mixdogBootTheme.id;
      const mixdogThemeSheet = document.createElement('style');
      mixdogThemeSheet.id = 'mixdog-user-theme';
      mixdogThemeSheet.textContent = mixdogBootTheme.css;
      document.head.appendChild(mixdogThemeSheet);
      mixdogUserThemed = true;
    }
  }
} catch (error) {
  /* a corrupt record paints nothing here; the bundle paints the skin later */
}

// Desktop-only hints (required desktop bootstrap chunks, chosen locale,
// first-screen stylesheets and critical fonts) stay inert in the template so a
// phone never fetches them ahead of its relay transport; Electron promotes
// them here, overlapping their reads with the entry script and i18n setup.
if (/Electron/i.test(navigator.userAgent)) {
  let mixdogCustomUiFont = false;
  try {
    const mixdogFontsRaw = localStorage.getItem('mixdog.desktop.fonts.v1');
    const mixdogFonts = mixdogFontsRaw ? JSON.parse(mixdogFontsRaw) : null;
    mixdogCustomUiFont = Boolean(mixdogFonts && typeof mixdogFonts.ui === 'string' && mixdogFonts.ui.trim());
  } catch (error) {
    /* unreadable font settings resolve like the built-in stack */
  }
  const mixdogDesktopHintHost = document.getElementById('mixdog-first-screen');
  const mixdogDesktopHints =
    mixdogDesktopHintHost && mixdogDesktopHintHost.content
      ? mixdogDesktopHintHost.content.querySelectorAll('link[data-mixdog-surface="desktop"]')
      : [];
  for (let mixdogDesktopIndex = 0; mixdogDesktopIndex < mixdogDesktopHints.length; mixdogDesktopIndex += 1) {
    const mixdogDesktopHint = mixdogDesktopHints[mixdogDesktopIndex];
    const mixdogDesktopLocale = mixdogDesktopHint.getAttribute('data-mixdog-locale');
    if (mixdogDesktopLocale && mixdogDesktopLocale !== mixdogUiLanguage) continue;
    if (mixdogCustomUiFont && mixdogDesktopHint.getAttribute('data-mixdog-font-role') === 'ui') continue;
    const mixdogDesktopLink = document.importNode(mixdogDesktopHint, true);
    const mixdogDesktopHref = mixdogDesktopHint.getAttribute('href');
    if (mixdogDesktopHref) mixdogDesktopLink.href = new URL(mixdogDesktopHref, document.baseURI).href;
    document.head.appendChild(mixdogDesktopLink);
  }
}

var mixdogInstalledApp = false;
try {
  mixdogInstalledApp =
    mixdogSurface !== null &&
    isTouchDevice(mixdogSurface) &&
    Boolean(
      (window.matchMedia && window.matchMedia('(display-mode: standalone)').matches) || navigator.standalone === true
    );
} catch (error) {
  /* an unreadable display mode is treated as a browser tab */
}
try {
  if (!mixdogInstalledApp) mixdogInstalledApp = localStorage.getItem('mixdog.directBrowser') === '1';
} catch (error) {
  /* storage this origin cannot read holds no direct-connect mark */
}
// The Mixdog phone app's web view reports neither mark, so it skips the gate below; its first screen is the same.
if (mixdogInstalledApp || /MixdogApp\//.test(navigator.userAgent)) {
  const mixdogHintHost = document.getElementById('mixdog-first-screen');
  const mixdogHints = mixdogHintHost && mixdogHintHost.content ? mixdogHintHost.content.querySelectorAll('link') : [];
  // Locale chunks stay inert in the template; only this device's catalog
  // joins the first network fan-out.
  for (let mixdogHintIndex = 0; mixdogHintIndex < mixdogHints.length; mixdogHintIndex += 1) {
    const mixdogHint = mixdogHints[mixdogHintIndex];
    const mixdogHintLocale = mixdogHint.getAttribute('data-mixdog-locale');
    if (mixdogHintLocale && mixdogHintLocale !== mixdogUiLanguage) continue;
    if (mixdogHint.hasAttribute('data-mixdog-surface')) continue;
    const mixdogLink = document.createElement('link');
    // With no gate over the first paint a style applied this early would show: it is only fetched, as the bundle asks for it.
    const mixdogFetchOnly = !mixdogInstalledApp && mixdogHint.getAttribute('rel') === 'stylesheet';
    mixdogLink.rel = mixdogFetchOnly ? 'preload' : mixdogHint.getAttribute('rel');
    if (mixdogFetchOnly) mixdogLink.setAttribute('as', 'style');
    if (mixdogFetchOnly || mixdogHint.hasAttribute('crossorigin')) mixdogLink.crossOrigin = 'anonymous';
    if (mixdogHint.hasAttribute('fetchpriority')) {
      mixdogLink.setAttribute('fetchpriority', mixdogHint.getAttribute('fetchpriority'));
    }
    // The bundle's module-preload helper skips a dependency only when a link's href attribute equals the absolute URL.
    mixdogLink.href = new URL(mixdogHint.getAttribute('href'), document.baseURI).href;
    document.head.appendChild(mixdogLink);
  }
}
if (mixdogInstalledApp) {
  const mixdogGate = document.createElement('style');
  mixdogGate.id = 'mixdog-boot-gate';
  // Colours: --mx-window-band of each theme in desktop/01-tokens.css.
  const mixdogGateBand = mixdogLight ? '#f7f7f7' : '#181818';
  mixdogGate.textContent =
    'html[data-mixdog-booting]{background:' +
    (mixdogSkinned
      ? 'var(--mx-skin-tint,' + mixdogGateBand + ')'
      : mixdogUserThemed
        ? 'var(--mx-window-band,' + mixdogGateBand + ')'
        : mixdogGateBand) +
    '}' +
    (mixdogSkinned
      ? // The boot wash (above) stays through the gate and fades out with the
        // reveal, in step with #root fading in.
        'html[data-mixdog-skin] body::after{transition:opacity 160ms ease-out}' +
        'html[data-mixdog-booting][data-mixdog-skin] body::after{opacity:1}'
      : '') +
    'html[data-mixdog-booting] #root{opacity:0}' +
    '#root{transition:opacity 160ms ease-out}';
  document.documentElement.dataset.mixdogBooting = '';
  document.head.appendChild(mixdogGate);
  let mixdogGateTimer = 0;
  window.mixdogRevealApp = () => {
    if (mixdogGateTimer) {
      clearTimeout(mixdogGateTimer);
      mixdogGateTimer = 0;
    }
    if (!document.documentElement.hasAttribute('data-mixdog-booting')) return;
    document.documentElement.removeAttribute('data-mixdog-booting');
    // Drop the gate once the fade has run: nothing below it needs a permanent
    // transition on #root.
    setTimeout(() => {
      if (mixdogGate.parentNode) mixdogGate.parentNode.removeChild(mixdogGate);
    }, 400);
  };
  // A bundle that never boots must not leave a blank band on screen.
  mixdogGateTimer = setTimeout(() => {
    window.mixdogRevealApp();
  }, 30000);
}

// Surface bundle failures on remote browsers where devtools may be unavailable.
(() => {
  var errors = [];
  var settled = false;
  var deadlineReached = false;
  var previousFocus = null;
  function clearOverlay() {
    var layer = document.getElementById('mixdog-boot-error');
    if (layer) {
      const restoreFocus = layer.contains(document.activeElement);
      layer.remove();
      if (restoreFocus && previousFocus && previousFocus.isConnected) previousFocus.focus();
    }
  }
  function hasStarted() {
    var root = document.getElementById('root');
    return Boolean(root && root.childElementCount > 0);
  }
  // Only the start-up dialog shows these: once the app has started, none is kept.
  function keep(text) {
    if (settled) return false;
    errors.push(text);
    return true;
  }
  var observer = new MutationObserver(() => {
    if (hasStarted()) {
      settled = true;
      clearOverlay();
      observer.disconnect();
    } else if (document.getElementById('mixdog-remote-pairing')) {
      clearOverlay();
    }
  });
  observer.observe(document.documentElement, { childList: true, subtree: true });
  function overlay() {
    if (!deadlineReached || !document.body || settled || hasStarted()) return;
    if (document.getElementById('mixdog-remote-pairing')) {
      clearOverlay();
      return;
    }
    // The boot gate hides #root, so a failure message must not sit behind a
    // reveal that will never arrive.
    if (window.mixdogRevealApp) window.mixdogRevealApp();
    var div = document.getElementById('mixdog-boot-error');
    if (!div) {
      div = document.createElement('div');
      div.id = 'mixdog-boot-error';
      div.style.cssText =
        'position:fixed;inset:0;z-index:99999;padding:24px;overflow:auto;' +
        'display:grid;place-items:center;background:rgba(0,0,0,.45);' +
        'color:#e9e9e9;font:400 14px/22px system-ui,sans-serif;';
      const card = document.createElement('div');
      card.setAttribute('role', 'alertdialog');
      card.setAttribute('aria-modal', 'true');
      card.setAttribute('aria-labelledby', 'mixdog-boot-title');
      card.setAttribute('aria-describedby', 'mixdog-boot-description');
      card.style.cssText =
        'box-sizing:border-box;width:100%;max-width:400px;' +
        'padding:24px;border:1px solid #444;border-radius:16px;background:#202024;';
      const title = document.createElement('h2');
      title.id = 'mixdog-boot-title';
      title.style.cssText = 'margin:0 0 12px;font-size:18px;';
      title.textContent = bootT('Connection is taking longer than expected');
      const description = document.createElement('p');
      description.id = 'mixdog-boot-description';
      description.textContent = bootT('The app could not start within 30 seconds. You can keep waiting or try again.');
      const details = document.createElement('details');
      details.hidden = true;
      const summary = document.createElement('summary');
      summary.textContent = bootT('Error details');
      const errorText = document.createElement('pre');
      errorText.style.cssText = 'white-space:pre-wrap;overflow-wrap:anywhere;max-height:180px;overflow:auto;';
      details.appendChild(summary);
      details.appendChild(errorText);
      const retry = document.createElement('button');
      retry.type = 'button';
      retry.textContent = bootT('Try again');
      retry.style.cssText =
        'width:100%;margin-top:16px;padding:12px;border:0;border-radius:8px;' +
        'background:#e9e9e9;color:#171719;font:inherit;cursor:pointer;';
      retry.addEventListener('click', () => {
        window.location.reload();
      });
      card.appendChild(title);
      card.appendChild(description);
      card.appendChild(details);
      card.appendChild(retry);
      // Keep keyboard focus inside the modal while recovery remains pending.
      card.addEventListener('keydown', (event) => {
        if (event.key !== 'Tab') return;
        if (details.hidden) {
          event.preventDefault();
          retry.focus();
        } else if (event.shiftKey && document.activeElement === summary) {
          event.preventDefault();
          retry.focus();
        } else if (!event.shiftKey && document.activeElement === retry) {
          event.preventDefault();
          summary.focus();
        }
      });
      div.appendChild(card);
      previousFocus = document.activeElement;
      document.body.appendChild(div);
      retry.focus();
    }
    var detailPanel = div.querySelector('details');
    detailPanel.hidden = errors.length === 0;
    div.querySelector('pre').textContent = errors.join('\n\n');
  }
  window.addEventListener(
    'error',
    (event) => {
      var target = event.target;
      if (target && target !== window && target.tagName !== 'SCRIPT' && target.tagName !== 'LINK') return;
      if (target && target !== window && (target.src || target.href)) {
        const kept = keep('failed to load: ' + (target.src || target.href));
        // Safari keeps sessionStorage for weeks, so the recovery record is keyed by the failed URL, not the tab.
        try {
          const failedUrl = String(target.src || target.href);
          const unsent = window.mixdogHasUnsentInput && window.mixdogHasUnsentInput();
          if (!unsent && sessionStorage.getItem('mixdog.shell-recovered') !== failedUrl && window.caches) {
            sessionStorage.setItem('mixdog.shell-recovered', failedUrl);
            caches.delete('mixdog-shell-v1').then(() => {
              location.reload();
            });
            return;
          }
        } catch (recoveryError) {
          /* fall through to the overlay */
        }
        if (!kept) return;
      } else if (
        !keep(
          String(event.message || event.type) + ' @ ' + String(event.filename || '') + ':' + String(event.lineno || 0)
        )
      ) {
        return;
      }
      setTimeout(overlay, 400);
    },
    true
  );
  window.addEventListener('unhandledrejection', (event) => {
    var reason = event.reason;
    if (!keep('unhandledrejection: ' + String((reason && (reason.stack || reason.message)) || reason))) return;
    setTimeout(overlay, 400);
  });
  setTimeout(() => {
    deadlineReached = true;
    overlay();
  }, 30000);
})();
