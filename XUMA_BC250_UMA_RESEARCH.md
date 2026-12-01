# XUMA — Deep Research: AMD BC-250 / PS5 UMA Architecture vs. NVIDIA RTX 4060 Ti 8 GB

> **Tipo de Documento:** Pesquisa Técnica e Engenharia Reversa (Fase Analítica — **Zero alterações de código**)  
> **Hardware Alvo do XUMA:** NVIDIA GeForce RTX 4060 Ti 8 GB (Resizable BAR ON) · Intel Core i5-13600KF · 32 GB DDR5 · SSD NVMe · Windows 11 (D3D12 + Vulkan)  
> **Hardware Estudado:** AMD BC-250 (`Cyan Skillfish` / `gfx1013` / PCI `1002:13fe`, variante recortada da APU Oberon do PS5) + stack Linux (`AMDGPU` + `TTM` + `GPUVM` + `Mesa/RADV` + `AMDVLK/PAL`)  
> **Regra Epistêmica:** Todas as afirmações neste documento distinguem explicitamente **Fatos Comprovados** (extraídos diretamente dos repositórios, código-fonte e documentações estudados) de **Hipóteses a Validar por Benchmark** (adaptações propostas para `xuma-engine`).

---

## Sumário Executivo

A **AMD BC-250** é uma placa de computação/mineração equipada com uma APU variante do PlayStation 5 (`Oberon` / `Cyan Skillfish` / `gfx1013`), rodando em **16 GB GDDR6 unificados (256-bit, ~448 GB/s)** compartilhados fisicamente entre CPU Zen 2 e GPU RDNA 1.5/2. Ao contrário do marketing superficial de "memória mágica sem barreiras", a engenharia reversa do stack Linux real (**kernel `amdgpu` + `TTM` + `GPUVM` + `Mesa RADV` + `AMDVLK/PAL`**) mostra que o sistema **ainda precisa particionar, mapear e sincronizar** a mesma RAM física como se fossem pools distintos (`VRAM` + `GTT`), justamente porque APIs de PC e registradores de hardware assumem modelos separados.

O principal aprendizado para o **XUMA** não é tentar "emular GDDR6 unificada por software" (fisicamente impossível em um barramento PCIe discreto), e sim importar os **cinco mecanismos de software** que fazem a arquitetura UMA/APU + GPU moderna funcionar sem desperdício de memória nem stalls:

1. **Colocação dupla / spillover controlada (`AMDGPU_GEM_DOMAIN_VRAM | AMDGPU_GEM_DOMAIN_GTT` e `TTM_PL_FLAG_FALLBACK`)**: diferenciar explicitamente recursos críticos (`Render Targets` e buffers *device-only*) de recursos que podem degradar ou permanecer em memória compartilhada sem thrashing.
2. **Orçamento unificado + proteção explícita da janela de scanout**: na BC-250, desabilitar scatter-gather display (`sg_display=0`) causa crash fatal `-ENOMEM` (`Failed to pin framebuffer`) se alocações de aplicação invadirem o carve-out necessário ao compositor; na **RTX 4060 Ti 8 GB**, o mesmo fenômeno aparece como paginação silenciosa WDDM ou falha de alocação quando `GPU_UPLOAD` / ReBAR e texturas disputam os ~6,8–7,3 GB úteis com Render Targets e DWM.
3. **Semântica explícita de objetos descartáveis e sempre-válidos (`VM_ALWAYS_VALID`, `DISCARDABLE`, `EXPLICIT_SYNC`)**: eliminar overhead de validação por draw/submit em recursos privados do processo e permitir evicção sem copy-back em caches transitórios.
4. **Atualização assíncrona de tabelas de páginas esparsas (`vkQueueBindSparse` com timeline semaphores, separado da fila gráfica)**: substituir bindings síncronos bloqueantes (`device_wait_idle`) por uma pipeline de residência de mip-tiles de 64 KiB com `mip_tail` sempre residente.
5. **Barreiras com separação estrita de *Visibility* vs. *Availability* + filas dedicadas (`SDMA`/Copy Queue + Async Compute)**: minimizar flushes globais L2 e esconder latência de transferência/detiling sobrepondo DMA com renderização.

---

## Fontes Primárias Examinadas

| Fonte | Artefatos e Caminhos Verificados | Escopo Extraído |
|---|---|---|
| **1. `mothenjoyer69/bc250-documentation`** | `README.md`, `hardware.md`, `BC250-mesa.patch` | Hardware da placa (ASRock/AMD BC-250, codinome `Ariel` / `cyan-skillfish`), pinagem SPI/PMIC/NCT6686, M.2 PCIe 2.0 x2, patch `AMDGPU_NAVI10_RANGE` (`src/amd/addrlib/src/amdgpu_asic_addr.h`), parâmetros `ttm.pages_limit` |
| **2. `elektricM/amd-bc250-docs`** | `docs/hardware/specifications.md`, `docs/bios/vram.md`, `docs/drivers/radv.md`, `docs/linux/kernel.md`, `docs/troubleshooting/performance.md` | Especificações GDDR6, split CMOS via `bc250memcfg` (`0x72`/`0x73`, `0x90–0xAB`), teto dinâmico de GTT (50% RAM), falha de pinagem de framebuffer (`sg_display=0`), conflito ZRAM vs zswap, `RADV_DEBUG=nohiz/nocompute`, `radv_enable_unified_heap_on_apu` |
| **3. `GonzaloLombardi/bc250-hub`** | `README.md` | Device ID `1002:13fe`, estrutura de 4 shader arrays × 5 WGPs (40 CUs totais vs 24 ativos em stock), registradores `CC_GC_SHADER_ARRAY_CONFIG` (`0xfff80000` → `0xffe00000`) / `SPI_PG_ENABLE_STATIC_WGP_MASK` / `RLC_PG_ALWAYS_ON_WGP_MASK`, governor SMU e testes de subvoltagem silenciosa |
| **4. `gitlab.freedesktop.org/mesa/mesa` (RADV)** | `src/amd/vulkan/radv_physical_device.c`, `winsys/amdgpu/radv_amdgpu_bo.c`, `radv_queue.c`, `radv_cmd_buffer.c`, `radv_descriptor_set.c` | Montagem de heaps (`RADV_HEAP_VRAM`, `RADV_HEAP_GTT`, `RADV_HEAP_VRAM_VIS`), `enable_unified_heap_on_apu`, heurística 2/3 VRAM + 1/3 GTT, `ws->gtt_spill`, `AMDGPU_GEM_CREATE_VM_ALWAYS_VALID`, bind sparse (`radv_amdgpu_winsys_bo_virtual_bind`), `radv_stage_flush`, `radv_src_access_flush`, `radv_dst_access_flush` |
| **5. `docs.kernel.org/gpu/amdgpu/` & Linux `drivers/gpu/drm/amd/amdgpu/`** | `Documentation/gpu/amdgpu/driver-core.rst`, `driver-misc.rst`, `include/uapi/drm/amdgpu_drm.h`, `amdgpu_vm.c`, `amdgpu_object.c`, `amdgpu_ttm.c`, `amdgpu_device.c`, `amdgpu_cs.c`, `amdgpu_sdma.c` | Blocos IP (`GMC`/UMC+Hubs, `SDMA`, `GC`, `IH`, `PSP`, `SMU`, `DCN`), Pipes/Queues/HQD/MQD, GPUVM (VMIDs 0–15, tabelas multinível, PRT), `amdgpu_bo_placement_from_domain` (`AMD_IS_APU`), `amdgpu_bo_move` (zero-copy `SYSTEM↔TT` vs `amdgpu_copy_buffer`), `amdgpu_device_resize_fb_bar`, `drm_syncobj` / `dma_fence_chain` |
| **6. `GPUOpen-Drivers/AMDVLK` (`xgl` + `pal`)** | `xgl/icd/api/vk_memory.cpp`, `vk_physical_device.cpp`, `pal/src/core/os/amdgpu/amdgpuGpuMemory.cpp` | `Memory::Create`, orçamento `overrideHeapChoiceToLocal` (`IsOverrideHeapChoiceToLocalWithinBudget`), `gl2Uncached` / `GpuMemMallPolicy::Never`, mapeamento PAL de `GpuHeapInvisible` / `GpuHeapLocal` / `GpuHeapGartUswc` / `GpuHeapGartCacheable` para `AMDGPU_GEM_DOMAIN_*` + ReBAR |
| **Referência Local XUMA** | `XUMA_ENGINE_ARCHITECTURE.md`, `xuma-engine/crates/{xuma-mem,xuma-stream,xuma-backend-vulkan}` | Arquitetura atual `BudgetGovernor`, `ResourceClassifier`, `SsdTextureCache`, `sparse.rs`, `VulkanDevice` |

---

## Etapa 1 — Arquitetura de Memória: AMD BC-250 (UMA Real) vs. PC Discreto (RTX 4060 Ti 8 GB)

### 1.1 Fatos Comprovados sobre o Hardware da AMD BC-250

Segundo `amd-bc250-docs/docs/hardware/specifications.md`, `bc250-documentation/README.md` e `bc250-hub/README.md`:

