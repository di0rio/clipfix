# Histórico do clipfix

O caso que deu origem à ferramenta, passo a passo, com as medições. Tudo aconteceu em 20/12/2026, numa sessão com o Claude Code.

## O ponto de partida

Uma pasta com 14 clipes de Valorant salvos pelo Instant Replay do NVIDIA App, de 27/11 a 20/12/2026. Alguns não tocavam direito: o começo aparecia cinza, verde ou borrado. A pergunta era se dava para restaurar.

Ambiente:

- GPU GeForce GTX 1660, driver 617.42, NVIDIA App 11.0.9.585, Windows 11 Pro.
- Instant Replay em 1080p, 60 FPS, H.264. Os arquivos medem cerca de 93 Mbps.
- Cada clipe tem cerca de 100 s, 6000 amostras de vídeo, AAC, MP4 com `ftyp`, `mdat` e `moov`.
- Ferramentas: ffmpeg/ffprobe 9.0.2 e Python 3.14.

## 1. Diagnóstico

- O `ffprobe` abria todos os 14 arquivos com a duração certa. A estrutura do container estava boa.
- No decode completo, um clipe bom deu 0 erros. Um ruim deu cerca de 21.600 linhas de erro (`no frame!`, `Invalid data found`, `reference count overflow`). Não era só o começo de um GOP solto.
- O SPS/PPS do `avcC` era idêntico nos clipes bons e ruins, então o problema não estava na configuração do codec.
- Lendo os bytes de cada amostra: o prefixo de 4 bytes com o tamanho do NAL estava **sempre certo** (igual ao tamanho da amostra menos 4), mas o byte seguinte, o cabeçalho do NAL, era lixo. Na primeira amostra de um clipe ruim era `0xD9`: `forbidden_zero_bit` ligado, tipo 25.
- Nos clipes bons, os cabeçalhos eram sempre `61 e0`–`61 e3` (slice P) ou `65 b8` (IDR), com um IDR a cada 30 frames (0,5 s). Nos ruins apareciam uns 227 valores diferentes.
- Conclusão: o muxer escreveu tamanhos certos em volta de conteúdo aleatório. A corrupção aconteceu antes do mux, no buffer do replay ou na saída do encoder, e não no disco.

Varredura dos 14 clipes: **8 corrompidos** (27/11 21:52 a 12/12 12:43, menos 12/12 11:29) e 6 limpos (12/12 11:29, 13/12 e 20/12).

## 2. Primeira tentativa: re-encode com ocultação de erro

`ffmpeg -err_detect ignore_err -ec guess_mvs+deblock` com NVENC. O resultado foi um arquivo de 11 MB e só **240 frames** decodificados de 6003, quase todos cinza. O decoder travava nas amostras lixo, que ele tentava interpretar como slices.

## 3. Segunda tentativa: neutralizar as amostras lixo (`reparado`)

Numa cópia, o tipo do NAL das amostras ruins foi trocado para 31 (não especificado, que o decoder ignora). Com isso, os erros caíram de cerca de 21.600 para cerca de 3.800, quase todos o esperado "no frame" das amostras puladas, e os frames decodificados subiram de 240 para 4748. Depois veio o re-encode com NVENC a 60 fps constantes, preenchendo os buracos com o frame anterior e copiando o áudio. Os 8 clipes saíram com cerca de 100 s cada e 0 erros de decode.

## 4. Pesquisa: dá para recuperar o visual?

O que foi olhado, e por que não serve para este caso:

- **Interpolação de frames** (RIFE, GIMM-VFI, LDF-VFI do CVPR 2026): cria frames entre dois frames bons, e funciona para buracos de poucos frames.
- **Inpainting de vídeo** (ProPainter, DiffuEraser): preenche regiões de frames que existem, a partir de uma máscara.
- **Recuperação de bitstream corrompido** (BSCV/BSCVR, NeurIPS 2023; B2SCVR, ACM MM 2025, com código público): foi feita para corrupção parcial dentro dos frames e testada em 432x240, e precisa de uma máscara inicial.
- **Relatos de usuários** sobre o Instant Replay: um blog de outubro de 2026 resolveu desligando a Captura da área de trabalho (5 de 5 gravações limpas). No fórum da NVIDIA, a corrupção aparece associada a bitrate acima de 50 Mbps. Não há confirmação da NVIDIA.

## 5. A descoberta que mudou tudo: é um bloco contínuo

