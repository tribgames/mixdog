  const compactName = (value, max) => {
    const out = String(value == null ? '' : value).replace(/\s+/g, ' ').trim();
    if (!max) return out;
    const cps = Array.from(out);
    return cps.length > max ? cps.slice(0, max - 1).join('') + '…' : out;
  };
  const byIdInRoot = (el, id) => {
    if (!id) return null;
    const root = rootOf(el);
    if (root && typeof root.getElementById === 'function') {
      const found = root.getElementById(id);
      if (found) return found;
    }
    const doc = el.ownerDocument || document;
    if (doc && doc !== root && typeof doc.getElementById === 'function') {
      return doc.getElementById(id);
    }
    return null;
  };
  const isHiddenInAncestry = (el, stopAt) => {
    for (let cur = el; cur && cur !== stopAt; cur = parentAcrossShadow(cur)) {
      if (isElementHidden(cur)) return true;
    }
    return false;
  };
  const deepVisibleText = (node, depth = 0, excludeControls = false, allowHiddenRoot = false) => {
    if (!node || depth > 10) return '';
    if (node.nodeType === 3) return node.nodeValue || '';
    if (node.nodeType !== 1 && node.nodeType !== 11) return '';
    if (node.nodeType === 1) {
      const tag = (node.tagName || '').toUpperCase();
      if (
        tag === 'SCRIPT' ||
        tag === 'STYLE' ||
        tag === 'NOSCRIPT' ||
        tag === 'TEMPLATE' ||
        tag === 'DEFS' ||
        tag === 'TITLE' ||
        tag === 'DESC' ||
        tag === 'METADATA'
      ) {
        return '';
      }
      if (excludeControls && (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT')) return '';
      if (!(depth === 0 && allowHiddenRoot) && isElementHidden(node)) return '';
      if (tag === 'IMG' || tag === 'AREA') return attr(node, 'alt');
      if (tag === 'INPUT') {
        const type = controlType(node);
        if (type === 'submit' || type === 'button' || type === 'reset') return node.value || attr(node, 'value') || '';
        if (type === 'image') return attr(node, 'alt') || attr(node, 'title') || '';
        return '';
      }
      if (tag === 'SLOT' && typeof node.assignedNodes === 'function') {
        const assigned = node.assignedNodes({ flattened: true });
        if (assigned && assigned.length) {
          return assigned.map((child) => deepVisibleText(child, depth + 1, excludeControls)).filter(Boolean).join(' ');
        }
      }
      if (node.shadowRoot) {
        const fromShadow = deepVisibleText(node.shadowRoot, depth + 1, excludeControls);
        if (fromShadow.trim()) return fromShadow;
      }
    }
    const parts = [];
    for (const child of node.childNodes || []) {
      const piece = deepVisibleText(child, depth + 1, excludeControls);
      if (piece) parts.push(piece);
    }
    return parts.join(' ');
  };
  const descendantAccessibleName = (el) => {
    const roots = [el];
    if (el.shadowRoot) roots.push(el.shadowRoot);
    for (const root of roots) {
      if (!root || typeof root.querySelectorAll !== 'function') continue;
      for (const labelled of root.querySelectorAll('[aria-label]')) {
        if (isHiddenInAncestry(labelled, root)) continue;
        const val = compactName(attr(labelled, 'aria-label'), 80);
        if (val) return val;
      }
      for (const img of root.querySelectorAll('img[alt]')) {
        if (isHiddenInAncestry(img, root)) continue;
        const val = compactName(attr(img, 'alt'), 80);
        if (val) return val;
      }
      for (const svgTitle of root.querySelectorAll('svg title')) {
        if (isHiddenInAncestry(svgTitle.parentElement, root)) continue;
        const val = compactName(svgTitle.textContent || '', 80);
        if (val) return val;
      }
      for (const titled of root.querySelectorAll('[title]')) {
        if (isHiddenInAncestry(titled, root)) continue;
        const val = compactName(attr(titled, 'title'), 80);
        if (val) return val;
      }
    }
    return '';
  };
  const labelledBy = (el) => {
    const ids = compactName(attr(el, 'aria-labelledby'));
    if (!ids) return '';
    return compactName(
      ids
        .split(/\s+/)
        .map((id) => {
          const ref = byIdInRoot(el, id);
          if (!ref) return '';
          return attr(ref, 'aria-label') || deepVisibleText(ref, 0, false, true);
        })
        .filter(Boolean)
        .join(' '),
      80
    );
  };
  const textOf = (el) => {
    const tag = (el.tagName || '').toUpperCase();
    const aria = compactName(attr(el, 'aria-label'), 80);
    if (aria) return aria;
    const by = labelledBy(el);
    if (by) return by;
    if (tag === 'INPUT') {
      const type = controlType(el);
      if (type === 'submit' || type === 'button' || type === 'reset') return compactName(el.value || attr(el, 'value') || '', 80);
      if (type === 'image') return compactName(attr(el, 'alt') || attr(el, 'title') || attr(el, 'value'), 80);
    }
    const deep = compactName(deepVisibleText(el), 80);
    if (deep) return deep;
    const desc = descendantAccessibleName(el);
    if (desc) return desc;
    const title = compactName(attr(el, 'title') || attr(el, 'aria-description'), 80);
    if (title) return title;
    return '';
  };