- **SoC / Codinome:** APU AMD variante de mineração derivada do SoC do PlayStation 5 (`Oberon` / `Ariel` / `Cyan Skillfish`, arquitetura GPU `gfx1013`, PCI ID `1002:13fe`).
- **CPU:** Zen 2 x86-64 com **6 núcleos / 12 threads ativos em stock** de 8 físicos (desbloqueáveis para 8c/16t em runtime via SMU alterando a máscara de cores `0x77` → `0xFF`), clock ~3,5 GHz, **8 MB de cache L3** (reportado em duas fatias de 4 MB), AVX2 presente mas **caminho FPU de 256-bit cortado pela metade** em throughput comparado a Zen 2 desktop.
- **GPU:** RDNA 1.5/2 (`gfx1013`) com **24 CUs ativos em stock** de **40 CUs físicos** (4 Shader Arrays × 5 WGPs × 2 CUs = 40 CUs; os 16 colhidos podem ser reativados por escrita em registradores MMIO caso saudáveis). Suporte a hardware Ray Tracing, Shader Model / Vulkan 1.4 via RADV, **sem VCN funcional** (firmware bloqueado pela Sony).
- **Barramento de Memória Unificada:** **16 GB GDDR6 a 14 Gbps**, barramento de **256-bit**, largura de banda agregada teórica de **~448 GB/s**, acessada fisicamente pelos Unified Memory Controllers (**UMCs**) conectados aos hubs internos (`GCHUB`, `DCHUB`, `MMHUB`) e ao complexo CPU no mesmo die.
- **Armazenamento e I/O:** 1× slot M.2 2280 limitado a **PCIe 2.0 x2 (~1 GB/s max)** ou SATA III (~550 MB/s), DisplayPort 1.4.
- **Limitações de Silicon / Firmware:** IOMMU quebrado (deve ficar desligado no BIOS para evitar tela preta/crashes) e fila compute-only instável no hardware (desabilitada por padrão no Mesa 25.1+ via MR 33116).

> **Alerta de Arquitetura (Regra de Segurança):** A **BC-250 (PS5 cut-down)** e o **Xbox Series X** **NÃO** possuem arquitetura de memória idêntica. Embora ambos usem SoC AMD Zen 2 + RDNA 2 com 16 GB GDDR6, na BC-250 os 16 GB estão em um **barramento simétrico de 256-bit (~448 GB/s)** particionado via BIOS/CMOS em `VRAM Carve-out` + `System RAM/GTT`; já no **Xbox Series X**, a arquitetura utiliza um barramento assimétrico de **320-bit** dividido em hardware em **10 GB @ 560 GB/s** (pool de alta banda voltado à GPU) + **6 GB @ 336 GB/s** (pool compartilhado CPU/OS/jogos, sendo parte dedicada ao sistema operacional).

### 1.2 Diagrama Comparativo da Arquitetura de Memória

```mermaid
flowchart TB
    subgraph BC250["AMD BC-250 / PS5 SoC (UMA Real GDDR6 - Sem Barramento PCIe CPU<->GPU)"]
        direction TB
        CPU_BC["6/8 Cores Zen 2 + 2x4MB L3"]
        GPU_BC["24/40 CUs RDNA 1.5/2 (gfx1013)<br/>L0 / L1 / L2 + GCHUB + SDMA"]
        DCN_BC["DCN Display (DCHUB)<br/>Exige Carve-out VRAM Pinado (sg_display=0)"]
        UMC["Controlador Unificado de Memória (UMCs) + Coerência de Hubs"]
        GDDR6_UMA["16 GB GDDR6 Unificada (256-bit, ~448 GB/s)<br/>Partição Lógica CMOS: Carve-out VRAM (ex: 512MB..8GB) + RAM/GTT Linux"]
        NVME_BC["M.2 NVMe (PCIe 2.0 x2, ~1 GB/s)"]

        CPU_BC <--> UMC
        GPU_BC <--> UMC
        DCN_BC <--> UMC
        UMC <--> GDDR6_UMA
        NVME_BC -->|"DMA via Root Complex"| GDDR6_UMA
    end

    subgraph PC4060["PC Discreto: i5-13600KF + RTX 4060 Ti 8 GB (Memória Desacoplada por PCIe)"]
        direction TB
        CPU_PC["Intel i5-13600KF + Caches L1/L2/L3"]
        DDR5["32 GB DDR5 (Memória de Sistema / Host RAM + Shared WDDM)"]
        PCIE["Barramento PCIe 4.0 x8 (RTX 4060 Ti)<br/>Resizable BAR Habilitado (Janela CPU -> VRAM)"]
        GPU_NV["RTX 4060 Ti Ada (Copy Engines DMA + L1/L2 32MB)"]
        VRAM_NV["8 GB GDDR6 Dedicada (~288 GB/s, 128-bit)<br/>Orçamento Útil WDDM/DXGI: ~6.8-7.3 GB"]
        NVME_PC["SSD NVMe (PCIe 4.0 x4)"]

        CPU_PC <-->|"Baixa latência CPU"| DDR5
        CPU_PC <-->|"Escrita WC via ReBAR / Bloqueada para Leitura"| PCIE
        DDR5 <-->|"DMA Async Copy Engine / Paging WDDM"| PCIE
        PCIE <--> GPU_NV
        GPU_NV <--> VRAM_NV
        NVME_PC -->|"I/O Assíncrono (Staging)"| DDR5
    end
```

### 1.3 Organização, Reservas e Particionamento dos 16 GB GDDR6 na BC-250

Embora toda a placa compartilhe os mesmos chips GDDR6 físicos, **o SO Linux, o kernel e os jogos ainda esperam memória de CPU separada da VRAM** (`amd-bc250-docs/docs/bios/vram.md`). Por isso, a BC-250 implementa uma divisão em **duas camadas**:

1. **Partição Estática de Firmware (`UMA_SPECIFIED` / Extended CMOS):**
   - Configurada no BIOS (`UMA Mode = UMA_SPECIFIED`) ou gravada em tempo de execução via `bc250memcfg` nas portas de I/O **`0x72`/`0x73`** (bloco CMOS `0x90–0xAB` com checksum próprio, sobrevivendo até a reflash de BIOS).
   - Define o tamanho do **carve-out mínimo de VRAM física reservada exclusivamente para o controlador gráfico** (`256 MB`, `512 MB`, `1024 MB`, `3072 MB`, `4096 MB`, `6144 MB`, `8192 MB`, `10240 MB`, `12288 MB`; `2048 MB` falha boot no Linux).
   - No modo stock `8 GB / 8 GB`, metade da GDDR6 fica inacessível ao kernel como RAM comum (`free -h`), mesmo quando a GPU não está usando.

2. **Pool Dinâmico via GTT (`TTM pages_limit` + `amdgpu.gttsize`):**
   - Segundo `docs/bios/vram.md` e `docs/linux/kernel.md`, **todas as configurações de VRAM na BC-250 são dinâmicas na prática**: o valor do CMOS define apenas o piso (*minimum carve-out*).
   - Por padrão, o subsystem **TTM** do Linux permite alocar até **50% da RAM restante (não-carveout)** como memória gráfica dinâmica mapeada via **GTT** (`Graphics Translation Table`). Exemplo direto calculado da documentação:
     - Split `512 MB` → ~15,5 GB de RAM visível → TTM permite ~7,75 GB dinâmicos → teto total antes de OOM do driver = **`8,25 GB`**.
     - Split `6 GB` → ~10 GB de RAM visível → teto = **`11 GB`**.
     - Split `8 GB` → ~8 GB de RAM visível → teto = **`12 GB`**.
   - Esse teto é ajustado via parâmetros de kernel (`amdgpu.gttsize=14750 ttm.pages_limit=3959290 ttm.page_pool_size=3959290`), onde:
     `ttm.pages_limit = (VRAM dinâmica desejada em GB) * 1024 * 1024 / 4` (páginas de 4 KiB).

### 1.4 O Caso Crítico do Scanout (`sg_display=0`) e Conflito com ZRAM

Um **fato comprovado** crucial em `docs/bios/vram.md` (relato verificado em kernel `6.17.7-ba29`):
- Em `gfx1013` (Cyan Skillfish), o driver `amdgpu` desabilita **scatter-gather display (`sg_display=0`)** por padrão desde o Linux 6.13 porque scanout em páginas GTT dispersas nunca foi validado nessa APU.
- Consequência: **todo framebuffer de exibição (`scanout`) do compositor precisa obrigatoriamente ser pinado dentro do carve-out físico mínimo**, não podendo residir em páginas GTT dinâmicas.
- Se um jogo via Vulkan/VKD3D preencher um carve-out pequeno (ex.: `512 MB`) completamente, a próxima alocação de flip do compositor (`gamescope`) falha com:
  `amdgpu ... pin failed / Failed to pin framebuffer with error -12 (-ENOMEM)` e aborta a sessão inteira, **mesmo com gigabytes livres em GTT** e mesmo com `ttm.pages_limit` elevado.
- Além disso, o uso de **ZRAM** (swap comprimido em RAM) conflita com pools dinâmicos de 512 MB sob pressão severa, levando jogos como RDR2 e CoH3 a falharem com OOM antes do tempo — mitigado na comunidade por split fixo maior (`6 GB` garante pinagem de display segura) ou substituição de ZRAM por **zswap em LZ4**.

### 1.5 Latência, Largura de Banda e Diferenças Fundamentais vs. Memória Dedicada

