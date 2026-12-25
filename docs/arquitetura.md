# Arquitetura

```
teclado/mouse → kitty → input.rs → main.rs → engine.rs → Chromium (CEF)
                  ↑                                          ↓
                  └──────── screen.rs ← /dev/shm ← quadro BGRA
```

| Arquivo | Papel |
|---|---|
| `src/main.rs` | início, pastas, laço principal e importação |
| `src/app.rs` | estado da interface, abas e teclado |
| `src/ui.rs` | desenho das barras, sugestões, dicas e ajuda |
| `src/url.rs` | do texto digitado ao endereço ou busca |
| `src/store.rs` | histórico e favoritos (SQLite) |
| `src/firefox.rs` | leitura do perfil do Firefox |
| `src/hints.js` | localiza os elementos clicáveis da página |
| `src/engine.rs` | tudo que toca o CEF |
| `src/screen.rs` | envio de quadros ao kitty |
| `src/input.rs` | leitura de teclado, mouse e respostas do kitty |
| `src/term.rs` | modo cru, tamanho e sinais |
| `src/bench.rs` | relatório de `--bench` |

## Decisões

- **Memória compartilhada:** o kitty recebe só o nome do quadro, não os pixels.
- **Ritmo:** no máximo 2 quadros sem resposta. Se o kitty atrasar, o quadro mais
  novo substitui o que espera.
- **60 FPS:** a 144 a CPU dobra e a resposta ao clique piora (ver medições).
- **Segurança:** o isolamento do Chromium fica ligado; subprocessos não recebem o
  terminal; títulos e endereços perdem caracteres de controle antes de ir à tela.
- **Acentos:** texto composto entra por `ime_commit_text` com intervalo inválido
  (`u32::MAX`). Com `None`, o CEF descarta o texto sem avisar.
- **Teclas:** letras são comandos até um campo de texto ganhar foco. `i` manda
  tudo para a página.
- **Dicas de links:** o JavaScript só devolve posições; o rótulo é texto do
  terminal e o clique é um evento de mouse real, que a página trata como ação
  do usuário. Limite: não alcança links dentro de iframes.
- **Pop-ups:** viram abas; sem clique do usuário, são bloqueados.
- **Dados:** `~/.local/share/nitty`, acessível só pelo próprio usuário.

## Chromium usado

`scripts/baixar-cef.sh` baixa o pacote `cef` do arquivo do Arch, confere a
assinatura e o deixa em `.cef/`. O binário procura as bibliotecas ao seu lado
(`DT_RPATH`), então nada é instalado no sistema.

**Atenção:** a versão é fixa. Correções de segurança do Chromium só chegam ao
atualizar a versão no script e do crate `cef`. Alternativa futura: usar o pacote
do sistema, que o pacman mantém atualizado.

## Importação do Firefox

- Só leitura: os bancos são copiados para uma pasta privada em memória, que é
  apagada no fim. O Firefox pode continuar aberto; o Nitty precisa estar fechado.
- Cookies de contêineres ou particionados são ignorados, pois não há equivalente.
- Cookies de sessão ficam só na memória do Firefox e não são importados.
- Senhas não são importadas ainda: falta um cofre para guardá-las.
