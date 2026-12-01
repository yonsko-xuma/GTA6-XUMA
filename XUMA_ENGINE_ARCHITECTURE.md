# XUMA — Independent Graphics Engine Architecture

> **Status:** Fase 1 — Auditoria, Mapeamento e Desenho Arquitetural Completo  
> **Regra de Integridade:** Nenhum código funcional foi reescrito nesta fase. Este documento serve como especificação técnica para aprovação antes do início da migração incremental.  
> **Hardware de Referência (Medições Reais `v2.11.0`):** NVIDIA GeForce RTX 4060 Ti 8 GB (ReBAR ON) · Intel Core i5-13600KF · 32 GB DDR5 · Windows 11 · DirectX 12.

---

## 1. Resumo Executivo e Fronteira de Licenças

O ecossistema atual no repositório combina três camadas distintas:

1. **`victory-xuma/`** (Rust, `GPL-3.0-or-later`, ~145.000+ linhas em 9 crates): camada de execução nativa x86-64, HLE Xbox (`victory-hle`), tradutor de shaders GFX10/DXBC/DXIL (`victory-shader`) e camada gráfica D3D12.X → D3D12 (`victory-gpu`).
2. **`xuma/`** (C++20, `MIT`, ~4.700 linhas): SDK *clean-room* já existente (`xuma.dll`) com `DeviceManager`, `MemoryManager` (TLSF O(1)), `TransferManager` (dirty-chunk 64 B + Copy Queue), `ResourceManager` (64 KiB tiled streaming), `SyncManager` e `XumaProfiler`.
3. **`launcher/`** (C# WPF, ~5.289 linhas): `Gta6XumaLauncher.cs`, gerencia detecção de hardware, presets, atualização via GitHub, variáveis de ambiente e inicialização do runtime (`GTA6-XUMA.exe` → `victory-xuma.exe` + `xuma.dll`).

### Objetivo Estratégico
Evoluir o **XUMA** de um SDK auxiliar acoplado via C ABI ao `victory-gpu` para um **motor gráfico próprio e independente de backend (`XUMA Engine`)**, onde:
- O **XUMA Core** é 100% agnóstico a API gráfica (zero chamadas D3D12 ou Vulkan).
- Os backends (**XUMA D3D12 Backend** e **XUMA Vulkan Backend**) implementam uma HAL (*Hardware Abstraction Layer*) enxuta e explícita.
- O **Victory** é tratado como referência técnica e camada de compatibilidade/migração controlada, respeitando rigorosamente a fronteira de licenças (`MIT` para código *clean-room* do XUMA; `GPL-3.0-or-later` para código derivado do Victory).

---

## 2. FASE 1 — Auditoria Completa do Repositório Atual

### 2.1 Mapa de Crates e Dependências Atuais

| Componente | Caminho | Linguagem / Licença | Responsabilidade Atual | Acoplamento ao Victory / D3D12 |
| :--- | :--- | :--- | :--- | :--- |
| **CLI / Runner** | `victory-xuma/apps/victory` | Rust / GPL-3.0 | Entrada CLI (`run`, `inspect`, `census`, `convert`) | Totalmente Victory |
| **Core Plumbing** | `victory-xuma/crates/victory-core` | Rust / GPL-3.0 | Config, paths, logging (`tracing`), asset policy | Independente de API gráfica |
| **Formats** | `victory-xuma/crates/victory-formats` | Rust / GPL-3.0 | Layouts de textura Xbox (`texture.rs`, 2.590 L), `bcpack.rs` (3.719 L), `xma.rs` (2.204 L) | **100% independente de D3D12** |
| **PE / Loader** | `victory-pe`, `victory-loader` | Rust / GPL-3.0 | Análise PE32+ e execução nativa x86-64 no processo | Independente de API gráfica (Windows Win32) |
| **Pipeline Cache** | `victory-xuma/crates/victory-pipeline` | Rust / GPL-3.0 | Conversão offline e cache endereçado por conteúdo (`blake3`) | **100% independente de D3D12** |
| **Title Patches** | `victory-xuma/crates/victory-game` | Rust / GPL-3.0 | Containers, detecção de build, patches específicos do título | Independente de API gráfica |
| **Xbox HLE** | `victory-xuma/crates/victory-hle` | Rust / GPL-3.0 | APIs de sistema Xbox (`dstorage`, `gameinput`, `fidelityfx`, `xg`, memória) | Chama `victory-gpu` para D3D12.X / FidelityFX |
| **Shader Compiler** | `victory-xuma/crates/victory-shader` | Rust / GPL-3.0 | Decodifica GFX10/DXBC/DXIL → IR próprio (`ir.rs`) → emite DXIL bitcode (`emit/`) | **Frontend/IR agnóstico; emissor acoplado a DXIL** (`emit/host.rs` usa D3D12 opcional) |
| **GPU Runtime** | `victory-xuma/crates/victory-gpu` | Rust / GPL-3.0 | Tradução D3D12.X → Host D3D12 (~105.000+ linhas em 130+ módulos) | **Acoplamento massivo a `ID3D12*` e `IDXGI*`** |
| **XUMA SDK** | `xuma/` (`xuma.dll`) | C++20 / MIT | TLSF sub-allocator, budget DXGI, dirty-chunks 64 B, async Copy Queue, C ABI | Core/TLSF/Profiler agnósticos; implementações `dx12_*.cpp` presas a D3D12 |
| **Launcher** | `launcher/Gta6XumaLauncher.cs` | C# WPF | UI, hardware check, presets, env vars, auto-updater, empacotamento | Dispara `victory-xuma.exe` via env vars `VICTORY_*` |

### 2.2 Mapeamento Detalhado de `victory-gpu` (Onde Está o Acoplamento D3D12 / D3D12.X)

```mermaid
flowchart LR
    TITLE["Título Xbox (D3D12.X ABI)<br/>device.rs · list.rs · resource.rs<br/>descriptor.rs · queue.rs · fence.rs"] --> TRANSLATE["Camada de Tradução & Estado<br/>list/thin.rs · draw.rs · indirect.rs<br/>shadow.rs · texture.rs · watch.rs"]
    TRANSLATE --> HOST["Camada Host D3D12 (Acoplada)<br/>host.rs (17.9k L) · descriptor/host.rs (10.7k L)<br/>pipeline/host.rs (3.0k L) · pool.rs (2.2k L)<br/>host/send.rs · host/upq.rs · gpudetile.rs · alias_rt.rs"]
    HOST --> D3D12["Windows D3D12 + DXGI + Streamline<br/>streamline.rs (3.8k L) · xuma_bridge.rs"]
```

#### A. Fronteira D3D12.X (ABI do Console — Mantida como Front-end de Compatibilidade)
- `device.rs` (1.361 L), `object.rs` (698 L), `list.rs` (4.419 L), `queue.rs` (2.233 L), `fence.rs` (498 L), `root.rs` (664 L), `signature.rs` (297 L), `query.rs` (160 L), `dxgi.rs` (398 L).
- **Característica crítica:** O console usa memória unificada com endereços GPU = CPU de 40 bits (`[4 GiB, 2^37)`). Isso exige `upload.rs` (alocação em janela baixa via `VirtualAlloc2`) e `memory.rs` (diretório de páginas 64 KiB por endereço).

#### B. Gerenciamento de Memória, Residência e Alocação
- **`resource.rs` (7.461 L):** Heaps e recursos (committed/placed/at-address), twins de texturas, `VICTORY_MAX_TEX_DIM` (Smart Mip Cap ao vivo no F1), `room_line` (`80%`), `slot_evict` (`74%/66%`).
- **`shadow.rs` (10.008 L):** Espelhamento CPU↔GPU de buffers do título, `card_buffers` (teto 18% VRAM em `<= 12 GiB`), `window_mapped_for()` usando `D3D12_HEAP_TYPE_GPU_UPLOAD` (`VICTORY_WINDOWS_BAR_MB`).
- **`pool.rs` (2.191 L):** Alocador por slabs de `32 MiB` (`v2.10.0+`), `fullest_first`, `VICTORY_SPARE_SCALE`.
- **`alias_rt.rs` (1.146 L):** `CreateReservedResource` + chunks 16 MiB Tier-2 para aliasing de Render Targets (desligado por padrão devido a artefatos DCC sem `DiscardResource`).
- **`residency.rs` (480 L) + `memguard.rs` + `procmem.rs` + `xuma_bridge.rs` (484 L):** Monitoramento de RAM/Commit/Pagefile (`GlobalMemoryStatusEx`) e telemetria DXGI via `xuma.dll`.
- **Achado crítico:** Hoje existem **5 políticas de orçamento descoordenadas** (`shadow::card_limits`, `shadow::window_mapped_for`, `resource::room_line`, `resource::slot_evict`, `pool::room`) disputando a mesma VRAM local.

#### C. Upload, Download, Staging, Detiling e Streaming de Texturas
- **`texture.rs` (3.949 L) + `texture/ahead.rs` (480 L):** Detecta páginas modificadas via `watch.rs` (`MEM_WRITE_WATCH`, 7.031 L) ou hash `blake3`; faz detiling em CPU (`victory_formats::texture::Layout::detile`) para um staging buffer e grava `CopyTextureRegion`.
- **`gpudetile.rs` (714 L):** Compute shader HLSL que executa o detiling na GPU no *prelude* da command list (`VICTORY_GPU_DETILE`, OFF por padrão).
- **`host/send.rs` (707 L):** Copia deltas por submissão (`VICTORY_SEND_OWN`), coalescing de ranges `<= 256 B` via compute shader `SCATTER`, suporte parcial a `GPU_UPLOAD` (`VICTORY_SEND_BAR`).
- **`host/upq.rs` (330 L):** Fila `D3D12_COMMAND_LIST_TYPE_COPY` assíncrona com handoff por fence para a fila `DIRECT` (`VICTORY_UPLOAD_QUEUE`, OFF por padrão).
- **`texback.rs` (1.043 L) + `land.rs` (736 L):** Readback GPU→CPU (ex.: mapas de altura/deslocamento do oceano) usando pool de `D3D12_HEAP_TYPE_READBACK` persistentemente mapeado e re-tiling para memória do título.

#### D. Filas, Sincronização, Fences e Descritores
- **`queue/behind.rs` (1.405 L) + `list/thin.rs` (1.536 L):** Tradução paralela de command lists e submissão assíncrona em thread dedicada.
- **`descriptor.rs` (3.486 L) + `descriptor/host.rs` (10.773 L) + `descriptor/slots.rs` (1.103 L):** Traduz descritores RDNA 2 (32 B views / 16 B samplers) para heaps shader-visible D3D12. Contém a fila `TextureQueue` (ponto quente de contenção de lock, já instrumentado em `LOCK_WAITS` e `QUEUE_LOCK`).
- **`pipeline.rs` + `pipeline/host.rs` + `shader_cache.rs`:** Compilação de PSOs, cache em disco e tradução de shaders.
- **`streamline.rs` (3.797 L):** Integração manual com NVIDIA Streamline (DLSS SR + DLSS Frame Generation + Reflex) e FSR (`streamline/fsr.rs`).

### 2.3 Componentes Reaproveitáveis Independentemente do Backend
1. **100% Backend-Agnostic (já prontos para reuso conceitual/modular):**
   - `xuma/src/memory/tlsf_allocator.cpp` (TLSF O(1) puro, MIT)
   - `xuma/src/core/xuma_profiler.cpp` (telemetria JSON/CSV/Perfetto, MIT)
   - `victory-formats` (layouts de textura, decodificadores BC/XMA)
   - `victory-pipeline` (cache de disco endereçado por conteúdo `blake3`)
   - `victory-shader` frontend (`gfx10/`, `dxbc.rs`, `dxil.rs`, `ir.rs`, `structure.rs`, `fold.rs`) — o IR interno pode alimentar **dois emissores**: DXIL (D3D12) e **SPIR-V (Vulkan)**!
   - `xamc.rs` (política de orçamento, classificação multi-fator `HOT/DYNAMIC/COLD`, máquina de estados de transferência — sem nenhuma chamada D3D12!).
2. **Requerem Abstração via HAL (`XumaBackend`):**
   - `host.rs`, `pool.rs`, `shadow.rs`, `texture.rs`, `descriptor/host.rs`, `pipeline/host.rs`, `host/upq.rs`, `gpudetile.rs`, `texback.rs`, `alias_rt.rs`, `streamline.rs`.

### 2.4 Gargalos Reais Medidos (`v2.11.0` na RTX 4060 Ti 8 GB)

| Dimensão | Dado Medido Real (`v2.11.0`) | Causa Raiz Arquitetural |
| :--- | :--- | :--- |
| **Pressão de VRAM / Paging** | `6,18–6,48 GB` VRAM local + `6,18–6,47 GB` Shared RAM (`12,66 GB` total) sobre orçamento DXGI de `6,78–6,89 GB` | 5 políticas desconectadas + `1,57 GB` de blocos livres fragmentados + `4,45 GB` de `host copies` + texturas sem streaming de mipmaps sob demanda |
| **Latência de GPU Distribuída** | `54,2 ms` em `1.189` pipelines; **`31,5 ms` (`58%`)** espalhados em `1.149` pipelines pequenos | Paginação WDDM / leituras de Shared RAM via PCIe quando o working set excede `6,8 GB` |
| **CPU Submission / Refresh** | `queue::behind` ~`38–39 ms` preparando + `9,0–12,6 ms` em refreshes + `~18,5 ms` bloqueado no `Present()` | 18.931 ranges/frame (`23,1 MB/frame`), `7.487` compares na GPU, detiling em CPU e fila `COPY` desligada |
| **Readback & Waits** | `144` peças trazidas de volta (`8,7 MB`), `7,7` waits extras = `2,7 ms/frame` | Sincronização fina entre `shadow`/readback e fila `DIRECT` |
| **Duplicação de Memória** | RAM do processo ~`27,4 GB` | Memória do título + staging buffers + shadow copies + blocos livres não compactados |

---

## 3. FASE 2 — Arquitetura do XUMA Core (Independente de API)

O **XUMA Core** é projetado como um conjunto de módulos limpos (em Rust ou C++20 + Rust workspace unificado `xuma-engine/`), **sem nenhuma dependência de `windows::Win32::Graphics::Direct3D12` nem `ash`/`vulkan`**.

```mermaid
flowchart TB
    subgraph FRONT["Camadas Superiores"]
        LAUNCHER["XUMA Launcher (UI + Auto-Selector + Benchmark DB)"]
        APP["Front-end de Compatibilidade / Engine Host<br/>(D3D12.X Translator ou Aplicações Nativas XUMA)"]
    end

    subgraph CORE["XUMA CORE (100% Independente de API Gráfica)"]
        HW["xuma-hw<br/>HardwareProfile + Capability Matrix"]
        MEM["xuma-mem (XUMA Memory Intelligence)<br/>BudgetGovernor · TierClassifier (HOT/DYN/COLD)<br/>TLSF Sub-Allocator · Smart Evictor"]
        STR["xuma-stream<br/>Texture & Mipmap Streamer<br/>SSD Preprocessed Cache (L3) · RAM Cache (L2)<br/>Dirty-Range Tracker · Detile Scheduler"]
        SCHED["xuma-sched<br/>Command Graph · Async Upload Queue<br/>Timeline Sync · Descriptor Broker"]
        TEL["xuma-telemetry<br/>[XUMA-UMA] Live Metrics · Frame Time / 1% Lows<br/>JSON / CSV / Perfetto Export"]
    end

    subgraph HAL["XUMA HAL (Traits / Interface Estável)"]
        TRAIT["GfxDevice · GfxMemory · GfxQueue · GfxCommandEncoder<br/>GfxBuffer · GfxImage · GfxPipeline · GfxSync · GfxSwapchain"]
    end

    subgraph BACKENDS["Backends Independentes"]
        D3D["xuma-backend-d3d12<br/>D3D12 + DXGI + ReBAR GPU_UPLOAD<br/>Copy Queue + Streamline DLSS/FG"]
        VK["xuma-backend-vulkan<br/>Vulkan 1.3 + VMA/TLSF + Timeline Semaphores<br/>Dynamic Rendering + Sparse + Async Transfer"]
    end

    LAUNCHER --> HW
    APP --> CORE
    CORE --> TRAIT
    TRAIT --> D3D
    TRAIT --> VK
```

### Contratos da HAL (`xuma-hal`)
Todos os recursos no Core usam **handles opacos geracionais (`BufferId`, `ImageId`, `HeapId`, `FenceId`, `PipelineId`)** — nunca ponteiros COM ou handles Vulkan:

| Interface HAL | Responsabilidade | Mapeamento D3D12 | Mapeamento Vulkan |
| :--- | :--- | :--- | :--- |
| `GfxDevice` | Criação de recursos, capacidades, orçamento vivo | `ID3D12Device` + `IDXGIAdapter3` | `VkDevice` + `VkPhysicalDevice` + `VK_EXT_memory_budget` |
| `GfxMemory` | Alocação em tiers (`LocalVram`, `UploadReBar`, `HostStaging`, `Readback`), `MakeResident`/`Evict` | `CreateHeap` / `CreateCommittedResource` / `D3D12_HEAP_TYPE_GPU_UPLOAD` | `vkAllocateMemory` (`DEVICE_LOCAL`, `DEVICE_LOCAL \| HOST_VISIBLE`, `HOST_CACHED`) |
| `GfxQueue` | Filas `Graphics`, `Compute`, `Transfer` | `DIRECT`, `COMPUTE`, `COPY` queues | Graphics, Async Compute, Dedicated DMA Transfer queues |
| `GfxSync` | Timeline monotonically-increasing fences/semaphores | `ID3D12Fence` | `VK_KHR_timeline_semaphore` (Core Vulkan 1.2+) |
| `GfxCommandEncoder` | Barriers, CopyBuffer/Texture, Dispatch, Draw | `ID3D12GraphicsCommandList` | `VkCommandBuffer` (`VK_KHR_synchronization2`) |
| `GfxDescriptorBroker` | Binding / Bindless descriptor tables | Descriptor Heaps (`CBV_SRV_UAV`, `SAMPLER`) | `VK_EXT_descriptor_indexing` / `VK_EXT_descriptor_buffer` |
| `GfxSparseMemory` | Mapeamento de tiles 64 KiB sob demanda | `CreateReservedResource` + `UpdateTileMappings` | `VK_IMAGE_CREATE_SPARSE_BINDING_BIT` + `vkQueueBindSparse` |

---

## 4. FASE 3 — Backends Independentes

### 4.1 XUMA D3D12 Backend (`xuma-backend-d3d12`)
- **Princípio:** Zero regressão sobre a `v2.11.0`.
- Encapsula gradualmente os subsistemas validados (`host.rs`, `pool.rs`, `host/upq.rs`, `host/send.rs`, `gpudetile.rs`, `streamline.rs`) atrás das traits da `xuma-hal`.
- Mantém 100% da compatibilidade com:
  - `D3D12_HEAP_TYPE_GPU_UPLOAD` (ReBAR) controlado pelo `BudgetGovernor` do Core.
  - `D3D12_COMMAND_LIST_TYPE_COPY` assíncrono (`upq.rs`).
  - NVIDIA Streamline (DLSS SR + DLSS Frame Gen + Reflex) e FSR.

### 4.2 XUMA Vulkan Backend (`xuma-backend-vulkan`)
Implementação progressiva em 5 degraus validados por testes unitários e benchmarks:

1. **Degrau V1 — Bootstrap & Memória:** `VkInstance`, `VkPhysicalDevice`, `VkDevice` (Vulkan 1.3 core), descoberta de filas (Graphics + Dedicated Transfer + Async Compute), alocador integrado ao TLSF do XUMA Core respeitando `VK_EXT_memory_budget` e heaps `DEVICE_LOCAL | HOST_VISIBLE` (ReBAR).
2. **Degrau V2 — Sincronização & Transferências Assíncronas:** `VK_KHR_timeline_semaphore`, `VK_KHR_synchronization2` (barriers unificadas), ring de `VkCommandBuffer` na fila DMA dedicada, upload/readback de buffers e imagens 2D/3D com dirty ranges.
3. **Degrau V3 — Compute & GPU Detiling:** Pipeline compute Vulkan + shader SPIR-V equivalente byte-a-byte ao `gpudetile.rs` (validado contra CPU detile no mesmo teste de regressão).
4. **Degrau V4 — Descritores & Pipelines Gráficos:** `VK_KHR_dynamic_rendering` (elimina `VkRenderPass` combinatório), `VK_EXT_descriptor_indexing` / `VK_EXT_descriptor_buffer` (mapeamento direto para heaps bindless do console), `VkPipelineCache` persistente em SSD + `VK_EXT_graphics_pipeline_library` (redução de stutter de compilação).
5. **Degrau V5 — Memória Esparsa & Tradução de Shaders:** `sparseBinding` / `sparseResidencyImage2D` para mipmap streaming sem realocar imagens inteiras, e emissor **SPIR-V** a partir do IR de shaders (`ir.rs` → SPIR-V) ou tradução controlada DXIL → SPIR-V (ex.: via DXIL-to-SPIRV validado) somente após benchmarks comprovarem viabilidade.

> **Política de Engenharia:** O Vulkan Backend **não** é assumido como mais rápido que o D3D12. Cada degrau será medido contra o D3D12 nas mesmas cenas e hardware.

---

## 5. FASES 4 e 5 — Hardware Detection & Auto Backend Selection

### 5.1 Hardware Detection (`xuma-hw`)
Antes da inicialização gráfica, o módulo `xuma-hw` coleta um **`HardwareProfile`** estruturado (serializado em JSON para o Launcher e logs `[XUMA-HW]`):

- **GPU:** Vendor ID, Device ID, nome, versão de driver, VRAM dedicada, memória compartilhada, arquitetura UMA vs discreta.
- **CPU & RAM:** Modelo, núcleos físicos/lógicos (P-cores/E-cores), RAM física total/disponível, commit livre / Pagefile.
- **Capacidades D3D12:** Feature Level, `OPTIONS16::GPUUploadHeapSupported` (ReBAR real), Tiled Resources Tier (1–4), Mesh Shaders, Raytracing Tier, suporte a Streamline DLSS/FG.
- **Capacidades Vulkan:** Versão API (`1.2`/`1.3`/`1.4`), `VK_EXT_memory_budget`, `VK_KHR_timeline_semaphore`, `VK_KHR_synchronization2`, `VK_KHR_dynamic_rendering`, `VK_EXT_descriptor_buffer`, `VK_EXT_graphics_pipeline_library`, `sparseResidency`, tamanho do heap `DEVICE_LOCAL | HOST_VISIBLE` (ReBAR no Vulkan), número de filas DMA dedicadas.
- **Armazenamento:** Detecção NVMe/SSD vs HDD para dimensionar o cache L3 de texturas pré-processadas.

### 5.2 Auto Backend Selection (Launcher + Core)
O Launcher (`GTA6-XUMA.exe`) passará a oferecer o seletor de backend:
- **`AUTO`** (padrão)
- **`D3D12`**
- **`VULKAN`**
- **`CUSTOM`** (flags avançadas por subsistema: Copy Queue, GPU Detile, Sparse Mips, ReBAR cap)

**Algoritmo do Modo `AUTO` (nunca baseado apenas no fabricante da GPU):**
1. **Filtro de Compatibilidade:** verifica driver, extensões obrigatórias do backend e requisitos ativos do usuário (ex.: se DLSS Frame Generation D3D12 estiver ligado e o backend Vulkan ainda não tiver equivalência validada, pontua/restringe conforme compatibilidade real).
2. **Consulta ao Banco Local de Benchmarks (`xuma-bench-cache.json`):** indexado por `(GPU_ID, Driver_Version, Engine_Version)`.
3. **Micro-Benchmark Rápido (quando não há registro válido para o hardware/driver atual):** executa um teste sintético de ~3 segundos (upload PCIe + GPU detile + dispatch de 500 pipelines + readback) em D3D12 e Vulkan, medindo frametime médio, p99 e tempo de upload.
4. **Decisão Ponderada & Registro:** escolhe o backend com melhor **frametime p99 / estabilidade** (não apenas FPS de pico), grava o motivo exato em log (`[XUMA-AUTO] selected=D3D12 reason="p99=11.4ms vs Vulkan 12.1ms; ReBAR+DLSS_FG active"`) e permite override manual a qualquer momento.

---

## 6. FASE 6 — XUMA Memory Intelligence

Evolução do desenho do **XAMC** para uma hierarquia de 3 níveis governada por um único controlador no `xuma-mem` + `xuma-stream`:

```mermaid
flowchart LR
    L3["L3: SSD Preprocessed Texture Cache<br/>(Texturas já detiled / mips prontos, indexados por hash blake3)"] <-->|"Async I/O"| L2["L2: RAM Staging & Cold Cache<br/>(Bounded pelo Commit livre + Pagefile Advisor)"]
    L2 <-->|"Async Copy Queue / ReBAR GPU_UPLOAD<br/>(Dirty Ranges 64B / Coalesced)"| L1["L1: Local VRAM (DXGI / VK_EXT_memory_budget)<br/>(HOT Pinned + Active Mips + TLSF Pools)"]
```

### Pilares Técnicos
1. **Orçamento Único Dinâmico:** elimina as 5 políticas conflitantes atuais. Consulta `QueryVideoMemoryInfo` (D3D12) ou `VK_EXT_memory_budget` (Vulkan), reserva margem explícita para o SO (`max(512 MiB, 10%)`), e aplica histerese *Schmitt-Trigger* (`Soft 80–86%` / `Hard 88–93%`).
2. **Classificação Multi-Fator (`HOT` / `DYNAMIC` / `COLD`):** combina frequência EMA, recência (idade em frames), taxa de modificação CPU, flag `gpu_written` (bloqueia `GPU_UPLOAD` para evitar leitura WC no PCIe), tamanho e `in_flight_fence`.
3. **Cache L3 em SSD (Texturas Pré-Processadas):** evita repetir CPU detiling de texturas estáticas grandes entre sessões e durante re-streamings após evicção — lê diretamente em formato linear/BC pronto para cópia assíncrona.
4. **Mipmap Streaming Sob Demanda (Sem Degradação Indiscriminada):** mantém mips de baixa/média resolução residentes para texturas distantes e promove mips altos apenas para texturas efetivamente amostradas no frustum, liberando VRAM local sem forçar um cap global destrutivo.
5. **GPU Detiling + Async Copy Queue:** transfere o custo de detiling da thread de submissão CPU para compute shader na GPU + fila de cópia assíncrona sincronizada por timeline fence.
6. **Redução de Duplicação de Buffers:** unifica pools de staging/readback e aplica deduplicação por dirty-ranges (`64 B` / páginas `MEM_WRITE_WATCH`) para evitar cópias redundantes.

---

## 7. FASE 7 — Sistema de Benchmark e Validação

Harness automatizado (`xuma-bench`) executável via CLI ou botão no Launcher, salvando relatórios estruturados (`JSON` + `CSV` + resumo comparativo):

| Métrica | Origem da Medição | Objetivo |
| :--- | :--- | :--- |
| **CPU Submission Time** | Timestamps antes/depois de gravação e submit | Medir redução de overhead na `queue::behind` |
| **GPU Execution Time** | Timestamp queries nativas (D3D12 / Vulkan) | Comparar eficiência real de execução GPU |
| **Frame Time (Média, p95, p99, 1% Lows)** | Janela deslizante no Present | Medir fluidez real e eliminação de stuttering |
| **Stuttering Events** | Contagem de frames `> 2x` mediana ou `> 33 ms` | Detectar picos de compilação de PSO ou paging |
| **Upload Time & PCIe Bytes/Frame** | Contadores do `TransferManager` | Medir economia de banda PCIe e dirty-range hits |
| **Pico de VRAM Local & Shared RAM** | `QueryVideoMemoryInfo` / `VK_EXT_memory_budget` | Validar eliminação de spill para Shared RAM |
| **RAM do Processo (Commit)** | `GlobalMemoryStatusEx` / `GetProcessMemoryInfo` | Validar redução dos `27,4 GB` atuais |
| **Detiling Time & Cache Hit Rate (L2/L3)** | Contadores de `xuma-stream` | Quantificar ganho do GPU detile e cache SSD |

---

## 8. Plano de Migração Incremental (Sem Big-Bang)

Cada etapa é entregue em branch/commits pequenos, com testes automatizados obrigatórios e preservação integral da `v2.11.0`:

| Marco | Escopo | Critério de Aceite |
| :--- | :--- | :--- |
| **M0 — Recuperação & Baseline** | Restaurar o estado limpo da `v2.11.0` (desfazendo alterações acidentais de sessões anteriores) e criar branch `arch/xuma-engine`. | Build `v2.11.0` compila e `GTA6-XUMA.exe` (Launcher) + `victory-xuma.exe` rodam exatamente como na `v2.11.0`. |
| **M1 — Workspace `xuma-engine` & `xuma-core`** | Criar workspace Rust independente (`xuma-core`, `xuma-hal`, `xuma-hw`, `xuma-mem`, `xuma-telemetry`) sem nenhuma dependência de `victory-*`. | `cargo test --workspace --release` passa 100%; `xuma-hw` gera `HardwareProfile` completo (D3D12 + Vulkan + ReBAR). |
| **M2 — `xuma-mem` + `xuma-backend-d3d12` (Bridge)** | Conectar o `BudgetGovernor` e classificador `HOT/DYNAMIC/COLD` do `xuma-core` ao caminho D3D12 atual (com modo `COMPATIBILITY` preservando 100% da `v2.11.0`). | Testes unitários + telemetria `[XUMA-UMA]` ativa + zero regressão visual ou de FPS na cena de referência. |
| **M3 — `xuma-stream` (Async Copy + GPU Detile + L2/L3 Cache)** | Ativar Transfer Manager com Copy Queue, GPU detile opt-in e cache L3 em SSD para texturas estáticas. | Benchmark comparativo `v2.11.0` vs `M3` mostrando tempo de upload, detiling, VRAM e frametime p99. |
| **M4 — `xuma-backend-vulkan` (Core + Compute + Transfer)** | Implementar Vulkan 1.3 bootstrap, alocador TLSF + `VK_EXT_memory_budget`, Timeline Semaphores, Async Transfer e GPU Detile em SPIR-V. | Suíte de testes Vulkan executando em hardware real (RTX 4060 Ti) com validação byte-a-byte contra D3D12. |
| **M5 — `xuma-backend-vulkan` (Rendering + Shaders)** | Implementar Dynamic Rendering, Bindless Descriptors, Pipeline Cache e ponte de shaders IR → SPIR-V. | Renderização de cenas de teste e benchmark A/B completo D3D12 vs Vulkan. |
| **M6 — Launcher Auto Backend & Benchmark UI** | Integrar `AUTO / D3D12 / VULKAN / CUSTOM`, visualização do `HardwareProfile` e micro-benchmark no `GTA6-XUMA.exe`. | Seleção automática funcional com registro de decisão e override manual preservado. |
| **M7 — Desacoplamento Final do Victory** | Isolar completamente o núcleo `xuma-engine` (compilável e executável de forma autônoma) mantendo apenas a camada de compatibilidade de título como plugin/front-end opcional. | `xuma-engine` compila, testa e roda benchmarks independentemente de qualquer crate `victory-*`. |
