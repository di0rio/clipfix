# Interface do clipfix: brief de design e layout

Status: direção aprovada (visual "The usual") e MVP implementado em [`gui/`](../gui/). Fonte da verdade do produto: [`PRODUCT.md`](../PRODUCT.md).

## 1. Quem usa e para quê

- Jogador comum de PC com placa NVIDIA. Abre o app logo depois de ver um clip com o começo cinza ou verde, ou quando quer limpar a pasta inteira.
- Modo: **Operate**. A pessoa quer resolver uma tarefa, não explorar o app.
- Régua de acabamento: **Vercel** e **Linear** para o tom preto e branco. A **galeria do NVIDIA App** e o **Discord** continuam como referência do que o jogador já conhece.

## 2. O que a tela tem que entregar

- Em segundos: quais clips estão corrompidos, quantos segundos cada um perde e onde começa a parte limpa.
- Uma ação principal clara: **Corrigir tudo**, que corta sem perda e nunca mexe no original.
- Depois de configurado, o **Auto-fix** trabalha sozinho e só avisa o resultado.

## 3. Direção escolhida

Preto e branco, no estilo de ferramenta de desenvolvedor (Vercel, Linear). Nada de roxo, de gradiente ou de cor de estado. O que diferencia o clipfix não é o visual, é a **medição do dano**: cada clip mostra quanto dele está estragado.

- Fundo `#0a0a0a`, superfícies `#1c1c1c`, linhas finas `#262626`, texto `#ededed` e texto secundário `#8f8f8f`.
- A ação principal é um botão branco com texto preto, e é o único elemento cheio da tela.
- O estado aparece em texto e em forma, nunca em cor. O dano é um selo branco (`−25,8 s`) e o trecho estragado é hachurado na barra de tempo. "Corrigido" e "Limpo" aparecem como selos só com contorno.
- Filtros em abas com sublinhado, não em chips. Cantos de 4 px. Sem sombra.
- Fonte de sistema para os textos. Fonte mono com números tabulares para durações, contagens, caminhos e nomes de arquivo.
- Logo: "C deslocado", um c fatiado com a metade de baixo deslizada. Arquivos em [`brand/logo/final/`](../brand/logo/final/) e guia em [`brand/logo/GUIDELINES.md`](../brand/logo/GUIDELINES.md). O "Play cortado" foi descartado e está em `brand/logo/v1/`.

## 4. Layout

```
┌───────────┬──────────────────────────────────────────────────────────┐
│ clipfix   │ Biblioteca   D:\Clips\Valorant ▾   [Adicionar] [Corrigir tudo] │
│           ├──────────────────────────────────────────────────────────┤
│ Biblioteca│ [Todos 14] [Corrompidos 8] [Corrigidos 1] [Limpos 5]  ⌕ Ordenar │
│ Auto-fix ●│ ┌──────┐ ┌──────┐ ┌──────┐ ┌──────┐                         │
│ Exportados│ │−7,0 s│ │−18,7s│ │−22,9s│ │−25,8s│   ← miniatura + selo de dano │
│ Ajustes   │ │▓▓░░░░│ │▓▓▓░░░│ │▓▓▓▓░░│ │▓▓▓▓░░│   ← barra de dano em escala  │
│           │ └──────┘ └──────┘ └──────┘ └──────┘                         │
│ ┌───────┐ │ ...                                                       │
│ │Em     │ │                                                           │
│ │pesquisa│├──────────────────────────────────────────────────────────┤
│ └───────┘ │ ● Auto-fix ligado · vigiando D:\Clips\Valorant · 2 na fila  │
└───────────┴──────────────────────────────────────────────────────────┘
```

- **Barra lateral fixa** com Biblioteca, Auto-fix (mostra se está ligado), Exportados e Ajustes. Mesma densidade e mesmo estado ativo da lista de configurações do Discord.
- **Topo:** a pasta atual com um seletor, Adicionar clips e o botão principal Corrigir tudo.
- **Filtros em chips** com contagem: Todos, Corrompidos, Corrigidos e Limpos.
- **Grade de miniaturas** com 4 colunas a 1440 px e 2 colunas a 900 px. Cada card tem:
  - a miniatura;
  - o selo de dano (`−18,7 s`) ou de estado (`Corrigido`, `Limpo`);
  - a duração;
  - a data e hora do clip;
  - o codec e a resolução;
  - uma ação no próprio card.
- **Barra de dano em escala de tempo** embaixo de cada miniatura: o trecho estragado é desenhado proporcional à duração, com uma marca no ponto de corte.
- **Painel de detalhe** à direita, abre ao clicar num card, sem modal. Mostra:
  - o player do trecho limpo;
  - os frames corrompidos sobre o total;
  - os segundos perdidos e os que sobram;
  - o áudio intacto;
  - a pasta de saída;
  - os botões Cortar trecho estragado e Abrir pasta.