Ao medir o tamanho dos buracos para avaliar a interpolação, ficou claro que a primeira varredura estava enganando. Ela aceitava qualquer cabeçalho com `forbidden_zero_bit` 0 e um tipo de NAL plausível, coisa que lixo aleatório acerta cerca de 11 % das vezes, e isso fazia parecer que havia 284 buracos espalhados. Com a lista exata de cabeçalhos do NVENC, o retrato real apareceu: **um bloco contínuo no começo de cada clipe e tudo intacto depois**.

| Clipe | Amostras corrompidas | Fim do bloco |
|---|---|---|
| 27/11 21:52 | 421 / 6019 | 7,0 s |
| 27/11 22:14 | 1123 / 6020 | 18,7 s |
| 28/11 23:33 | 1374 / 6002 | 22,9 s |
| 29/11 00:45 | 1545 / 6003 | 25,8 s |
| 29/11 00:48 | 1412 / 6007 | 23,6 s |
| 12/12 12:21 | 1570 / 6029 | 26,2 s |
| 12/12 12:42 | 1296 / 6000 | 21,6 s |
| 12/12 12:43 | 860 / 6007 | 14,3 s |

Isso encerrou a ideia de recuperar o visual. Nenhum método reconstrói de 7 a 26 segundos seguidos sem nenhum frame bom no meio; uma IA só inventaria conteúdo. E também mostrou a melhor solução: **cortar sem perda no primeiro keyframe limpo**. O `reparado` tinha um começo congelado e qualidade de re-encode.

## 6. Corte sem perda (`cortado`)

Um script Python achava o primeiro IDR depois do bloco e cortava com `ffmpeg -ss <pts> -c copy`. Os 8 clipes saíram com 74 a 93 s, a qualidade original de 93 Mbps, 0 erros de decode, o primeiro frame limpo e diferença de áudio/vídeo menor que 0,02 s.

## 7. A ferramenta em Python

O script virou o `clipfix`, com os comandos `scan`, `fix` (trim, segments, pad) e `watch`. A detecção deixou de depender dos bytes do NVENC: passou a percorrer o cabeçalho do slice com o SPS/PPS do arquivo (H.264), o hvcC (HEVC) e os OBUs (AV1). O ffprobe listava as amostras. Eram 30 testes com clipes sintéticos dos 3 codecs, a taxa de detecção de lixo aleatório ficou em 99,78 % (H.264) e 99,93 % (HEVC), e o `trim` saía idêntico ao `cortado` nos 8 clipes.

Dois achados dessa fase:

- No clipe 29/11 00:45 havia uma "ilha" real de 3 amostras boas (P, P, IDR) no meio da corrupção, entre 8,57 e 8,62 s. Daí a heurística: até 2 amostras "boas" isoladas entre corrompidas contam como corrompidas.
- O `scan` levava 1,84 s por clipe, a maior parte no ffprobe.

## 8. A reescrita em Rust

Motivos: entregar um executável único, sem Python, para quem joga, e ler o MP4 direto, sem ffprobe.

- Parser próprio das tabelas de amostras (`stts`, `ctts`, `stss`, `stsc`, `stsz`, `stco`/`co64`, `elst`, caixas de 64 bits), com proteção contra arquivo truncado: um teste quebra o arquivo em cada posição e confere que não há panic.
- A única dependência é o `clap`.
- O `scan` caiu de 1,84 s para **0,17 s** num clipe de 1,1 GB.
- A tabela de amostras bate com o ffprobe (posição, tamanho, pts) em toda amostra. A diferença está nas flags de keyframe dentro do trecho corrompido: o parser H.264 do ffprobe sobrescreve a flag do container em 117 amostras lixo. O clipfix usa o `stss`, que é no que o corte com `-ss` se baseia. Por isso a versão em Rust não lista mais o falso "trecho limpo" de 8,60 a 8,62 s que a versão em Python mostrava.
- A taxa de detecção ficou em 99,87 % (H.264) e 99,91 % (HEVC). Os 8 clipes corrompidos batem exatamente; os 6 limpos e os 16 já corrigidos dão 0.

## 9. E a NVIDIA?

O NVIDIA App é fechado, então não há repositório para fork nem pull request. O caminho é reportar o bug pelo próprio app (Alt+Z → Feedback) ou pelo fórum da GeForce, com a evidência acima: estrutura intacta, prefixos de tamanho certos e conteúdo aleatório num bloco contínuo no começo do clipe.

Para evitar até sair uma correção, os relatos de usuários sugerem desligar a Captura da área de trabalho e usar bitrate abaixo de 50 Mbps. Dois clipes de Desktop de 19/12/2026 voltaram a sair corrompidos (ver a seção 10).

## 10. A causa: o buffer dá a volta

