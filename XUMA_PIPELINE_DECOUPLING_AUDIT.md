# XUMA — Auditoria do Pipeline CPU/GPU, Desacoplamento Assíncrono & Orquestração de Memória

> **Alvo de Hardware Medido:** Intel Core i5-13600KF (20 threads lógicas, LGA1700) · 31.84 GiB DDR5 · NVIDIA GeForce RTX 4060 Ti 8 GB (7949 MiB GDDR6, ReBAR habilitado, D3D12 TiledTier=4 / DXR=12 / Mesh=10, Vulkan 1.4.357 com `gfx=16 / cmp=8 / dma=5`) · Windows WDDM · SSD NVMe.
> **Escopo:** Auditoria técnica completa + implementação e medição real da **Fase F3** (`xuma-mem` + `xuma-backend-d3d12` + `xuma-backend-vulkan` + `xuma-cli`, 100% MIT) sem reescrever o motor de runtime (`victory-xuma`).

---

## 1. Resumo Executivo e Diagnóstico Central

A investigação direta sobre o pipeline atual (`victory-gpu`, `xuma-engine` e telemetria real de jogo em `GTA6-XUMA`) confirma que **a CPU em si não é o gargalo bruto de computação** (uso observado de `CPU 55–64%` no i5-13600KF com `FPS 13.3–18.2`). O gargalo real é a **latência de sincronização e serialização entre o runtime da CPU, a fila única `DIRECT` na GPU e as transferências síncronas/readbacks**:

1. **Bloqueios síncronos recorrentes por `WaitForSingleObject(..., INFINITE)` / `vkWaitSemaphores`** em caminhos de upload, fetch de escrita de shaders, map-residency e settle de voos (`host.rs:383,462,8022,8426,8820`; `xuma-backend-d3d12/src/lib.rs:540,607`; `xuma-backend-vulkan/src/lib.rs:1494`).
2. **Fila gráfica única congestionada:** `Host::new()` (`host.rs:1556–1564`) cria apenas **1 `ID3D12CommandQueue` (`DIRECT`)** para rendering, compute e readbacks do relay. Enquanto `VICTORY_RELAY_COPY=1` está desligado por padrão (`host.rs:4321–4324`), readbacks (~94 MB/frame documentados em `host.rs:4311`) disputam a própria fila gráfica.
3. **Fila `COMPUTE` assíncrona ainda em modo dry-run:** `victory-gpu/src/host/two_queues.rs:1–19` apenas calcula o plano (`VICTORY_ASYNC_QUEUE=plan`), pois listas de compute colocam texturas em estado combinado `PIXEL_SHADER_RESOURCE | NON_PIXEL_SHADER_RESOURCE` (`0x40 | 0x80`), inválido em compute command lists D3D12.
4. **Camada independente `xuma-engine` avançada até Fase F3:**
   - **Fase F1 (`v2.12.1`, em produção):** `BudgetGovernor` único calibrado (`Soft 80% / Hard 88% / Release 72%`, reserva OS `718 MiB`, `SharedSpill` calibrado para não disparar falso positivo com `shared_mb=7185`), lock-free no bridge, com redução de texturas descartadas (`dropped=144` vs `486–719` antes).
   - **Fase F2 (`xuma-backend-vulkan`, validada em RTX 4060 Ti):** remoção de `vkDeviceWaitIdle` em `sparse.rs`, fila dedicada com `VK_QUEUE_SPARSE_BINDING_BIT`, timeline semaphores e barreiras cirúrgicas Vulkan 1.3 `synchronization2` (`vkCmdPipelineBarrier2`), atingindo **`99.4%` de economia virtual vs física** (`22,413,312` B virtuais → `65,536` B mip-tail + `65,536` B tile promovido e evictado assincronamente).
   - **Fase F3 (implementada e medida agora no `xuma-engine`):** roteamento seletivo ReBAR com teto rígido de **12%** (`775 MiB` na RTX 4060 Ti) + **Dirty-Range Coalescing alinhado a 64 B**, reduzindo em **`99.5%`** o tráfego PCIe no cenário de 24 mutações parciais em buffer de 4 MiB e derrubando latência média de `0.530 ms` → **`0.002 ms`** (D3D12 ReBAR) e `0.499 ms` → **`<0.001 ms`** (Vulkan ReBAR).

---

## 2. Fase 1 — Auditoria do Pipeline Atual (Quem Espera Quem)

