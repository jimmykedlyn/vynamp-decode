# TASK-E01-13 — Opus CELT-only (música fullband)

> Gerado pelo fatiamento de `TASK-E01-07` em 2026-11-22 e atualizado pela formalização
> aprovada em 2026-12-09. Os campos de estado vêm de `tasks/backlog.json` do umbrella.
> `Then` preserva literalmente `DECODE-AC-56`, aprovado pelo mantenedor em 2026-11-30; os critérios complementares `DECODE-AC-58/59` foram aprovados pelo mantenedor nesta formalização em 2026-12-09, por delegação explícita das decisões técnicas e da conclusão da formalização.

| Campo | Valor |
|---|---|
| ID | `TASK-E01-13` |
| Módulo dono | `vynamp-decode` |
| Repo | `jimmykedlyn/vynamp-decode` |
| REQ coberto | `REQ-E01-13` (`DECODE-REQ-46-OPUS-CELT` em `specs/formatos.md` §4) |
| Critérios da spec | `specs/formatos.md` §5 — `DECODE-AC-56` aprovado em 2026-11-30 e preservado; `DECODE-AC-58/59` aprovados pelo mantenedor nesta formalização em 2026-12-09 |
| Fase | M2 |
| Prioridade | P0 |
| Estado | planned |
| Depende de | `TASK-E01-04`, `TASK-E01-12` |
| Bloqueia | `TASK-E01-07`, `TASK-E01-14` |
| Modelo executor | Opus — áudio/RT, concorrência, segurança ou release |
| Esforço | 20–60 dias úteis, intervalo inicial de planejamento, sem gate prévio de spike separado |
| Risco | alto |

## Entrega

Demux Opus/Ogg no parser compartilhado e decoder CELT próprio em Rust, sem bibliotecas externas, para perfil 48 kHz family 0 mono/estéreo, output_gain=0 e TOC 28–31.

A entrega estende `vynamp-decode-ogg`, o parser Ogg compartilhado entregue por `TASK-E01-12`, para identificar Opus e interpretar seus cabeçalhos, granules, pre-skip, trim EOS, packets e seek; implementa decoder CELT próprio em Rust para o perfil CELT-only fullband definido abaixo. Nenhum parser Ogg paralelo e nenhuma dependência/biblioteca externa, nativa, FFI, C/C++ ou decoder de terceiros entram no build ou runtime. FFmpeg é somente ferramenta de desenvolvimento para fixtures e referência; testes são offline e não o executam.

## Boundary

