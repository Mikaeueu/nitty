(() => {
  // Elementos clicáveis visíveis: [esquerda, topo, x do clique, y do clique].
  const SELECTOR = 'a[href],button,input:not([type=hidden]),textarea,select,summary,label[for],' +
    '[onclick],[contenteditable=""],[contenteditable=true],[role=button],[role=link],[role=tab],' +
    '[role=menuitem],[role=checkbox],[role=option],[role=switch],[role=textbox]';
  const out = [], seen = new Set();
  const walk = (root) => {
    for (const el of root.querySelectorAll('*')) {
      if (out.length >= 600) return;
      if (el.shadowRoot) walk(el.shadowRoot);
      if (!el.matches(SELECTOR) || el.disabled) continue;
      for (const r of el.getClientRects()) {
        const l = Math.max(r.left, 0), t = Math.max(r.top, 0);
        const w = Math.min(r.right, innerWidth) - l, h = Math.min(r.bottom, innerHeight) - t;
        if (w < 4 || h < 4) continue;
        const x = l + w / 2, y = t + h / 2;
        // Ignora o que está coberto por outra coisa.
        const top = root.elementFromPoint(x, y);
        if (!top || !(el.contains(top) || top.contains(el))) continue;
        const key = Math.round(x / 4) + ',' + Math.round(y / 4);
        if (!seen.has(key)) { seen.add(key); out.push([l, t, x, y]); }
        break;
      }
    }
  };
  walk(document);
  return out;
})()