| # | Categoria Auditada | Evidência Verificada no Código-Fonte / Runtime | Quem Espera Quem & Impacto Medido |
|---|---|---|---|
| **1** | **CPU waits causados por GPU fences** | `host.rs:381–384` (`mapped()`), `host.rs:460–463` (`with_copy_queue_sync`), `host.rs:8022` (relay fetch), `host.rs:8426` (`settle` fetch), `host.rs:8820` (`settle` in-flight); `xuma-backend-d3d12/src/lib.rs:538–541,605–608`; `xuma-backend-vulkan/src/lib.rs:1494–1505` | Thread de submissão/landing da CPU entra em `WaitForSingleObject(..., INFINITE)` ou `vkWaitSemaphores(..., 10s)` logo após enviar 1 lista de cópia ou fetch, serializando CPU e GPU em vez de sobrepor frames `N` e `N+1`. |
| **2** | **GPU starvation por falta de submissão** | `queue/behind.rs:10–18,121–199` concentra submissões de todas as filas em uma única `Lane::serve` protegida por `Mutex<State<W>>`; comentários em `host.rs:4258–4262` e `queue/behind.rs:6–9` registram períodos em que o cartão fica ocioso aguardando preparo/settle; runtime mostra `FPS 13.3–18.2` com `CPU 55–64%` e `VRAM 5.7–6.2/6.3–6.6G`. | GPU fica ociosa esperando a thread única da fila (`Lane` / `host::settle`) destravar waits de memória, resolver card hashes ou concluir merges na CPU antes do próximo lote de draws. |
| **3** | **Sincronizações globais desnecessárias** | `host.rs:360–465` usa singleton global `ASIDE: Mutex<Option<Aside>>` com cópia + fence wait bloqueante para map/page-table updates; `host.rs:8773–8826` (`settle`) drena **todos** os voos em aberto no modo não-relay (`VICTORY_RELAY=0`) antes de liberar memória ao título. | Qualquer atualização de tile/mapeamento via `with_copy_queue_sync` ou operação de `settle` trava callers concorrentes sob mutex global + wait síncrono. |
| **4** | **Transferências RAM → VRAM bloqueantes** | `D3D12TransferRing` (`xuma-backend-d3d12/src/lib.rs:49–59,487–543`) e `VkTransferRing` (`xuma-backend-vulkan/src/lib.rs:1388–1508`) possuem apenas **1 staging buffer + 1 command allocator + 1 command list** sob `Mutex`, executando `Signal` + `Wait` síncrono em todo `upload_to_buffer`; no runtime, `VICTORY_RELAY_COPY` é **off** por padrão (`host.rs:4321–4324`). | Uploads/readbacks no HAL bloqueiam o chamador até o fim da cópia DMA (`~0.94–0.98 ms` por 8 MiB); no runtime sem `VICTORY_RELAY_COPY=1`, readbacks de shader ficam atrás dos draws na fila `DIRECT` (`host.rs:4309–4313`: ~48 ms de espera observada em frames de 120 ms). |
| **5** | **Alocações/desalocações excessivas de VRAM** | `pool.rs:32–117` (blocos de 16 MiB, `REST` de 2 s, `SPARE_KEPT=64`); `VICTORY_CARD_BUFFERS_MB=768`, `SLOT_EVICT=78/70`, `TEXTURE_ROOM=84` em `Gta6XumaLauncher.cs:4927–4932`; telemetria F1 (`xuma-scarlet-telemetry.csv` capturada antes) mostrou `dropped=144` com `gov_room_mb=5121` e `shared_mb=7185` (commit de host). | Pressão nos 8 GB GDDR6 (`~6.3–6.6G` DXGI budget útil) mantém o pool em constante ciclo de rest/reclaim e limita o headroom caso RTs transitórios cresçam. |
| **6** | **Gargalos de command submission** | `queue.rs:128–160` (`VICTORY_SPLIT_WAITS` / `VICTORY_CUT_WAITS`) precisa fatiar command lists do título em cada memory-value wait porque jogos de console encadeiam barreiras intra-lista cross-queue; `queue/behind.rs:43–45` limita `presents` e `runs` em voo por uma única fila lógica. | Corte de listas gera múltiplas chamadas `ExecuteCommandLists` pequenas e round-trips frequentes entre CPU e GPU quando há waits intermediários. |
| **7** | **Dependências Graphics / Compute / Copy** | `host.rs:1556–1564` instancia apenas `DIRECT`; `host/two_queues.rs:1–19,69–103` documenta por que `COMPUTE` real não pode executar muitas listas do título (uso de estado `PIXEL_READ = 0x80` e color-twin depth copies). Já `xuma-engine` separa corretamente `gfx_queue` + `dma_queue` + `sparse_queue`. | No runtime (`victory-gpu`), trabalho de Graphics e Compute serializa na mesma fila `DIRECT` de D3D12, gerando bolhas onde compute pesado aguarda render targets sem overlap. |
| **8** | **Sincronização entre frames** | `frame.rs:1–118` emula relógio de `ORIGIN`/`VBLANK`/`FLIP` e bloqueia no flip antes do present; `behind.rs` segura o `Present` atrás do lote anterior (`frames_most`), e `cardmeter.rs:56–57` precisa esperar ~1000 ms para ler timestamps de volta sem stall. | Sem N-buffering explícito por frame-context no HAL de alto nível, `present` + `settle` acoplam o ritmo de gravação da CPU ao término dos voos anteriores. |

