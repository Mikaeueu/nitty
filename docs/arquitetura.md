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
| `src/store.rs` | favoritos (SQLite) |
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

## Downloads

O nome sugerido pelo site é reduzido ao último trecho, sem caracteres de
controle nem ponto inicial, e nunca sobrescreve um arquivo. A pasta é a do
sistema (`xdg-user-dir DOWNLOAD`) ou `NITTY_DOWNLOADS`.

## Bloqueio de anúncios

- Biblioteca `adblock` (a do Brave) com EasyList, EasyPrivacy e EasyList
  Portuguese, baixadas com `curl` e renovadas a cada 4 dias.
- O motor montado fica em `listas/motor.bin` e é carregado antes da primeira
  página. Montá-lo a partir das listas leva cerca de 0,17 s.
- Pedidos bloqueados são cancelados antes de sair. Depois da carga, um CSS
  esconde os espaços vazios.
- A navegação principal nunca é bloqueada.

## Cofre de senhas

- Um arquivo 0600: AES-256-GCM, chave derivada da senha mestra com Argon2id
  (64 MiB, 3 passadas). A senha mestra não é gravada.
- O arquivo é relido antes de cada uso: dois Nittys abertos não apagam o que o
  outro salvou.
- Senhas só em `https` ou no próprio computador, com origem idêntica, conferida
  de novo dentro da página.
- Não protege contra um programa malicioso rodando com o mesmo usuário enquanto
  o cofre está aberto.

### Importação das senhas do Firefox

O Firefox atual guarda as senhas em `logins.db`, cifradas com uma chave AES não
exportável em `key4.db`. O Nitty copia os arquivos para uma pasta privada em
memória e pede à NSS, a biblioteca do próprio Firefox, que decifre. O formato
antigo (`logins.json`) não é suportado.

## Energia

60 FPS na tomada e 30 na bateria. A tomada é lida em `/sys/class/power_supply`
a cada 3 segundos, sem alterar o perfil de energia do sistema. `e` força um
modo até fechar; `NITTY_FPS` fixa o ritmo.

## Busca resumida por IA

- Os resultados são lidos da página do DuckDuckGo que o usuário abriu; não há
  consulta automática por fora.
- Todos os serviços usam o formato da OpenAI, menos a Anthropic. A lista de
  modelos vem de cada serviço.
- As chamadas usam `curl`; endereço, chave e conteúdo vão pela entrada padrão,
  pois argumentos são visíveis a outros programas. Só `https`, exceto no próprio
  computador, e sem seguir redirecionamentos.
- A resposta é tratada como texto: sem caracteres de controle e sem links
  próprios. As fontes são sempre as da página de busca.
- Fechar o painel ou sair da busca interrompe a resposta.

## Copiar e colar

No Wayland, só a janela em foco acessa a área de transferência, e o Chromium
roda sem janela. Um script em cada quadro (`copy.js`) entrega o texto copiado ao
Nitty, que usa `wl-copy` ou `xclip`; colar faz o caminho inverso.

- A página só copia até 5 segundos depois de uma ação do usuário nela.
- Campos de senha não são copiados. Só texto; imagens ainda não.

## Navegação privada

Só os favoritos são gravados. `privacy.rs` apaga os rastros do Chromium ao
fechar e, se o fechamento anterior foi forçado, ao abrir. Cookies, armazenamento
local e IndexedDB ficam, pois guardam os logins. Custo: a primeira visita de cada
sessão baixa tudo de novo.

## Tela cheia

`F11` e o botão `⛶` escondem a barra; vídeos em tela cheia fazem o mesmo. No
Hyprland, a janela do kitty também ocupa a tela toda e volta ao normal ao sair.
Ao digitar um endereço, a linha aparece sobre a página.

## VPN

`vpn.rs` roda o `wireproxy` (WireGuard sem administrador) como proxy SOCKS5 em
`127.0.0.1`, com um registro WARP feito pelo `wgcf`. Cuidados:

- O proxy é configurado **antes** de o túnel existir e continua configurado se
  ele cair: sem túnel, as conexões falham em vez de sair direto.
- Há duas configurações de rede no Chromium, a das páginas e a dele próprio
  (atualizações); as duas recebem o proxy.
- WebRTC usa UDP, que o proxy não leva: fica restrito com
  `disable_non_proxied_udp`.
- O curl (IA e listas de anúncios) usa `socks5h`, que resolve nomes no túnel.
- A saída do `wireproxy` é descartada, pois lista os sites acessados.
- Endereços da rede local ficam fora do túnel.
- Chaves em `~/.local/share/nitty/vpn`, só para o usuário.

## Vídeos e gerenciador de downloads

- `video.rs` roda o `yt-dlp`: uma vez para descobrir o que há na página, outra
  para baixar. O endereço entra pela entrada padrão. Os temporários ficam em uma
  subpasta oculta do destino, apagada no fim.
- Com a VPN ligada, o yt-dlp usa o túnel. O ffmpeg não aceita SOCKS, então
  recebe um proxy inexistente: falha em vez de sair direto.
- `fdm.rs` fala com o Free Download Manager pela ponte das extensões de
  navegador dele (mensagens JSON com o tamanho antes). Não envia cookies.
- Um arquivo clicado fica parado no Chromium (`PendingFile`) até a escolha;
  descartado, é cancelado.
- `app/fetch.rs` monta o menu e a recomendação: em pedaços, yt-dlp; arquivo único
  ou grande, FDM; pequeno ou com a VPN ligada, Nitty ou yt-dlp.
