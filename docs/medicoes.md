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