- **Barra de status** no rodapé com o Auto-fix e a fila, sempre visível.
- **Bloco "Em pesquisa"** discreto na barra lateral: "Estamos estudando como restaurar os segundos corrompidos em vez de só cortar." É só informativo e nunca é um botão ativo.

## 5. Entradas sem fricção

Todas levam para a mesma biblioteca:

1. **Soltar arquivos ou pasta** em qualquer lugar da janela. A janela inteira vira a área de soltar, com uma borda tracejada e o texto "Solte os clips para escanear".
2. **Escolher pasta** no seletor do topo. Na primeira abertura, o app sugere a pasta do Instant Replay quando a encontra.
3. **Adicionar clips** pelo seletor de arquivos do sistema.
4. **Ligar o Auto-fix** em um clique, com a opção "iniciar com o Windows".

## 5b. Interações: toda ação responde

Cada coisa que a pessoa faz tem uma resposta visível, curta e com sentido. Nada de animação de enfeite.

- **Passar o mouse num card:** a borda clareia e aparece o botão "Cortar" no próprio card.
- **Selecionar:** a borda fica branca e o painel de detalhe abre com o clip.
- **Cortar um clip:**
  1. O botão vira uma barra de progresso.
  2. O trecho hachurado encolhe até sumir (cerca de 300 ms).
  3. O selo troca de `−25,8 s` para "Corrigido".
  4. Aparece um aviso no rodapé: "Clip corrigido · Abrir pasta · Desfazer".
- **Corrigir tudo:** os cards são processados em ordem. Cada um mostra o próprio progresso e o botão mostra a contagem (`3 de 8`).
- **Desfazer:** apaga a cópia cortada e o card volta ao estado anterior. O original nunca foi alterado, então desfazer é sempre seguro.
- **Soltar arquivos:** a janela inteira escurece com uma borda tracejada, e os cards novos entram um a um, já com a medição.
- **Auto-fix:** quando um clip novo é corrigido sozinho, o card dele entra no topo e pisca uma vez.
- **Teclado:**
  - `Enter` corta o clip selecionado.
  - `Ctrl+Z` desfaz o último corte.
  - As setas navegam entre os cards.
- **Movimento reduzido:** ainda não é respeitado, porque o egui não expõe essa preferência do sistema. As animações são poucas e curtas.

## 6. Estados que precisam existir

- **Primeira abertura (vazio):** uma decisão só, grande: "Solte clips aqui ou escolha a pasta do Instant Replay", com os dois botões. Nada de tela vazia muda.
- **Escaneando:** esqueleto dos cards, com a barra preenchendo à medida que cada clip é lido (cerca de 0,2 s por clip).
- **Corrigindo:** a fila mostra o progresso por arquivo no rodapé e no card. O resto da tela continua usável.
- **Pasta toda limpa:** "Nenhum clip corrompido em D:\Clips\Valorant", com a opção de ligar o Auto-fix.
- **ffmpeg ausente:** um aviso no topo, explicando o que falta e com um botão de instalar ou de mostrar como instalar.
- **Erros:** arquivo em uso pelo NVIDIA App, disco cheio ou sem permissão na pasta de saída. Cada erro diz o que aconteceu e o que fazer, ao lado do card que falhou.
- **Filtro sem resultado:** "Nenhum clip corrigido ainda", com o botão "Limpar filtro".

## 7. Referências (Mobbin)

Tom preto e branco (a direção atual):

