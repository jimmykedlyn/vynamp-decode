# TASK-E01-13 — Opus fullband via adapter symphonia (música)

> Gerado pelo fatiamento de `TASK-E01-07` em 2026-11-22, formalizado em 2026-12-09 e
> reescrito pela emenda da [ADR-029](../../../adr/ADR-029-opus-via-symphonia.md) do
> umbrella em 2026-12-22: o decoder Opus passa a ser um adapter sobre o crate
> `symphonia` (pure-Rust, MIT) sobre o demuxer Ogg compartilhado. O trabalho de decoder
> CELT próprio (commits da branch local da TASK) é **histórico** e não integra a
> entrega. Os campos de estado vêm de `tasks/backlog.json` do umbrella. `Then`
> preserva literalmente `DECODE-AC-56`, aprovado pelo mantenedor em 2026-11-30;
> `DECODE-AC-58/59` foram aprovados em 2026-12-09 e permanecem autoritativos.

| Campo | Valor |
|---|---|
| ID | `TASK-E01-13` |
| Módulo dono | `vynamp-decode` |
| Repo | `jimmykedlyn/vynamp-decode` |
| REQ coberto | `REQ-E01-13` (`DECODE-REQ-46-OPUS-CELT` em `specs/formatos.md` §4, com a emenda ADR-029) |
| Critérios da spec | `specs/formatos.md` §5 — `DECODE-AC-56` (2026-11-30), `DECODE-AC-58/59` (2026-12-09); medidos contra a saída do adapter symphonia |
| Fase | M2 |
| Prioridade | P0 |
| Estado | planned |
| Depende de | `TASK-E01-04`, `TASK-E01-12` |
| Bloqueia | `TASK-E01-07`, `TASK-E01-14` |
| Modelo executor | Opus — áudio/RT, concorrência, segurança ou release |
| Esforço | 5–15 dias úteis (reduzido pela ADR-029; adapter em vez de decoder próprio) |
| Risco | médio |

## Entrega

Adapter Opus sobre o crate `symphonia` (pure-Rust, MIT, ADR-029) sobre o demuxer Ogg compartilhado, para perfil 48 kHz mapping family 0 mono/estéreo, output_gain=0 e TOC 28–31; demux Opus/Ogg (OpusHead/OpusTags, granule, pre-skip/end trim, seek) estende o parser compartilhado; a API temporal segue a ADR-028 (`Packet::pts`, `timeline_origin`, `SeekTo::frame`, preroll); Opus só é anunciado como suportado após o gate DECODE-AC-56. O trabalho de decoder CELT próprio é histórico e não integra a entrega.

## Boundary

- **Perfil anunciado:** 48 kHz, `OpusHead.mapping_family = 0`, mono/estéreo,
  `output_gain = 0`, TOC config 28–31 em todos os packets. Validação estrutural de todo
  o logical stream antes de anunciar suporte; fora do perfil retorna `Unsupported`
  antes de PCM; malformado retorna `Invalid` sem PCM.
- **Parser Ogg único e compartilhado** (ADR-025): `vynamp-decode-ogg` segue dono de
  páginas, CRC, sequência, lacing, montagem de packets, cabeçalhos e granules; o
  adapter traduz `Track`/`Packet` validados para o symphonia e devolve PCM. Vorbis
  segue no mesmo parser. A diferença de stack (Vorbis próprio, Opus via symphonia) é
  dívida registrada na ADR-029, revisável por ADR nova, nunca por código.
- **Tipos públicos do symphonia ficam isolados dentro do crate**; a fronteira externa
  continua primitivos, conforme o contrato do umbrella.
- A API temporal comum segue ADR-028 (inalterada pela ADR-029): coordenadas absolutas
  assinadas, `timeline_origin`, `Packet::pts`, seek do demuxer, preroll; ramos `<`,
  `==` e `>` do granule EOS, padding/trim e `Reader::frames()`/`position()` conforme
  `DECODE-AC-58`.
- `DECODE-AC-56` permanece byte a byte igual ao critério aprovado, medido contra a
  saída do adapter. Se a métrica falhar com o symphonia, a TASK não entrega e AC-56
  não é reduzido (ADR-029 §Decisão 5); falha é achado técnico ou ADR nova.
- Não cobre SILK nem modo híbrido; `TASK-E01-14` (validação/repin) depende desta TASK.
- Não faz encoding nem altera a regra de não anunciá-lo (`DECODE-REQ-59`).

## Antes de começar