Medido em 21/12/2026 nos 28 clipes da máquina, com o replay em 100 s:

- Os 15 clipes com até 850 MiB de vídeo estão limpos. Os 13 com 874 MiB ou mais estão corrompidos.
- Nos 13, a parte limpa tem sempre de 853 a 858 MiB, dure o estrago 2 s ou 26 s.
- Os bytes ruins são frames mais novos do mesmo clipe, a uma distância constante de cerca de 858 MiB (900 MB são 858,3 MiB).
- Em 3 clipes conferidos a cada 1 KiB, de 98,2 a 99,98 % dos bytes ruins têm cópia mais adiante no arquivo. O resto são marcas de início de frame e um bloco final; no clipe em que esse bloco foi decodificado, eram 22 frames gravados depois do fim do clipe. Não apareceu nenhum byte original.

A leitura mais simples é um buffer circular de 900 MB que sobrescreve o começo quando o replay não cabe. Com 100 s isso dá cerca de 72 Mbps. Não sabemos se o tamanho muda com a configuração do app.

## 11. Trazer a imagem de volta: `refill`

Como nada sobrou no arquivo, a imagem só pode vir de outra gravação do mesmo momento. O Valorant guarda replays (`%LOCALAPPDATA%\VALORANT\Saved\Demos`) que tocam na visão do jogador, mas só na versão do jogo em que a partida foi jogada.

- Teste com gabarito: 15 s apagados de um clipe limpo, refeitos com uma gravação de cor, zoom, HUD e fluidez diferentes. Alinhou com erro de até 1 frame; o trecho refeito ficou com SSIM 0,743 contra o original, igual à própria gravação (0,742); a parte limpa com 0,993; o áudio, idêntico.
- O mesmo teste sobre a gravação de um replay de verdade do Valorant: SSIM 0,855 no trecho refeito e 0,991 na parte limpa.
- Recusou: outro momento da mesma partida, outra partida, gravação a 95 % da velocidade e gravação sem sobreposição.
- O som dos trechos perdidos foi procurado em todos os vídeos e áudios achados no PC (cerca de 520 arquivos): não há outra cópia. O controle, um trecho recodificado com ruído, foi achado com 0,97.
- Falta testar com um replay de verdade de um clipe corrompido.
- De quebra, o `pad` tinha um erro: decodificava o trecho ruim, e lixo que parece configuração do decoder estragava a parte limpa. No clipe de 28/11, só 45 de cerca de 1013 frames limpos saíam. Agora cada trecho limpo é aberto sozinho.

## 12. Os frames órfãos: até meio segundo de volta

As seções 4 e 10 diziam que nada se recupera do próprio arquivo. Quase: entre o fim do lixo e o primeiro quadro-chave limpo sobram frames P inteiros (de 5 a 29 nos 13 clipes, 228 no total, 3,8 s de cerca de 235 s perdidos). Eles não abrem porque a imagem de onde copiam foi sobrescrita.

O que dá para fazer é a conta ao contrário (`research/recover_orphans.py`):

- Cada frame é uma cópia deslocada da imagem perdida mais uma diferença. Decodificar os órfãos sobre imagens inventadas (lisas e senoides) revela o deslocamento e a diferença, com erro mediano de 0 a 1 nível nos pontos copiados.
- O primeiro quadro-chave limpo, recuado um frame, faz o papel do último órfão. O movimento é ajustado até que os pontos copiados do mesmo lugar concordem entre si.
- Isso devolve a imagem perdida, e ela devolve os outros órfãos.

Medido em 4 trechos de um clipe limpo, com 12 frames escondidos do método (PSNR médio do brilho):

| Movimento | Congelar o quadro-chave | Recuperado |
|---|---|---|
| Fraco | 20,9 dB | 28,3 dB |
| Médio | 18,5 dB | 20,6 dB |
| Forte | 17,2 dB | 20,3 dB |
| Muito forte (`--check 70.1`) | 15,1 dB | 18,5 dB |

Nos 13 clipes reais, 12 ficaram reconhecíveis e 1 não (a câmera girou rápido). Os frames mais longe do quadro-chave têm rasgos.

O que não funcionou:

- Dar aos órfãos uma imagem de partida qualquer (cinza ou o quadro-chave): não fica melhor que congelar.
- Voltar um frame por vez: alguns frames copiam de duas ou três imagens atrás, e o erro se acumula.
- Usar os frames gravados depois do fim do clipe, no bloco final do lixo: o tamanho de cada amostra foi escrito por cima de 4 bytes deles, e só de 0 a 4 frames por clipe saem perfeitos.
