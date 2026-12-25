(() => {
  // Classes e ids presentes: base para esconder espaços de anúncios.
  const c = new Set(), i = new Set();
  for (const e of document.querySelectorAll('[class],[id]')) {
    if (c.size + i.size > 5000) break;
    if (e.id) i.add(e.id);
    for (const n of e.classList) c.add(n);
  }
  return [[...c], [...i]];
})()
