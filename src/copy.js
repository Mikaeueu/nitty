((report) => {
  // Entrega ao Nitty o que a página copia: Ctrl+C, Ctrl+X e botões "Copiar".
  const send = (text) => { if (typeof text === 'string' && text) report(text); };
  const selected = () => {
    const e = document.activeElement;
    if (e && /^(INPUT|TEXTAREA)$/.test(e.tagName) && e.selectionStart !== e.selectionEnd) {
      return e.type === 'password' ? '' : e.value.slice(e.selectionStart, e.selectionEnd);
    }
    return String(getSelection());
  };
  for (const type of ['copy', 'cut']) {
    addEventListener(type, (e) => {
      if (e.isTrusted) send(e.defaultPrevented ? e.clipboardData.getData('text/plain') : selected());
    });
  }
  // O Chromium só cria `Clipboard` depois deste script. Copiar exige uma ação do
  // usuário, então basta preparar os botões quando ela chega.
  const actions = ['pointerdown', 'mousedown', 'keydown'];
  const prepare = () => {
    for (const type of actions) removeEventListener(type, prepare, true);
    if (typeof Clipboard !== 'undefined') wrapClipboard();
  };
  for (const type of actions) addEventListener(type, prepare, true);
  function wrapClipboard() {
    const { writeText, write } = Clipboard.prototype;
    // Sem ação do usuário vale a regra do Chromium. Com ela, o texto já chegou ao
    // sistema mesmo que o Chromium, sem janela, recuse.
    const wrap = (original, read) => function (data) {
      const result = original.call(this, data);
      if (!navigator.userActivation.isActive) return result;
      return Promise.all([read(data), result.catch(() => {})]).then(() => {});
    };
    Clipboard.prototype.writeText = wrap(writeText, async (text) => send(String(text)));
    Clipboard.prototype.write = wrap(write, async (items) => {
      for (const item of items) {
        if (item.types.includes('text/plain')) {
          send(await (await item.getType('text/plain')).text());
        }
      }
    });
  }
})