---

## 3. Fluxograma da Arquitetura Atual vs. Otimizada

### 3.1 Fluxograma Atual (Com Pontos de Espera Identificados)

```mermaid
flowchart TD
    TitleCPU["Title CPU Threads (Grava Command Lists Xbox-like)"] -->|"Mutex QueueLine"| BehindLane["victory-gpu queue/behind::Lane::serve (Thread Unica)"]
    BehindLane -->|"Cut/Split por MemoryWait"| HostSubmit["Host::execute (1 Fila D3D12 DIRECT)"]
    TitleCPU -.->|"Upload/Map"| SyncWait1["ASIDE Mutex + COPY WaitForSingleObject INFINITE"]
    HostSubmit -->|"Draws + Compute + Card Compare"| DirectQ["GPU Queue DIRECT (RTX 4060 Ti)"]
    DirectQ -->|"VICTORY_RELAY_COPY=0: Readback disputa DIRECT"| DirectQ
    DirectQ -->|"Fence Signal -> WaitForSingleObject INFINITE"| RelayLand["Relay Landing Thread: Copyback + CPU Merge + Hash"]
    RelayLand -->|"Present bloqueado por frame anterior"| FlipWait["frame.rs Flip / Present"]
    XumaMem["xuma-mem Phase F1 BudgetGovernor + xuma-backend-* Phase F2/F3"] -.->|"Telemetria + Room Policy"| PoolCtrl["pool.rs / residency.rs (8 GB GDDR6)"]
```

### 3.2 Arquitetura Alvo Desacoplada (Fases 2–5 Progressivas)

```mermaid
flowchart LR
    subgraph CPU["CPU Workers (i5-13600KF, 20 threads)"]
        Prep["Frame Context Ring N=2..3 (Allocators + Staging por Frame)"]
        Coal["xuma-mem Coalescer 64 B + ReBAR Router 12%"]
        IO["Async NVMe L3 -> DDR5 L2 Prefetch"]
    end

    subgraph Queues["3 Filas Hardware Independentes (RTX 4060 Ti)"]
        CopyQ["Copy Queue (DMA) + Sparse Bind Queue"]
        CompQ["Async Compute Queue (GPU Detile + Dispatch)"]
        GfxQ["Graphics Queue (Render + Present)"]
    end

    Prep -->|"Lock-Free SPSC Ring"| Coal
    Coal -->|"!gpu_written <= Cap 12%"| ReBAR["GPU_UPLOAD Direct Write (0.002 ms)"]
    Coal -->|"Dirty Ranges via Staging"| CopyQ
    IO -->|"Pre-detiled XUMAC001"| CopyQ

    CopyQ -->|"Timeline Fence = T1"| CompQ
    CompQ -->|"Timeline Fence = T2"| GfxQ
    CopyQ -->|"vkQueueBindSparse 64 KiB + Mip-Tail"| GfxQ
    GfxQ -->|"Barriers synchronization2 / Enhanced"| Swap["Swapchain Flip + Non-Blocking Metrics"]
```

---

## 4. Benchmarks Reais na RTX 4060 Ti (Antes vs. Depois — Fase F3)

### 4.1 Baseline Anterior (`xuma-cli bench`, payload único de `8 MiB`, 32 iterações)

