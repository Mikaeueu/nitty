# Medições

Acer Nitro V15 (i5-13420H, Intel UHD), kitty 0.50, área de 1848x950, página
`bench/anim.html` (tela inteira redesenhada a cada quadro), 25/12/2026.

| Limite | FPS confirmado | Clique → kitty (mediana) | CPU Nitty+Chromium | CPU kitty |
|---|---|---|---|---|
| 60 | 60 | 37 a 67 ms (3 rodadas) | 94 a 107% | 41 a 45% |
| 144 | 124 | 157 ms (1 rodada) | 212% | 116% |

- 100% de CPU = 1 thread. Memória (PSS): 415 a 437 MB a 60 FPS.
- `target-cpu=native` (AVX2) não trouxe ganho e não é usado.
- Só a Intel é usada; a RTX fica livre.

**Ressalva:** "confirmado" é a resposta do kitty ao carregar o quadro. As janelas
de teste estavam em uma área de trabalho oculta, então isto não mede o que o
monitor de fato exibiu.

O notebook provavelmente estava na bateria, em perfil de economia (confirmado
pouco depois das medições). Falta repetir na tomada e com a janela visível.

Repetir: `nitty --bench 10 bench/anim.html`

## Ritmo e consumo (fase 5)

Na tomada, perfil `power-saver`, 8 s por rodada, com outro Nitty aberto:

| Limite | FPS | Clique até o kitty (mediana / p95) | CPU Nitty + Chromium | CPU kitty |
|---|---|---|---|---|
| 30 | 30 | 36 a 44 / 55 a 63 ms | 61 a 64% | 20 a 24% |
| 60 | 60 | 53 a 68 / 83 ms | 136 a 143% | 57 a 64% |
| 75 | 75 | 66 / 216 ms | 169% | 79% |
| 90 | 89 | 44 / 157 ms | 176% | 80% |

A 30 FPS a CPU cai mais da metade. Acima de 60, os atrasos ficam irregulares.
O consumo em watts ainda não foi medido.

## VPN (WARP)

Reconexões seguidas, com limite de 4,5 s cada:

| Porta de saída | Conectou | Tempo usual |
|---|---|---|
| fixa por registro | 15 de 15 | 0,2 s |
| sorteada | 6 de 12 | 0,3 s |

Velocidade na mesma rede, duas medições cada: 8 e 196 Mbit/s sem VPN; 271 e
288 Mbit/s com. A rede varia demais para dizer que a VPN acelera; ela só não
foi o limite. Pelo registro de rede do Chromium, nenhum nome foi resolvido e
nenhuma conexão externa saiu fora do túnel.