- **Inclui demux Opus/Ogg no parser compartilhado e decoder CELT próprio** na mesma TASK; não se cria TASK separada de demux.
- **Perfil anunciado:** taxa de saída Opus de 48 kHz, `OpusHead.mapping_family = 0`, mono ou estéreo, `output_gain = 0` e TOC config 28–31 em cada packet de áudio. `OpusHead.input_sample_rate` é informativo segundo RFC 7845 §5.1 e não restringe nem determina a taxa de saída. `-application audio` não comprova o perfil: antes de abrir/anunciar o stream como suportado, validar estrutura e framing de todos os packets do logical stream selecionado e confirmar todos os TOCs. Packet inicial CELT válido não autoriza PCM antes de detectar packet posterior incompatível. SILK, híbrido, multistream, outra mapping family, ganho não-zero ou configuração reconhecida porém fora do perfil retornam `Unsupported` antes de PCM; estrutura ou packet malformado retorna `Invalid`.
- O decoder consome packets validados e não conhece páginas Ogg. O demuxer é dono de framing, CRC, sequência, lacing, continuação, montagem dos packets, cabeçalhos Opus, granule positions, pre-skip/end trim e seek.
- A API temporal comum segue ADR-028: coordenadas absolutas signed em `timeline_origin`, `Packet::pts`, seek do demuxer e limite de preroll; durações e índices locais permanecem unsigned. `Reader::frames()`, `position()` e `seek(u64)` seguem zero-based na timeline local trimada. `Track::frames` é duração bruta local; delay/pre-skip e padding/end trim são durações locais separadas.
- `DECODE-AC-56` permanece byte a byte igual ao critério aprovado. `DECODE-AC-58/59` foram aprovados pelo mantenedor em 2026-12-09 nesta formalização e são critérios autoritativos da entrega.
- Não há gate de spike separado: um spike com decode completo que atendesse AC-56 duplicaria o decoder. A implementação CELT é incremental e guiada por TDD; Opus não é registrado/anunciado como suportado até a integração completa passar AC-56 (`SNR >= 90 dB`) com a métrica e fixture do critério aprovado. Se falhar, a TASK não fica pronta e AC-56 não é reduzido. A reconstrução estéreo segue o Appendix A do RFC 6716. A permissão RFC 8251 §10 para omitir uma inversão de fase refere-se ao downmix para mono como workaround e não é uma variante de reconstrução estéreo para comparar SNR; portanto, não se aplica nem pode ser selecionada para favorecer o oráculo. Cobrir as bandas de intensidade estéreo com vetor sintético determinístico. Alinhar apenas pelo pre-skip/end-trim declarado e validado, sem busca de correlação; calcular SNR global como `10*log10(sum(ref[i]^2)/sum((ref[i]-decoded[i])^2))` em todos os samples trimados e canais, sem excluir janelas silenciosas; referência sem energia é inválida e erro zero equivale a SNR infinito. Este critério mede concordância numérica com o `ref.wav` gerado pelo FFmpeg fixado, não qualidade perceptual nem tolerância geral a perdas. Não selecionar canais, janelas, amostras ou variante após observar resultados.
- RFC 6716 Appendix A é referência normativa primária para comportamento do decoder, mas inclui código: não chamar a implementação de clean-room estrito. Não copiar/adaptar código, estrutura ou comentários de libopus, FFmpeg ou crates. Registrar em `docs/sources/opus.md` a proveniência por símbolo de cada tabela/valor, derivação/extração, precisão/arredondamento e licença; trecho de código extraído, se indispensável e autorizado, preserva aviso Simplified BSD aplicável. Dúvida de origem ou licença bloqueia o componente.
- Não cobre SILK nem modo híbrido; E01-14 depende desta TASK e reutiliza demux e cabeçalhos compartilhados (`DECODE-AC-57`).
- Não faz encoding e não altera a regra de não anunciá-lo; `DECODE-REQ-59` e a prova continuam com `TASK-E01-07`.

## Antes de começar

- [ ] `DECODE-AC-56` continua idêntico ao texto aprovado; ADR-027/028 e esta spec foram integradas no `develop` do umbrella e a spec do módulo foi aprovada pelo mantenedor.
- [ ] Worktree própria de TASK criada pelo fluxo de `AGENTS.md`, sem tocar worktrees de outras sessões.
- [ ] Baseline do módulo passou pelo checador; gerar e conferir hashes das fixtures/oráculos como entregável inicial da TASK, antes de usá-los em testes; nenhuma TASK concorrente altera o parser Ogg compartilhado.
- [ ] Opus só é registrado/anunciado como suportado após o teste de integração passar AC-56 integral, incluindo SNR `>= 90 dB`.

## Critérios de aceite

A aceitação autoritativa, copiada do `tasks/backlog.json` do umbrella, é:

> SNR >= 90 dB contra o PCM trimado de `ref.wav` (tolerância explícita para lossy); `Track::frames` devolve os frames brutos declarados pelo contêiner, `Track::delay` devolve o pre-skip e `Track::padding` devolve o end trim, inclusive o eventual trim inferido pelos spans do último pacote no EOS; `Reader::frames()` e `position()` contam a timeline trimada (`frames - delay - padding`), e o seek para um alvo alcançável na metade cai no slice esperado conforme a spec; no ramo `<`, origem inicial é zero e mantém exatamente GP samples; no ramo `==`, mantém todos os samples e padding zero; no ramo `>` mesmo com páginas anteriores incompletas, trabalha para trás, usa `G_initial = GP - D_first`, mantém todos os samples e padding zero; a posição PCM inicial `G_initial - pre-skip` deve ser positiva conforme RFC 7845 §4.5, senão o vetor é inválido; a RFC não especifica ramo de igualdade em §4.5, e manter tudo decorre do cálculo §4.4; entrada com `GP < pre-skip` falha com `Invalid`; framing/packet malformado falha com `Invalid` sem PCM; configuração reconhecida fora do perfil retorna `Unsupported` antes de anunciar suporte

