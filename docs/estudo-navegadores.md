# Navegadores de terminal hoje

Levantamento de dezembro de 2026, feito por pesquisa na web. Nenhum destes
projetos foi instalado ou medido por nós. "?" = não confirmado nas fontes.

| Navegador | Motor | JavaScript | Imagens | Situação |
|---|---|---|---|---|
| Lynx | próprio | ? | ? | mantido |
| w3m | próprio | ? | ? | mantido por um fork |
| Links2 | próprio | básico | só no modo gráfico | ? |
| Chawan | próprio | ? | ? | ? |
| Browsh | Firefox | sim | aproximadas | ? |
| Carbonyl | Chromium modificado | sim | aproximadas | sem atualizações regulares, segundo uma fonte |
| awrit | Chromium | sim | pixels (kitty) | arquivado em 25/04/2026 |
| terminal-browser | Electron + Rust | sim | pixels (kitty) | lançado em 07/2026 |
| casty | Chrome headless | sim | pixels (kitty) | ? |
| brow6el | CEF | sim | pixels (Sixel e kitty) | ? |

## O que já cobrem

- **Clássicos** (Lynx, w3m, Links2): leves e rápidos para texto.
- **Baseados em motor completo**: abrem sites modernos.
- **Protocolo gráfico do kitty**: resolve a nitidez de imagens e vídeos.

## Onde o Nitty se encaixa

- Rust direto sobre o CEF, sem Electron.
- Quadros por memória compartilhada, com controle de ritmo pelas respostas do kitty.
- Navegação por teclado, português e acentos desde o início.
- Importação dos dados do Firefox.

## Por que CEF e não Servo

O Servo é escrito em Rust, mas projetos que usam a versão 0.8 relatam falta de
Media Source Extensions, da qual o YouTube depende. Não verificamos a 0.9.
O motor fica isolado em `src/engine.rs` para permitir a troca no futuro.

## Fontes

- [Text-mode web browsers (Baeldung)](https://www.baeldung.com/linux/text-mode-web-browsers)
- [Terminal web browsers (It's FOSS)](https://itsfoss.com/terminal-web-browsers)
- [Carbonyl](https://github.com/fathyb/carbonyl)
- [awrit](https://github.com/chase/awrit)
- [terminal-browser](https://github.com/zenbu-labs/terminal-browser/wiki)
- [casty](https://dev.to/owxy_orz/living-on-the-linux-console-part-2-casty-a-full-browser-for-tty-1fm1)
- [brow6el](https://codeberg.org/rs333/brow6el)
- [MSE no Servo](https://github.com/FerroApps/FerroSurf/pull/20)
- [Protocolo gráfico do kitty](https://sw.kovidgoyal.net/kitty/graphics-protocol/)