| Aspecto Físico | UMA Real (BC-250 GDDR6) | Memória Dedicada Discreta (RTX 4060 Ti + DDR5 + PCIe) |
|---|---|---|
| **Largura de Banda GPU** | ~448 GB/s GDDR6 (compartilhada com CPU/Display) | ~288 GB/s GDDR6 exclusiva da GPU (128-bit + 32 MB L2 compensando em hit rate) |
| **Largura de Banda CPU→GPU / GPU→RAM** | Mesmo controlador físico (UMC) em GDDR6; CPU lê e escreve na mesma memória física sem atravessar PCIe | Limitada pelo link **PCIe 4.0 x8** (~12–14 GB/s reais sustentados por direção); leituras da GPU na DDR5 ("Shared RAM") sofrem alta latência de barramento |
| **Latência de Acesso CPU** | **Mais alta para CPU** que DDR5 dedicada: GDDR6 é otimizada para burst throughput paralelo da GPU, não para latência aleatória de CPU (compensada em parte pelos 8 MB L3) | **Muito menor para CPU** na DDR5; altíssima se a CPU tentar ler `BAR`/`GPU_UPLOAD` (memória *Write-Combined* atravessando PCIe) |
| **Custo de "Migração" `RAM ↔ GTT`** | **Zero cópia física** (basta remapear PTEs na GPUVM, como visto em `amdgpu_bo_move` com `SYSTEM ↔ TT`) | Qualquer promoção real de DDR5 (`HOST`) para GDDR6 (`DEVICE_LOCAL`) exige **DMA físico via Copy Engine** |
| **Coerência de Cache** | Páginas podem ser marcadas *snooped* (coerentes com L1/L2/L3 da CPU via tabela GPUVM) ou *unsnooped* / `USWC` | Não há coerência automática de cache L1/L2 da GPU com cache da CPU para VRAM local; depende de *flush/invalidate* explícitos em barreiras e WC writes |

---

## Etapa 2 — Kernel Driver `AMDGPU` e Gerenciamento de Recursos

### 2.1 Infraestrutura de Hardware e Blocos IP (`driver-core.rst`)

De acordo com `Documentation/gpu/amdgpu/driver-core.rst`, o driver organiza a GPU como IPs versionados conectados a controladores de memória (**UMCs**) por meio de **Memory Hubs** especializados:
- **`GMC` → `UMCs` + Hubs (`GCHUB`, `DCHUB`, `MMHUB`)**: em arquiteturas Vega/Navi+, o antigo GMC monolítico foi descentralizado. Em Navi e superiores (incluindo `gfx1013`), tanto **`GC` (Graphics & Compute)** quanto **`SDMA` (System DMA)** trafegam pelo **`GCHUB`**, enquanto **`DCN` (Display)** usa o **`DCHUB`**.
- **`SDMA` (System DMA Engine)**: motor DMA multiuso usado pelo kernel para paginação, atualização de tabelas de página da `GPUVM` e cópias de memória, além de exposto a user-mode drivers (Vulkan transfer queues).
- **`GC` + Microcontroladores (`CP`: `ME`, `PFP`, `CE`, `MEC` + `RLC`)**: executam command streams gráficos e compute.
- **`Pipes` e `Queues` (`HQD` / `MQD`)**: um `Pipe` é uma thread de hardware que só executa **uma Queue ativa por vez**, podendo chavear entre múltiplas queues mapeadas via **Memory Queue Descriptors (`MQD`)** carregados nos **Hardware Queue Descriptors (`HQD`)**, orquestrados pelo `KIQ` (em GFX10) ou `MES` (em GFX11+). Comandos pesados são colocados em memória e referenciados por **Indirect Buffers (`IB`)**.

### 2.2 Domínios de Memória e Flags de Criação (`amdgpu_drm.h`)

No UAPI do `amdgpu` (`include/uapi/drm/amdgpu_drm.h`, linhas 87–194), todo Buffer Object (`BO`) declara um bitmask de **domínios** e **flags**:

```c
#define AMDGPU_GEM_DOMAIN_CPU       0x1   // RAM do sistema não mapeada para GPU (swappable)
#define AMDGPU_GEM_DOMAIN_GTT       0x2   // RAM do sistema linearizada via GART/GPUVM para GPU
#define AMDGPU_GEM_DOMAIN_VRAM      0x4   // Memória de vídeo local (ou carve-out BIOS em APUs)
#define AMDGPU_GEM_DOMAIN_GDS       0x8   // Global Data Storage on-chip
#define AMDGPU_GEM_DOMAIN_GWS       0x10  // Global Wave Sync
#define AMDGPU_GEM_DOMAIN_OA        0x20  // Ordered Append
#define AMDGPU_GEM_DOMAIN_DOORBELL  0x40  // MMIO para sinalização de queues
```

Flags críticas de política de residência e coerência:
- `AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED` (`1<<0`) e `AMDGPU_GEM_CREATE_NO_CPU_ACCESS` (`1<<1`): distinguem VRAM visível ao host da VRAM invisível (irrelevante quando ReBAR total está ativo, pois toda VRAM se torna visível).
- `AMDGPU_GEM_CREATE_CPU_GTT_USWC` (`1<<2`): habilita atributo **Write-Combining (`USWC`)** no mapeamento CPU de páginas GTT (escrita rápida sequencial da CPU; **leitura pela CPU extremamente lenta** por bypass de cache).
- `AMDGPU_GEM_CREATE_VM_ALWAYS_VALID` (`1<<6`): garante que o BO permanece sempre válido e residente no espaço VM local daquele processo durante submissões, evitando varrer/validar o BO em cada `cs_submit` (proibido para buffers compartilhados entre processos).
- `AMDGPU_GEM_CREATE_EXPLICIT_SYNC` (`1<<7`): desliga sincronização implícita no kernel; a sincronização passa a ser 100% explícita via `drm_syncobj` / timeline semaphores.
- `AMDGPU_GEM_CREATE_DISCARDABLE` (`1<<12`): **permite que o kernel descarte o conteúdo sob pressão de memória sem precisar copiar para system RAM** (ideal para buffers transientes/scratch/cache recarregável).
- `AMDGPU_GEM_CREATE_COHERENT` (`1<<13`) / `AMDGPU_GEM_CREATE_UNCACHED` (`1<<14`): controlam o campo `MTYPE` nas PTEs da GPUVM (GFX9+) para coerência entre GPU e CPU ou bypass explícito de caches da GPU.

### 2.3 GPUVM e Tabelas de Páginas (`amdgpu_vm.c`)

Documentação comprovada em `drivers/gpu/drm/amd/amdgpu/amdgpu_vm.c` (linhas 51–90):
- A **GPUVM** provê MMU por processo via **VMIDs** (até **16 GPUVMs ativas simultaneamente** no hardware, atribuídas dinamicamente na submissão dos command buffers).
- As tabelas de páginas têm **1–2 ou 1–5 níveis** dependendo da família ASIC e cada PTE pode apontar para páginas de VRAM ou páginas de sistema mapeadas como **snooped** (coerentes com cache de CPU) ou **unsnooped** (sem snoop de CPU), além de bits RWX, criptografia (`TMZ`) e tipo de cache (`MTYPE`).
- **VMID 0** é reservado ao kernel e possui aberturas diretas (*direct VRAM aperture* e *legacy AGP aperture*) que encaminham endereços físicos sem overhead de page walk — usado por `SDMA` / TTM na gerência de memória.
- O mecanismo de **Partial Resident Textures (`PRT`)** é controlado diretamente na GPUVM via `amdgpu_vm_bo_map` / `amdgpu_vm_bo_replace_map` e `struct amdgpu_prt_cb`, permitindo endereços virtuais esparsos com retorno nulo/zero-page sem page-fault fatal.

### 2.4 Colocação APU vs. dGPU, TTM e Migração Zero-Copy (`amdgpu_object.c` & `amdgpu_ttm.c`)

Aqui está uma das diferenças mais reveladoras encontradas diretamente no código do kernel Linux:

**1) Como o AMDGPU decide `VRAM` vs `GTT` fallback (`drivers/gpu/drm/amd/amdgpu/amdgpu_object.c`, linhas 112–173):**

```c
	if (domain & AMDGPU_GEM_DOMAIN_GTT) {
		places[c].fpfn = 0;
		places[c].lpfn = 0;
		places[c].mem_type =
			abo->flags & AMDGPU_GEM_CREATE_PREEMPTIBLE ?
			AMDGPU_PL_PREEMPT : TTM_PL_TT;
		places[c].flags = 0;
		/*
		 * When GTT is just an alternative to VRAM make sure that we
		 * only use it as fallback and still try to fill up VRAM first.
		 */
		if (abo->tbo.resource && !(adev->flags & AMD_IS_APU) &&
		    domain & abo->preferred_domains & AMDGPU_GEM_DOMAIN_VRAM)
			places[c].flags |= TTM_PL_FLAG_FALLBACK;
		c++;
	}
```

**Implicação arquitetural:**
- Em uma **dGPU (`!(adev->flags & AMD_IS_APU)`)**, quando um BO aceita `VRAM | GTT`, o GTT é marcado com **`TTM_PL_FLAG_FALLBACK`** — o TTM tenta **preencher a VRAM local primeiro** e só cai para RAM (`GTT`) se não houver espaço, porque cruzar o PCIe custa caro.
- Em uma **APU (`AMD_IS_APU`, como BC-250)**, `VRAM` (carve-out) e `GTT` estão nos **mesmos chips GDDR6**: o GTT **não** é tratado com penalidade de fallback se o BO já estiver validado lá, evitando movimentos desnecessários de páginas entre duas partições da mesma memória física.

**2) Movimentação `SYSTEM <-> GTT` zero-copy vs `VRAM <-> GTT` via SDMA (`amdgpu_ttm.c`, linhas 550–605 & 2571–2622):**

```c
	if (old_mem->mem_type == TTM_PL_SYSTEM &&
	    (new_mem->mem_type == TTM_PL_TT ||
	     new_mem->mem_type == AMDGPU_PL_PREEMPT)) {
		amdgpu_bo_move_notify(bo, evict, new_mem);
		ttm_bo_move_null(bo, new_mem);
		return 0;
	}
```