| Backend | Rota | `CPU_MS` | `AVG_MS` | `P99_MS` | Throughput | Observação |
|---|---|---|---|---|---|---|
| D3D12 | `ConventionalDirect` (fila DIRECT) | `0.280 ms` | `0.988 ms` | `1.332 ms` | `7.90 GB/s` | Bloqueia/disputa fila gráfica |
| D3D12 | `AsyncCopyQueue` (fila COPY DMA) | `0.256 ms` | `0.947 ms` | `1.067 ms` | `8.25 GB/s` | Melhor P99 via staging DMA |
| D3D12 | `GpuUploadHeap` (ReBAR `8 MiB`) | `0.796 ms` | `0.796 ms` | `0.905 ms` | `9.81 GB/s` | Zero staging/submit, CPU escreve direto |
| Vulkan | `ConventionalDirect` (fila Graphics) | `0.314 ms` | `1.044 ms` | `1.201 ms` | `7.49 GB/s` | Baseline gráfico |
| Vulkan | `AsyncCopyQueue` (fila Transfer DMA) | `0.275 ms` | `0.983 ms` | `1.068 ms` | `7.94 GB/s` | P99 idêntico ao D3D12 |
| Vulkan | `GpuUploadHeap` (ReBAR `8 MiB`) | `0.751 ms` | `0.751 ms` | `2.535 ms` | `10.41 GB/s` | Pico maior de P99 em blocos grandes contíguos |

### 4.2 Novo Benchmark Real Fase F3 (`xuma-cli bench-rebar-coalesce`, buffer `4 MiB`, 24 mutações parciais espalhadas, 64 iterações)

Configuração do governador medida ao vivo: `mode=Balanced`, `rebar_cap=775 MiB`, `dirty_regions=24`, `coalesced=22 KiB`, `saved=4073 KiB`, `route=GpuUploadHeap`, `capped=false`.

| Backend | Modo Testado | Volume Enviado | Economia PCIe | `CPU_MS` | `AVG_MS` | `P95_MS` | `P99_MS` | Verificação Byte-a-Byte |
|---|---|---|---|---|---|---|---|---|
| **D3D12** | `FullBuf ConventionalDirect` (Antes: ReBAR OFF, Coalesce OFF) | `4096.0 KiB` | `0.0%` | `0.149 ms` | `0.530 ms` | `0.627 ms` | `0.873 ms` | `true` |
| **D3D12** | `Coalesced-64B AsyncCopyQueue` (ReBAR OFF, Coalesce 64 B ON) | `22.1 KiB` | **`99.5%`** | `0.018 ms` | `0.048 ms` (**11.0×**) | `0.052 ms` | `0.066 ms` | `true` |
| **D3D12** | `Coalesced-64B GpuUploadHeap` (ReBAR 12% ON + Coalesce 64 B ON) | `22.1 KiB` | **`99.5%`** | **`0.002 ms`** | **`0.002 ms`** (**265×**) | `0.002 ms` | `0.002 ms` | `true` |
| **Vulkan** | `FullBuf ConventionalDirect` (Antes: ReBAR OFF, Coalesce OFF) | `4096.0 KiB` | `0.0%` | `0.127 ms` | `0.499 ms` | `0.609 ms` | `0.745 ms` | `true` |
| **Vulkan** | `Coalesced-64B AsyncCopyQueue` (ReBAR OFF, Coalesce 64 B ON) | `22.1 KiB` | **`99.5%`** | `0.012 ms` | `0.039 ms` (**12.8×**) | `0.048 ms` | `0.055 ms` | `true` |
| **Vulkan** | `Coalesced-64B GpuUploadHeap` (ReBAR 12% ON + Coalesce 64 B ON) | `22.1 KiB` | **`99.5%`** | **`<0.001 ms`** | **`<0.001 ms`** | `0.001 ms` | `0.001 ms` | `true` |

### 4.3 Benchmarks Complementares Medidos na Mesma Sessão (F2 Sparse + Compute Detile)

- **Vulkan 1.3 Async Sparse + `synchronization2` (`2048x2048`, 12 mips):** `virtual=22,413,312 B`, `mip_tail=65,536 B`, `tile=65,536 B`, `gran=(128, 128, 1)`, `dedicated_sparse_q=true`, `sync2=true`, `timeline=true`, `evicted=true`, **`saved=99.4%`**, zero `vkDeviceWaitIdle`.
- **Vulkan SPIR-V Compute Detile (`2048x2048 = 16.0 MiB`, 32 iters):** CPU Morton 8×8 `5.759 ms` (`2.71 GB/s`) vs GPU Compute `2.010 ms` (`7.78 GB/s`, `P99=2.398 ms`, **`2.87×` speedup**, `EXACT=true`).

