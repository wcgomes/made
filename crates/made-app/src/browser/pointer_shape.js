// The CSS name of the pointer's shape at a point of the page.
((x, y) => {
  const at = (page, x, y, depth) => {
    const view = page.scrollingElement;
    if (view && (x >= view.clientWidth || y >= view.clientHeight)) return 'default';
    const roots = [];
    let found = page.elementFromPoint(x, y);
    while (found && found.shadowRoot) {
      roots.push(found.shadowRoot);
      const inner = found.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === found) break;
      found = inner;
    }
    if (!found) return 'default';
    // A frame of another origin tells nothing.
    if (depth < 4 && (found.localName === 'iframe' || found.localName === 'frame')) {
      let inner = null;
      try { inner = found.contentDocument; } catch (_) {}
      if (!inner) return 'default';
      const box = found.getBoundingClientRect(), style = getComputedStyle(found);
      const left = box.left + found.clientLeft + parseFloat(style.paddingLeft);
      const up = box.top + found.clientTop + parseFloat(style.paddingTop);
      return at(inner, x - left, y - up, depth + 1);
    }
    const style = getComputedStyle(found);
    // Its scrollbars are not its content.
    const box = found.getBoundingClientRect();
    const right = found.offsetWidth - found.clientLeft - parseFloat(style.borderRightWidth);
    const low = found.offsetHeight - found.clientTop - parseFloat(style.borderBottomWidth);
    const across = x - box.left - found.clientLeft, down = y - box.top - found.clientTop;
    if (found.clientWidth && found.clientHeight
      && ((across >= found.clientWidth && across < right) || (down >= found.clientHeight && down < low))) return 'default';
    // After the addresses of images comes the name of what stands in for them.
    const name = style.cursor.split(',').pop().trim();
    if (name !== 'auto') return name;
    if (found.isContentEditable) return 'text';
    if (style.userSelect === 'none') return 'default';
    // The nearest letters, which may be far from the point. A page's text can
    // be too long to look at all of it.
    const caret = page.caretPositionFromPoint && page.caretPositionFromPoint(x, y, { shadowRoots: roots });
    const node = caret && caret.offsetNode;
    if (!node || node.nodeType !== Node.TEXT_NODE || node.parentNode !== found) return 'default';
    const range = page.createRange();
    range.setStart(node, Math.max(0, caret.offset - 1));
    range.setEnd(node, Math.min(node.length, caret.offset + 1));
    for (const box of range.getClientRects()) {
      if (x >= box.left && x < box.right && y >= box.top && y < box.bottom) return 'text';
    }
    return 'default';
  };
  return at(document, x, y, 0);
})