- Passar um buffer de `SYSTEM` (`CPU`) para `GTT` (`TT`) no AMDGPU usa **`ttm_bo_move_null`**: apenas atualiza as entradas da tabela GART/GPUVM — **cópia física de 0 bytes**.
- Quando uma cópia real é necessária (`VRAM ↔ GTT`), `amdgpu_bo_move()` chama `amdgpu_ttm_copy_mem_to_mem()`, que despacha **`amdgpu_copy_buffer()`** diretamente no **ring `SDMA`** (`adev->mman.buffer_funcs_scheds[0]`), retornando uma `dma_fence` assíncrona.

### 2.5 Resizable BAR e Sincronização (`amdgpu_device.c` & `amdgpu_cs.c`)

- **Resizable BAR (`amdgpu_device_resize_fb_bar`, `amdgpu_device.c:1101`):** verifica suporte acima de 4 GiB (`0x100000000ull`) na ponte PCIe root e chama `pci_resize_resource()` no BAR 0 para expor **100% da VRAM** ao espaço de endereçamento da CPU (eliminando a janela fixa de 256 MB).
- **Submissão e Sincronização (`amdgpu_cs_submit`, `amdgpu_cs.c:1296`):** usa `drm_sched` + `dma_fence` + **`drm_syncobj` / `dma_fence_chain`**, suportando **timeline semaphores** nativos e gang submissions (múltiplos jobs dependentes com liderança em pipeline). Se uma janela `userptr` da CPU for invalidada pela MMU notifier entre o parse e o submit, retorna `-EAGAIN` para reconstrução atômica pelo userspace (`libdrm`).

### 2.6 Mapeamento de Equivalência: AMDGPU (Linux) ↔ Windows WDDM / NVIDIA

| Mecanismo AMDGPU (Linux) | Equivalente Real no Windows WDDM / NVIDIA (D3D12 & Vulkan) | Grau de Equivalência |
|---|---|---|
| `VRAM` vs `GTT` Domains | Memória Dedicada (`D3D12_HEAP_TYPE_DEFAULT` / `DEVICE_LOCAL`) vs Shared System Memory (`UPLOAD` / `HOST_VISIBLE`) | **Direto** (mas fisicamente separado via PCIe na dGPU) |
| `amdgpu_device_resize_fb_bar` | **Resizable BAR ativo** → `D3D12_HEAP_TYPE_GPU_UPLOAD` (`OPTIONS16::GPUUploadHeapSupported`) e heap Vulkan `DEVICE_LOCAL \| HOST_VISIBLE` | **Direto** (já verificado ativo na RTX 4060 Ti 8 GB) |
| `AMDGPU_GEM_CREATE_VM_ALWAYS_VALID` | `ID3D12Device::MakeResident` + `VK_EXT_memory_priority` (`VkMemoryPriorityAllocateInfoEXT`) | **Parcial** — Windows WDDM VidMm ainda pode despromover (*evict*) em sobrecompromisso global entre processos |
| `AMDGPU_GEM_CREATE_DISCARDABLE` | `ID3D12GraphicsCommandList::DiscardResource` / heap aliases + `VK_EXT_memory_priority` baixo | **Conceitual** — evita preservação de conteúdo pelo WDDM / DCC |
| `AMDGPU_GEM_CREATE_CPU_GTT_USWC` | `D3D12_CPU_PAGE_PROPERTY_WRITE_COMBINE` (`UPLOAD` / `GPU_UPLOAD`) e Vulkan `HOST_VISIBLE \| HOST_COHERENT` sem `HOST_CACHED` | **Idêntico** (leitura pela CPU é extremamente lenta nos dois!) |
| `SDMA` (`amdgpu_copy_buffer`) | **NVIDIA Copy Engines** (`D3D12_COMMAND_LIST_TYPE_COPY` / Vulkan `VK_QUEUE_TRANSFER_BIT` dedicado) | **Direto** — assíncrono em hardware paralelo ao shader engine |
| `drm_syncobj` + `dma_fence_chain` | `ID3D12Fence` e `VK_KHR_timeline_semaphore` (Core Vulkan 1.2+) | **Idêntico em modelo de execução** |
| `GPUVM` PRT (`amdgpu_vm_bo_replace_map`) | **D3D12 Tiled Resources** (`CreateReservedResource` + `UpdateTileMappings`) e **Vulkan Sparse Residency** (`vkQueueBindSparse`) | **Direto** (tiles de 64 KiB nos dois mundos) |
| `ttm_bo_move_null` (`SYSTEM ↔ GTT` zero-copy) | Em UMA física não há cópia; em dGPU **não existe zero-copy real para `DEVICE_LOCAL`** — apenas acesso direto da GPU à Shared RAM via PCIe (com penalidade severa de largura de banda) | **Apenas parcial** (cuidado extremo ao usar Shared RAM como fallback!) |

---

## Etapa 3 — Vulkan: Mesa RADV e AMDVLK / PAL

### 3.1 Heaps e Memory Types (`mesa/src/amd/vulkan/radv_physical_device.c`)

O RADV define exatamente 3 heaps possíveis (`radv_physical_device.c:423–560`): `RADV_HEAP_VRAM` (invisível à CPU), `RADV_HEAP_GTT` (RAM do sistema mapeável) e `RADV_HEAP_VRAM_VIS` (VRAM mapeável pela CPU — ou toda VRAM em ReBAR).

O tratamento explícito de **APU (incluindo BC-250)** vs **dGPU com ReBAR** fica evidente nas linhas 463–488:

```c
   if (!pdev->info.has_dedicated_vram) {
      const uint64_t total_size = gtt_size + visible_vram_size;

      if (pdev->drirc.performance.enable_unified_heap_on_apu) {
         /* Some applications seem better when the driver exposes only one heap of VRAM on APUs. */
         visible_vram_size = total_size;
         gtt_size = 0;
      } else {
         /* On APUs, the carveout is usually too small for games that request a minimum VRAM size
          * greater than it. To workaround this, we compute the total available memory size (GTT +
          * visible VRAM size) and report 2/3 as VRAM and 1/3 as GTT.
          */
         visible_vram_size = align64((total_size * 2) / 3, pdev->info.gart_page_size);
         gtt_size = total_size - visible_vram_size;
      }

      vram_size = 0;
   } else {
      if (pdev->info.all_vram_visible && pdev->drirc.debug.hide_rebar_on_dgpu) {
         const uint32_t carveout_size = 256 * 1024 * 1024; /* 256 MiB for virtual carveout */

         vram_size = visible_vram_size - carveout_size;
         visible_vram_size = carveout_size;
      }
   }
```

**O que esse código comprova:**
1. Em APU UMA, um carve-out pequeno (512 MB) enganaria jogos que verificam o tamanho do heap `DEVICE_LOCAL_BIT` em `vkGetPhysicalDeviceMemoryProperties`. O RADV soma `GTT + VRAM_VIS` e expõe **100% em um único heap** (`radv_enable_unified_heap_on_apu=true`, padrão recomendado para BC-250 em `amd-bc250-docs/docs/drivers/radv.md`) ou **2/3 como `VRAM_VIS` e 1/3 como `GTT`**.
2. Em **dGPU com ReBAR (`all_vram_visible`)**, praticamente **toda a VRAM vira `RADV_HEAP_VRAM_VIS`**, expondo simultaneamente:
   - `DEVICE_LOCAL_BIT` (com flag interna `RADEON_FLAG_NO_CPU_ACCESS`) — reservado para alvos não mapeados pela CPU (como Render Targets comprimidos / DCC quando aplicável).
   - `DEVICE_LOCAL_BIT | HOST_VISIBLE_BIT | HOST_COHERENT_BIT` (com `RADEON_FLAG_CPU_ACCESS`) — acesso direto da CPU via PCIe BAR!

### 3.2 `VkDeviceMemory`, Spillover e Flags de Alocação (`radv_amdgpu_bo.c`)

Na criação do Buffer Object (`radv_amdgpu_winsys_bo_create`, `radv_amdgpu_bo.c:546–616`):

```c
   unsigned virt_alignment = alignment;
   if (size >= ws->info.pte_fragment_size)
      virt_alignment = MAX2(virt_alignment, ws->info.pte_fragment_size);
...
   if (initial_domain & RADEON_DOMAIN_VRAM) {
      request.preferred_heap |= AMDGPU_GEM_DOMAIN_VRAM;
      request.flags |= AMDGPU_GEM_CREATE_CPU_GTT_USWC;

      /* Since VRAM and GTT have almost the same performance on
       * APUs, we could just set GTT. However, in order to decrease
       * GTT(RAM) usage, which is shared with the OS, allow VRAM
       * placements too. The idea is not to use VRAM usefully, but
       * to use it so that it's not unused and wasted.
       *
       * Furthermore, even on discrete GPUs this is beneficial. If
       * both GTT and VRAM are set then AMDGPU still prefers VRAM
       * for the initial placement, but it makes the buffers
       * spillable. Otherwise AMDGPU tries to place the buffers in
       * VRAM really hard to the extent that we are getting a lot
       * of unnecessary movement. This helps significantly when
       * e.g. Horizon Zero Dawn allocates more memory than we have
       * VRAM.
       */
      if (ws->gtt_spill)
         request.preferred_heap |= AMDGPU_GEM_DOMAIN_GTT;
   }
```

**Dois mecanismos de ouro diretamente observados aqui:**
1. **Alinhamento a `pte_fragment_size`:** buffers grandes são alinhados ao tamanho de fragmento da tabela de páginas da MMU da GPU (tipicamente 64 KiB / 2 MiB em GPUs modernas), multiplicando a eficiência do TLB da GPU.
2. **Spillability controlada (`ws->gtt_spill`) + `VM_ALWAYS_VALID`:** em dGPUs, marcar buffers selecionados como *spillable* (`VRAM | GTT`) evita que o driver fique migrando buffers antigos e frios de volta para a VRAM sob contenção (o que no D3D12/WDDM causa o famigerado thrashing de 10–30 ms/frame). Ao mesmo tempo, BOs internos críticos recebem `AMDGPU_GEM_CREATE_VM_ALWAYS_VALID` quando privados ao processo (`RADEON_FLAG_NO_INTERPROCESS_SHARING`).