---

## 5. Estratégia por Fase (2, 3, 4 e 5) e Equivalência Xbox Series X vs. RTX 4060 Ti

### 5.1 Fase 2 (CPU/GPU Decoupling)
- **Multi-frame buffering configurável (`N = 2` ou `3` contextos por frame):** cada frame em voo possui seu próprio `ID3D12CommandAllocator` / `VkCommandPool`, slot no ring buffer dinâmico e valor-alvo na timeline (`frame_fence = frame_index`). `Wait` na CPU ocorre **apenas** quando `frame_index >= N` e o slot a reutilizar ainda não concluiu na GPU, permitindo que a CPU grave `N+1` enquanto a GPU executa `N`.
- **Substituição dos rings 1-slot no `xuma-engine`:** evoluir `D3D12TransferRing` / `VkTransferRing` para ring buffer circular multi-flight com `upload_async() -> FenceToken` (non-blocking), removendo o `WaitForSingleObject` / `vkWaitSemaphores` de dentro de cada chamada de upload.
- **Command lists pré-gravadas e preparação paralela:** mover construção de descritores, coalescing de dirty ranges (`DirtyRangeTracker`) e gravação de secondary/bundle lists estáticos para pool de threads worker (i5-13600KF possui 20 threads lógicas vs uso atual de `55–64%`).

### 5.2 Fase 3 (Execução Assíncrona Multi-Fila Sem Disputa)
- **Ativação segura no `victory-gpu` (progressiva):**
  1. Validar `VICTORY_RELAY_COPY=1` (já implementado em `host.rs:4321–4324`, porém desligado por padrão) para tirar readbacks de ~94 MB/frame da fila `DIRECT` para `COPY`.
  2. Desbloquear fila **`COMPUTE`** real completando o plano de `two_queues.rs`: quando uma lista de compute precisa ler uma textura em shader, separar a transição de leitura para `NON_PIXEL_SHADER_RESOURCE` (`0x40`) em vez de `0x40 | 0x80` (`PIXEL_READ`), evitando que listas de compute precisem cair na fila `DIRECT` e mantendo exclusividade de escrita por recurso.
- **Execução nativa no `xuma-engine`:** usar as **3 filas independentes reais** já detectadas na RTX 4060 Ti (`Graphics`, `Compute`, `Transfer/Sparse`), encadeadas por **Timeline Semaphores (`VK_SEMAPHORE_TYPE_TIMELINE`) / `ID3D12Fence`**:
  - `Copy Queue`: sobe staging → VRAM e sinaliza `T1`.
  - `Compute Queue`: espera `T1`, executa SPIR-V detile / descompressão em GPU e sinaliza `T2`.
  - `Graphics Queue`: espera `T2` apenas se o recurso alto (`mip 0`) estiver em uso; caso contrário, renderiza imediatamente usando o **`mip_tail`** residente (zero bolha).
- **Regra anti-contenção:** em cargas leves (`<= 128 KiB`) ou quando o mesmo shader render target precisa do resultado imediatamente no mesmo passe, enviar inline na fila gráfica/ReBAR; nunca forçar fan-out entre filas se a latência de sincronização exceder o ganho.

### 5.3 Fase 4 (Orquestração Inteligente de Memória + Integração `SMART MIP CAP`)
- **Unificação com `SMART MIP CAP` (`resource.rs:1557–1587`):** hoje o `smart_mip_cap` faz descarte estático em criação de vista (`<= 2048px` para cor e `<= 1024px` para BC4/BC5 auxiliares). Com Sparse 64 KiB (`sparse.rs`), o fluxo ideal preserva `smart_mip_cap` como **teto dinâmico por nível de pressão (`BudgetGovernor`)**:
  - `Normal`: permite promover `mip 0` para objetos em frustum e próximos da câmera; mantém apenas `mip_tail` para distantes.
  - `Soft` (`> 80%`) / `Hard` (`> 88%`): reduz automaticamente o orçamento de tiles esparsos e aplica o `smart_mip_cap` seletivo em auxiliares BC4/BC5 antes de evictar texturas principais.
