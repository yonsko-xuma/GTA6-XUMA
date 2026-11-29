# Publicação no GitHub & Auto-Updater — GTA6-XUMA

## 1. Estrutura recomendada do repositório
- **`launcher/`** (`GTA6-XUMA.exe`, `Gta6XumaLauncher.cs`, `build_launcher.ps1`, `package_release.ps1`): código 100% original (licença **MIT**).
- **`xuma/`** (XUMA Stage 8 SDK — `xuma.dll`): código 100% clean-room (licença **MIT**).
- **`victory-xuma/`** (fork do `VIctory-NVIDIA` — `victory-xuma.exe`): licença **GPL-3.0**. Se distribuir `victory-xuma.exe` nas Releases do GitHub, mantenha o código-fonte do fork acessível no mesmo repo ou em um repo irmão com a licença GPL-3.0 intacta.
- **NUNCA suba arquivos do jogo** (`game_scarlett_master.exe`, `.rpf`, saves ou `xbs_splash.png` proprietário). O `.gitignore` abaixo bloqueia todos eles.

## 2. Como configurar o Auto-Updater em 3 passos
1. Crie um repositório no GitHub (ex.: `seu-usuario/GTA6-XUMA`).
2. Rode o empacotador informando a versão e o repositório:
   ```powershell
   powershell -ExecutionPolicy Bypass -File launcher\package_release.ps1 -Version "2.1.0" -Repo "seu-usuario/GTA6-XUMA"
   ```
   Isso grava `DefaultUpdateRepo = "seu-usuario/GTA6-XUMA"` direto no `GTA6-XUMA.exe`, compila o launcher e gera `releases\GTA6-XUMA-v2.1.0.zip` + `SHA256SUMS.txt`.
3. No GitHub, abra **Releases → Draft a new release**:
   - **Tag**: `v2.1.0` (sempre `v` + versão)
   - **Anexe**: `GTA6-XUMA-v2.1.0.zip` e `SHA256SUMS.txt`
   - Clique em **Publish release**.

## 3. Como funciona para seus amigos
- Sempre que você publicar uma versão nova (ex.: `v2.2.0` com `GTA6-XUMA-v2.2.0.zip`), ao abrir o `GTA6-XUMA.exe`, o launcher consulta automaticamente `api.github.com/repos/seu-usuario/GTA6-XUMA/releases/latest`.
- Se existir versão mais nova, aparece o banner **`🚀 NOVA VERSÃO DISPONÍVEL`** com o botão **`⬇ ATUALIZAR AGORA`**.
- O launcher baixa o `.zip`, fecha a si mesmo, substitui apenas `GTA6-XUMA.exe`, `victory-xuma.exe`, `xuma.dll` e `LEIA-ME.txt`, e reabre atualizado — **sem apagar saves nem `victory-settings.txt`**.