### 3.3 Sparse Resources (`vkQueueBindSparse`), Transfer Queues e Async Compute

- **Famílias de fila (`radv_physical_device_init_queue_table`, `radv_physical_device.c:383–421`):** o RADV expõe explicitamente `RADV_QUEUE_GENERAL` (Graphics+Compute+Transfer), `RADV_QUEUE_COMPUTE`, `RADV_QUEUE_TRANSFER` (SDMA), e até **`RADV_QUEUE_SPARSE`** dedicado para page-table updates!
- **Aviso crítico da BC-250 (`radv.md`):** na `gfx1013`, a fila compute-only apresenta falha de hardware/firmware; por isso o Mesa 25.1 (MR 33116) desabilita `RADV_QUEUE_COMPUTE` nela (`RADV_DEBUG=nocompute`), roteando compute na fila `GENERAL`. Em hardware discreto saudável (RTX 4060 Ti), **Async Compute + Transfer Queue dedicadas funcionam plenamente**.
- **Sparse Residency (`radv_amdgpu_bo.c:254–280` e `radv_queue.c:188–209`):** `radv_queue_submit_bind_sparse_memory` aceita `buffer_binds`, `image_opaque_binds` (mip-tail e metadados) e `image_binds` (tiles 2D/3D de 64 KiB) e chama `radv_amdgpu_winsys_bo_virtual_bind` -> `AMDGPU_VA_OP_REPLACE` / unmap no kernel **em fila assíncrona sincronizada por semáforos**, sem parar a fila gráfica nem chamar `vkDeviceWaitIdle`.

### 3.4 Barriers, Visibility/Availability e Descritores (`radv_cmd_buffer.c` & `radv_descriptor_set.c`)

No RADV (`radv_cmd_buffer.c:7926–8010`), toda barreira Vulkan (`vkCmdPipelineBarrier2`) é decomposta em **três operações discretas**:
1. **`radv_stage_flush`**: sincroniza estágios específicos do pipeline (`AC_BARRIER_SYNC_CS`, `AC_BARRIER_SYNC_PS`, `AC_BARRIER_SYNC_VS`, `AC_BARRIER_PFP_SYNC_ME`), evitando drenar todo o pipeline (`ALL_COMMANDS`) quando desnecessário.
2. **`radv_src_access_flush` (*Visibility*)**: traz caches sujos do produtor até o "estado de repouso" (L2 para buffers em GFX9+ com `can_skip_buffer_l2_flushes`, ou VRAM/GTT para imagens não coerentes).
3. **`radv_dst_access_flush` (*Availability*)**: invalida apenas as caches do consumidor antes da leitura seguinte.

Em **Descritores** (`radv_descriptor_set.c`), RADV aloca pools de descritores diretamente sobre memória GPU mapeada (`USWC` visível à CPU quando host-update, ou VRAM quando shader-read-only), mantendo descritores compactos sem indireção extra de tabelas por draw sempre que possível.

### 3.5 O que o AMDVLK / PAL Faz de Diferente (`vk_memory.cpp`, `vk_physical_device.cpp`, `pal_amdgpuGpuMemory.cpp`)

A leitura de `GPUOpen-Drivers/xgl` + `pal` revela três práticas explícitas do driver oficial da AMD muito úteis ao XUMA:

1. **Quatro Heaps Lógicos no PAL (`amdgpuGpuMemory.cpp:222–247`):**
   ```cpp
   heapToDomain[GpuHeapInvisible]     = AMDGPU_GEM_DOMAIN_VRAM;
   heapToDomain[GpuHeapLocal]         = AMDGPU_GEM_DOMAIN_VRAM;
   heapToDomain[GpuHeapGartUswc]      = AMDGPU_GEM_DOMAIN_GTT;
   heapToDomain[GpuHeapGartCacheable] = AMDGPU_GEM_DOMAIN_GTT;

   heapToFlags[GpuHeapInvisible]     = AMDGPU_GEM_CREATE_NO_CPU_ACCESS;
   heapToFlags[GpuHeapLocal]         = (AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED |
                                        AMDGPU_GEM_CREATE_CPU_GTT_USWC);
   heapToFlags[GpuHeapGartUswc]      = AMDGPU_GEM_CREATE_CPU_GTT_USWC;
   heapToFlags[GpuHeapGartCacheable] = 0;

   // In the case of Resize-Bar, all VRAM is CPU accessible.
   if (m_pDevice->HeapLogicalSize(GpuHeapInvisible) == 0)
   {
       heapToFlags[GpuHeapInvisible]  = heapToFlags[GpuHeapLocal];
       heapToDomain[GpuHeapInvisible] = heapToDomain[GpuHeapLocal];
   }
   ```
   E para **APUs**:
   ```cpp
   // GTT and VRAM use the same physical memory on APU.
   if (chipProps.gpuType == GpuType::Integrated)
   {
       allocRequest.preferred_heap |= AMDGPU_GEM_DOMAIN_GTT;
   }
   ```

2. **Promoção Oportunista com Guarda de Orçamento (`vk_memory.cpp:156–166` e `vk_physical_device.cpp:660–666`):**
   Quando o jogo pede `GartUswc` ou `GartCacheable`, o AMDVLK pode redirecionar para `Pal::GpuHeapLocal` (ReBAR/VRAM visível) **exclusivamente se** `IsOverrideHeapChoiceToLocalWithinBudget()` confirmar que `allocatedMemorySize[GpuHeapLocal] + size < totalMemorySize[GpuHeapLocal] * (overrideHeapChoiceToLocalBudget / 100.0f)`. Isso evita exatamente o problema de buffers de upload invadirem toda a VRAM e expulsarem Render Targets.

3. **Desativação Explícita de Coerência Cacheada quando Impossível (`vk_memory.cpp:168–180`):**
   `overrideHeapGartCacheableToUswc` e `VK_MEMORY_PROPERTY_DEVICE_COHERENT_BIT_AMD` → força `gl2Uncached = 1` e `mallPolicy = Never`, assumindo que para dados *write-once read-many* da GPU é mais rápido pular caches L2/MALL na escrita do host do que pagar snooping/invalidação cara.

---

## Etapa 4 — Aplicação Direta no XUMA (RTX 4060 Ti 8 GB + 32 GB DDR5 + ReBAR + NVMe)

