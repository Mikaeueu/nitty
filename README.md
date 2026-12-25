# Nitty

Navegador web que roda **dentro do terminal** [kitty](https://sw.kovidgoyal.net/kitty/).
Imagens, GIFs e vídeos aparecem em pixels de verdade, não em caracteres coloridos.

Feito em Rust para um Acer Nitro V15 (Nitro + TTY = Nitty), com o Chromium (CEF) como motor.

> Em desenvolvimento inicial. Veja o [progresso](docs/progresso.md).

## Requisitos

- Linux x86_64
- kitty (sem tmux)
- Rust estável e SQLite 3 (com arquivos de desenvolvimento)
- Cerca de 4 GB livres: a primeira compilação baixa o Chromium

## Instalar

```sh
git clone https://github.com/Mikaeueu/nitty
cd nitty
cargo build --release
ln -s "$PWD/target/release/nitty" ~/.local/bin/nitty
```

## Usar

```sh
nitty                    # página inicial
nitty wikipedia.org      # endereço
nitty receita de pão     # busca no DuckDuckGo
nitty --importar-firefox # favoritos, histórico e cookies
nitty --help             # opções
```

| Tecla | Ação |
|---|---|
| `f` / `F` | clicar em link / abrir em nova aba |
| `j` `k` `d` `u` `gg` `G` | rolar |
| `o` / `t` | abrir endereço ou busca / em nova aba |
| `J` `K` `x` | trocar e fechar abas |
| `H` `L` `r` | voltar, avançar, recarregar |
| `b` | favoritar |
| `i` | enviar todas as teclas à página |
| `?` | lista completa |
| `Ctrl+Q` | sair |

Mouse, rolagem e colar também funcionam.

## Limites conhecidos

- H.264 e AAC não tocam: as compilações públicas do CEF não trazem esses codecs.
- Sites com DRM (Netflix e similares) não devem funcionar.

## Documentação

- [Estudo: navegadores de terminal](docs/estudo-navegadores.md)
- [Arquitetura](docs/arquitetura.md)
- [Medições](docs/medicoes.md)
- [Progresso](docs/progresso.md)

## Licença

[MIT](LICENSE). O Chromium/CEF, baixado na compilação, tem licenças próprias.
