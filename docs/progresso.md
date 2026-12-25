# Progresso

- [x] **Fase 0, prova de conceito:** página no kitty, medições
- [x] **Fase 1, navegação:** cliques, rolagem, digitação com acentos, redimensionar
- [x] **Fase 2, interface**
  - [x] barra de endereço
  - [x] abas
  - [x] navegação por teclado (letras sobre os links)
  - [x] importar do Firefox: favoritos, histórico e cookies
- [x] **Fase 3, mídia:** H.264 e AAC na própria página, som, menus `<select>`
- [ ] **Fase 4, uso diário:** downloads, cofre de senhas, bloqueio de anúncios
- [ ] **Fase 5, ajuste ao Nitro:** perfis de bateria e desempenho
- [ ] **Ideia:** buscas sintetizadas por IA (local ou por API)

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