Com base na auditoria existente em [`XUMA_ENGINE_ARCHITECTURE.md`](file:///c:/Users/Gibelli/Desktop/GTOMG/XUMA_ENGINE_ARCHITECTURE.md) (baseline `v2.11.0`: `6,18–6,48 GB` VRAM local + `6,18–6,47 GB` Shared RAM causando **`31,5 ms / 58%`** de latência distribuída em 1.149 pipelines e `27,4 GB` de RAM do processo) e nos crates atuais de `xuma-engine`, aqui está como cada mecanismo da pesquisa se traduz na prática — separando **Fatos Comprovados** de **Hipóteses a Validar por Benchmark**:

### 4.1 Como Reduzir Cópias CPU → GPU

- **Fato Comprovado:** Em UMA real (BC-250 / PS5), CPU e GPU apontam para o mesmo endereço físico GDDR6. Em um PC com RTX 4060 Ti + **Resizable BAR ligado**, a CPU consegue escrever **diretamente** em VRAM através de `D3D12_HEAP_TYPE_GPU_UPLOAD` (D3D12) ou `VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT | VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT` (Vulkan), sem staging buffer intermediário e sem `CopyBufferRegion` posterior.
- **Condição Estrita (PAL/RADV + `xuma-mem`):** Só deve ir para a rota `GpuUploadHeap` (`ReBAR`) recurso que satisfaz **`gpu_upload_eligible() && !gpu_written`** (`xuma-mem/src/lib.rs:200–205`): escrita sequencial exclusiva da CPU (constant buffers dinâmicos, vertex/instance data de vida curta, tabelas de descritores), respeitando um **teto estrito do orçamento local** (análoga à guarda `IsOverrideHeapChoiceToLocalWithinBudget` do AMDVLK — hoje `12%` do orçamento efetivo em `MemoryPolicyMode::Balanced` no `xuma-mem/src/lib.rs:115`, ~`750–800 MB`).
- **Coalescing de Dirty Ranges (`64 B` / `MEM_WRITE_WATCH`):** Quando o recurso está no pool `DEFAULT` / `DEVICE_LOCAL` (ex.: texturas e buffers persistentes), agrupar modificações esparsas em um único staging ring e submeter via **GPU Scatter Compute** ou DMA único reduz o custo de `~18.931 ranges/frame` observados no `victory-xuma`.
- **Hipótese a Validar:** Promover constant buffers e tabelas dinâmicas de alta frequência de escrita (que antes iam para `UPLOAD` RAM e sofriam `CopyBufferRegion` ou leitura via PCIe pela GPU) diretamente para um **ring allocator em ReBAR (`DEVICE_LOCAL | HOST_VISIBLE`)** com teto de ~512–768 MB reduzirá o tempo da thread de submissão e os stalls de PCIe na 4060 Ti 8 GB.

### 4.2 Como Utilizar Memória Compartilhada (`32 GB DDR5`) Sem Comprometer Performance

- **Lição do RADV (`ws->gtt_spill`) + `amdgpu_object.c`:** Memória compartilhada (`Shared System Memory` no WDDM / `HOST_VISIBLE | HOST_CACHED` no Vulkan) **jamais** deve receber recursos lidos repetidamente por pixel/mesh shaders em cada frame (G-Buffers, Render Targets, shadow maps, texturas HOT em frustum, BVHs). Na RTX 4060 Ti, uma leitura da GPU atravessando o link PCIe 4.0 x8 cai de `~288 GB/s` (GDDR6) para `~12–14 GB/s` (~20× mais lento!).
- **Regra de OURO do XUMA (Onde a DDR5 é Segura e Valiosa):**
  1. **Cache L2 em RAM (`RamTextureCache` em `xuma-stream`)** com `HOST_CACHED` / `VirtualAlloc` normal, fora dos heaps GPU críticos — leitura e hash pela CPU acontecem a velocidade máxima de DDR5 (~50–70 GB/s), sem tocar memórias *Write-Combined*.
  2. **Alvos frios (`ResourceTier::Cold`) e Readbacks GPU→CPU (`texback`):** buffers que a GPU só escreve uma vez ou texturas fora de cena ficam na RAM ou são baixados para buffers `HOST_CACHED` (`READBACK`), evitando que a CPU faça leituras *uncached/WC* no PCIe.
  3. **Nunca permitir que a GPU "use Shared RAM silenciosamente" como VRAM extra:** o **BudgetGovernor** do `xuma-mem` deve manter o working set ativo dentro do orçamento local real (`local_budget_bytes - os_margin`) antes que o WDDM comece a paginar recursos *HOT* para Shared RAM.

### 4.3 Como Antecipar Carregamento de Texturas (Prefetch)

- **Mecanismo Inspirado em RADV + Filas DMA (`SDMA` / Copy Queue):** O carregamento não deve acontecer em bloqueio na fila `DIRECT`/`Graphics` no momento do draw.
- **Arquitetura de Prefetch em Dois Estágios no XUMA (`xuma-stream` + `GfxQueue::Transfer`):**
  1. **Sinalização Preditiva (CPU Background / `L3 -> L2`):** quando o título cria ou posiciona páginas de textura no diretório virtual (ou antes de uma troca de região/LOD), trabalhadores de CPU pré-decodificam ou lêem as versões já *detiled* do SSD (`SsdTextureCache`) para buffers de staging em DDR5 (`L2`) alinhados a 512 B.
  2. **Injeção na Fila DMA Dedicada (`L2 -> L1`):** o `TransferManager` enfileira uploads especulativos na fila `COPY` (`D3D12_COMMAND_LIST_TYPE_COPY`) / `VK_QUEUE_TRANSFER_BIT` **apenas enquanto houver folga abaixo do `soft_limit_bytes` (80% do orçamento efetivo)**. Se houver pressão ou alocação de Render Target pendente, uploads especulativos são imediatamente adiados (*deferred*).
- **Detiling em Compute na GPU (`gpudetile` / SPIR-V Compute):** em vez de gastar ciclos na thread de submissão CPU desfazendo micro-tiling Xbox/RDNA2, enviar o buffer bruto para um staging temporário e rodar detiling em **Async Compute** (ou no prelúdio) sincronizado com timeline semaphore libera a CPU imediatamente.

### 4.4 Como Implementar Streaming Inteligente de Recursos (`Sparse 64 KiB` + `Mip-Tail`)

- **Fato Comprovado em Mesa/RADV (`radv_amdgpu_bo.c:254`, `radv_queue.c:188`) e Já Prototipado em `xuma-backend-vulkan/src/sparse.rs`:**
  - Uma textura 4K BC7 com cadeia completa de mips ocupa ~22 MB, mas os mips `0` e `1` respondem por **~93% da VRAM**.
  - Usando **`VK_IMAGE_CREATE_SPARSE_BINDING_BIT | VK_IMAGE_CREATE_SPARSE_RESIDENCY_BIT`** (Vulkan) ou **`CreateReservedResource` + `UpdateTileMappings`** (D3D12 Tiled Resources Tier 2/3), a textura nasce apenas como **endereço virtual reservado**, consumindo **0 bytes físicos** para mips altos até ser visível e próxima da câmera.
- **Gargalo Descoberto na Auditoria de `xuma-backend-vulkan/src/sparse.rs`:**
  - Hoje `sparse.rs:311` executa `vkQueueBindSparse` na **`self.gfx_queue`** com `wait_semaphore_count: 0`, `signal_semaphore_count: 0`, seguido de `(self.fns.device_wait_idle)(self.device)`! Em produção isso travaria o pipeline inteiro.
  - Seguindo o modelo real do RADV (`RADV_QUEUE_SPARSE` / queue dedicada + timeline semaphores):
    1. **Manter `image_mip_tail` sempre residente** (mips baixos de fallback para nunca renderizar textura preta ou faltar texels no shader).
    2. Promover/desmapear tiles de `64 KiB` dos mips altos (`mip 0`, `mip 1`) em lote por frame via `vkQueueBindSparse` com **wait/signal em `VkSemaphore` do tipo Timeline** (`VK_SEMAPHORE_TYPE_TIMELINE`), sem nunca bloquear a CPU com `device_wait_idle`.
    3. Priorizar promoção por visibilidade no frustum + frequência EMA + área em tela, usando o `eviction_score()` do `xuma-mem` para desmontar tiles distantes antes que a GPU estoure os 8 GB.

### 4.5 Como Evitar Estouros de VRAM nos 8 GB da RTX 4060 Ti

Combinando a lição do crash de pinagem da BC-250 (`sg_display=0`), as guardas do AMDVLK e o `BudgetGovernor` (`xuma-mem/src/lib.rs:83–120`):

1. **Orçamento Único Dinâmico (Fim das 5 Políticas Descoordenadas):** substituir políticas independentes (`card_limits`, `window_mapped_for`, `room_line`, `slot_evict`, `pool::room`) por um único `MemoryController` consultando `IDXGIAdapter3::QueryVideoMemoryInfo` (D3D12) e `VK_EXT_memory_budget` (Vulkan).
2. **Reserva Intocável para OS + DWM + Scanout + Render Targets:** equivalente direto ao carve-out seguro da BC-250 (`os_margin = max(512 MiB, 10% budget)`, ~`700–800 MB` reservados + cota protegida para Render Targets e Swapchain). Recursos `non_evictable()` recebem `eviction_score = f64::MAX`.
3. **Histerese Schmitt-Trigger (`Soft 80% / Hard 88% / Release 72%` no modo `Balanced` para `<= 9 GiB`):** evita o ciclo infinito de "evicta 1 textura → sobe 1 textura → estoura" que destrói o 1% low.
4. **Recursos Descartáveis e Aliasing Seguro (`AMDGPU_GEM_CREATE_DISCARDABLE` → `DiscardResource` + TLSF Pool):** buffers e Render Targets transitórios cujo conteúdo não sobrevive ao frame devem ser colocados em heaps aliasáveis TLSF com `DiscardResource` obrigatório no início do passe (previne vazamento de metadados DCC que causou artefatos quando `alias_rt.rs` rodava sem discard).
5. **ReBAR Estritamente Limitado (`gpu_upload_cap_bytes = 12%`):** impede que buffers de upload invadam o espaço de texturas e Render Targets como ocorria com heaps desregulados.

### 4.6 Como Sincronizar Operações Assíncronas (Sem Bolhas nem Race Conditions)

- **Modelo `radv_cmd_buffer.c` + `amdgpu_cs.c` (`drm_syncobj` / Timeline):**
  - Substituir fences binárias grosseiras ou `WaitIdle` por **Timeline Semaphores (`VK_KHR_timeline_semaphore`, Vulkan 1.2+ Core)** / **`ID3D12Fence` monotonicamente crescentes**, unindo 3 filas: `Transfer (DMA)`, `Async Compute` e `Graphics`.
  - Fluxo típico de textura ou mesh streaming sem bolha na CPU:
    - `TransferQueue` copia `Staging (DDR5) -> Buffer/Tile (VRAM)` e **sinaliza `timeline = N`**.
    - `AsyncComputeQueue` (detiling / mip generation) **espera `timeline == N`**, executa dispatch e **sinaliza `timeline = N + 1`**.
    - `GraphicsQueue` **só** referencia o recurso nos draws depois de inserir wait em `timeline == N + 1` (ou usa o mip menor do `mip_tail` até o frame em que `completed_value >= N + 1`, garantindo **zero stall de espera na CPU**!).
  - **Barreiras Cirúrgicas (`VK_KHR_synchronization2` / D3D12 Enhanced Barriers):** aplicar a mesma disciplina de `radv_stage_flush` + `radv_src_access_flush` / `radv_dst_access_flush`: evitar `ALL_COMMANDS` e separar barreiras de transição de ownership de fila (`Transfer -> Graphics` queue family ownership transfer) para evitar invalidações L2 desnecessárias por frame.
  - **Fence-Gated Eviction (`EvictionCoordinator`):** nunca liberar ou reutilizar bloco TLSF cujo `in_flight_fence` ainda não foi atingido na timeline da fila consumidora.

### 4.7 Papel Correto do SSD NVMe (Sem Tratá-lo como RAM ou VRAM)

- **Fato Físico Incontestável:**
  - Largura de banda GPU RTX 4060 Ti: **~288.000 MB/s**.
  - DDR5 dual-channel: **~60.000–80.000 MB/s**.
  - PCIe 4.0 x8 (CPU↔GPU): **~12.000–14.000 MB/s**.
  - SSD NVMe PCIe 4.0: **~3.500–7.000 MB/s** sequencial (e muito menos em leitura aleatória 4K QD1, com latência de **10–100 µs** — ~1.000× mais lento que VRAM/RAM em acesso aleatório e não endereçável por byte pela GPU!).
- **Por que NÃO usar o SSD como RAM/VRAM direta (e por que paginar em disco mata FPS):**
  - Qualquer acesso síncrono de shader/render a arquivo ou pagefile (WDDM commit thrashing quando o processo passa para swap em disco) gera **stalls de vários milissegundos por page fault**.
- **Como usar o SSD NVMe da maneira certa no XUMA (`SsdTextureCache` em `xuma-stream/src/lib.rs`):**
  1. **Armazenamento L3 Pré-Processado (Offline / Warm Cache):** guardar no NVMe as texturas **já decodificadas/detiled e com cabeçalho + checksum `blake3`** (`XUMAC001`, gravação atômica em background thread via `put_async()` com zero stall de frame).
  2. **Uso Real no Streaming:** quando uma textura `COLD` foi evictada da VRAM (ou em um segundo boot do jogo), o XUMA evita gastar **CPU detiling** novamente: o worker de I/O lê os bytes já lineares/BC prontos do NVMe direto para um ring buffer na DDR5 (`L2`), que então sobe pela fila `COPY` para a VRAM (`L1`).
  3. **DirectStorage vs I/O Assíncrono em Worker Thread:** se no futuro o backend usar descompressão GPU / leitura assíncrona em blocos contíguos (`>= 64 KiB`–`1 MiB` por mip), o NVMe atua exclusivamente como **alimentador assíncrono antecipado de L2**, nunca no caminho crítico síncrono do frame (`Present` / `queue::behind`).

---

## Etapa 5 — Comparação Técnica de Arquiteturas e Viabilidade em Software

### 5.1 Matriz Comparativa das Quatro Arquiteturas

| Característica / Dimensão | AMD BC-250 (PS5 Cut-Down) | Xbox Series X *(referência pública conhecida)* | PC Real (i5-13600KF + RTX 4060 Ti 8 GB) | Arquitetura "UMA Simulada" pelo XUMA *(via software no PC)* |
|---|---|---|---|---|
| **Tipo de Arquitetura** | **Física:** UMA homogênea (APU monolítica) | **Física:** UMA assimétrica (APU custom) | **Física:** Discreta (Host RAM + VRAM via PCIe) | **Lógica:** Hierarquia 3 níveis governada (`L1 VRAM ↔ L2 DDR5 ↔ L3 NVMe`) |
| **Capacidade e Topologia** | 16 GB GDDR6 em barramento único 256-bit (~448 GB/s); partição lógica BIOS/CMOS (`Carve-out` + `GTT`) | 16 GB GDDR6 em barramento 320-bit dividido em **10 GB @ 560 GB/s** + **6 GB @ 336 GB/s** | **8 GB GDDR6 (~288 GB/s, 128-bit)** + **32 GB DDR5** ligados via PCIe 4.0 x8 (ReBAR ON) | Orçamento único dinâmico: ~`6,8–7,3 GB` L1 útil (`Soft 80% / Hard 88%`) + L2 em DDR5 + Cache L3 em NVMe |
| **Acesso da CPU à VRAM** | Direto via UMC no mesmo silício (sem barramento PCIe); leituras possíveis (embora com latência GDDR6) | Direto via controlador unificado com coerência hardware custom | Escrita direta via **Resizable BAR** (`GPU_UPLOAD` / `DEVICE_LOCAL\|HOST_VISIBLE`), modo **Write-Combined (WC)** — leitura pela CPU é severamente penalizada | Restrito a recursos **`!gpu_written`** com teto de **12% VRAM (~750 MB)**; leitura de volta proibida na via ReBAR (vai via DMA `READBACK` → DDR5 cached) |
| **Acesso da GPU à RAM de Sistema** | Páginas `GTT` estão na mesma GDDR6 (~448 GB/s, zero-copy em page table) | Pool compartilhado de 6 GB @ 336 GB/s no mesmo pacote GDDR6 | Atravessa **PCIe 4.0 x8 (~12–14 GB/s)**; degrada FPS drasticamente se shader ler texturas/RTs de Shared RAM | **Bloqueado para recursos HOT/Render Targets** pelo `BudgetGovernor`; uso de Shared/Host apenas para staging L2, readbacks e recursos `COLD` sob fallback |
| **Custo de Migração `CPU ↔ GPU`** | `ttm_bo_move_null` (0 bytes copiados entre `SYSTEM ↔ GTT`); `SDMA` só entre carve-out e GTT quando requerido | Praticamente nulo para ponteiros compatíveis; DMA dedicado para descompressão BCPack hardware | Cópia física obrigatória via PCIe para sair de DDR5 e entrar em VRAM `DEFAULT` | Minimizada via **ReBAR** (sem staging em buffers dinâmicos), **Dirty-Range coalescing 64 B**, e **GPU detiling** sobre fila `COPY` assíncrona |
| **Streaming de Texturas / Virtual Memory** | GPUVM + `PRT` (sparse page tables de 64 KiB) + GTT dinâmico | Hardware Sampler Feedback Streaming (SFS) + BCPack ASIC + DirectStorage | Sparse Residency (`vkQueueBindSparse` / `Tiled Resources Tier 2+`) em hardware | **`MipmapStreamer` + `vkQueueBindSparse` (timeline async) + `SsdTextureCache` (L3 `XUMAC001` pré-detiled)** |
| **Display / Scanout & Estabilidade** | `sg_display=0` exige framebuffer no carve-out real (`-ENOMEM` fatal se faltar) | Controlador dedicado com reserva fixa do SO | DWM / WDDM requer margem livre em VRAM para compositor e swapchain | Margem obrigatória `max(512 MiB, 10%)` reservada ao SO/DWM + proteção `non_evictable` para Render Targets e Swapchain |

### 5.2 Recursos Adaptáveis por Software vs. Fisicamente Impossíveis de Reproduzir

#### A. Mecanismos Reais Reproduzíveis/Adaptáveis por Software no XUMA (Confirmados)
1. **Unificação de Orçamento e Política de Spillover Seletivo** (inspirado em `radv_physical_device_init_mem_types` + `ws->gtt_spill` + `amdgpu_object.c` + `vk_physical_device.cpp`): manter uma única fonte de verdade (`BudgetGovernor`) que protege Render Targets/Swapchain em `VRAM` local e controla com precisão o teto de ReBAR (`12%`) e a evicção por histerese (`Soft 80% / Hard 88% / Release 72%`).
2. **Eliminação de Staging Redundante via ReBAR Guardado** (inspirado em `GpuHeapLocal` do PAL + `overrideHeapChoiceToLocalBudget`): escrita direta CPU→VRAM em buffers dinâmicos `!gpu_written`.
3. **Virtualização de Mipmaps em 64 KiB com Mip-Tail Residente** (inspirado em `GPUVM PRT` + `radv_amdgpu_winsys_bo_virtual_bind` + `radv_queue_submit_bind_sparse_memory`): nunca alocar 22 MB inteiros para texturas 4K quando mips altos não estão visíveis; usar `vkQueueBindSparse` / `UpdateTileMappings` assíncrono na timeline.
4. **Substituição de Barreiras Globais e Waits por Timeline + Visibilidade/Disponibilidade Mínima** (inspirado em `radv_stage_flush` / `radv_src_access_flush` / `radv_dst_access_flush` + `drm_syncobj`): sobrepor `Transfer Queue` (upload) + `Async Compute` (GPU detiling) + `Graphics Queue` sem `device_wait_idle`.
5. **Objetos Transientes Descartáveis (`AMDGPU_GEM_CREATE_DISCARDABLE` → `DiscardResource` + TLSF Aliasing):** permitir que Render Targets temporários compartilhem memória sem cópia nem corrupção de compressão/DCC.
6. **Cache L3 Pré-Processado no NVMe (`SsdTextureCache`):** eliminar custo repetido de CPU detiling durante evicções e re-loads em 8 GB de VRAM.

#### B. Características Fisicamente Impossíveis de Reproduzir por Software na RTX 4060 Ti 8 GB
1. **Largura de banda unificada sem PCIe:** nenhum driver ou camada em C++/Rust faz 32 GB DDR5 passarem pelo barramento PCIe 4.0 x8 (~12–14 GB/s) com a largura de banda interna de ~448 GB/s da GDDR6 da BC-250 (~288 GB/s internos na 4060 Ti). **Tratar Shared RAM como VRAM livre sempre causará queda severa de FPS.**
2. **Coerência de cache hardware CPU↔GPU (`snooped GPUVM pages`):** em uma GPU discreta PCIe no Windows WDDM, a GPU não enxerga linhas L1/L2/L3 da CPU automaticamente para recursos locais sem flushes/cópias ou tráfego PCIe não-cacheado.
3. **Zero-copy real entre alocação comum da CPU (`malloc`/`VirtualAlloc`) e shader fast-path em `DEVICE_LOCAL`:** no PC discreto, se a CPU aloca em DDR5, para a GPU rodar a 288 GB/s os bytes precisam cruzar o PCIe por DMA ou escrita WC via ReBAR.
4. **Controle absoluto de WDDM contra outros processos (`VM_ALWAYS_VALID` hard lock):** sob Windows, o DWM, navegador ou outro processo pode pressionar o VidMm e causar rebaixamento (*demotion*) se o jogo exceder o `Budget` reportado por `QueryVideoMemoryInfo` / `VK_EXT_memory_budget`.
5. **Descompressão de texturas/I/O em bloco ASIC dedicado de console** (como o bloco BCPack hardware de console; no PC é compensado via compute shaders assíncronos ou decodificação multi-thread em background).

---

## Etapa 6 — Propostas de Otimização, Riscos e Plano de Implementação em Fases

### 6.1 Propostas Priorizadas (Com Separação Fato vs. Hipótese)

| Prioridade | Proposta Técnica para `xuma-engine` | Mecanismo Origem (Pesquisa) | Status Epistêmico & Critério de Aceite |
|---|---|---|---|
| **P0** | **Orçamento Único (`BudgetGovernor`) + Proteção de Carve-out Lógico para RTs/OS** (desativando políticas conflitantes do `victory-gpu`) | `sg_display=0` / carve-out + PAL `IsOverrideHeapChoiceToLocalWithinBudget` + `xuma-mem` | **Fato (mecanismo já provado necessário):** eliminar os picos de `6,48 GB VRAM + 6,47 GB Shared RAM` em `v2.11.0`, mantendo `shared_usage_bytes` próximo de zero para texturas/RTs ativos |
| **P1** | **Sparse Mipmap Streaming Assíncrono (64 KiB + `mip_tail` sempre residente)** sem `device_wait_idle` em `sparse.rs` | `radv_amdgpu_winsys_bo_virtual_bind` + `RADV_QUEUE_SPARSE` / timeline semaphores | **Fato arquitetural + Hipótese de ganho em FPS:** economizar 40–75% da VRAM de texturas de mundo (sem cap destrutivo global como 1024px) eliminando paginação WDDM (`31,5 ms` medidos na `v2.11.0`) |
| **P2** | **Rota Seletiva ReBAR (`GPU_UPLOAD` / `DEVICE_LOCAL\|HOST_VISIBLE`) com Teto 12% e Bloqueio Estrito para `gpu_written`** + **Dirty-Range Coalescing 64 B** | PAL `GpuHeapLocal` + `AMDGPU_GEM_CREATE_CPU_GTT_USWC` + `xuma-mem` `TransferRouter` | **Hipótese a validar por A/B benchmark:** reduzir CPU submit time (`queue::behind` de ~`38 ms`) e diminuir contagem de ranges/uploads por frame |
| **P3** | **Pipeline Desacoplado `Transfer (DMA) -> Async Compute (GPU Detile) -> Graphics`** via `VK_KHR_timeline_semaphore` / `ID3D12Fence` + **Barreiras cirúrgicas** (`synchronization2`) | `amdgpu_copy_buffer` (`SDMA`) + `drm_syncobj` + `radv_stage_flush` / `src/dst_access_flush` | **Fato em drivers Vulkan/D3D12 + Hipótese de ganho no runtime:** zerar CPU detiling na thread de submit e reduzir stalls entre filas |
| **P4** | **Heaps Aliasáveis TLSF para Render Targets Transientes com `DiscardResource` Obrigatório** | `AMDGPU_GEM_CREATE_DISCARDABLE` + TLSF `xuma-mem` | **Hipótese a validar visualmente:** recuperar `300–600 MB` extras de VRAM de RTs sem reintroduzir artefatos de compressão/DCC |
| **P5** | **Ativação Real do Cache L3 NVMe (`SsdTextureCache`, formato `XUMAC001`) para re-streaming pós-evicção** | Hierarquia L3→L2→L1 (`xuma-stream`) | **Hipótese a validar por telemetria:** reduzir stutter em giro rápido de câmera e re-entrada em áreas já visitadas quando texturas foram evictadas dos 8 GB |

### 6.2 Matriz de Riscos e Possíveis Regressões

| Risco / Regressão | Causa Raiz Técnica | Mitigação Obrigatória no XUMA |
|---|---|---|
| **Queda drástica de CPU FPS por leitura em memória `USWC` / ReBAR** | Memória `WRITE_COMBINE` (`GPU_UPLOAD` / `HOST_VISIBLE` não-cached) não passa por cache L1/L2 da CPU; ler 1 KB sequencialmente pode ser 50–100× mais lento que ler DDR5 | Proibir leitura pela CPU em alocações `MemoryTier::UploadReBar`; exigir espelho em `L2 DDR5` quando houver read-modify-write pela CPU e manter readbacks apenas em buffers `HOST_CACHED` (`READBACK`) |
| **Falta de VRAM para Render Targets / Swapchain (`DXGI_ERROR_DEVICE_REMOVED` ou crash)** | Uso agressivo de ReBAR (`DEVICE_LOCAL \| HOST_VISIBLE`) ou pre-fetch especulativo preenchendo os 8 GB antes de RTs dinâmicos serem criados | Tratar `gpu_upload_cap_bytes` como teto rígido (`12%` em 8 GB), bloquear uploads especulativos acima do `soft_limit_bytes`, e manter margem explícita de SO (`max(512 MiB, 10%)`) |
| **Thrashing de Sparse Bind / Eviction em Loop** | Promover `mip 0` e evictar o mesmo `mip 0` poucos frames depois quando o working set está no limite de 80–88% | Histerese Schmitt-Trigger (`Soft 80%` dispara trim suave de `Cold`; `Release 72%` só libera flag de pressão depois de folga real) + cooldown mínimo por textura em frames |
| **Artefatos Visuais / Corrupção de DCC em Aliasing** | Reutilizar memória de Render Target (`Discard` / aliasing) sem transição/discard explícito ou ler tile sparse ainda não copiado na fila `COPY` | Impor `DiscardResource` (D3D12) / `UNDEFINED -> ATTACHMENT` (Vulkan) no aliasing, manter `mip_tail` sempre residente antes do primeiro draw, e atualizar descritor/LOD clamp só após o valor da timeline confirmar conclusão do DMA |
| **Stall no Vulkan ao Chamar `vkQueueBindSparse` na Fila Gráfica** | Implementar sparse bindings síncronos com `device_wait_idle` (estado atual do protótipo em `sparse.rs:311–313`) | Remover `device_wait_idle` do caminho vivo; agrupar binds de tiles por frame em um único `VkBindSparseInfo` usando timeline semaphores na fila dedicada (`Transfer`/`Sparse` ou pré-submit assíncrono) |
| **Aumento de Uso de Disco / Wear do SSD NVMe** | Gravar texturas efêmeras ou modificadas por CPU toda hora no `SsdTextureCache` | Armazenar no cache L3 **apenas texturas estáticas imutáveis** com taxa de mutação zero (`dirty_ema == 0`) e impor teto máximo de disco + LRU |

### 6.3 Plano de Implementação em Fases (Para Aprovação Futura — Não Executado Agora)

1. **Fase F1 — Governança Única & Eliminação de Spills Silenciosos (`xuma-mem` + ponte `victory-xuma`)**
   - Unificar telemetria viva de `QueryVideoMemoryInfo` / `VK_EXT_memory_budget` sob o `BudgetGovernor` único.
   - Congelar migração automática de texturas/RTs para Shared RAM; criar reserva protegida para Swapchain, OS e Render Targets.
   - *Critério de aceite:* queda mensurável de `Shared RAM` usada em runtime sem regressão visual ou travamentos em `GTA6-XUMA`.

2. **Fase F2 — Remoção de Bloqueios no `xuma-backend-vulkan` (`sparse.rs` + `lib.rs` + Barreiras `synchronization2`)**
   - Remover `device_wait_idle()` do fluxo de `vkQueueBindSparse`, conectando `VkBindSparseInfo` a `VK_SEMAPHORE_TYPE_TIMELINE`.
   - Implementar encoder de barreiras explícitas separando estágios e acessos (padrão *visibility/availability* do RADV) e fila `Transfer` dedicada para uploads contínuos.
   - *Critério de aceite:* suíte de teste Vulkan criando imagem esparça, mantendo `mip_tail` residente, promovendo tiles 64 KiB assincronamente sem bloqueio de `gfx_queue` e validando pixels contra o backend D3D12.

3. **Fase F3 — Rota Seletiva ReBAR (`12% Cap`) + Dirty-Range Coalescing (`64 B`)**
   - Conectar o `TransferRouter` para enviar buffers `!gpu_written` dinâmicos direto via `GPU_UPLOAD` / `DEVICE_LOCAL | HOST_VISIBLE` dentro do orçamento de ReBAR, enquanto buffers persistentes usam coalescing de 64 B via staging único.
   - *Critério de aceite:* comparação A/B (ReBAR ON vs OFF) medindo tempo de `queue::behind`, bytes transferidos no PCIe e frametime p95/p99.

4. **Fase F4 — Streaming Inteligente de Mips (64 KiB) + GPU Detiling Assíncrono**
   - Ativar `MipmapStreamer` guiado por visibilidade/distância/EMA, trocando downscaling global destrutivo por promoção seletiva de `mip 0`/`mip 1` via Sparse Residency (`Vulkan`) e `ReservedResource` (`D3D12`), combinado ao detiling compute em fila assíncrona.
   - *Critério de aceite:* redução de VRAM ativa de texturas com preservação visual de objetos em primeiro plano e zero textura preta (`mip_tail` garantido).

5. **Fase F5 — Cache L3 NVMe Pré-Detiled (`XUMAC001`) + Benchmark Comparativo D3D12 vs. Vulkan**
   - Integrar leitura assíncrona L3 → L2 na re-promoção de texturas evictadas e validar hit rate, frametime 1% low e estabilidade térmica/memória no `xuma-bench` completo na **RTX 4060 Ti 8 GB**.

---

> **Declaração de Integridade:** Nenhum arquivo de código de `xuma-engine/`, `xuma/`, `victory-xuma/`, `launcher/` ou `GTA6-XUMA/` foi editado durante esta pesquisa. Todas as referências e trechos de código citados foram verificados diretamente nas fontes primárias clonadas/baixadas em ambiente isolado de pesquisa.