| ID | Given | When | Then |
|---|---|---|---|
| `TASK-E01-13-AC-1` | um Opus CELT-only fullband em Ogg em `tests/fixtures/modern/opus-celt/`, gerado pelo FFmpeg fixado (`-c:a libopus -application audio`), listado no `MANIFEST.txt` do diretório com sha256, taxa, canais, frames brutos, delay/pre-skip e eventual end trim inferido pelos spans do último pacote no EOS, mais o `ref.wav` de referência produzido pelo mesmo FFmpeg | o arquivo é decodificado até o EOS; o PCM emitido é comparado contra o PCM trimado de `ref.wav`; `Reader::seek` é chamado com o frame da metade da timeline trimada | SNR >= 90 dB contra o PCM trimado de `ref.wav` (tolerância explícita para lossy); `Track::frames` devolve os frames brutos declarados pelo contêiner, `Track::delay` devolve o pre-skip e `Track::padding` devolve o end trim, inclusive o eventual trim inferido pelos spans do último pacote no EOS; `Reader::frames()` e `position()` contam a timeline trimada (`frames - delay - padding`), e o seek para um alvo alcançável na metade cai no slice esperado, conforme a semântica de seek da spec |
| `TASK-E01-13-AC-2` | vetores Ogg Opus em que a primeira página a completar packet também é EOS (páginas anteriores podem conter só continuação), com GP abaixo, igual e acima de `D_first`; casos válidos têm `GP >= pre-skip` e, para o ramo acima, `GP > D_first + pre-skip` | o demuxer estima origem, frames retidos, padding e posição PCM inicial conforme ADR-028 | resultados correspondem a `DECODE-AC-58`, inclusive inferência para trás no ramo `>` apesar de páginas anteriores incompletas; GP abaixo de pre-skip e ramo `>` com posição PCM inicial não positiva falham com erro `Invalid` |
| `TASK-E01-13-AC-3` | arquivos Ogg Opus com primeira página não-EOS inválida, CRC/seq/lacing/continuação truncados, logical stream estrangeiro intercalado, OpusHead/Tags inválidos, TOC malformado ou perfil/canal/gain fora do escopo; um stream CELT válido no início seguido de packet incompatível | o demuxer/registry valida o logical stream antes de abrir/anunciar suporte e tentar decodificar | estrutura/framing/packet malformado falha com `Invalid` e nenhum PCM é emitido; stream estruturalmente válido com perfil reconhecido porém não suportado retorna `Unsupported` antes de PCM; serial de outro logical stream é ignorada; conforme `DECODE-AC-59` |

## Verificação

| Item | Comando / fixture | Evidência esperada |
|---|---|---|
| Testes de unidade | `cargo test -p vynamp-decode-ogg --locked` e `cargo test -p vynamp-decode-opus --locked` | framing, GP/EOS, TOC/profile, CELT e seek aprovados; ambos offline |
| Teste de integração | `cargo test -p vynamp-decode --test opus_celt --locked` | AC-56 integralmente atendido, inclusive comparação SNR e seek |
| Regressão compartilhada | `cargo test -p vynamp-decode --test ogg_vorbis --locked` | AC-55 e comportamento Ogg/Vorbis preservados |
| Checks do repo | `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked` | limpos no SHA final; reportar testes ignorados |
| Geração de fixture | script próprio desta TASK e FFmpeg fixado explicitamente no manifesto | escreve só `tests/fixtures/modern/opus-celt/`; rodar duas vezes dá os mesmos bytes; os testes não executam FFmpeg |
| Proveniência | `docs/sources/opus.md` | RFCs, versões, URLs, direitos/licenças, aprendizado e proveniência de toda constante/tabela derivada |

## DoD — pronto para review

- [ ] Todos os critérios de aceite cobertos por teste e evidência TDD, incluindo vermelho salvo em `evidence/PR/TASK-E01-13/red-proof.txt`.
- [ ] Nenhuma biblioteca/crate externa, biblioteca nativa, FFI, código copiado/adaptado ou regressão Vorbis.
- [ ] `cargo fmt --check`, clippy e suíte de workspace passam; gates documentais e de TASKs no CI passam.
- [ ] Proveniência e licenças das referências/tabelas documentadas.
- [ ] Revisor independente aprova o SHA revisado; PR traz papéis/subagentes exigidos pelo `AGENTS.md` e CI Gate verde no SHA final.

## Notas de execução

Preenchido durante a execução, não antes.
