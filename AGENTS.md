# clipfix

Ferramenta de linha de comando (Rust) que acha amostras de vídeo corrompidas em clipes MP4 (nascida de um bug do Instant Replay do NVIDIA App) e as remove: corta sem recodificar, exporta cada trecho limpo num arquivo ou preenche com preto. Lê as tabelas de amostras do MP4 sozinha, valida cada amostra de H.264, HEVC e AV1 e só chama o ffmpeg para consertar. Licença MIT.

- O caso, as medições e o que foi tentado: [docs/HISTORICO.md](docs/HISTORICO.md). Consulte quando precisar do porquê de algo.
- Como uma versão é publicada e o que o CI confere: [docs/RELEASE.md](docs/RELEASE.md).

Este arquivo entra no prompt de **toda** chamada do agente: mantenha curto. Histórico vai para `docs/HISTORICO.md`, não aqui.

## Decisões (não reabrir sem motivo novo)

- **O scan é nativo, sem ffprobe**: o parser de MP4 (`mp4.rs`) lê só a caixa `moov`; os bytes de cada amostra são lidos de `mdat` e validados em `validate.rs`. Nada é decodificado.
- **ffmpeg só no fix** (`fix.rs`). Só o `scan` não depende dele (o `watch` conserta, então usa).
- **Nunca modificar o arquivo de entrada**, nem sobrescrever uma saída existente sem `--force`.
- **Dado perdido não se recupera.** A única sobra são até 29 frames inteiros antes do primeiro quadro-chave limpo (`research/recover_orphans.py`, seção 12 do histórico). Nada de "IA para inventar frames": o conserto remove ou preenche com preto.
- **O núcleo (crate raiz) só depende de `clap`.** Sem serde, sem parser de MP4 de terceiros.
- **A GUI é outra crate** (`gui`, `clipfix-gui`) que usa o núcleo por path. egui, cpal e afins ficam só lá. É Rust nativo, sem HTML nem web view.
- **O player da GUI usa o ffmpeg por pipe** (vídeo e áudio crus). Nenhuma biblioteca de codec é linkada.
- **O corte usa o `stss` do container** (tabela de quadros-chave), não a flag de keyframe do parser do ffmpeg.
- **Heurística `ISLAND = 2`** (`scan.rs`): até 2 amostras válidas isoladas entre amostras ruins contam como ruins.

## Mapa do código

- `src/main.rs`: CLI com `clap` (`scan`, `fix`, `watch`), relatório em texto ou `--json`, código de saída.
- `src/lib.rs`: declara os módulos para os testes de integração.
- `src/error.rs`: um tipo de erro pequeno (mensagem para o usuário) e `err()`.
- `src/bits.rs`: leitor de bits com exp-Golomb e remoção de emulation-prevention.
- `src/mp4.rs`: parser nativo de MP4/MOV; tabelas de amostras da primeira faixa de vídeo; nunca entra em pânico com arquivo truncado.
- `src/validate.rs`: validadores por amostra de H.264, HEVC e AV1 (estrutura de NAL/OBU, cabeçalhos, ids de parameter set).
- `src/scan.rs`: junta parser e validadores num `Report`, marca as ilhas, acha os clipes em arquivos e pastas.
- `src/fix.rs`: conserto via ffmpeg: corte sem perdas, segmentos limpos, preenchimento com preto; confere o resultado.
- `src/refill.rs`: preenche o trecho perdido com outra gravação do mesmo momento (replay do jogo); alinha pela imagem e recusa a que não bate. A montagem é o `pad` de `fix.rs`.
- `src/watch.rs`: observa uma pasta e conserta o clipe novo quando para de crescer.
- `examples/restore_lab.rs`: pesquisa, não vai na release. Diz o que são os bytes ruins e copia de volta os frames reais se outro clipe gravou o mesmo momento; na dúvida, recusa.
- `tests/codecs.rs`: ponta a ponta com clipes sintéticos de cada codec, e a tabela nativa contra o ffprobe; pula o codec cujo encoder falta.
- `tests/watch.rs`: o laço do watch (arquivo novo é consertado, o antigo é ignorado).
- `tests/common/mod.rs`: ajudantes dos testes (clipes via ffmpeg, corrupção no lugar, conferência com ffprobe).
- `gui/src/backend.rs`: tudo fora da janela (escanear, cortar, desfazer, auto-fix, miniaturas, ajustes em `settings.json` na pasta de configuração do sistema, `dev.clipfix.app`).
- `gui/src/app.rs`: estado do app, mensagens das threads, atalhos e ações (`Act`).
- `gui/src/player.rs`: player do painel (ffmpeg por pipe, som com cpal).
- `gui/src/views.rs` e `gui/src/theme.rs`: telas e componentes pintados. Brief em `docs/INTERFACE.md`.
- `brand/logo/`: logo "C deslocado" (`final/`), guia em `GUIDELINES.md`; versão anterior em `v1/`.
- `research/recover_orphans.py`: pesquisa em Python (numpy, scipy), fora do binário e dos testes. Recupera os frames órfãos.

## Comandos

```bash
cargo run -- scan <clipe|pasta>      # só reporta
cargo run -- fix <clipe|pasta>       # conserta (nunca altera a entrada)
cargo run -- watch <pasta>           # conserta clipes novos
cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test
cd gui && cargo run                    # app desktop (no Linux, precisa de libasound2-dev)
cd gui && cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test
```

## Convenções

- Responder em português do Brasil. Código, comentários, commits e docs de release em inglês.
- Commits em Conventional Commits (`feat:`, `fix:`, `ci:`, `docs:`...), no imperativo e curtos.
- KISS e YAGNI: a menor solução correta. Não adicionar dependência.
- Comentários explicam o porquê, não o que o código faz.
- Mudança que vai para os usuários sobe a versão em `Cargo.toml` no próprio PR (ver `docs/RELEASE.md`).