- **Xbox Series X vs. RTX 4060 Ti (Físico vs. Simulado em Software):**
  - **Reproduzível por software:** separação lógica de Working Set Quente em GDDR6 (`L1`) vs Cache de Streaming em DDR5 (`L2`) vs Cache L3 Pré-Detiled em NVMe (`SsdTextureCache` `XUMAC001`), Sampler-Feedback-like `MipmapStreamer` com `TiledResourcesTier=4` / `VkSparseImage`, descompressão assíncrona em Compute, e escritas diretas CPU→VRAM sem staging via ReBAR para buffers `!gpu_written` dentro do teto de `12%`.
  - **Fisicamente impossível no PC:** largura de banda simétrica/coerente sem PCIe entre 32 GB DDR5 e GDDR6 (na RTX 4060 Ti, PCIe 4.0 limita Shared RAM a `~10–14 GB/s` vs `~288 GB/s` internos), coerência automática de cache L1/L2 CPU↔GPU sem `HOST_COHERENT`/barreiras, e controle exclusivo contra outros processos WDDM (DWM/OS).

### 5.4 Fase 5 (Métricas Obrigatórias de Profiling e Validação)

| Métrica | Origem / Instrumentação | Critério de Validação Antes/Depois |
|---|---|---|
| **CPU Utilization (%)** | Telemetry OS process/per-core counters (`xuma-telemetry`) | Distribuir preparação entre workers mantendo thread de submit `< 40%` livre |
| **GPU Utilization / Busy vs Idle (ms)** | `cardmeter.rs` (`QueryTimestamp` por lista) + `VkQueryPool` timestamps | Reduzir `idle bubbles` entre submissões para `< 5%` do frame |
| **CPU Wait Time (ms)** | Contagem em `WaitForSingleObject` / `vkWaitSemaphores` (`LATE_WAITED`, `WAIT_STATS`) | Queda drástica em espera síncrona na thread principal do título |
| **GPU Queue Starvation (ms)** | Intervalo entre último sinal de conclusão da fila e próxima entrada em GPU (`cardmeter`) | Eliminar janelas onde fila gráfica aguarda preparo CPU |
| **Copy Engine Utilization (%)** | Timestamps dedicados da `COPY`/`Transfer` queue + `copy_queue_bytes` (`xamc.rs`) | Offload consistente de uploads grandes + relay copybacks sem travar `DIRECT` |
| **VRAM Usage & Headroom (MiB)** | `IDXGIAdapter3::QueryVideoMemoryInfo` / `VK_EXT_memory_budget` | Manter `local_usage <= soft_limit` (`~5170–5687 MiB`), zero `SharedSpill` falso |
| **RAM Staging Pool Usage (MiB)** | `STAGING` / `RamTextureCache` bytes + `pool.rs` atomic counters | Manter teto estável sem crescimento ilimitado (`<= 128–256 MiB` idle ring) |
| **Frame Time (Avg / P95 / P99)** | `xuma-telemetry::FrameTimeRecorder` | Redução de P95/P99 (eliminação de spikes por alocação/wait síncrono) |
| **1% Low FPS** | Percentil 99 de frametime invertido (`1000 / p99_ms`) | Subida contínua sem regressão de estabilidade ou travamento visual |
| **Resource Transfer Time (ms)** | `bench_transfer` + `bench_coalesced_transfer` + timestamps DMA | Queda comprovada (já medida em `4 MiB`: `0.530 ms -> 0.002 ms` em D3D12 ReBAR / `0.048 ms` AsyncCopy) |

---

## 6. Limitações Encontradas (RTX 4060 Ti / WDDM / D3D12 / Vulkan)

1. **Teto físico de 8 GB GDDR6 (`7949 MiB`, ~`7181 MiB` disponíveis pelo DXGI antes do SO/DWM):** com o working set do jogo ocupando `5.7–6.2 GB`, sobram ~`1.0–1.5 GB` para RTs transitórios, framegen, ReBAR e cache de texturas; por isso o teto ReBAR de **12%** (`775 MiB`) e a reserva de scanout são inegociáveis.
2. **Penalidade severa de leitura CPU em memória ReBAR (`WRITE_COMBINE` / `USWC`):** leituras da CPU em `GPU_UPLOAD` / `DEVICE_LOCAL | HOST_VISIBLE` não passam por cache L1/L2 da CPU; ReBAR só pode receber buffers write-only da CPU com `!gpu_written`.
3. **WDDM Queue Serialization em drivers NVIDIA quando múltiplos queues escrevem o mesmo recurso sem split de sub-recurso:** paralelismo entre `Graphics` e `Compute` precisa respeitar exclusividade de escrita e ownership barriers (`synchronization2` / D3D12 Enhanced Barriers) para não gerar hazard ou serialização implícita no driver.
4. **Limitação específica do `victory-gpu` atual (`two_queues.rs`):** enquanto texturas de compute continuarem sendo colocadas em `0x40 | 0x80`, listas de compute do título ainda precisam rodar na fila `DIRECT` de D3D12.

