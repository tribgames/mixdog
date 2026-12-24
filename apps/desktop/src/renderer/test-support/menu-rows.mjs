/** What one menu row draws, left to right: its texts, `icon`, `check` (a
 *  marked choice), `slot` (the room kept for the check), `gap` (any other
 *  empty column) and `arrow` (a submenu's). */
export function drawnMenuRow(row) {
  return [...row.childNodes].map((node) => {
    if (node.nodeType === 3) return node.data;
    const glyph = node.matches('svg') ? node : node.querySelector('svg');
    if (glyph?.classList.contains('lucide-check')) return 'check';
    if (glyph?.classList.contains('lucide-chevron-right')) return 'arrow';
    if (node.textContent) return node.textContent;
    if (glyph) return 'icon';
    return node.classList.contains('mx-menu-check') ? 'slot' : 'gap';
  });
}
