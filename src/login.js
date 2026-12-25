((mode, origin, user, password) => {
  // Lê ou preenche o formulário de login visível. Confere a origem de novo: a
  // página pode ter mudado entre o pedido e a execução.
  if (location.origin !== origin) return null;
  const visible = (e) => e.getClientRects().length && !e.disabled && !e.readOnly;
  const inputs = [...document.querySelectorAll('input')].filter(visible);
  const pass = inputs.find((e) => e.type === 'password' && (mode === 'ler' ? e.value : true));
  const isUser = (e) => ['text', 'email', 'tel', ''].includes(e.type);
  const before = pass ? inputs.slice(0, inputs.indexOf(pass)).filter(isUser) : [];
  const name = before.at(-1) || (!pass && inputs.find((e) => isUser(e) &&
    (e.type === 'email' || /user|email|login/i.test(e.autocomplete + ' ' + e.name + ' ' + e.id))));
  if (mode === 'ler') return pass ? [name ? name.value : '', pass.value] : null;
  const fill = (e, v) => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(e, v);
    e.dispatchEvent(new Event('input', { bubbles: true }));
    e.dispatchEvent(new Event('change', { bubbles: true }));
  };
  if (name) fill(name, user);
  if (pass) { fill(pass, password); pass.focus(); } else if (name) name.focus();
  return [!!name, !!pass];
})