- [ ] Emenda da ADR-029 integrada na spec do módulo (PR #45, `a81c5e5`).
- [ ] Worktree própria de TASK criada pelo fluxo de `AGENTS.md`.
- [ ] Baseline do módulo passado pelo checador; hashes das fixtures conferidos antes
      de usá-las em testes.
- [ ] `symphonia` entra como dependência do workspace do `vynamp-decode` (exceção
      nominal da ADR-011, delimitada ao decoder Opus pela ADR-029).
- [ ] Opus só é registrado/anunciado como suportado após AC-56 integral.

## Critérios de aceite

A aceitação autoritativa, copiada do `tasks/backlog.json` do umbrella, é:

> SNR >= 90 dB contra o PCM trimado de `ref.wav` (tolerância explícita para lossy); `Track::frames` devolve os frames brutos declarados pelo contêiner, `Track::delay` devolve o pre-skip e `Track::padding` devolve o end trim, inclusive o eventual trim inferido pelos spans do último pacote no EOS; `Reader::frames()` e `position()` contam a timeline trimada (`frames - delay - padding`), e o seek para um alvo alcançável na metade cai no slice esperado conforme a spec; no ramo `<`, origem inicial é zero e mantém exatamente GP samples; no ramo `==`, mantém todos os samples e padding zero; no ramo `>` mesmo com páginas anteriores incompletas, trabalha para trás, usa `G_initial = GP - D_first`, mantém todos os samples e padding zero; a posição PCM inicial `G_initial - pre-skip` deve ser positiva conforme RFC 7845 §4.5, senão o vetor é inválido; a RFC não especifica ramo de igualdade em §4.5, e manter tudo decorre do cálculo §4.4; entrada com `GP < pre-skip` falha com `Invalid`; framing/packet malformado falha com `Invalid` sem PCM; configuração reconhecida fora do perfil retorna `Unsupported` antes de anunciar suporte

| ID | Given | When | Then |
|---|---|---|---|
| `TASK-E01-13-AC-1` | um Opus CELT-only fullband em Ogg em `tests/fixtures/modern/opus-celt/`, gerado pelo FFmpeg fixado, listado no `MANIFEST.txt` com sha256, taxa, canais, frames brutos, delay/pre-skip e end trim, mais o `ref.wav` de referência do mesmo FFmpeg | o adapter symphonia decodifica o arquivo até o EOS; o PCM é comparado contra o PCM trimado de `ref.wav`; `Reader::seek` recebe o frame trimado da metade | SNR >= 90 dB contra o PCM trimado de `ref.wav`; `Track::frames`/`delay`/`padding` conforme o contêiner; `Reader::frames()` e `position()` contam a timeline trimada e o seek cai no slice esperado (`DECODE-AC-56`) |
| `TASK-E01-13-AC-2` | vetores Ogg Opus com GP abaixo, igual e acima de `D_first` (incluindo páginas anteriores incompletas) | o demuxer estima origem, frames retidos, padding e posição PCM inicial conforme ADR-028 | resultados correspondem a `DECODE-AC-58`: ramo `<` origem zero, ramo `==` mantém tudo, ramo `>` trabalha para trás com `G_initial = GP - D_first`; GP < pre-skip e posição inicial não positiva falham com `Invalid` |
| `TASK-E01-13-AC-3` | arquivos Ogg Opus malformados (CRC/seq/lacing/continuação truncados, OpusHead/Tags inválidos, TOC malformado, perfil/canal/gain fora do escopo; stream CELT válido seguido de packet incompatível) | o demuxer/registry valida antes de abrir/anunciar suporte | malformado falha com `Invalid` sem PCM; reconhecido porém fora do perfil retorna `Unsupported` antes de PCM; serial estranho é ignorado (`DECODE-AC-59`) |

## Verificação

| Item | Comando / fixture | Evidência esperada |
|---|---|---|
| Testes de unidade | `cargo test -p vynamp-decode-ogg --locked` e `cargo test -p vynamp-decode-opus --locked` | framing, GP/EOS, TOC/perfil, adapter e seek aprovados; offline |
| Teste de integração | `cargo test -p vynamp-decode --test opus_celt --locked` | AC-56 integralmente atendido, inclusive comparação SNR e seek |
| Regressão compartilhada | `cargo test -p vynamp-decode --test ogg_vorbis --locked` | AC-55 e comportamento Ogg/Vorbis preservados |
| Checks do repo | `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked` | limpos no SHA final; reportar testes ignorados |
| Geração de fixture | script próprio desta TASK e FFmpeg fixado explicitamente no manifesto | escreve só `tests/fixtures/modern/opus-celt/`; rodar duas vezes dá os mesmos bytes; os testes não executam FFmpeg |

## DoD — pronto para review

- [ ] Todos os critérios de aceite cobertos por teste e evidência TDD, incluindo vermelho salvo em `evidence/PR/TASK-E01-13/red-proof.txt`.
- [ ] `symphonia` como única dependência nova, nominal à ADR-029; sem FFI nem código nativo; tipos do symphonia isolados dentro do crate.
- [ ] `cargo fmt --check`, clippy e suíte de workspace passam; gates documentais e de TASKs no CI passam.
- [ ] Revisor independente aprova o SHA revisado; PR traz papéis/subagentes exigidos pelo `AGENTS.md` e CI Gate verde no SHA final.

## Notas de execução

Preenchido durante a execução, não antes.
