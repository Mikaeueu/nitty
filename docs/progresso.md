# Progresso

- [x] **Fase 0, prova de conceito:** página no kitty, medições
- [x] **Fase 1, navegação:** cliques, rolagem, digitação com acentos, redimensionar
- [x] **Fase 2, interface**
  - [x] barra de endereço
  - [x] abas
  - [x] navegação por teclado (letras sobre os links)
  - [x] importar do Firefox: favoritos, histórico e cookies
- [x] **Fase 3, mídia:** H.264 e AAC na própria página, som, menus `<select>`
- [x] **Fase 4, uso diário:** downloads, bloqueio de anúncios, cofre de senhas
- [x] **Fase 5, ajuste ao Nitro:** perfis de bateria e desempenho
- [x] **Fase 6, busca resumida por IA** com a chave de API do usuário

## Diário

### 25/12/2026
- Fase 0 concluída com CEF 158.
- Corrigidos: restos da barra ao redimensionar; "ã" e "ç" que sumiam.
- O YouTube abriu, mas pediu login em perfil novo.
- Fase 2: abas, barra de endereço com sugestões, dicas de links, favoritos e
  importação do Firefox.
- O CEF só avisa que um campo de texto ganhou foco quando há clique. Em campos
  com foco automático, letras viravam comandos. Passamos a ouvir o foco no
  processo da página.
- SQLite do sistema no lugar do embutido: a compilação ficou bem mais curta.
- Fase 3: o CEF empacotado pelo Arch traz H.264 e AAC; o mpv deixou de ser
  necessário. O motor caiu de 1,5 GB para 290 MB.
- Som verificado gravando uma saída virtual: tom de 880 Hz de um MP4/AAC.
- Menus `<select>` são desenhados sobre a página.
- Bug evitado por teste: menu fora da borda derrubava o programa.
- Fase 4: downloads, bloqueio de anúncios e cofre com importação do Firefox.
- As listas de anúncios terminavam de carregar depois da primeira página. O
  motor pronto agora fica em cache e abre antes dela.
- A chave das senhas do Firefox não é exportável; a NSS decifra por nós.
- No g1.globo.com, 41 pedidos bloqueados na abertura.
- Quadradinhos em títulos japoneses: faltava uma fonte CJK no sistema. Com uma
  instalada, a página e as abas mostram tudo certo.
- Fase 5: 30 FPS na bateria e 60 na tomada, com troca automática.
- Fase 6: `I` configura o serviço de IA e `s` resume a busca. Testado com um
  serviço falso e com o Google Gemini (resumo completo em cerca de 2 s).
- `Ctrl+V` não colava nos campos do Nitty, só `Ctrl+Shift+V`. Corrigido.
- O que era copiado dentro do Nitty ficava preso no Chromium, que não tem
  janela. `Ctrl+C`, `Ctrl+X` e os botões "Copiar" agora chegam ao sistema.
- Navegação privada: sem histórico; sugestões só dos favoritos. O histórico das
  versões antigas é apagado ao abrir.
- `Ctrl+B` favorita o endereço ao digitar. `F11` e `⛶`: tela cheia.
- O resumo recomenda de 1 a 3 links, e as citações `[1]` são clicáveis.
- VPN na tecla `v` (Cloudflare WARP): só para o navegador, sem conta, com a
  navegação bloqueada se o túnel cair.
- Tecla `y`: baixa vídeos com o yt-dlp ou o Free Download Manager, com
  recomendação, qualidade e pasta de destino. Limite conhecido: em 25/12/2026, o
  YouTube recusou o yt-dlp sem login na rede de teste.