---

## 7. Alterações de Código Necessárias e Plano Progressivo com Rollback

### 7.1 Já Concluído e Verificado Nesta Entrega (Sem Reescrita do Motor)
- **Fase F1 (`v2.12.1`, em produção):** governança única em `xuma-mem` + ponte [xuma_engine_bridge.rs](file:///c:/Users/Gibelli/Desktop/GTOMG/victory-xuma/crates/victory-gpu/src/xuma_engine_bridge.rs). Rollback: `MemoryPolicyMode::Compatibility` (`policy = compatibility`).
- **Fase F2 (validada na RTX 4060 Ti):** [sync2.rs](file:///c:/Users/Gibelli/Desktop/GTOMG/xuma-engine/crates/xuma-backend-vulkan/src/sync2.rs), [lib.rs](file:///c:/Users/Gibelli/Desktop/GTOMG/xuma-engine/crates/xuma-backend-vulkan/src/lib.rs) e [sparse.rs](file:///c:/Users/Gibelli/Desktop/GTOMG/xuma-engine/crates/xuma-backend-vulkan/src/sparse.rs) (`vkCmdPipelineBarrier2`, fila `SPARSE_BINDING`, zero `vkDeviceWaitIdle`, `99.4%` VRAM virtual economizada). Rollback: fallback automático da feature chain em `VulkanDevice::new`.
- **Fase F3 (implementada e medida agora):** [xuma-mem/src/lib.rs](file:///c:/Users/Gibelli/Desktop/GTOMG/xuma-engine/crates/xuma-mem/src/lib.rs), [xuma-backend-vulkan/src/lib.rs](file:///c:/Users/Gibelli/Desktop/GTOMG/xuma-engine/crates/xuma-backend-vulkan/src/lib.rs), [xuma-backend-d3d12/src/lib.rs](file:///c:/Users/Gibelli/Desktop/GTOMG/xuma-engine/crates/xuma-backend-d3d12/src/lib.rs) e [xuma-cli/src/main.rs](file:///c:/Users/Gibelli/Desktop/GTOMG/xuma-engine/apps/xuma-cli/src/main.rs) (`CoalescedUploadPlan` 64 B + teto 12% ReBAR + benchmark `bench-rebar-coalesce` com verificação byte-a-byte).

### 7.2 Próximas Etapas Propostas para Aprovação (Progressivas e Reversíveis)

| Etapa | Escopo Técnico Exato | Arquivos Alvo | Flag / Estratégia de Rollback |
|---|---|---|---|
| **E1 — Copy Queue no Relay + Frame Ring N=2/3** | Ativar `VICTORY_RELAY_COPY=1` sob telemetria A/B e evoluir `D3D12TransferRing` / `VkTransferRing` para ring multi-slot `upload_async() -> FenceToken` sem wait síncrono por chamada | `victory-gpu/src/host.rs`, `xuma-hal`, `xuma-backend-d3d12`, `xuma-backend-vulkan` | `VICTORY_RELAY_COPY=0` (existente) + `XUMA_SYNC_UPLOAD=1` (a adicionar na etapa) |
| **E2 — Desbloqueio de Async Compute Real** | Separar `NON_PIXEL_SHADER_RESOURCE` (`0x40`) em listas de compute no `draw.rs` e habilitar fila `D3D12_COMMAND_LIST_TYPE_COMPUTE` controlada pelo `two_queues::Plan` | `victory-gpu/src/draw.rs`, `host.rs`, `host/two_queues.rs` | `VICTORY_ASYNC_QUEUE=plan` / desligado |
| **E3 — MipmapStreamer 64 KiB + GPU Detile em Pipeline** | Conectar `MipmapStreamer` (`xuma-stream`) ao `sparse.rs` (Vulkan) e `UpdateTileMappings` assíncrono (D3D12) cooperando com `smart_mip_cap` e `BudgetGovernor` | `xuma-stream`, `xuma-backend-vulkan/src/sparse.rs`, `victory-gpu/src/residency.rs` | Flag de toggle (a adicionar na etapa) mantendo `smart_mip_cap` clássico |
| **E4 — Prefetch Preditivo NVMe L3 (`XUMAC001`) + Painel das 11 Métricas** | Ligar leitura pré-detiled L3→L2 e gravar CSV comparativo completo (CPU/GPU util, idle bubbles, wait ms, copy util, 1% low FPS) | `xuma-stream`, `xuma-telemetry`, `victory-gpu/src/cardmeter.rs` | `VICTORY_CARD_METER=0` (existente) + flag de prefetch L3 (a adicionar na etapa) |

---

## 8. Resultados Reais Medidos — Fases F4, F5 e Multi-Frame Ring N=3 (`v2.13.0`)

Implementado em `xuma-engine` (100% MIT) e medido diretamente na **RTX 4060 Ti 8 GB / i5-13600KF / 32 GB DDR5** via `xuma-cli bench-pipeline --frames 64 --payload-mb 4`:

### 8.1 Multi-Frame Ring Desacoplado (`N=1` Síncrono vs. `N=3` Em Voo)

Rollback instantâneo suportado via `XUMA_SYNC_UPLOAD=1` (`slots = 1`).

| Backend | `SLOTS` | `CPU_MS` | `WAIT_MS` | `AVG_MS` | `P99_MS` | `1%LOW` (sim/s) | Throughput | Verificação Byte-a-Byte |
|---|---|---|---|---|---|---|---|---|
| **D3D12** | `1` (Sync baseline) | `0.108 ms` | `0.375 ms` | `0.483 ms` | `0.570 ms` | `1754.7` | `8.08 GB/s` | `true` |
| **D3D12** | `3` (Decoupled Ring) | `0.125 ms` | **`0.212 ms`** (**-43.5%**) | **`0.338 ms`** | `0.674 ms` | `1482.6` | **`11.57 GB/s`** (**+43.2%**) | `true` |
| **Vulkan** | `1` (Sync baseline) | `0.099 ms` | `0.371 ms` | `0.470 ms` | `0.869 ms` | `1151.4` | `8.31 GB/s` | `true` |
| **Vulkan** | `3` (Decoupled Ring) | `0.107 ms` | **`0.238 ms`** (**-35.8%**) | **`0.345 ms`** | **`0.518 ms`** (**-40.4%**) | **`1929.0`** (**+67.5%**) | **`11.31 GB/s`** (**+36.1%**) | `true` |

### 8.2 Pipeline 3-Filas Assíncrono (Fase F4) & Prefetch L3 NVMe → L2 DDR5 (Fase F5)

- **Fase F4 (`verify_f4_async_3queue_detile_and_sparse_promote`):**
  - `1024x1024` Morton 8×8 detiled via `dma_queue` → `compute_queue` dedicada (`vkQueueSubmit` com timeline semaphore `1 -> 2 -> 3`, zero espera de CPU entre estágios) + promoção esparsa `2048x2048` na `sparse_queue` com barreiras Vulkan 1.3 `synchronization2`:
  - `dma_q=true`, `compute_q=true`, `sparse_q=true`, `sync2=true`, **`sparse_saved=99.4%`**, `total_ms=3.135`, **`exact=true`**.
- **Fase F5 (`TieredTextureStreamer` + `PipelineMetricsSnapshot`):**
  - Prefetch não-bloqueante em background (`prefetch_async` / `poll_prefetched` com verificação `XUMAC001` + `blake3`) de 8 texturas `64 KiB` do NVMe (`L3`) para `RamTextureCache` (`L2`): `prefetched=8`, `l2_hits=8`, `l3_to_l2_ms=1.085 ms`, **`hit_rate=100.0%`**, `ram_stage_mb=1`.
  - Telemetria unificada exportada via `PipelineMetricsSnapshot` (`to_csv_header`, `to_csv_row`, `format_summary_line` com 19 colunas cobrindo todas as 11 categorias de métricas).
  - Suíte completa em hardware real (`cargo test --workspace --offline` em debug e `--release`): **40 passed; 0 failed** (incluindo correção de overflow em debug de `xuma-stream::tests::morton_8x8_detile_roundtrip_is_exact`).
