// The elements on top at the points of a grid over the visible page, once each:
// left, top, right, bottom, kind, label, selector. Never the value of a field.
(() => {
  const wide = innerWidth, high = innerHeight;
  const step = Math.max(8, Math.sqrt(wide * high / 6000));
  const columns = Math.ceil(wide / step), rows = Math.ceil(high / step);
  const elements = [], known = new Map(), cells = [];
  cells.length = columns * rows;
  cells.fill(-1);
  const limit = performance.now() + 250;
  const plain = (text) => (text || '').slice(0, 400).replace(/\s+/g, ' ').trim();
  const control = 'a,button,select,input,textarea,label,summary,svg,[role=button],[role=link],[role=tab],[role=menuitem]';
  const top = (root, x, y, left, up, depth) => {
    let found = root.elementFromPoint(x - left, y - up);
    while (found && found.shadowRoot) {
      const inner = found.shadowRoot.elementFromPoint(x - left, y - up);
      if (!inner || inner === found) break;
      found = inner;
    }
    // A frame of another origin tells nothing.
    if (found && depth < 4 && (found.tagName === 'IFRAME' || found.tagName === 'FRAME')) {
      let page = null;
      try { page = found.contentDocument; } catch (_) {}
      if (page) {
        const box = found.getBoundingClientRect();
        const inner = top(page, x, y, left + box.left + found.clientLeft, up + box.top + found.clientTop, depth + 1);
        if (inner && !['html', 'body'].includes(inner.element.localName)) return inner;
      }
    }
    return found && { element: found, left, up };
  };
  // What is inside a small control counts as the control.
  const nearest = (element) => {
    for (let at = element.closest(control); at; at = at.parentElement && at.parentElement.closest(control)) {
      const box = at.getBoundingClientRect();
      if (box.height > 80) break;
      element = at;
    }
    return element;
  };
  const describe = ({ element, left, up }) => {
    const box = element.getBoundingClientRect();
    const tag = element.localName;
    const roles = { button: 'button', link: 'link', tab: 'tab', menuitem: 'menu item', checkbox: 'checkbox', radio: 'radio', switch: 'switch', dialog: 'dialog', heading: 'heading', img: 'image', textbox: 'field', searchbox: 'field', combobox: 'field' };
    const role = roles[element.getAttribute('role')];
    const type = (element.getAttribute('type') || '').toLowerCase();
    const kinds = { a: 'link', button: 'button', select: 'field', textarea: 'field', img: 'image', svg: 'image', picture: 'image', video: 'video', canvas: 'canvas', iframe: 'frame', table: 'table', form: 'form', nav: 'navigation', p: 'text', span: 'text', label: 'label', li: 'list item', ul: 'list', ol: 'list' };
    let kind = role || kinds[tag] || (/^h[1-6]$/.test(tag) ? 'heading' : tag);
    if (tag === 'input') kind = ['button', 'submit', 'reset', 'image'].includes(type) ? 'button' : ['checkbox', 'radio'].includes(type) ? type : 'field';
    // What the user typed into an editor is a value too.
    const typed = element.isContentEditable || element.querySelector('[contenteditable]:not([contenteditable=false])');
    const label = plain(element.getAttribute('aria-label') || (typed ? '' : element.innerText) || element.getAttribute('alt') || element.getAttribute('placeholder') || element.getAttribute('title') || (kind === 'button' && tag === 'input' ? element.value : ''));
    const name = (at) => {
      const id = at.id && at.id.length < 60 ? '#' + CSS.escape(at.id) : '';
      const test = at.getAttribute('data-testid');
      const classes = [...at.classList].filter((one) => one.length < 40).slice(0, 2).map((one) => '.' + CSS.escape(one)).join('');
      return at.localName + (id || (test ? `[data-testid="${CSS.escape(test)}"]` : classes));
    };
    let selector = name(element);
    if (!element.id) {
      const parent = element.parentElement && element.parentElement.closest('[id]');
      if (parent && parent.id.length < 60) selector = '#' + CSS.escape(parent.id) + ' ' + selector;
    }
    return [box.left + left, box.top + up, box.right + left, box.bottom + up, plain(kind).slice(0, 40), label.slice(0, 200), selector.slice(0, 200)];
  };
  // Rows far apart come first, so that a slow page is known everywhere a little.
  for (const first of [0, 4, 2, 6, 1, 5, 3, 7]) {
    for (let row = first; row < rows; row += 8) {
      for (let column = 0; column < columns; column++) {
        if (performance.now() > limit) break;
        const found = top(document, (column + 0.5) * step, (row + 0.5) * step, 0, 0, 0);
        if (!found || ['html', 'body'].includes(found.element.localName)) continue;
        found.element = nearest(found.element);
        if (!known.has(found.element)) {
          known.set(found.element, elements.length);
          elements.push(describe(found));
        }
        cells[row * columns + column] = known.get(found.element);
      }
    }
  }
  return JSON.stringify({ address: location.href, wide, high, step, columns, elements, cells });
})()
