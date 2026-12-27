/** Runs in the page: the words that are cut or painted over one another, and by how far the page runs past its width, one
 *  line each. Where a text is drawn is asked of the text itself: the size of its box also counts invisible touch areas. */
export function layoutFaults() {
  const lines = [];
  const faults = [];
  const past = document.documentElement.scrollWidth - document.documentElement.clientWidth;
  if (past > 1) faults.push(`the page is ${past}px wider than the window`);

  /** The room the boxes around `element` leave its text; words scrolled away are not cut, so a scroller ends the search on
   *  the axis it scrolls. */
  const roomOf = (element) => {
    const room = { left: -Infinity, top: -Infinity, right: Infinity, bottom: Infinity };
    let [across, down] = [true, true];
    for (let around = element; around && (across || down); around = around.parentElement) {
      const { display, overflowX, overflowY } = getComputedStyle(around);
      across &&= !/auto|scroll/.test(overflowX);
      down &&= !/auto|scroll/.test(overflowY);
      if (display === 'inline' || display === 'contents') continue;
      const box = around.getBoundingClientRect();
      if (across && /hidden|clip/.test(overflowX)) {
        room.left = Math.max(room.left, box.left);
        room.right = Math.min(room.right, box.right);
      }
      if (down && /hidden|clip/.test(overflowY)) {
        room.top = Math.max(room.top, box.top);
        room.bottom = Math.min(room.bottom, box.bottom);
      }
    }
    return room;
  };
  const shared = (one, other) => ({
    left: Math.max(one.left, other.left),
    top: Math.max(one.top, other.top),
    wide: Math.min(one.right, other.right) - Math.max(one.left, other.left),
    high: Math.min(one.bottom, other.bottom) - Math.max(one.top, other.top),
  });

  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const from = node.parentElement;
    const text = node.data.trim();
    if (!text || !from.checkVisibility({ opacityProperty: true, visibilityProperty: true })) continue;
    const range = document.createRange();
    range.selectNodeContents(node);
    const room = roomOf(from);
    const boxes = [...range.getClientRects()].filter((box) => box.width > 0);
    const shown = boxes.filter((box) => {
      const { wide, high } = shared(box, room);
      return wide > 1 && high > 1;
    });
    if (shown.length === 0) continue;
    const cut = boxes.some((box) => {
      const { wide, high } = shared(box, room);
      return box.width - wide > 1 || box.height - high > box.height / 3;
    });
    if (cut) faults.push(`cut: "${text}"`);
    for (const box of shown) lines.push({ node, from, text, box });
  }

  /** Both are painted at a point when nothing drawn between them there has a ground of its own. */
  const bothPainted = (one, other, x, y) => {
    const stack = document.elementsFromPoint(x, y);
    const [top, under] = [stack.indexOf(one), stack.indexOf(other)].sort((a, b) => a - b);
    return (
      top >= 0 &&
      stack
        .slice(top, under)
        .every((element) => /^(transparent|rgba\(.*, 0\))$/.test(getComputedStyle(element).backgroundColor))
    );
  };
  lines.forEach(({ node, from, text, box }, at) => {
    for (const other of lines.slice(at + 1)) {
      const { left, top, wide, high } = shared(box, other.box);
      // The boxes of lines set close reach into one another by a few px where their letters do not.
      if (node === other.node || wide <= 0.5 || high <= Math.min(box.height, other.box.height) / 3) continue;
      if (bothPainted(from, other.from, left + wide / 2, top + high / 2))
        faults.push(`over one another by ${wide.toFixed(1)}px: "${text}" and "${other.text}"`);
    }
  });
  return faults;
}
