# TASK-E01-14 — Validação Opus SILK/híbrido e repin

> Gerado pelo fatiamento de `TASK-E01-07` em 2026-11-22 e reescrito pela emenda da
> [ADR-029](../../../adr/ADR-029-opus-via-symphonia.md) do umbrella em 2026-12-22: com
> o decoder Opus via adapter symphonia (TASK-E01-13), SILK-only e híbrido passam a ser
> cobertos pelo mesmo decoder, e esta TASK vira **validação/repin**, não implementação
> de codec. Os campos de estado vêm do backlog e não devem ser editados aqui. A
> coluna `Then` é o requisito aprovado, copiado literal do backlog; `Given` e `When`
> foram autorados na execução.

| Campo | Valor |
|---|---|
| ID | `TASK-E01-14` |
| Módulo dono | `vynamp-decode` |
| Repo | `jimmykedlyn/vynamp-decode` |
| REQ coberto | `REQ-E01-14` (`DECODE-REQ-46-OPUS-SILK` em `specs/formatos.md` §4, com a emenda ADR-029) |
| Critérios da spec | `specs/formatos.md` §5 — `DECODE-AC-57` (autorado, não aprovado) |
| Fase | M2 |
| Prioridade | P0 |
| Estado | planned |
| Depende de | `TASK-E01-04`, `TASK-E01-12`, `TASK-E01-13` |
| Bloqueia | `TASK-E01-07` |
| Modelo executor | Opus — áudio/RT, concorrência, segurança ou release |
| Esforço | 2–5 dias úteis |
| Risco | baixo |

## Entrega

Validação/repin: gerar as fixtures do DECODE-AC-57 (SILK-only e híbrido), validar TOC configs 0–11/12–15, SNR >= 80 dB, `frames()` e seek contra a saída do adapter symphonia entregue pela TASK-E01-13, registrar a cobertura do symphonia e fazer o repin do submódulo no umbrella.

## Boundary

- **Não implementa codec.** SILK-only e híbrido já são decodificados pelo symphonia no
  adapter da TASK-E01-13; esta TASK valida essa cobertura contra o oráculo FFmpeg e
  registra o resultado.
- **Não** define política de pre-skip, end trim ou timeline Opus; consome a semântica
  fixada pela E01-13 (ADR-028 e specs integradas).
- **Não** faz encoding nem prova a regra de não anunciá-lo (`DECODE-REQ-59`, dona
  `TASK-E01-07`).
- **Não** implementa parser Ogg separado; consome o demuxer compartilhado (ADR-029).
- O repin do submódulo no umbrella é PR próprio do umbrella, apontando para o merge
  commit, conforme o contrato de `AGENTS.md`.

## Antes de começar

- [ ] TASK-E01-13 integrada (adapter symphonia entregue e AC-56 passando).
- [ ] Spec do módulo aprovada e o critério de aceite citado já existe nela.
- [ ] Worktree própria criada pelo fluxo de `AGENTS.md`.
- [ ] FFmpeg fixado disponível para gerar fixtures e referência.

## Critérios de aceite

A aceitação autoritativa, copiada do `tasks/backlog.json` do umbrella, é:

> todo pacote do arquivo SILK-only tem config de TOC entre 0 e 11 e todo pacote do arquivo híbrido tem config de TOC entre 12 e 15; SNR >= 80 dB contra a referência FFmpeg fixada (tolerância explícita, menor que CELT pelo codec); `frames()` devolve a contagem bruta do manifesto; seek para o frame da metade cai no slice esperado; o submódulo `vynamp-decode` com esta validação está repinado no umbrella pelo merge commit

| ID | Given | When | Then |
|---|---|---|---|
| `TASK-E01-14-AC-1` | um Opus SILK-only e um Opus híbrido em Ogg em `tests/fixtures/modern/opus-silk/`, gerados pelo FFmpeg fixado a partir da mesma origem mono de banda larga com semente fixa (ruído rosa de 5 s modulado em amplitude a 4 Hz; um tom puro não serve, porque o libopus troca para CELT) e com `-fflags +bitexact -serial_offset 0`, listados no `MANIFEST.txt` com sha256, taxa, canais e frames, e com decode de referência do mesmo FFmpeg | o byte de TOC de cada pacote de áudio é lido do Ogg (RFC 6716 §3.1) e cada arquivo é decodificado pelo adapter symphonia; o PCM é comparado contra o WAV de referência; `Reader::seek` recebe o frame da metade | todo pacote do arquivo SILK-only tem config de TOC entre 0 e 11 e todo pacote do arquivo híbrido tem config de TOC entre 12 e 15; SNR >= 80 dB contra a referência; `frames()` devolve a contagem bruta do manifesto; seek para o frame da metade cai no slice esperado |
| `TASK-E01-14-AC-2` | a validação acima aprovada no `develop` do `vynamp-decode` | o umbrella é repinado para o merge commit do PR desta validação | o gitlink de `libs/decode` no umbrella aponta para o merge commit; o CI do PR de repin passa |

## Verificação

| Item | Comando / fixture | Evidência esperada |
|---|---|---|
| Teste automatizado | `cargo test -p vynamp-decode --test opus_silk_hybrid --locked` | verde no CI Gate |
| Geração de fixture | script próprio desta TASK com o FFmpeg fixado (não toca o diretório de outra TASK) | escreve só `tests/fixtures/modern/opus-silk/` e o `MANIFEST.txt` dele, com o comando exato de cada arquivo; rodar duas vezes deixa os mesmos arquivos |
| Oráculo independente | WAV de referência gerado pelo mesmo FFmpeg fixado, não pela implementação sob teste; o modo de cada pacote é lido do TOC, não do que o adapter diz ter decodificado | comparação SNR contra fonte externa e contagem de config de TOC por arquivo |
| Repin | PR do umbrella apontando `libs/decode` para o merge commit | CI do umbrella verde; TASK marcada `Integrada` |

## DoD — pronto para review

- [ ] Todos os critérios de aceite com evidência.
- [ ] `cargo fmt --check` e `cargo clippy --all-targets -- -D warnings` limpos.
- [ ] `cargo test` verde; testes ignorados listados com motivo.
- [ ] Cobertura do symphonia para SILK/híbrido registrada (config de TOC por arquivo).
- [ ] Revisão feita por contexto limpo, não pelo implementador.
- [ ] PR aberto com template preenchido; CI Gate verde no SHA final.

## Notas de execução

Preenchido durante a execução, não antes.