- [Vercel: Deployments](https://mobbin.com/screens/e9576405-bcef-419a-922a-8fb84b044a54?utm_source=claude-code&utm_medium=ai-assistant&utm_source_platform=mcp): lista escura em preto e branco com estado em texto e ponto, filtros no topo. Modelo de tom da **Biblioteca** e de **Exportados**.
- [Vercel: Deployment](https://mobbin.com/screens/ff81f1e9-25b1-46f9-8448-31fa40a77e4b?utm_source=claude-code&utm_medium=ai-assistant&utm_source_platform=mcp): detalhe com metadados em grade e log em fonte mono. Modelo do **painel de detalhe** e dos "Detalhes técnicos".
- [Linear: General](https://mobbin.com/screens/fea37c46-ab06-4d46-86c7-333ffb0db455?utm_source=claude-code&utm_medium=ai-assistant&utm_source_platform=mcp): ajustes em linhas com controle à direita. Modelo de **Ajustes**.
- [Weavy: My files](https://mobbin.com/screens/2bfdcc33-2cb8-42bf-a9fb-f7e5d25c8fbb?utm_source=claude-code&utm_medium=ai-assistant&utm_source_platform=mcp): grade de arquivos escura e neutra, com barra lateral mínima.
- [FLORA: Assets](https://mobbin.com/screens/cbc836b1-9a3d-48fc-8c62-7603f50d9740?utm_source=claude-code&utm_medium=ai-assistant&utm_source_platform=mcp): preto puro com fila discreta no rodapé ("Queue 0 active"). Modelo da **barra de status** do Auto-fix.

Régua de densidade, camadas e controles:

- [Discord: Voice & Video](https://mobbin.com/screens/dbb26083-0d44-4d90-9498-c07ee9df7a21?utm_source=claude-code&utm_medium=ai-assistant&utm_source_platform=mcp): lista lateral agrupada, abas, controles padrão e escuro em camadas. Modelo para a tela de **Ajustes**.
- [Discord: Appearance](https://mobbin.com/screens/e4030744-c32d-4059-8900-bccdd3113358?utm_source=claude-code&utm_medium=ai-assistant&utm_source_platform=mcp): estado ativo da navegação e opções em linha com radio.
- [Discord: Stickers](https://mobbin.com/screens/d90e55b8-e417-41d2-ad1e-8f5a41be0ba0?utm_source=claude-code&utm_medium=ai-assistant&utm_source_platform=mcp): grade de itens dentro de painel escuro, com ação de upload.

Biblioteca e grade:

- [Higgsfield: All assets](https://mobbin.com/screens/0d41df30-eca5-48b2-8235-978e81fa827f?utm_source=claude-code&utm_medium=ai-assistant&utm_source_platform=mcp): grade escura agrupada por dia (Hoje, Ontem), barra lateral com contagens. Bom modelo de agrupar clips por sessão de jogo.
- [TIDAL: Videos](https://mobbin.com/screens/f935e604-03c9-4c2d-b034-5b09378d4a50?utm_source=claude-code&utm_medium=ai-assistant&utm_source_platform=mcp): grade de vídeos escura com metadado curto e duração.
- [VEED: vídeos recentes](https://mobbin.com/screens/4e69cbfa-7ae3-4cde-a2aa-b9e30cfd4024?utm_source=claude-code&utm_medium=ai-assistant&utm_source_platform=mcp): selo de estado e duração sobre a miniatura.

Soltar arquivos:

- [SoundCloud: Upload](https://mobbin.com/screens/4213c462-fb89-4cae-81d0-3824a523a088?utm_source=claude-code&utm_medium=ai-assistant&utm_source_platform=mcp): área de soltar grande em tema escuro, com formatos aceitos. Modelo da **primeira abertura**.
- [Air: primeiro upload](https://mobbin.com/screens/1823f18a-df10-4da0-a3ea-b2cfe0cc0358?utm_source=claude-code&utm_medium=ai-assistant&utm_source_platform=mcp): "Selecionar arquivos" e "Selecionar pastas" lado a lado. Exatamente as duas entradas que o clipfix precisa.
- [Grain: upload com processamento](https://mobbin.com/screens/1d469543-b7ed-44a7-ae57-211f440e0875?utm_source=claude-code&utm_medium=ai-assistant&utm_source_platform=mcp): área de soltar com a lista do que está sendo processado logo abaixo.

Fila e progresso:

- [Grok: Files](https://mobbin.com/screens/4c0bbc8f-c16b-4980-ad57-0c10e2406aab?utm_source=claude-code&utm_medium=ai-assistant&utm_source_platform=mcp): fila flutuante no canto com estado por arquivo. Modelo da fila do **Corrigir tudo** e do Auto-fix.
- [AWS: Upload status](https://mobbin.com/screens/d0b2a1fa-99a9-4c29-ba83-f77a3f850d40?utm_source=claude-code&utm_medium=ai-assistant&utm_source_platform=mcp): resumo de sucesso e falha com tabela por arquivo. Modelo da tela de **Exportados** e do relatório de lote.

Lacuna: a galeria do NVIDIA App não está no Mobbin. Ela continua como régua, mas por captura própria e não por link.

## 8. Escopo e limites

- **Primeira versão:** Biblioteca, painel de detalhe, entradas de soltar, pasta e adicionar, Corrigir tudo, Auto-fix com bandeja e notificação, Ajustes (pasta de saída, modo trim, segments ou pad, iniciar com o Windows) e Exportados.
- **Fica de fora:** edição de vídeo, upload para redes sociais, contas e login.
- **Restauração:** só o bloco "Em pesquisa". Nenhum botão, nenhuma promessa.
- **Não pode acontecer:** sobrescrever o original, modal como primeira opção, jargão técnico (NAL, bitstream) na tela principal. Esses detalhes só aparecem num "Detalhes técnicos" recolhido.

## 9. Decisões em aberto

- Textos em en: a interface só existe em pt-BR por enquanto.
- Bandeja do sistema, notificações e iniciar com o Windows: fora do MVP.
- Ajustes de modo (segments, pad) na interface: o MVP só usa `trim`.

Decididas no MVP: app nativo em Rust com egui (a primeira versão era HTML/CSS/JS no Tauri); miniaturas extraídas com ffmpeg; player próprio no painel, com o ffmpeg decodificando e o cpal tocando o som; logo "C deslocado".
