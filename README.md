# GTA6-XUMA

Launcher moderno estilo Steam, SDK de gerenciamento de memória **XUMA Stage 8** e runtime **VIctory-XUMA (base 29.05)** para otimização de carregamento de texturas, controle de VRAM/RAM, Hardware VRS Tier 2, seleção automática de idioma, controles multi-plataforma e atualizações automáticas.

> **Aviso importante:** Este repositório **não contém nenhum arquivo do jogo** (`game_scarlett_master.exe`, arquivos `.rpf` ou assets proprietários). Cada usuário deve apontar o launcher para a própria cópia local.

---

## O que significa **XUMA**?

**XUMA** = **X**box **U**nified **M**emory **A**rchitecture *(Arquitetura de Memória Unificada do Xbox)*.

Nos consoles Xbox Series S/X, CPU e GPU compartilham fisicamente o mesmo pool de memória GDDR6 (sem cópia entre RAM e VRAM). No PC, a memória é dividida entre **RAM do sistema** e **VRAM dedicada da placa de vídeo**, o que causa travamentos, estouro de VRAM (especialmente em GPUs de 8 GB) e carregamento lento de texturas quando o título espera comportamento de memória unificada.

O **XUMA Stage 8 SDK** (`xuma/` — C++20, licença MIT, 100% clean-room) atua como uma ponte de gerenciamento entre o jogo e o Direct3D 12 no PC:
- **Telemetria DXGI real em tempo real**: monitora uso local de VRAM, budget do Windows, memória compartilhada e pressão de commit de RAM.
- **Governador de Pressão & Admissão**: controla `EVICT`, `ROOM`, backoff de upload e trim automático de pools ociosos (`[T] Trim VRAM`) antes que o driver transborde para a RAM lenta via PCIe.
- **Janela ReBAR (`GPU_UPLOAD` direto na GDDR6)**: aproveita Resizable BAR quando disponível para acelerar transferências CPU → GPU.
- **Teto Inteligente de Mips & Aliasing de Render Targets**: reduz o pico de memória em placas de 8 GB sem destruir a nitidez das texturas.

---

## Principais Recursos

### 1. Launcher Gráfico (`GTA6-XUMA.exe` — WPF, Licença MIT)
- **Analisador de Hardware Real (64-bit VRAM + RAM + Pagefile + CPU + GPU)**: recomenda automaticamente o perfil ideal para cada PC (e alerta se o Pagefile estiver baixo):
  - `8 GB VRAM + 16 GB RAM` → Series S 720p Quality + FG 2X (`EVICT 74% < ROOM 78%`, visual FULL, 2 workers)
  - `10–12 GB+ VRAM + 16 GB RAM` → Series S 720p Quality + FG 2X (`EVICT 76% < ROOM 82%`, visual FULL, 2 workers)
  - `8 GB VRAM + 32 GB RAM` → Series S 720p Quality + FG 2X (`EVICT 74% < ROOM 80%`, visual FULL)
  - `10–12 GB VRAM` → Series X 1080p→1440p + FG 2X (`EVICT 76% < ROOM 84%`, Smart Evict 12 GB + Residency Pin)
  - `16 GB+ VRAM Ultra` → Series X 1440p Quality + FG 2X (`EVICT 84% < ROOM 88%`)
  - `Personalizado (Custom)` → preserva integralmente os ajustes feitos no menu `F1`.
- **Idioma Automático do Sistema + Seletor de Idioma do Jogo (`VICTORY_LOCALE`)**:
  - Detecta automaticamente o idioma do Windows (`PT-BR / EN-US / ES`) para a interface do Launcher e para o jogo, além de permitir selecionar manualmente entre 13 idiomas no Launcher ou no menu `F1`.
- **Controles Automáticos ou Manuais + Layout na Tela (HUD)**:
  - Suporte a **Teclado + Mouse**, **Xbox (XInput)**, **PlayStation (PS4/PS5 DualShock/DualSense)**, **Nintendo (Switch Pro/Joy-Con)** e **Controle Genérico USB**, com troca de ícones no HUD.
- **Pré-Inicializador (Warm-Up) com checagem real de espaço em disco**:
  - **Warm-Up Rápido (~1–2 min)**: precisa de **`~2 GB livres`** no disco do cache.
  - **Warm-Up Completo (todos os pipelines)**: precisa de **`~10 GB livres`** no disco do cache.
- **Gerenciador de Save Games**: backup com 1 clique, restauração segura (com backup automático antes), importar/exportar `.zip` e Gamertag configurável.
- **Atualizador Automático (GitHub Releases)**: verifica novas versões ao abrir, baixa o `.zip` oficial da Release e atualiza os binários automaticamente preservando saves e configurações.
- **Relatório de Desempenho Opt-In (`📊 REPORTAR`)**: com autorização explícita do usuário e prévia sanitizada (remove nome de usuário/caminhos pessoais e nunca inclui saves), coleta hardware completo + métricas do último log de gameplay e envia em 1 clique para as Issues (`performance-report`) ou exporta um pacote `.zip` sanitizado.

### 2. Menu Live Control In-Game (`[F1]` e `[F3]`)
- **`[F1]`**: Análise do seu PC + Recomendado, Perfil Atual (`[CUSTOM]` / `ATIVO`), troca de controle **ao vivo**, layout de HUD, ajustes de VRAM/Texturas/DLSS/FG em tempo real e `[T] Trim VRAM`.
- **`[F3]`**: Telemetria completa (FPS, Frame Gen, GPU Busy, Top GPU Pass, RAM, VRAM e gráficos de frametime).

---

## Estrutura & Licenças

| Pasta | Descrição | Licença |
| :--- | :--- | :--- |
| `launcher/` | Launcher WPF (`GTA6-XUMA.exe`), script de build e empacotador de Releases | **MIT** |
| `xuma/` | SDK C++20 XUMA Stage 8 (`xuma.dll`) — implementação clean-room | **MIT** |
| `victory-xuma/` | Fork otimizado do engine VIctory-NVIDIA (`victory-xuma.exe`, base 29.05) | **GPL-3.0** |

---

## Como compilar localmente

### Launcher (`GTA6-XUMA.exe`)
Requer apenas Windows 10/11 (.NET Framework 4.8 embutido):
```powershell
powershell -ExecutionPolicy Bypass -File launcher\build_launcher.ps1
```

### Empacotar uma nova Release (`.zip` + `SHA256SUMS.txt`)
```powershell
powershell -ExecutionPolicy Bypass -File launcher\package_release.ps1 -Version "2.1.0" -Repo "yonsko-xuma/GTA6-XUMA"
```

### Engine (`victory-xuma.exe`)
```powershell
cargo build --manifest-path victory-xuma\Cargo.toml --release --locked -p victory
```
