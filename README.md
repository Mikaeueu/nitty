# Nitty

Navegador web que roda **dentro do terminal** [kitty](https://sw.kovidgoyal.net/kitty/).
Imagens, GIFs e vídeos aparecem em pixels de verdade, não em caracteres coloridos.

Feito em Rust para um Acer Nitro V15 (Nitro + TTY = Nitty), com o Chromium (CEF) como motor.

> Em desenvolvimento inicial. Veja o [progresso](docs/progresso.md).

## Requisitos

- Linux x86_64
- `wl-clipboard` (Wayland) ou `xclip` (X11), para copiar e colar
- kitty (sem tmux)
- Rust estável, SQLite 3 (com arquivos de desenvolvimento) e curl
- Arch Linux, para vídeos H.264 (ver abaixo)
- Opcional, para a VPN: `wireproxy` e `wgcf` (no Arch: `sudo pacman -S wireproxy wgcf`)
- Opcional, para baixar vídeos: `yt-dlp` e `ffmpeg`
- Cerca de 1 GB livre
- Para japonês, chinês e coreano, uma fonte com esses caracteres
  (no Arch: `sudo pacman -S noto-fonts-cjk`); sem ela aparecem quadradinhos

## Instalar

```sh
git clone https://github.com/Mikaeueu/nitty
cd nitty
scripts/baixar-cef.sh   # Chromium com H.264 e AAC, assinado pelo Arch
cargo build --release
ln -s "$PWD/target/release/nitty" ~/.local/bin/nitty
```

O script não instala nada no sistema: tudo fica em `.cef/`. Sem ele, a compilação
baixa o CEF público, que funciona em outras distribuições, mas não toca H.264
nem AAC e ocupa cerca de 4 GB.

## Usar

```sh
nitty                    # página inicial
nitty wikipedia.org      # endereço
nitty receita de pão     # busca no DuckDuckGo
nitty --importar-firefox # favoritos e cookies
nitty --importar-senhas  # senhas do Firefox para o cofre
nitty --help             # opções
```

| Tecla | Ação |
|---|---|
| `f` / `F` | clicar em link / abrir em nova aba |
| `j` `k` `d` `u` `gg` `G` | rolar |
| `o` / `t` | abrir endereço ou busca / em nova aba |
| `J` `K` `x` | trocar e fechar abas |
| `H` `L` `r` | voltar, avançar, recarregar |
| `s` | busca resumida por IA |
| `I` | configurar a IA |
| `b` | favoritar a página |
| `Ctrl+B` | favoritar o endereço que está digitando |
| `F11` ou `⛶` | tela cheia, sem a barra |
| `y` | baixar o vídeo da página; escolher pasta e programa |
| `D` | downloads |
| `e` | energia: automático, economia ou desempenho |
| `a` | ligar ou desligar o bloqueio de anúncios no site |
| `v` | ligar ou desligar a VPN |
| `p` / `P` | preencher login / salvar o login digitado |
| `i` | enviar todas as teclas à página |
| `?` | lista completa |
| `Ctrl+Q` | sair |

Mouse, rolagem e colar também funcionam.

## Privacidade

- O Nitty não guarda histórico. As sugestões ao digitar vêm só dos favoritos.
- Ao fechar, apaga o cache, os ícones e o histórico interno do Chromium.
- Cookies e dados dos sites **ficam**, para manter você conectado às contas; eles
  revelam sites em que você esteve.
- Sem a VPN, seu provedor de internet vê os sites que você acessa, e eles veem seu IP.

## Baixar vídeos e arquivos

`y` procura o vídeo da página e abre um menu com a opção recomendada em primeiro:

- **yt-dlp**, para vídeos enviados em pedaços (a maioria): melhor qualidade,
  1080p, 720p ou só o áudio.
- **Free Download Manager**, se instalado, para vídeos em arquivo único. Ele
  acelera com várias conexões, mas não passa pela VPN do Nitty.

O mesmo menu aparece ao clicar em um arquivo e permite mudar a pasta de destino
ou deixar de perguntar. O FDM usa a pasta que você escolher na janela dele.

Alguns sites só liberam o vídeo para quem entrou na conta. Nesse caso, você pode
escolher entregar ao yt-dlp os seus cookies daquele site; isso nunca é automático,
e o site pode restringir contas que façam isso. Vídeos protegidos contra cópia
não são baixados. Respeite os direitos autorais e os termos de cada site.

## VPN

`v` liga e desliga o [Cloudflare WARP](https://developers.cloudflare.com/warp-client/),
sem conta nem senha. Na primeira vez, o Nitty mostra os termos da Cloudflare e
pede que você aceite. A escolha é lembrada ao reabrir.

- Os sites veem um IP da Cloudflare **do seu país**: ela não finge outro lugar.
- Vale só para o Nitty, incluindo o resumo por IA e o WebRTC.
- Se a conexão cair, a navegação para, em vez de seguir pelo seu IP real.
- Seu provedor deixa de ver os sites; a Cloudflare passa a poder vê-los.
- `wgcf` não é um programa oficial da Cloudflare, que pode deixar de aceitá-lo.

## Busca resumida por IA

Opcional, com a sua própria chave de API. Tecle `I`, escolha o serviço, cole a
chave e escolha o modelo. Depois, `s` busca no DuckDuckGo e mostra um resumo com
as fontes numeradas.

Serviços: Google Gemini, OpenAI, Anthropic Claude, Groq, OpenRouter, Mistral,
DeepSeek, xAI, Cerebras, Ollama (local, sem chave) e qualquer outro compatível
com a API da OpenAI.

- O serviço só recebe algo quando você tecla `s`: a pergunta e os títulos, sites
  e trechos dos resultados. O uso pode ser cobrado pelo serviço.
- A chave fica em `~/.local/share/nitty/ia.json`, **sem criptografia**, em um
  arquivo que só o seu usuário lê. `I` também apaga as chaves.
- Resumos podem conter erros; confira as fontes.

## Senhas

O cofre é um arquivo cifrado (AES-256-GCM, chave por Argon2id) em
`~/.local/share/nitty/cofre`, aberto com uma senha mestra e trancado após 15
minutos sem uso. **A senha mestra não pode ser recuperada.** Uma senha só é
preenchida a seu pedido e no mesmo endereço em que foi salva.

## Limites conhecidos

- O bloqueio não cobre anúncios servidos pelo próprio site, como os do YouTube.
- O preenchimento de senhas não alcança formulários dentro de iframes.
- As dicas de links (`f`) não alcançam iframes.
- Sites com DRM (Netflix e similares) não devem funcionar.

## Documentação

- [Estudo: navegadores de terminal](docs/estudo-navegadores.md)
- [Arquitetura](docs/arquitetura.md)
- [Medições](docs/medicoes.md)
- [Progresso](docs/progresso.md)

## Licença

[MIT](LICENSE). O Chromium/CEF, baixado na compilação, tem licenças próprias.
