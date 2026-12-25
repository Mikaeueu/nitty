(async () => {
  // Resultados da página de busca aberta: título, endereço e trecho.
  const read = () => [...document.querySelectorAll('article[data-testid="result"]')].map((e) => {
    const link = e.querySelector('a[data-testid="result-title-a"], h2 a');
    const text = e.querySelector('[data-result="snippet"]');
    return [link?.innerText.trim(), link?.href, (text || e).innerText.trim()];
  }).filter(([title, url]) => title && /^https?:/.test(url)).slice(0, 9);
  const wait = (ms) => new Promise((done) => setTimeout(done, ms));
  for (let i = 0; i < 40; i++) {
    if (read().length) { await wait(300); return read(); }
    await wait(200);
  }
  return [];
})()
