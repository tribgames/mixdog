(() => {
  const specs = __MIXDOG_STEPS__;
  const secretField = new RegExp(__MIXDOG_SECRET_FIELD__, 'i');
  const cardNumberValue = new RegExp(__MIXDOG_CARD_NUMBER__);
  const secretAuto = /^(?:current-password|new-password|one-time-code|cc-(?:number|csc|exp|exp-month|exp-year))$/;
  const credentialAuto = /^(?:current-password|new-password|one-time-code)$/;
  const safeInputType = /^(?:text|search|email|url|tel|number|date|time|datetime-local|month|week|color|range|checkbox|radio)$/;
  const safeRoles = new Set(['textbox', 'searchbox', 'combobox', 'checkbox', 'radio', 'switch']);
  const buttonLikeRoles = new Set(['button', 'menuitem', 'menuitemcheckbox', 'menuitemradio', 'tab', 'switch', 'option']);
  const NODE_REG_SYM = Symbol.for('mixdog.approval.nodes');
  const compact = (value, max) => {
    const out = String(value == null ? '' : value).replace(/\s+/g, ' ').trim();
    if (!max) return out;
    const cps = Array.from(out);
    return cps.length > max ? cps.slice(0, max - 1).join('') + '…' : out;
  };
  const attr = (el, name) => (typeof el.getAttribute === 'function' ? el.getAttribute(name) || '' : '');
  // One id per element for as long as its document lives; an id is never handed to another element.
  const nodeIdentityOf = (el) => {
    if (typeof globalThis === 'undefined' || !el) return '';
    let reg = globalThis[NODE_REG_SYM];
    if (!reg) {
      reg = { token: 'w_' + Math.random().toString(36).slice(2) + '-' + Date.now().toString(36), seq: 0, ids: new WeakMap() };
      globalThis[NODE_REG_SYM] = reg;
    }
    let id = reg.ids.get(el);
    if (!id) {
      reg.seq += 1;
      id = reg.token + ':n' + reg.seq;
      reg.ids.set(el, id);
    }
    return id;
  };
  const looksLikeCardNumber = (raw) => {
    if (typeof raw !== 'string' || !cardNumberValue.test(raw)) return false;
    const digits = raw.replace(/\D/g, '');
    if (digits.length < 13 || digits.length > 19) return false;
    let sum = 0;
    for (let i = 0; i < digits.length; i += 1) {
      let val = digits.charCodeAt(digits.length - 1 - i) - 48;
      if (i % 2 === 1) {
        val *= 2;
        if (val > 9) val -= 9;
      }
      sum += val;
    }
    return sum % 10 === 0;
  };
  const controlType = (el) => {
    if (typeof el.type === 'string' && el.type) return el.type.toLowerCase();
    const tag = (el.tagName || '').toUpperCase();
    const raw = attr(el, 'type').trim().toLowerCase();
    if (tag === 'BUTTON') {
      return raw === 'button' || raw === 'reset' ? raw : 'submit';
    }
    return raw || 'text';
  };
  const roleOf = (el) => {
    const explicit = compact(attr(el, 'role')).toLowerCase();
    if (explicit) return explicit;
    const tag = (el.tagName || '').toUpperCase();
    if (tag === 'A' && el.hasAttribute && el.hasAttribute('href')) return 'link';
    if (tag === 'BUTTON' || tag === 'SUMMARY') return 'button';
    if (tag === 'TEXTAREA') return 'textarea';
    if (tag === 'SELECT') return 'combobox';
    if (tag === 'OPTION') return 'option';
    if (tag === 'INPUT') {
      const type = controlType(el);
      if (type === 'button' || type === 'submit' || type === 'reset' || type === 'image') return 'button';
      if (type === 'search') return 'searchbox';
      if (type === 'checkbox') return 'checkbox';
      if (type === 'radio') return 'radio';
      if (type === 'file') return 'file';
      return 'textbox';
    }
    return tag.toLowerCase();
  };
  const rootOf = (el) => (typeof el.getRootNode === 'function' ? el.getRootNode() : null) || el.ownerDocument || document;
  const isInteractiveControl = (el) => {
    if (!el || el.nodeType !== 1) return false;
    const tag = (el.tagName || '').toUpperCase();
    if (tag === 'BUTTON' || tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA' || tag === 'SUMMARY' || tag === 'OPTION') return true;
    if (tag === 'A' && el.hasAttribute && el.hasAttribute('href')) return true;
    if (el.isContentEditable) return true;
    const explicit = compact(attr(el, 'role')).toLowerCase();
    return Boolean(
      explicit &&
        (buttonLikeRoles.has(explicit) ||
          safeRoles.has(explicit) ||
          explicit === 'link' ||
          explicit === 'listbox' ||
          explicit === 'spinbutton')
    );
  };
  const parentAcrossShadow = (el) => {
    if (!el) return null;
    if (el.parentElement) return el.parentElement;
    const root = typeof el.getRootNode === 'function' ? el.getRootNode() : null;
    if (root && root.host && root.host !== el) return root.host;
    return null;
  };
  const enclosingControl = (el) => {
    let cur = el && el.nodeType === 3 ? el.parentElement : el;
    if (!cur || cur.nodeType !== 1) return el;
    if (isInteractiveControl(cur)) return cur;
    for (let depth = 0; cur && depth < 12; depth += 1) {
      cur = parentAcrossShadow(cur);
      if (cur && isInteractiveControl(cur)) return cur;
    }
    return el && el.nodeType === 3 ? el.parentElement : el;
  };
  const isElementHidden = (el) => {
    if (!el || el.nodeType !== 1) return false;
    if (el.hidden || attr(el, 'aria-hidden') === 'true') return true;
    if (typeof getComputedStyle === 'function') {
      const style = getComputedStyle(el);
      if (style && (style.display === 'none' || style.visibility === 'hidden' || style.visibility === 'collapse')) return true;
    }
    return false;
  };
__MIXDOG_ACCNAME__
  const associatedLabel = (el) => {
    const root = rootOf(el);
    const doc = el.ownerDocument || document;
    if (el.labels && el.labels.length) {
      const text = compact([...el.labels].map((l) => deepVisibleText(l, 0, true)).filter(Boolean).join(' '), 80);
      if (text) return text;
    }
    if (el.id) {
      const selector = 'label[for="' + String(el.id).replace(/["\\]/g, '\\$&') + '"]';
      for (const scope of root && root !== doc ? [root, doc] : [doc]) {
        if (!scope || typeof scope.querySelector !== 'function') continue;
        try {
          const lbl = scope.querySelector(selector);
          if (lbl) {
            const text = compact(deepVisibleText(lbl, 0, true), 80);
            if (text) return text;
          }
        } catch {}
      }
    }
    const parentLabel = typeof el.closest === 'function' ? el.closest('label') : null;
    if (parentLabel) {
      const text = compact(deepVisibleText(parentLabel, 0, true), 80);
      if (text) return text;
    }
    return '';
  };
  const labelOf = (el) => {
    const tag = (el.tagName || '').toUpperCase();
    const isField = tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || Boolean(el.isContentEditable);
    if (isField) {
      const type = tag === 'INPUT' ? (el.type || 'text').toLowerCase() : '';
      if (type === 'submit' || type === 'button' || type === 'reset' || type === 'image') {
        return textOf(el) || associatedLabel(el) || compact(attr(el, 'name'), 80);
      }
      return (
        associatedLabel(el) ||
        compact(attr(el, 'aria-label'), 80) ||
        labelledBy(el) ||
        compact(attr(el, 'placeholder'), 80) ||
        compact(attr(el, 'title'), 80) ||
        compact(attr(el, 'name'), 80)
      );
    }
    return textOf(el) || associatedLabel(el) || compact(attr(el, 'placeholder'), 80) || compact(attr(el, 'name'), 80);
  };
  const isVisibleCandidate = (el) => {
    if (!el || el.hidden) return false;
    if ((el.tagName || '').toUpperCase() === 'INPUT' && (el.type || '').toLowerCase() === 'hidden') return false;
    if (attr(el, 'aria-hidden') === 'true') return false;
    if (typeof el.closest === 'function' && el.closest('[hidden], [aria-hidden="true"], [inert]')) return false;
    if (typeof getComputedStyle === 'function') {
      const style = getComputedStyle(el);
      if (style && (style.display === 'none' || style.visibility === 'hidden' || style.visibility === 'collapse')) return false;
    }
    return true;
  };
  const deepElementFromPoint = (root, x, y, depth = 0) => {
    if (!root || depth > 8 || typeof root.elementFromPoint !== 'function') return { el: null, inIframe: false };
    let hit = root.elementFromPoint(x, y);
    if (!hit) return { el: null, inIframe: false };
    for (let step = 0; step < 8 && hit && hit.shadowRoot && typeof hit.shadowRoot.elementFromPoint === 'function'; step += 1) {
      const inner = hit.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === hit) break;
      hit = inner;
    }
    const tag = (hit.tagName || '').toUpperCase();
    if (tag === 'IFRAME' || tag === 'FRAME') {
      try {
        const childDoc = hit.contentDocument;
        if (childDoc && typeof hit.getBoundingClientRect === 'function') {
          const rect = hit.getBoundingClientRect();
          return deepElementFromPoint(childDoc, x - rect.left, y - rect.top, depth + 1);
        }
      } catch {}
      return { el: null, inIframe: true };
    }
    return { el: hit, inIframe: false };
  };
  const queryAllAcrossShadow = (selector) => {
    const out = [];
    const seen = new Set();
    const roots = [document];
    for (let i = 0; i < roots.length; i += 1) {
      const root = roots[i];
      if (!root || typeof root.querySelectorAll !== 'function') continue;
      try {
        for (const match of root.querySelectorAll(selector)) {
          if (match && !seen.has(match)) {
            seen.add(match);
            out.push(match);
          }
        }
      } catch {
        return [];
      }
      for (const el of root.querySelectorAll('*')) {
        if (el && el.shadowRoot && !seen.has(el.shadowRoot)) {
          seen.add(el.shadowRoot);
          roots.push(el.shadowRoot);
        }
      }
    }
    return out;
  };
  // Resolves active focus (Enter), coordinate point clicks, or CSS selector targets.
  const findTarget = (spec) => {
    if (!spec || typeof spec !== 'object') return { el: null, inIframe: false };
    if (spec.point && typeof spec.point === 'object' && Number.isFinite(spec.point.x) && Number.isFinite(spec.point.y)) {
      return deepElementFromPoint(document, spec.point.x, spec.point.y);
    }
    if (typeof spec.selector === 'string' && spec.selector.trim()) {
      const matches = queryAllAcrossShadow(spec.selector.trim());
      if (!matches.length) return { el: null, inIframe: false };
      const idx = Number.isInteger(spec.nth) && spec.nth > 0 ? spec.nth - 1 : 0;
      if (!spec.nth && matches.length > 1) return { el: null, inIframe: false };
      return { el: matches[idx] || null, inIframe: false };
    }
    if (!spec.useActive) return { el: null, inIframe: false };
    if (typeof window !== 'undefined' && window.top && window !== window.top) {
      if (typeof document.hasFocus === 'function' && !document.hasFocus()) {
        return { el: null, inIframe: false };
      }
    }
    let active = document.activeElement;
    for (let step = 0; step < 8 && active && active.shadowRoot && active.shadowRoot.activeElement; step += 1) {
      const inner = active.shadowRoot.activeElement;
      if (inner === active) break;
      active = inner;
    }
    if (!active) return { el: null, inIframe: false };
    const tag = (active.tagName || '').toUpperCase();
    if (tag === 'IFRAME' || tag === 'FRAME') return { el: null, inIframe: true };
    if (tag === 'BODY' || tag === 'HTML') return { el: active, inIframe: false, isDocumentRoot: true };
    return { el: active, inIframe: false };
  };
  const isNavigatingLinkOf = (el, doc) => {
    const tag = (el.tagName || '').toUpperCase();
    if (tag !== 'A') return false;
    const explicitRole = compact(attr(el, 'role')).toLowerCase();
    if (explicitRole && explicitRole !== 'link') return false;
    if (attr(el, 'onclick') || typeof el.onclick === 'function') return false;
    const rawHref = attr(el, 'href').trim();
    if (!rawHref || rawHref.startsWith('#')) return false;
    const lower = rawHref.toLowerCase();
    if (lower.startsWith('javascript:') || lower.startsWith('data:') || lower.startsWith('vbscript:') || lower.startsWith('about:')) {
      return false;
    }
    try {
      const parsed = new URL(rawHref, doc.baseURI || (doc.location && doc.location.href) || '');
      return parsed.protocol === 'http:' || parsed.protocol === 'https:';
    } catch {
      return false;
    }
  };
  const formOwnerOf = (node) => {
    if (!node) return null;
    if ('form' in node) return node.form || null;
    return typeof node.closest === 'function' ? node.closest('form') : null;
  };
  const isRealSubmitControl = (el, formOwner) => {
    if (!el || !formOwner) return false;
    const tag = (el.tagName || '').toUpperCase();
    if (tag === 'INPUT') {
      const type = controlType(el);
      return type === 'submit' || type === 'image';
    }
    if (tag === 'BUTTON') {
      return controlType(el) === 'submit';
    }
    return false;
  };
  const defaultSubmitterOf = (formOwner, doc) => {
    if (!formOwner) return null;
    const root = (doc && doc.documentElement) || formOwner;
    if (!root || typeof root.querySelectorAll !== 'function') return null;
    for (const candidate of root.querySelectorAll('button, input')) {
      if (candidate.disabled) continue;
      const owner = formOwnerOf(candidate);
      if (owner === formOwner && isRealSubmitControl(candidate, owner)) return candidate;
    }
    return null;
  };
  const resolveHttpUrl = (raw, base) => {
    try {
      const parsed = new URL(raw, base);
      return parsed.protocol === 'http:' || parsed.protocol === 'https:' ? parsed.href : '';
    } catch {
      return '';
    }
  };
  const receiverUrlOf = (el, formOwner, doc, isSubmitControl) => {
    const base = (doc && (doc.baseURI || (doc.location && doc.location.href))) || (typeof location !== 'undefined' ? location.href : '') || '';
    const ownFormAction = attr(el, 'formaction').trim();
    if (ownFormAction) return resolveHttpUrl(ownFormAction, base) || 'opaque:';
    if (!isSubmitControl && formOwner) {
      const defaultSub = defaultSubmitterOf(formOwner, doc);
      const defaultFormAction = defaultSub ? attr(defaultSub, 'formaction').trim() : '';
      if (defaultFormAction) return resolveHttpUrl(defaultFormAction, base) || 'opaque:';
    }
    const formAction = formOwner ? attr(formOwner, 'action').trim() : '';
    if (formAction) return resolveHttpUrl(formAction, base) || 'opaque:';
    return (doc && doc.location && doc.location.href) || (typeof location !== 'undefined' ? location.href : '') || '';
  };
  const isCredentialControl = (f) => {
    if (!f || f.disabled || !isVisibleCandidate(f)) return false;
    const fTag = (f.tagName || '').toUpperCase();
    const fType = fTag === 'INPUT' ? (f.type || 'text').toLowerCase() : '';
    if (fTag === 'INPUT' && fType === 'password') return true;
    const fAuto = compact(attr(f, 'autocomplete')).toLowerCase().split(/\s+/).filter(Boolean);
    return fAuto.some((tok) => credentialAuto.test(tok));
  };
  const isDeleteMethodOverride = (f, isSubmitter) => {
    if (!f || f.disabled) return false;
    const name = compact(attr(f, 'name')).toLowerCase();
    if (name !== '_method' && name !== 'method') return false;
    const fTag = (f.tagName || '').toUpperCase();
    if (fTag === 'BUTTON') {
      if (!isSubmitter) return false;
      return compact(typeof f.value === 'string' && f.value ? f.value : attr(f, 'value')).toLowerCase() === 'delete';
    }
    if (fTag === 'INPUT') {
      const fType = (f.type || 'text').toLowerCase();
      if (fType === 'submit' || fType === 'image' || fType === 'button' || fType === 'reset') {
        if (!isSubmitter) return false;
      }
      if ((fType === 'radio' || fType === 'checkbox') && !f.checked) return false;
      return compact(typeof f.value === 'string' && f.value ? f.value : attr(f, 'value')).toLowerCase() === 'delete';
    }
    if (fTag === 'SELECT') {
      return compact(typeof f.value === 'string' && f.value ? f.value : attr(f, 'value')).toLowerCase() === 'delete';
    }
    return false;
  };
  const actionHasDeleteMethodQuery = (rawAction, base) => {
    if (!rawAction) return false;
    try {
      const parsed = new URL(rawAction, base);
      return compact(parsed.searchParams.get('_method')).toLowerCase() === 'delete';
    } catch {
      return false;
    }
  };
  const fieldRawValue = (f) => {
    const fTag = (f.tagName || '').toUpperCase();
    const fType = fTag === 'INPUT' ? (f.type || 'text').toLowerCase() : '';
    if (fTag === 'INPUT' && (fType === 'radio' || fType === 'checkbox')) {
      return f.checked ? String(f.value || 'checked') : '';
    }
    if (fTag === 'SELECT') {
      const selected = [...(f.selectedOptions || [])].map((opt) => compact(opt.textContent || opt.value || '')).filter(Boolean);
      if (selected.length) return selected.join(', ');
      return typeof f.value === 'string' ? f.value.trim() : '';
    }
    if (f.isContentEditable) {
      return compact(f.innerText || f.textContent || '');
    }
    return typeof f.value === 'string' ? f.value : '';
  };
  const isKnownNonSecretControl = (f) => {
    const fTag = (f.tagName || '').toUpperCase();
    const fType = fTag === 'INPUT' ? (f.type || 'text').toLowerCase() : '';
    return (
      fTag === 'TEXTAREA' ||
      fTag === 'SELECT' ||
      Boolean(f.isContentEditable) ||
      (fTag === 'INPUT' && safeInputType.test(fType)) ||
      safeRoles.has(roleOf(f))
    );
  };
  const isSensitiveField = (f, rawVal) => {
    const fTag = (f.tagName || '').toUpperCase();
    const fType = fTag === 'INPUT' ? (f.type || 'text').toLowerCase() : '';
    const fLabel = labelOf(f);
    const fAuto = compact(attr(f, 'autocomplete')).toLowerCase().split(/\s+/).filter(Boolean);
    const val = rawVal !== undefined ? rawVal : fieldRawValue(f);
    return (
      (fTag === 'INPUT' && (fType === 'password' || fType === 'hidden')) ||
      attr(f, 'data-sensitive') === 'true' ||
      attr(f, 'aria-secret') === 'true' ||
      fAuto.some((tok) => secretAuto.test(tok)) ||
      secretField.test([fLabel, attr(f, 'name'), attr(f, 'id'), attr(f, 'placeholder'), attr(f, 'aria-label')].join(' ')) ||
      looksLikeCardNumber(val)
    );
  };
  const fieldSensitivity = (f, rawVal) => {
    const sensitive = isSensitiveField(f, rawVal);
    const nonSecret = !sensitive && isKnownNonSecretControl(f);
    return { sensitive, nonSecret, masked: sensitive || !nonSecret };
  };
  const scanPopulatedSensitive = () => {
    const roots = [];
    const seenRoots = new Set();
    const pushRoot = (root) => {
      if (root && !seenRoots.has(root)) {
        seenRoots.add(root);
        roots.push(root);
      }
    };
    pushRoot(document);
    let unreadableFrames = 0;
    for (let i = 0; i < roots.length; i++) {
      const root = roots[i];
      if (!root || typeof root.querySelectorAll !== 'function') continue;
      for (const el of root.querySelectorAll('*')) {
        if (el && el.shadowRoot) pushRoot(el.shadowRoot);
      }
      for (const frame of root.querySelectorAll('iframe, frame')) {
        if (!isVisibleCandidate(frame)) continue;
        try {
          const childDoc = frame.contentDocument;
          if (childDoc) pushRoot(childDoc);
          else unreadableFrames += 1;
        } catch {
          unreadableFrames += 1;
        }
      }
      for (const f of root.querySelectorAll('input, textarea, select, [contenteditable=""], [contenteditable="true"]')) {
        if (!f || !isVisibleCandidate(f)) continue;
        const fTag = (f.tagName || '').toUpperCase();
        const fType = fTag === 'INPUT' ? (f.type || 'text').toLowerCase() : '';
        if (
          fTag === 'INPUT' &&
          (fType === 'hidden' || fType === 'submit' || fType === 'button' || fType === 'reset' || fType === 'image' || fType === 'file')
        ) {
          continue;
        }
        const rawVal = fieldRawValue(f);
        if (!rawVal) continue;
        if (fieldSensitivity(f, rawVal).masked) {
          return { hasPopulatedSensitive: true, unreadableFrames };
        }
      }
    }
    return { hasPopulatedSensitive: false, unreadableFrames };
  };
  const inspectEl = (rawEl, isDocumentRoot) => {
    if (!rawEl || rawEl.isConnected === false) return null;
    const baseEl = rawEl.nodeType === 3 ? rawEl.parentElement : rawEl;
    if (!baseEl || baseEl.isConnected === false) return null;
    const el = enclosingControl(baseEl) || baseEl;
    const doc = el.ownerDocument || document;
    const tag = (el.tagName || '').toUpperCase();
    if (isDocumentRoot || tag === 'BODY' || tag === 'HTML') {
      const elementKey = nodeIdentityOf(rawEl);
      const receiverUrl = (doc && doc.location && doc.location.href) || (typeof location !== 'undefined' ? location.href : '') || '';
      return {
        resolved: Boolean(elementKey),
        inIframe: false,
        label: '',
        text: '',
        role: 'document',
        sensitive: false,
        nonSecret: false,
        isSubmitControl: false,
        isButtonLike: false,
        isNavigatingLink: false,
        receiverUrl,
        elementKey,
      };
    }
    const role = roleOf(el);
    const label = labelOf(el);
    const text = textOf(el);
    const formOwner = formOwnerOf(el);
    const isSubmitControl = isRealSubmitControl(el, formOwner);
    const isNavigatingLink = isNavigatingLinkOf(el, doc);
    const isButtonLike = isSubmitControl || buttonLikeRoles.has(role) || (tag === 'A' && !isNavigatingLink);
    const { sensitive, nonSecret } = fieldSensitivity(el);
    const receiverUrl = receiverUrlOf(el, formOwner, doc, isSubmitControl);
    const elementKey = nodeIdentityOf(rawEl);
    let rect = null;
    let viewport = null;
    if (typeof window !== 'undefined' && window === window.top && typeof el.getBoundingClientRect === 'function') {
      const vw = Math.round(window.innerWidth || 0);
      const vh = Math.round(window.innerHeight || 0);
      const box = el.getBoundingClientRect();
      if (vw > 0 && vh > 0 && box && Number.isFinite(box.left) && Number.isFinite(box.top) && box.width > 0 && box.height > 0) {
        const x1 = Math.max(0, Math.round(box.left));
        const y1 = Math.max(0, Math.round(box.top));
        const x2 = Math.min(vw, Math.round(box.right));
        const y2 = Math.min(vh, Math.round(box.bottom));
        if (x2 > x1 && y2 > y1) {
          rect = { x: x1, y: y1, width: x2 - x1, height: y2 - y1 };
          viewport = { width: vw, height: vh };
        }
      }
    }
    const formContainer = formOwner || (typeof el.closest === 'function' ? el.closest('[role="form"]') : null);
    const docBase = (doc && (doc.baseURI || (doc.location && doc.location.href))) || (typeof location !== 'undefined' ? location.href : '') || '';
    let hasCredentialField = isCredentialControl(el);
    let isDeleteForm =
      (isSubmitControl &&
        (attr(el, 'formmethod').trim().toLowerCase() === 'delete' ||
          isDeleteMethodOverride(el, true) ||
          actionHasDeleteMethodQuery(attr(el, 'formaction').trim(), docBase))) ||
      (!isSubmitControl && isDeleteMethodOverride(el, false));
    if (!isDeleteForm && !isSubmitControl && formOwner) {
      const defaultSub = defaultSubmitterOf(formOwner, doc);
      if (
        defaultSub &&
        (attr(defaultSub, 'formmethod').trim().toLowerCase() === 'delete' ||
          isDeleteMethodOverride(defaultSub, true) ||
          actionHasDeleteMethodQuery(attr(defaultSub, 'formaction').trim(), docBase))
      ) {
        isDeleteForm = true;
      }
    }
    if (
      !isDeleteForm &&
      formOwner &&
      (attr(formOwner, 'method').trim().toLowerCase() === 'delete' || actionHasDeleteMethodQuery(attr(formOwner, 'action').trim(), docBase))
    ) {
      isDeleteForm = true;
    }
    const formFields = [];
    if (formContainer) {
      const seen = new Set();
      const candidates = [];
      if (formOwner && formOwner.elements) {
        for (const item of formOwner.elements) {
          if (item && !seen.has(item)) {
            seen.add(item);
            candidates.push(item);
          }
        }
      }
      if (typeof formContainer.querySelectorAll === 'function') {
        for (const item of formContainer.querySelectorAll('input, textarea, select, [contenteditable=""], [contenteditable="true"]')) {
          if (item && !seen.has(item)) {
            seen.add(item);
            candidates.push(item);
          }
        }
      }
      for (const f of candidates) {
        if (!hasCredentialField && isCredentialControl(f)) hasCredentialField = true;
        if (!isDeleteForm && isDeleteMethodOverride(f, false)) isDeleteForm = true;
      }
      for (const f of candidates) {
        if (formFields.length >= 24) break;
        if (!f || f === el || f.disabled || !isVisibleCandidate(f)) continue;
        const fTag = (f.tagName || '').toUpperCase();
        const fType = fTag === 'INPUT' ? (f.type || 'text').toLowerCase() : '';
        if (fTag === 'BUTTON' || fTag === 'FIELDSET' || fTag === 'OUTPUT' || fTag === 'OBJECT') continue;
        if (fTag === 'INPUT' && (fType === 'hidden' || fType === 'submit' || fType === 'button' || fType === 'reset' || fType === 'image' || fType === 'file')) {
          continue;
        }
        const fLabel = labelOf(f);
        if (fTag === 'INPUT' && fType === 'radio') {
          if (!f.checked) continue;
          const optRaw = associatedLabel(f) || f.value || 'selected';
          const sens = fieldSensitivity(f, optRaw);
          const fieldset = typeof f.closest === 'function' ? f.closest('fieldset') : null;
          const legend = fieldset && typeof fieldset.querySelector === 'function' ? fieldset.querySelector('legend') : null;
          const groupLabel = compact((legend && deepVisibleText(legend)) || attr(f, 'name') || fLabel, 80);
          formFields.push({ label: groupLabel || fLabel, value: sens.masked ? '••••' : compact(optRaw, 120), masked: sens.masked, sensitive: sens.sensitive, nonSecret: sens.nonSecret });
          continue;
        }
        if (fTag === 'INPUT' && fType === 'checkbox') {
          if (!f.checked) continue;
          const sens = fieldSensitivity(f, 'checked');
          formFields.push({ label: fLabel, value: sens.masked ? '••••' : 'checked', masked: sens.masked, sensitive: sens.sensitive, nonSecret: sens.nonSecret });
          continue;
        }
        if (fTag === 'SELECT') {
          const selected = [...(f.selectedOptions || [])].map((opt) => compact(opt.textContent || opt.value || '', 80)).filter(Boolean);
          if (!selected.length) continue;
          const joined = selected.join(', ');
          const sens = fieldSensitivity(f, joined);
          formFields.push({ label: fLabel, value: sens.masked ? '••••' : compact(joined, 120), masked: sens.masked, sensitive: sens.sensitive, nonSecret: sens.nonSecret });
          continue;
        }
        if (f.isContentEditable) {
          const textVal = compact(f.innerText || f.textContent || '', 120);
          if (!textVal) continue;
          const sens = fieldSensitivity(f, textVal);
          formFields.push({ label: fLabel, value: sens.masked ? '••••' : textVal, masked: sens.masked, sensitive: sens.sensitive, nonSecret: sens.nonSecret });
          continue;
        }
        const rawVal = typeof f.value === 'string' ? f.value : '';
        if (!rawVal) continue;
        const sens = fieldSensitivity(f, rawVal);
        if (sens.masked) {
          formFields.push({ label: fLabel, value: '••••', masked: true, sensitive: sens.sensitive, nonSecret: false });
        } else {
          const cleaned = compact(rawVal, 120);
          if (cleaned) formFields.push({ label: fLabel, value: cleaned, masked: false, sensitive: false, nonSecret: true });
        }
      }
    }
    return {
      resolved: Boolean(elementKey),
      inIframe: false,
      label,
      text,
      role,
      sensitive,
      nonSecret,
      isSubmitControl,
      isButtonLike,
      isNavigatingLink,
      hasCredentialField,
      isDeleteForm,
      receiverUrl,
      elementKey,
      ...(rect ? { rect } : {}),
      ...(viewport ? { viewport } : {}),
      ...(formFields.length ? { formFields } : {}),
    };
  };
  const inspect = (spec) => {
    const found = findTarget(spec);
    if (!found.el) {
      return found.inIframe ? { resolved: false, inIframe: true } : null;
    }
    return inspectEl(found.el, Boolean(found.isDocumentRoot));
  };
  if (specs === '__scan_sensitive__') return scanPopulatedSensitive();
  if (specs === null) {
    if (!this || this.isConnected === false) return { resolved: false, stale: true };
    const inspected = inspectEl(this, false);
    return inspected === null ? { resolved: false, stale: true } : inspected;
  }
  return Array.isArray(specs) ? specs.map(inspect) : [];
})()