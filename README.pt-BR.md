<div align="center">

<h1><picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/logo/final/clipfix-horizontal-white.svg">
  <img src="brand/logo/final/clipfix-horizontal-black.svg" alt="clipfix" width="260">
</picture></h1>

**Acha a parte corrompida de um clipe de vídeo e corta fora sem re-encodar.**

Rust · um executável só · lê o MP4 sozinho, sem ffprobe · H.264, HEVC e AV1 · cerca de 0,2 s para varrer 1 GB

[Baixar](https://github.com/di0rio/clipfix/releases/latest) · [Como funciona](#como-funciona) · [O problema](#o-problema) · [Uso](#uso) · [App para desktop](#app-para-desktop-prévia) · [A história completa](docs/HISTORICO.md)

[English](README.md) · **Português (Brasil)**

<br>

<img src=".github/assets/before-after.webp" alt="À esquerda: um frame dos primeiros 26 segundos de um clipe do Instant Replay da NVIDIA, borrado e quebrado. À direita: o primeiro frame do arquivo que o clipfix gerou, limpo, cortado no primeiro keyframe bom" width="100%">

</div>

<br>

Ferramenta de linha de comando para clipes MP4/MOV cujos primeiros segundos aparecem cinza, verdes ou borrados enquanto o resto toca normal. Foi feita para os clipes do Instant Replay do NVIDIA App. Como ela confere o bitstream em si, e não o gravador, funciona em qualquer clipe H.264, HEVC ou AV1 em MP4/MOV.

O `clipfix` acha as amostras de vídeo danificadas e grava um arquivo novo. Por padrão, corta sem perda no primeiro keyframe limpo, com a qualidade original. Ele nunca mexe no arquivo de entrada.

Projeto pessoal e de código aberto (licença MIT, veja [LICENSE](LICENSE)). O clipfix não é afiliado à NVIDIA nem à Riot Games. As capturas de tela vêm dos clipes de Valorant do próprio autor.

## Como funciona

<picture>
  <source media="(prefers-color-scheme: light)" srcset=".github/assets/how-it-works-light.svg">
  <img src=".github/assets/how-it-works-dark.svg" alt="1: o scan lê as tabelas de amostras do MP4 e confere cada amostra de vídeo. Num clipe de 100 s, as primeiras 1545 amostras (0 a 26 s) têm o prefixo de tamanho certo e o conteúdo aleatório; o resto está intacto. O corte vai no primeiro keyframe limpo depois da última amostra corrompida. 2: o fix grava um arquivo novo: trim (corte sem perda), segments (cada trecho limpo num arquivo) ou pad (duração e áudio completos, preto onde o vídeo se perdeu)." width="100%">
</picture>

O `scan` lê sozinho as tabelas de amostras da primeira faixa de vídeo (`stts`, `ctts`, `stss`, `stsc`, `stsz`, `stco`/`co64`, edit list). Com isso ele sabe a posição, o tamanho, os tempos e se cada amostra é keyframe. Depois lê cada amostra e confere se a estrutura dela é válida. Ele nunca decodifica. O `fix` chama o `ffmpeg`: `-c copy` nos modos sem perda e re-encode no `pad`.

## O problema

Entre 27/11/2026 e 12/12/2026, 8 de 14 clipes de Valorant salvos pelo Instant Replay do NVIDIA App (GTX 1660, driver 617.42, NVIDIA App 11.0.9.585, 1080p60 H.264 a cerca de 93 Mbps) começavam com 7 a 26 segundos de vídeo quebrado. O áudio estava bom. Olhando os arquivos:

- A estrutura do MP4 está intacta: `ftyp`, `mdat`, `moov` e as tabelas de amostras estão certas, e a duração também.
- O prefixo de 4 bytes com o tamanho do NAL está certo em toda amostra de vídeo (é o tamanho da amostra menos 4).
- Os bytes depois do prefixo são aleatórios. As amostras limpas começam com `61 e0`–`61 e3` (slice P) ou `65 b8` (IDR). As danificadas começam com uns 227 valores diferentes, muitos com o `forbidden_zero_bit` ligado.
- O estrago é um bloco contínuo no começo do clipe. Depois dele, toda amostra é válida bit a bit e o ffmpeg decodifica com zero erros.

| Clipe | Amostras corrompidas | Trecho corrompido | Primeiro keyframe limpo |
|---|---|---|---|
| 1 | 421 / 6019 | 0–7,0 s | 7,5 s |
| 2 | 1123 / 6020 | 0–18,7 s | 19,0 s |
| 3 | 1375 / 6002 | 0–22,9 s | 23,0 s |
| 4 | 1545 / 6003 | 0–25,8 s | 26,0 s |
| 5 | 1413 / 6007 | 0–23,5 s | 24,0 s |
| 6 | 1570 / 6029 | 0–26,2 s | 26,5 s |
| 7 | 1296 / 6000 | 0–21,6 s | 22,0 s |
| 8 | 860 / 6007 | 0–14,3 s | 14,5 s |

O gravador escreveu tamanhos certos em volta de lixo, então o bitstream já estava quebrado antes do mux. Os frames perdidos não estão no arquivo, e nenhuma ferramenta traz de volta. Interpolação de frames precisa de frames bons dos dois lados, e inpainting precisa de um frame parcialmente intacto. Aqui sumiram segundos inteiros. O que dá para fazer é achar as amostras danificadas e cortar fora sem estragar o resto.

O NVIDIA App é fechado, então não há código para corrigir nem para onde mandar um pull request. Usuários relatam clipes parecidos com bitrate acima de uns 50 Mbps ou com a Captura da área de trabalho ligada. Nenhuma das duas coisas foi confirmada pela NVIDIA.

Como foi o diagnóstico, com todas as medições, está em [docs/HISTORICO.md](docs/HISTORICO.md).

## O que ele faz

- **`scan`** lista, por arquivo, o codec, os trechos corrompidos e os trechos limpos. Código de saída 0 é tudo limpo, 1 é corrupção encontrada e 2 é erro. `--json` dá os mesmos dados em JSON.
- **`fix --mode trim`** (padrão) corta sem perda, com `-c copy`, a partir do primeiro keyframe limpo depois da última amostra corrompida. A saída é varrida de novo e precisa estar limpa e começar num keyframe.
- **`fix --mode segments`** exporta sem perda cada trecho limpo com pelo menos `--min-seconds` (padrão 1,0), como `nome.part1.mp4`, `nome.part2.mp4` e assim por diante.
- **`fix --mode pad`** mantém a duração completa e o áudio intocado. O vídeo é re-encodado (`--encoder libx264 --crf 18` por padrão) com a parte perdida pintada de preto. Para encoders NVENC (`*_nvenc`), a qualidade vai como `-rc vbr -cq <crf> -b:v 0`.
- **`refill --from gravacao.mp4`** preenche a parte perdida com outra gravação do mesmo momento, como o replay do próprio jogo gravado na sua visão. Ele alinha as duas pela imagem, mantém o seu áudio e todos os frames limpos, e recusa uma gravação que não bate. Comece a gravar antes do início do clipe, continue por pelo menos 10 s depois do fim do estrago e deixe na velocidade normal.
- **`watch`** vigia uma pasta e corrige cada clipe novo quando o tamanho dele para de mudar, então um clipe ainda sendo gravado fica em paz.
- **Seguro por padrão:** nunca modifica a entrada, nunca sobrescreve a saída sem `--force` e pula os arquivos limpos.

## Números

Medidos nos clipes acima (Windows 11, build release):

| Medição | Resultado |
|---|---|
| `scan` de um clipe de 1,1 GB e 100 s | **0,17 s** (a primeira versão em Python levava 1,84 s, quase tudo no ffprobe) |
| Conteúdo aleatório marcado como corrompido (10.000 amostras com prefixo de tamanho válido) | H.264 **99,87 %**, HEVC **99,91 %** |
| Os 8 clipes corrompidos | Contagens e pontos de corte iguais aos da tabela acima |
| Os 6 clipes limpos e os 16 arquivos já corrigidos | 0 corrompidas |
| `trim` contra um corte feito à mão com ffmpeg | Mesma contagem de pacotes e mesma duração (até 6 casas) nos 8 |
| Tabela de amostras contra o `ffprobe` | Posição, tamanho e pts idênticos em toda amostra |

## Instalação

Baixe o binário do seu sistema na [última versão](https://github.com/di0rio/clipfix/releases/latest): `clipfix-windows-x86_64.exe`, `clipfix-linux-x86_64`, `clipfix-macos-arm64` ou `clipfix-macos-x86_64`. Renomeie para `clipfix` (`clipfix.exe` no Windows) e coloque numa pasta do `PATH`. O `SHA256SUMS.txt` traz os checksums. Os binários de macOS não são assinados: rode `xattr -d com.apple.quarantine clipfix` uma vez.

O `scan` não precisa de mais nada. O `fix` e o `watch` precisam do [ffmpeg](https://ffmpeg.org/download.html) no `PATH`. No Windows: `winget install Gyan.FFmpeg`.

## Uso

```
clipfix scan  CAMINHO... [--json]
clipfix fix   CAMINHO... --out PASTA [--mode trim|segments|pad] [--min-seconds 1.0] [--encoder libx264] [--crf 18] [--force]
clipfix refill CLIPE --from GRAVACAO --out PASTA [--encoder libx264] [--crf 18] [--force]
clipfix watch PASTA      --out PASTA [--interval 10]
```

As pastas são varridas recursivamente atrás de `.mp4`, `.mov` e `.m4v`.

```
$ clipfix scan "D:\Clips"
D:\Clips\a.mp4: h264, 6003 packets, 1545 corrupted
  corrupted 0.00s .. 8.55s
  corrupted 8.62s .. 25.78s
  clean segment 26.00s .. end
D:\Clips\b.mp4: h264, 6022 packets, 0 corrupted
```

```
clipfix fix "D:\Clips" --out "D:\Clips\corrigidos"
clipfix fix clipe.mp4 --out corrigidos --mode segments --min-seconds 2
clipfix fix clipe.mp4 --out corrigidos --mode pad --encoder h264_nvenc
clipfix watch "D:\Clips" --out "D:\Clips\corrigidos" --interval 10
```

No `watch`, os arquivos que já estavam na pasta no início são ignorados, e os tratados ficam só na memória. Ctrl+C encerra.

## App para desktop (prévia)

A pasta `gui/` tem um app nativo para desktop, todo em Rust, feito com [egui](https://github.com/emilk/egui) em cima do mesmo núcleo. Não há web view. Ele ainda não está nas releases: compile a partir do código-fonte.

- **Biblioteca:** escolha uma pasta, solte clipes na janela ou adicione arquivos. Cada clipe ganha miniatura e um selo com os segundos perdidos.
- **Painel de detalhe:** toca o clipe dentro do app, a partir do ponto de corte, com o trecho perdido hachurado na barra de tempo. Depois do conserto, a chave Original / Cortado toca o arquivo novo.
- **Corte um clipe ou todos** ("Corrigir tudo"). Ctrl+Z desfaz o último corte e apaga só o arquivo que o clipfix gravou.
- **Auto-fix** vigia a pasta e corta os clipes novos assim que são salvos.
- A saída vai para `cortado\` ao lado dos clipes, no modo `trim`. O original nunca é alterado.
- Escanear funciona sem ffmpeg; cortar e tocar precisam dele no `PATH`, e o app mostra um aviso quando ele falta.
- Teclado: setas selecionam, Enter corta, Ctrl+Z desfaz, Espaço toca ou pausa, J e L pulam 5 s.

Precisa do [Rust](https://rustup.rs) e, no Linux, dos headers do ALSA (`libasound2-dev` no Debian e no Ubuntu).

```
cd gui
cargo run --release     # abre o app
cargo build --release   # um executável: gui/target/release/clipfix-gui
```

O brief de design está em [docs/INTERFACE.md](docs/INTERFACE.md) e a logo, com o guia de uso, em [brand/logo/](brand/logo/GUIDELINES.md).

## Como a corrupção é detectada

- **H.264** (`avcC`): os tamanhos dos NALs precisam somar exatamente o tamanho da amostra e o `forbidden_zero_bit` precisa ser 0. Os tipos de NAL precisam estar num conjunto plausível, com `nal_ref_idc` coerente, os payloads de SEI precisam fechar, e a amostra precisa ter pelo menos um slice. O cabeçalho do slice é percorrido com o SPS/PPS do `avcC`: `slice_type` de 0 a 9, `pic_parameter_set_id` conhecido, `frame_num` 0 e slice intra no IDR, sintaxe válida da lista de referências e da marcação, e faixas de `cabac_init_idc`, QP e deblocking.
- **HEVC** (`hvcC`): os tamanhos fecham, o `forbidden_zero_bit` é 0, o `nuh_layer_id` é 0, o `temporal_id_plus1` é pelo menos 1 e os tipos de NAL são plausíveis. O primeiro slice tem `first_slice_segment_in_pic_flag` ligado e um `slice_pic_parameter_set_id` da lista de PPS do `hvcC`.
- **AV1**: todo OBU tem tipo válido, nenhum bit proibido ou reservado e campo de tamanho, os tamanhos leb128 somam exatamente o tamanho da amostra, e há um OBU de frame.
- **Keyframes** vêm das amostras de sincronia do container (`stss`), que é no que o corte com `-ss` do ffmpeg se baseia, e não de um palpite do parser.
- **Ilhas:** bytes aleatórios passam nas checagens cerca de 0,1 % das vezes, então uma ou duas amostras "limpas" entre corrompidas contam como corrompidas.
- Outros codecs aparecem como não suportados e são pulados.

## Limites

- Frames perdidos não se recuperam a partir do arquivo: frames mais novos foram gravados por cima. Só outra gravação do mesmo momento (`refill`) traz a imagem de volta. O `trim` e o `segments` descartam esses frames, e o `pad` troca por preto.
- A detecção é estrutural: uma amostra danificada que ainda pareça válida passa despercebida.
- O `trim` assume GOP fechado. Com GOP aberto, as imagens iniciais depois do keyframe do corte podem apontar para frames removidos (os players normalmente pulam essas imagens).
- Só MP4/MOV não fragmentado é suportado, e só a primeira faixa de vídeo é conferida. O resto aparece como container não suportado, com código de saída 2. O `trim` e o `segments` mantêm a primeira faixa de vídeo e todas as de áudio.
- A edit list é reduzida ao tempo de mídia da primeira edição não vazia, o que bate com o ffprobe em arquivos de câmera, de captura e gerados pelo ffmpeg.

## Em pesquisa: restaurar a imagem perdida

Estamos estudando se dá para reconstruir parte do trecho corrompido em vez de só cortar fora. Nada disso está pronto e não há promessa de que vá funcionar: nos clipes acima somem segundos inteiros, sem frames bons dos dois lados para interpolar. Se um dia sair, vai ser um modo separado e bem identificado, e o `trim` continua como padrão. O app mostra isso no bloco "Em pesquisa" do menu lateral.

## Rodar do código-fonte

Precisa do [Rust](https://rustup.rs). Os testes de integração também precisam do ffmpeg com libx264, libx265 e um encoder AV1; teste sem o encoder é pulado com um aviso.

```
cargo install --path .
```

O app para desktop é uma crate separada em `gui` e ainda não passa pelo CI; veja [App para desktop](#app-para-desktop-prévia).

Antes de commitar (o CI roda o mesmo):

```
cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test
```

Defina `CLIPFIX_REAL_CLIPS` com uma lista de arquivos separada por `;` para comparar seus próprios clipes com o `ffprobe`. Como uma versão é publicada está em [docs/RELEASE.md](docs/RELEASE.md).

## Licenças

O código do clipfix é MIT (veja [LICENSE](LICENSE)). A única dependência da ferramenta de linha de comando é o [clap](https://github.com/clap-rs/clap) (MIT ou Apache-2.0); o app para desktop soma egui, cpal, rfd e algumas crates menores (veja `gui/Cargo.toml`). O ffmpeg não vem junto: o `fix` e o `watch` chamam o que estiver no seu `PATH`. Valorant é marca da Riot Games e NVIDIA App é da NVIDIA; aparecem aqui só para dizer de onde vieram os clipes.
