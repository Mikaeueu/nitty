# Arquitetura

```
teclado/mouse → kitty → input.rs → main.rs → engine.rs → Chromium (CEF)
                  ↑                                          ↓
                  └──────── screen.rs ← /dev/shm ← quadro BGRA
```

| Arquivo | Papel |
|---|---|
| `src/main.rs` | laço principal, barra e atalhos |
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
