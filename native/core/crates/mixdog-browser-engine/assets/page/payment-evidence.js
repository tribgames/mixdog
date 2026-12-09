(() => {
  // Payment evidence probe: true only when the control activates a narrow order-confirming control with or
  // without card evidence (commitLabel), or activates a card-page pay control alongside visible card/processor
  // evidence on the page (payLabel && pageCardEvidence). Card fields in the control's own form alone do not
  // make a non-pay submitter ("Apply coupon", "Update shipping", "Continue to review") a payment.
  // Entering a checkout flow ("Check out", "Proceed to checkout", "Buy now", "장바구니", "주문서 작성", etc.)
  // is not a payment even when card fields or a PayPal/Stripe frame are visible on the page or in the same form;
  // a hybrid label that also commits ("Checkout and pay $25", "장바구니 결제하기") is a commit.
  const hosts = __MIXDOG_HOSTS__;
  const mode = __MIXDOG_TARGET__;
  const cardToken = /^cc-(number|exp|exp-month|exp-year|csc|name)$/;
  const cardName = /(cardnum|ccnum|cardexp|ccexp|cvc|cvv)/;
  const commitControlLabel = new RegExp(__MIXDOG_COMMIT_LABEL__, 'i');
  const cardPagePayLabel = new RegExp(__MIXDOG_CARD_PAGE_PAY_LABEL__, 'i');
  const checkoutEntryLabel = new RegExp(__MIXDOG_CHECKOUT_ENTRY_LABEL__, 'i');
  const buttonLikeRoles = new Set(['button', 'menuitem', 'menuitemcheckbox', 'menuitemradio', 'tab', 'switch', 'option']);
  const commitControlRoles = new Set(['button', 'menuitem', 'menuitemcheckbox', 'menuitemradio']);
  const safeRoles = new Set(['textbox', 'searchbox', 'combobox', 'checkbox', 'radio', 'switch']);
  const compact = (value) => String(value == null ? '' : value).replace(/\s+/g, ' ').trim().toLowerCase();
  const attr = (el, name) => (typeof el.getAttribute === 'function' ? el.getAttribute(name) || '' : '');
  const controlType = (el) => {
    if (typeof el.type === 'string' && el.type) return el.type.toLowerCase();
    const tag = (el.tagName || '').toUpperCase();
    const raw = attr(el, 'type').trim().toLowerCase();
    if (tag === 'BUTTON') return raw === 'button' || raw === 'reset' ? raw : 'submit';
    return raw || 'text';
  };
  const computedStyleOf = (el) => {
    const view = (el && el.ownerDocument && el.ownerDocument.defaultView) || (typeof window !== 'undefined' ? window : null);
    if (view && typeof view.getComputedStyle === 'function') return view.getComputedStyle(el);
    if (typeof getComputedStyle === 'function') return getComputedStyle(el);
    return null;
  };
  const parentAcrossShadow = (el) => {
    if (!el) return null;
    if (el.parentElement) return el.parentElement;
    const root = typeof el.getRootNode === 'function' ? el.getRootNode() : null;
    if (root && root.host && root.host !== el) return root.host;
    return null;
  };
  const isElementHidden = (el) => {
    if (!el || el.nodeType !== 1) return false;
    if (el.hidden || attr(el, 'aria-hidden') === 'true' || (el.hasAttribute && el.hasAttribute('inert'))) return true;
    const style = computedStyleOf(el);
    if (style && (style.display === 'none' || style.visibility === 'hidden' || style.visibility === 'collapse')) return true;
    return false;
  };
  const isVisibleCardField = (el) => {
    if (!el || el.nodeType !== 1) return false;
    const tag = (el.tagName || '').toUpperCase();
    if (tag === 'INPUT' && controlType(el) === 'hidden') return false;
    if (typeof el.checkVisibility === 'function' && !el.checkVisibility()) return false;
    for (let cur = el; cur && cur.nodeType === 1; cur = parentAcrossShadow(cur)) {
      if (isElementHidden(cur)) return false;
    }
    if (typeof el.getBoundingClientRect === 'function') {
      const rect = el.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return false;
    }
    return true;
  };
  const isCardField = (el) => {
    const tag = ((el && el.tagName) || '').toUpperCase();
    if (tag !== 'INPUT' && tag !== 'SELECT') return false;
    if (!isVisibleCardField(el)) return false;
    const tokens = attr(el, 'autocomplete').toLowerCase().split(/\s+/);
    if (tokens.some((token) => cardToken.test(token))) return true;
    return cardName.test(((el.name || '') + (el.id || '')).toLowerCase().replace(/[^a-z0-9]/g, ''));
  };
  const isNonActivatableField = (el) => {
    if (!el || el.nodeType !== 1) return false;
    const tag = (el.tagName || '').toUpperCase();
    if (tag === 'TEXTAREA' || tag === 'SELECT') return true;
    if (tag === 'INPUT') {
      const type = controlType(el);
      return type !== 'submit' && type !== 'button' && type !== 'reset' && type !== 'image';
    }
    return Boolean(el.isContentEditable);
  };
  const rootOf = (el) => {
    if (el && typeof el.getRootNode === 'function') {
      const root = el.getRootNode();
      if (root) return root;
    }
    return (el && el.ownerDocument) || document;
  };
__MIXDOG_ACCNAME__
  const isNavigatingLink = (el) => {
    if (!el || (el.tagName || '').toUpperCase() !== 'A' || compact(attr(el, 'role'))) return false;
    const href = attr(el, 'href').trim();
    return Boolean(href) && !href.startsWith('#') && !/^javascript:/i.test(href);
  };
  const isActivatablePaymentControl = (el) => {
    if (!el || el.nodeType !== 1 || isNonActivatableField(el)) return false;
    const tag = (el.tagName || '').toUpperCase();
    const role = compact(attr(el, 'role'));
    // A tab or an option picks, whatever element carries the role: it does not commit.
    if (role === 'tab' || role === 'option') return false;
    if (tag === 'BUTTON') return controlType(el) !== 'reset';
    if (tag === 'INPUT') {
      const type = controlType(el);
      return type === 'submit' || type === 'button' || type === 'image';
    }
    if (role && commitControlRoles.has(role)) return true;
    if (tag === 'A') return !isNavigatingLink(el);
    return Boolean(attr(el, 'onclick').trim() || typeof el.onclick === 'function');
  };
  const payTextOf = (el) => {
    const tag = (el.tagName || '').toUpperCase();
    if (tag === 'BODY' || tag === 'HTML') return '';
    return compact(textOf(el));
  };
  // Whether the frame takes up space in the layout: a processor's background frame is on every page of its sites.
  const isRendered = (frame) => {
    if (typeof frame.checkVisibility === 'function' && !frame.checkVisibility()) return false;
    if (typeof frame.getBoundingClientRect !== 'function') return true;
    const rect = frame.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0;
  };
  const isProcessorFrame = (frame, doc) => {
    if (!frame || !frame.src || !isRendered(frame)) return false;
    const base = (doc && doc.baseURI) || document.baseURI;
    try {
      const parsed = new URL(frame.src, base);
      return hosts.includes(parsed.hostname.toLowerCase());
    } catch {
      return false;
    }
  };
  const isInteractiveControl = (el) => {
    if (!el || el.nodeType !== 1) return false;
    const tag = (el.tagName || '').toUpperCase();
    if (tag === 'BUTTON' || tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA' || tag === 'SUMMARY' || tag === 'OPTION') return true;
    if (tag === 'A' && el.hasAttribute && el.hasAttribute('href')) return true;
    if (el.isContentEditable) return true;
    const explicit = compact(attr(el, 'role'));
    return Boolean(
      explicit &&
        (buttonLikeRoles.has(explicit) ||
          safeRoles.has(explicit) ||
          explicit === 'link' ||
          explicit === 'listbox' ||
          explicit === 'spinbutton')
    );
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
          const style = computedStyleOf(hit);
          const padL = (style && parseFloat(style.paddingLeft)) || 0;
          const padT = (style && parseFloat(style.paddingTop)) || 0;
          return deepElementFromPoint(
            childDoc,
            x - rect.left - (hit.clientLeft || 0) - padL,
            y - rect.top - (hit.clientTop || 0) - padT,
            depth + 1
          );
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
  const formOwnerOf = (el) => {
    if (!el || el.nodeType !== 1) return null;
    if ('form' in el) {
      if (el.form) return el.form;
      const formId = attr(el, 'form').trim();
      if (formId) {
        const root = rootOf(el);
        const byId = root && typeof root.getElementById === 'function' ? root.getElementById(formId) : null;
        if (byId && (byId.tagName || '').toUpperCase() === 'FORM') return byId;
      }
      return null;
    }
    return typeof el.closest === 'function' ? el.closest('form') : null;
  };
  const isRealSubmitControl = (el, formOwner) => {
    if (!el || !formOwner) return false;
    const tag = (el.tagName || '').toUpperCase();
    if (tag === 'INPUT') {
      const type = controlType(el);
      return type === 'submit' || type === 'image';
    }
    if (tag === 'BUTTON') return controlType(el) === 'submit';
    return false;
  };
  const isImplicitSubmittableField = (el, formOwner) => {
    if (!el || !formOwner) return false;
    const tag = (el.tagName || '').toUpperCase();
    // Enter in a textarea is a line break and in a select a choice; neither submits.
    if (tag === 'INPUT') {
      const type = controlType(el);
      return type !== 'submit' && type !== 'button' && type !== 'reset' && type !== 'image';
    }
    return false;
  };
  const formAssociatedControls = (form, doc) => {
    const out = [];
    const seen = new Set();
    const push = (node) => {
      if (node && node.nodeType === 1 && !seen.has(node)) {
        seen.add(node);
        out.push(node);
      }
    };
    if (form && form.elements) {
      for (const item of form.elements) push(item);
    }
    const formId = form && form.id ? String(form.id).trim() : '';
    const root = rootOf(form) || (doc && doc.documentElement) || doc;
    if (formId && root && typeof root.querySelectorAll === 'function') {
      for (const item of root.querySelectorAll('input[form], select[form], textarea[form], button[form]')) {
        if (attr(item, 'form').trim() === formId) push(item);
      }
    }
    return out;
  };
  const documentHasCardEvidence = (doc, depth = 0) => {
    if (!doc || depth > 4 || typeof doc.querySelectorAll !== 'function') return false;
    if ([...doc.querySelectorAll('input, select')].some((el) => isCardField(el))) return true;
    for (const frame of doc.querySelectorAll('iframe')) {
      if (isProcessorFrame(frame, doc)) return true;
      if (isRendered(frame)) {
        try {
          if (frame.contentDocument && documentHasCardEvidence(frame.contentDocument, depth + 1)) return true;
        } catch {}
      }
    }
    return false;
  };
  const defaultSubmitterOf = (form, doc) => {
    if (!form) return null;
    for (const ctrl of formAssociatedControls(form, doc)) {
      if (isRealSubmitControl(ctrl, form) && !ctrl.disabled) return ctrl;
    }
    return null;
  };
  const pageCardEvidence = documentHasCardEvidence(document);
  const itemOf = (el, implicitSubmit) => {
    const doc = el.ownerDocument || document;
    const form = formOwnerOf(el);
    // A link that goes somewhere counts only when its label opens with the order-confirming words (a script may place
    // the order on its click); a help link merely mentioning them does not.
    const navigates = isNavigatingLink(el);
    const labelControl =
      isActivatablePaymentControl(el) || navigates
        ? el
        : implicitSubmit && isImplicitSubmittableField(el, form)
          ? defaultSubmitterOf(form, doc)
          : null;
    const text = labelControl ? payTextOf(labelControl) : '';
    const commitMatch = text ? commitControlLabel.exec(text) : null;
    const commitLabel = Boolean(commitMatch) && (!navigates || commitMatch.index === 0);
    const isCheckoutEntry = !commitLabel && Boolean(text) && checkoutEntryLabel.test(text);
    const payLabel = commitLabel || (!navigates && Boolean(text) && !isCheckoutEntry && cardPagePayLabel.test(text));
    return { index: 0, commitLabel, payLabel };
  };
  const answer = (resolved, inIframe = false) => {
    const item = resolved[0];
    const payment = Boolean(item && (item.commitLabel || (item.payLabel && pageCardEvidence)));
    return inIframe ? { payment, pageCardEvidence, resolved, inIframe: true } : { payment, pageCardEvidence, resolved };
  };
  // The card evidence of this frame's document, for a control that lives in another frame.
  if (mode === '__page_card__') return { payment: false, pageCardEvidence, resolved: [] };
  // The control itself, called on the element a ref names.
  if (mode === '__this__' || mode === '__this_submit__') {
    if (!this || !this.isConnected) {
      return { payment: false, pageCardEvidence, resolved: [], stale: true };
    }
    const el = enclosingControl(this) || this;
    if (!el || !el.isConnected) {
      return { payment: false, pageCardEvidence, resolved: [], stale: true };
    }
    return answer([itemOf(el, mode === '__this_submit__')]);
  }
  // A target addressed by CSS selector (e.g. mixed sequence without pre-resolved ref).
  if (mode && typeof mode === 'object' && typeof mode.selector === 'string') {
    const sel = mode.selector.trim();
    if (!sel) return answer([]);
    const matches = queryAllAcrossShadow(sel);
    if (!matches.length) return answer([]);
    const idx = Number.isInteger(mode.nth) && mode.nth > 0 ? mode.nth - 1 : 0;
    if (!mode.nth && matches.length > 1) return answer([]);
    const found = matches[idx] || null;
    const el = found ? enclosingControl(found) || found : null;
    return answer(el && el.isConnected ? [itemOf(el, mode.implicitSubmit === true)] : []);
  }
  // A click by viewport coordinates: resolve the clicked element (descending shadow roots and same-origin iframes).
  if (mode && typeof mode === 'object' && Number.isFinite(mode.x) && Number.isFinite(mode.y)) {
    const hit = deepElementFromPoint(document, mode.x, mode.y);
    if (hit.inIframe) return answer([], true);
    if (!hit.el) return answer([]);
    const el = enclosingControl(hit.el) || hit.el;
    return answer(el && el.isConnected ? [itemOf(el, false)] : []);
  }
  // A key press: the control is whatever holds focus.
  const implicitSubmit = mode !== '__focused_activate__';
  let active = document.activeElement;
  if (typeof window !== 'undefined' && window.top && window !== window.top && typeof document.hasFocus === 'function' && !document.hasFocus()) {
    active = null;
  }
  // Focus inside a frame whose document this one cannot read.
  let unreadableFrame = false;
  for (;;) {
    if (active && active.shadowRoot && active.shadowRoot.activeElement) {
      active = active.shadowRoot.activeElement;
    } else if (active && /^I?FRAME$/.test((active.tagName || '').toUpperCase())) {
      let inner = null;
      try {
        inner = active.contentDocument;
      } catch {
        inner = null;
      }
      if (!inner) {
        unreadableFrame = true;
        active = null;
      } else {
        active = inner.activeElement;
      }
    } else {
      break;
    }
  }
  return answer(active && active.tagName ? [itemOf(active, implicitSubmit)] : [], unreadableFrame);
})()
