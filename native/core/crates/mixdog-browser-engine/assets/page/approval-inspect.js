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
  const nodeIdentityOf = (el, realm = globalThis) => {
    if (typeof globalThis === 'undefined' || !el) return '';
    let reg = realm[NODE_REG_SYM];
    if (!reg) {
      reg = { token: 'w_' + Math.random().toString(36).slice(2) + '-' + Date.now().toString(36), seq: 0, ids: new WeakMap() };
      realm[NODE_REG_SYM] = reg;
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
    if (tag === 'IFRAME' || tag === 'FRAME') return { el: null, inIframe: true, frameFocus: focusInFrame(active) };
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
  const frameDocumentOf = (el) => {
    if (!/^I?FRAME$/.test((el.tagName || '').toUpperCase())) return null;
    try {
      return el.contentDocument || null;
    } catch {
      return null;
    }
  };
  // The frame element an element's document is shown in; null at the top and under another origin.
  const frameOf = (el) => {
    try {
      const view = el.ownerDocument && el.ownerDocument.defaultView;
      return (view && view.frameElement) || null;
    } catch {
      return null;
    }
  };
  const parentAcross = (el) => parentAcrossShadow(el) || frameOf(el);
  const closestAcross = (el, selector) => {
    for (let cur = el; cur; cur = parentAcross(cur)) if (cur.matches && cur.matches(selector)) return cur;
    return null;
  };
  const contains = (scope, el) => {
    for (let cur = el; cur; cur = parentAcross(cur)) if (cur === scope) return true;
    return false;
  };
  const inDesignMode = (el) => Boolean(el.ownerDocument && el.ownerDocument.designMode === 'on');
  const isTextArea = (el) => {
    const tag = (el.tagName || '').toUpperCase();
    if (tag === 'TEXTAREA') return true;
    if (tag === 'INPUT' || tag === 'BUTTON' || tag === 'SELECT') return false;
    return Boolean(el.isContentEditable) || inDesignMode(el) || attr(el, 'aria-multiline') === 'true';
  };
  const editorRootOf = (el) => {
    if ((el.tagName || '').toUpperCase() === 'TEXTAREA') return el;
    if (inDesignMode(el)) return el.ownerDocument.body || el;
    let root = el;
    while (root.isContentEditable && root.parentElement && root.parentElement.isContentEditable) root = root.parentElement;
    return root;
  };
  // A rich editor that suggests mentions is a combobox, too: only a textarea is a search box by that.
  const isSearch = (el) =>
    roleOf(el) === 'searchbox' ||
    (roleOf(el) === 'combobox' && !el.isContentEditable && attr(el, 'aria-multiline') !== 'true') ||
    attr(el, 'enterkeyhint').toLowerCase() === 'search' ||
    Boolean(closestAcross(el, 'search, [role="search"]'));
  const isMultiLineEditor = (el) => {
    if (!isTextArea(el)) return false;
    const editor = editorRootOf(el);
    return attr(editor, 'aria-multiline') !== 'false' && !isSearch(editor);
  };
  const singleLineType = /^(?:text|search|email|url|tel|number|date|time|datetime-local|month|week|password)$/;
  const isSingleLine = (el) =>
    (el.tagName || '').toUpperCase() === 'INPUT' ? singleLineType.test(controlType(el)) : isTextArea(el) && !isMultiLineEditor(el);
  // What holds the focus inside a frame of this origin; null when that cannot be read.
  const focusInFrame = (frame) => {
    let active = frame;
    for (let depth = 0; active && depth < 16; depth += 1) {
      const inner = frameDocumentOf(active) || active.shadowRoot;
      if (!inner) break;
      active = inner.activeElement || inner.body || null;
    }
    return active && !/^I?FRAME$/.test((active.tagName || '').toUpperCase()) ? active : null;
  };
  // Zero-width characters are what rich editors keep in an empty line.
  const editorText = (el) => {
    const plain = typeof el.value === 'string';
    const text = String(plain ? el.value : typeof el.innerText === 'string' ? el.innerText : el.textContent || '')
      .replace(/\r\n?/g, '\n')
      .replace(/[\u200B\uFEFF]/g, '')
      .replace(/\n+$/, '');
    // innerText counts an empty line of a rich editor more than once.
    return plain ? text : text.replace(/\n(?:[^\S\n]*\n)+/g, '\n\n');
  };
  // A dialog over the page hides the editor behind it from assistive technology only: what counts is that it is drawn.
  const isDrawn = (el) => {
    for (let cur = el; cur; cur = frameOf(cur)) {
      if (typeof getComputedStyle === 'function') {
        const style = getComputedStyle(cur);
        if (style && (style.display === 'none' || style.visibility === 'hidden' || style.visibility === 'collapse')) return false;
      }
      if (typeof cur.getBoundingClientRect !== 'function') continue;
      const box = cur.getBoundingClientRect();
      if (box.width <= 1 || box.height <= 1) return false;
    }
    return true;
  };
  // Every editor holding text and every single-line field, from the topmost document of this origin down.
  const readDraftControls = (el) => {
    let top = el;
    for (let frame = frameOf(top); frame; frame = frameOf(top)) top = frame;
    const held = [];
    const fields = [];
    const seen = new Set();
    const roots = [top.ownerDocument || document];
    for (let i = 0; i < roots.length; i += 1) {
      const root = roots[i];
      if (!root || typeof root.querySelectorAll !== 'function') continue;
      for (const node of root.querySelectorAll('*')) {
        if (node.shadowRoot) roots.push(node.shadowRoot);
        const inner = frameDocumentOf(node);
        if (inner) roots.push(inner);
        const tag = (node.tagName || '').toUpperCase();
        if (tag === 'INPUT' || tag === 'SELECT') {
          if (!node.disabled && !/^(?:hidden|submit|button|reset|image|file)$/.test(controlType(node))) fields.push(node);
          continue;
        }
        const editable = node.hasAttribute('contenteditable') || (tag === 'BODY' && inDesignMode(node));
        if (tag !== 'TEXTAREA' && !editable && attr(node, 'aria-multiline') !== 'true') continue;
        if (!isTextArea(node) || node.disabled || node.readOnly) continue;
        const editor = editorRootOf(node);
        if (seen.has(editor)) continue;
        seen.add(editor);
        if (!isMultiLineEditor(editor)) {
          fields.push(editor);
          continue;
        }
        const text = editorText(editor);
        if (text.trim() && isDrawn(editor)) held.push({ node: editor, text });
      }
    }
    return { held, fields };
  };
  const isFilled = (f) => Boolean(fieldRawValue(f).trim()) && isDrawn(f);
  // The row a card shows of a field; null for one that is empty or no field.
  const fieldRow = (f, max) => {
    const fTag = (f.tagName || '').toUpperCase();
    const fType = fTag === 'INPUT' ? (f.type || 'text').toLowerCase() : '';
    if (fTag === 'BUTTON' || fTag === 'FIELDSET' || fTag === 'OUTPUT' || fTag === 'OBJECT') return null;
    if (fTag === 'INPUT' && /^(?:hidden|submit|button|reset|image|file)$/.test(fType)) return null;
    let label = labelOf(f);
    let raw;
    if (fTag === 'INPUT' && (fType === 'radio' || fType === 'checkbox')) {
      if (!f.checked) return null;
      raw = 'checked';
      if (fType === 'radio') {
        raw = associatedLabel(f) || f.value || 'selected';
        const fieldset = typeof f.closest === 'function' ? f.closest('fieldset') : null;
        const legend = fieldset && typeof fieldset.querySelector === 'function' ? fieldset.querySelector('legend') : null;
        label = compact((legend && deepVisibleText(legend)) || attr(f, 'name') || label, 80) || label;
      }
    } else if (fTag === 'SELECT') {
      raw = [...(f.selectedOptions || [])]
        .map((opt) => compact(opt.textContent || opt.value || '', 80))
        .filter(Boolean)
        .join(', ');
    } else if (f.isContentEditable) {
      raw = compact(f.innerText || f.textContent || '', max);
    } else {
      raw = typeof f.value === 'string' ? f.value : '';
    }
    if (!raw) return null;
    const { sensitive, nonSecret, masked } = fieldSensitivity(f, raw);
    const value = masked ? '••••' : compact(raw, max);
    return value ? { label, value, masked, sensitive, nonSecret } : null;
  };
  // Tells one set of field values from another without handing them out: a masked or cut value is bound too.
  const digest = (text) => {
    let a = 0xdeadbeef;
    let b = 0x41c6ce57;
    for (let i = 0; i < text.length; i += 1) {
      const code = text.charCodeAt(i);
      a = Math.imul(a ^ code, 2654435761);
      b = Math.imul(b ^ code, 1597334677);
    }
    a = Math.imul(a ^ (a >>> 16), 2246822507) ^ Math.imul(b ^ (b >>> 13), 3266489909);
    b = Math.imul(b ^ (b >>> 16), 2246822507) ^ Math.imul(a ^ (a >>> 13), 3266489909);
    return (b >>> 0).toString(16) + ':' + (a >>> 0).toString(16);
  };
  const realmOf = (el) => (el.ownerDocument && el.ownerDocument.defaultView) || globalThis;
  const dialogSelector = 'dialog, [role="dialog"], [role="alertdialog"]';
  // The most of a sent text a reply carries, in bytes of its JSON: the host refuses a reply over 192 KiB, and the card is one message of
  // the core's 512 KiB control reserve, its picture included. The first target is the one a card is about: 128 KiB holds the 40,000
  // units a card takes changes of, in any script. Further targets of the same reply share 32 KiB.
  const textRoomOf = (index) => (index ? Math.floor((32 * 1024) / (specs.length - 1)) : 128 * 1024);
  let textRoom = textRoomOf(0);
  const jsonBytes = (code) => {
    if (code === 34 || code === 92) return 2;
    if (code < 32) return (code >= 8 && code <= 10) || code === 12 || code === 13 ? 2 : 6;
    if (code < 128) return 1;
    if (code < 2048) return 2;
    if (code >= 0xd800 && code <= 0xdfff) return 6;
    return code < 65536 ? 3 : 4;
  };
  // `text`, or the start of it that fits, then with how many characters are left out and what tells the whole text from another.
  const handedBack = (text) => {
    let bytes = 0;
    let end = 0;
    for (const char of text) {
      bytes += jsonBytes(char.codePointAt(0));
      if (bytes > textRoom) break;
      end += char.length;
    }
    if (end === text.length) return { text };
    let omitted = 0;
    for (const _ of text.slice(end)) omitted += 1;
    return { text: text.slice(0, end), omitted, textKey: digest(text) };
  };
  // The text sent from `editors` and what stands beside it in `scope`; `enclosed`: a form or dialog holds both the control and them.
  const draftOf = (editors, scope, fields, enclosed) => {
    const beside = scope
      ? fields.filter(
          (f) => (contains(scope, f) || formOwnerOf(f) === scope) && (isSingleLine(f) || formOwnerOf(f) === scope) && isFilled(f)
        )
      : [];
    const rows = [];
    for (const f of beside) {
      if (rows.length >= 24) break;
      const row = fieldRow(f, 300);
      if (row) rows.push(row);
    }
    return {
      ...handedBack(editors.map(({ text }) => text).join('\n\n')),
      masked: editors.some(({ node, text }) => isSensitiveField(node, text)),
      enclosed,
      editorKey: editors.map(({ node }) => nodeIdentityOf(node, realmOf(node))).join(' '),
      fields: rows,
      fieldsKey: digest(JSON.stringify(beside.map((f) => [nodeIdentityOf(f, realmOf(f)), fieldRawValue(f)]))),
    };
  };
  const sentTextOf = (el, formOwner) => {
    if (isMultiLineEditor(el)) {
      const node = editorRootOf(el);
      const text = editorText(node);
      if (!text.trim()) return null;
      const { held, fields } = readDraftControls(node);
      let scope = formOwnerOf(node) || closestAcross(node, 'form') || closestAcross(node, dialogSelector);
      const enclosed = Boolean(scope);
      // Without one: the nearest ancestor with a filled field, unless another editor shares it.
      for (let cur = scope ? null : parentAcross(node); cur; cur = parentAcross(cur)) {
        if (held.some((other) => other.node !== node && contains(cur, other.node))) break;
        if (fields.some((f) => isSingleLine(f) && contains(cur, f) && isFilled(f))) {
          scope = cur;
          break;
        }
      }
      return draftOf([{ node, text }], scope, fields, enclosed);
    }
    const { held, fields } = readDraftControls(el);
    if (!held.length) return null;
    const form = formOwner || closestAcross(el, 'form');
    if (isSingleLine(el)) {
      // Enter in it submits its form; in a dialog without one it may send what the dialog holds, unless it searches there.
      const scope = form || (isSearch(el) ? null : closestAcross(el, dialogSelector));
      const found = scope ? held.filter(({ node }) => contains(scope, node) || formOwnerOf(node) === scope) : [];
      return found.length ? draftOf(found, scope, fields, true) : null;
    }
    // What one form or dialog holds is sent together.
    for (const scope of [form, closestAcross(el, dialogSelector)]) {
      if (!scope) continue;
      const found = held.filter(({ node }) => contains(scope, node) || formOwnerOf(node) === scope);
      if (found.length) return draftOf(found, scope, fields, true);
      // It sends what its own field holds, not the text of an editor outside it.
      if (fields.some((f) => /^(?:text|textarea|search|email|url|tel)$/.test(controlType(f)) && isSingleLine(f) && contains(scope, f) && isFilled(f))) return null;
    }
    for (let scope = parentAcross(el); scope; scope = parentAcross(scope)) {
      const found = held.filter(({ node }) => contains(scope, node));
      if (found.length) return found.length === 1 ? draftOf(found, scope, fields, false) : null;
    }
    return null;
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
  const editorFactsOf = (el) => {
    if (!isMultiLineEditor(el)) return {};
    const sentText = sentTextOf(el, null);
    return { isMultiLineEditor: true, ...(sentText ? { sentText } : {}) };
  };
  const inspectEl = (rawEl, isDocumentRoot, realm) => {
    if (!rawEl || rawEl.isConnected === false) return null;
    const baseEl = rawEl.nodeType === 3 ? rawEl.parentElement : rawEl;
    if (!baseEl || baseEl.isConnected === false) return null;
    const el = enclosingControl(baseEl) || baseEl;
    const doc = el.ownerDocument || document;
    const tag = (el.tagName || '').toUpperCase();
    if (isDocumentRoot || tag === 'BODY' || tag === 'HTML') {
      const elementKey = nodeIdentityOf(rawEl, realm);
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
        ...editorFactsOf(el),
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
    const elementKey = nodeIdentityOf(rawEl, realm);
    let rect = null;
    let viewport = null;
    if (typeof window !== 'undefined' && window === window.top && doc === document && typeof el.getBoundingClientRect === 'function') {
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
        const row = fieldRow(f, 120);
        if (row) formFields.push(row);
      }
    }
    const singleLine = !isButtonLike && isSingleLine(el);
    const sentText =
      !isMultiLineEditor(el) && (singleLine || (tag !== 'INPUT' && tag !== 'SELECT') || isButtonLike) ? sentTextOf(el, formOwner) : null;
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
      ...editorFactsOf(el),
      ...(singleLine ? { isSingleLineField: true } : {}),
      ...(sentText ? { sentText } : {}),
    };
  };
  const inspect = (spec, index) => {
    textRoom = textRoomOf(index);
    const found = findTarget(spec);
    if (!found.el) {
      if (!found.inIframe) return null;
      const focus = found.frameFocus ? inspectEl(found.frameFocus, false, realmOf(found.frameFocus)) : null;
      return { resolved: false, inIframe: true, ...(focus ? { frameFocus: focus } : {}) };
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