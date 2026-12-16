# Changelog

Todas as entregas notáveis deste projeto serão registradas aqui, etapa por etapa.

---

## [2.1.1] - 2026-12-16 (Correção Completa SaaS Pro do Auto-Update)

### Corrigido e Reconstruído
- **Fim do erro `SHA-256 divergente` por cache obsoleto (`sanitize_update_state`):** o estado de atualização agora valida sempre o SHA-256 real do arquivo em disco contra o manifesto atual, descartando instaladores de versões antigas (como `v1.0.3` preso em `update-state.json`) e removendo completamente o legado `apply_on_exit`.
- **Suporte real a instalação em `C:\Program Files\KazeLink` (Elevação UAC automática):** `kaze-updater.exe` detecta automaticamente se a pasta de instalação exige permissão de administrador (`is_dir_writable`). Em instalações per-user (`%LOCALAPPDATA%\Programs\KazeLink`), atualiza 100% silencioso sem UAC; em instalações per-machine (`C:\Program Files\KazeLink`), aciona `ShellExecuteExW("runas")` aguardando o término real do instalador elevado e seu código de saída.
- **Fim do duplo relançamento / corrida com Inno Setup (`/NOAUTOLAUNCH`):** `kaze-updater.exe` agora é o único dono do relançamento na sessão normal do usuário (`kaze-app.exe --after-update`), eliminando colisões de mutex e instâncias elevadas.
- **Endpoint atômico `POST /api/update/start` + encerramento gracioso (`--parent-pid`):** um clique em **Atualizar e reiniciar** reseta `update-progress.json`, baixa e valida Ed25519 + SHA-256, lança `%TEMP%\kaze-updater-run-<pid>.exe` fora do Job Object e encerra `kaze-app.exe` graciosamente.
- **Validação `--self-check` de versão exata (`KAZE_SELF_CHECK_OK=X.Y.Z`)** + rollback automático se falhar + relançamento garantido mesmo se o usuário cancelar o UAC.
- **Checagem manual sempre atualizada:** clicar em **Verificar atualizações** ignora `ETag` em cache para nunca ficar preso em `304 Not Modified`.

---

## [2.1.0] - 2026-12-16 (Etapa 1 — Qualidade > FPS > Delay: Nitidez de Texto, BT.709, 4:4:4 e Seletores Reais)

### Corrigido e Adicionado (Seção 2)
- **Resolução física nativa por padrão em TODAS as rotas (inclusive Relay 443):** removida a imposição de 540p/720p e teto de 1,2 Mbps no Relay Cloudflare. Política **`maintain-resolution`**: em caso de congestionamento real (perda > 3%), reduz FPS primeiro — nunca encolhe a resolução sozinho.
- **4 Perfis reais com efeito imediato em qualquer rota:**
  - **Texto/Painel (Padrão):** resolução nativa, 5–30 FPS adaptativos, `PriorityMode::Sharpness` e refinamento progressivo 4:4:4 ao ficar parado.
  - **Fluido:** resolução nativa, 60 FPS para movimento suave (VBR até 8 Mbps).
  - **Nitidez máxima:** resolução nativa, 30 FPS, máxima qualidade e refinamento 4:4:4.
  - **Economia:** 720p @ 15 FPS somente quando escolhido explicitamente pelo usuário.
- **Seletores de Resolução (`Nativa / 720p / 1080p / 1440p / 4K`) e FPS (`15 / 30 / 60 / 90`) reais:** aplicados instantaneamente na captura (`cap_thread`) e no encoder (`enc_thread`) em qualquer rota, com HUD `"Pedido × Entregue"` honesto.
- **Encoder H.264 High Profile + Cor BT.709 real (`h264_mf.rs`):** matrizes e sinalização explícita `BT.709` (`MF_MT_YUV_MATRIX`, `MF_MT_VIDEO_PRIMARIES`, `MF_MT_TRANSFER_FUNCTION`, `MF_MT_VIDEO_NOMINAL_RANGE`), `High Profile`, `Peak-Constrained VBR` generoso (`3–8 Mbps` em 1080p), `0 B-frames`, `Min QP = 14` e `QualityVsSpeed = 50` (zero cores lavadas).
- **Refinamento progressivo 4:4:4 para tela estática (`emit_static_refinement_444`):** após ~200 ms sem movimento, envia camada 4:4:4 sem perda (`KazeTileLz4`, ~198 KB em 1080p) composta sobre o framebuffer H.264 no viewer (`seed_base_bgra`), entregando **SSIM = 1.0000** em texto colorido de 12 px e descartando ao primeiro movimento.
- **Escala inteligente no Viewer (`ScaleMode::Fit`):** nunca estica um stream de resolução menor que a janela (`scale <= 1.0`), preservando nitidez 1:1.
- **Prova objetiva de qualidade (`crates/kaze-codec/tests/quality_etapa1_proof.rs`):**
  - Teste automatizado `selector_1080p30_delivers_1080p30_even_on_relay` aprovado.
  - Medição SSIM/PSNR + imagens lado a lado em `docs/quality-proof/` (Texto 12 px: SSIM `0.4801` → `0.7346` H.264 1080p → **`1.0000`** com 4:4:4).

---

## [2.0.0] - 2026-12-15 (Reforma Completa v2.0 — Fases A a H)

### Resumo das Fases C, D, E, F, G e H
- **Fase C (Viewer completo):**
  - Modos de escala **Ajustar**, **100% (1:1)**, **Preencher (Fill)** e **Tela Cheia (F11)**, Double Buffering GDI anti-flicker, `WM_ERASEBKGND` e coalescência de mouse.
  - Barra flutuante clicável completa: Qualidade (`Auto/720p/1080p/1440p/4K`), FPS (`30/60/90/120`), **4 Perfis** (`Fluido`, `Nítido`, `Economia`, `Jogo`), Monitor, Áudio, Métricas (`Ctrl+Shift+M`) exibindo **"Pedido × Entregue"** e motivo da diferença, e **Tentar Direta**.
  - Normalização automática de IDs de 9 dígitos (`482 917 305` / `482-917-305` / `482917305`).
- **Fase D (Design System Obsidian Ink v2.0):**
  - Tipografia legível (`corpo >= 14 px`, `inputs 16 px`, títulos `22–26 px`), grade de `8 px`, contraste `>= 4,5:1`, estados `hover/focus-visible/active/disabled`, botão primário **Conectar** sempre em destaque, chips de status distintos de botões, temas **Escuro/Claro** e **Escala da UI (`100% / 125% / 150%`)**.
- **Fase E (Logo e Marca v2.0):**
  - Logo redesenhada em grade geométrica (`風` estilizado + elo ciano `#5BC8E8`) em versões clara, escura, monocromática e favicon.
  - Ícones multi-resolução regenerados (`icon.ico` `16/24/32/48/64/128/256 px`, `tray-idle.ico`, `tray-active.ico`, `icon.png`, `icon@2x.png`) embutidos em todos os `.exe`, bandeja, atalhos e instalador.
- **Fase F (Auto-Update com 2 botões + Breakaway + CI E2E):**
  - Interface simplificada para exatamente **2 botões**: **`[Verificar atualizações]`** e **`[Atualizar e reiniciar]`**, com progresso ao vivo, watchdog de 30 s + **"Abrir log"**.
  - `kaze-updater.exe` lançado com `CREATE_BREAKAWAY_FROM_JOB | DETACHED_PROCESS`; Inno Setup reabre `kaze-app.exe --after-update` ao final da instalação silenciosa (`Check: WizardSilent`).
  - Teste E2E automatizado (Job Object + segurança de teclado + `kaze-updater.exe` + rejeição de setup adulterado) integrado ao workflow `.github/workflows/release.yml`.
- **Fase G & H (Instalador v2.0 + Segurança & Diagnóstico `.zip`):**
  - Detecção e instalação automática do **Microsoft Edge WebView2 Runtime** no Inno Setup.
  - Diagnóstico em 1 clique gerando **`KazeLink-Diagnostico.zip`** (`POST /api/diagnose/zip` e `scripts/diagnose.ps1`).
  - Limpeza automática de instaladores legados no `package-windows.ps1`.

---

## [1.1.0] - 2026-12-15 (Fase B — Fluxo de Produto estilo AnyDesk)

### Adicionado e Corrigido
- **Host sempre ouvindo por padrão (estilo AnyDesk):** ao abrir o app, o Host inicia automaticamente em segundo plano na bandeja (`accept_connections = true`), removendo "Pausado" como pré-requisito; controlado por interruptor "Aceitar conexões" + opção "Iniciar com o Windows" (registro `HKCU\...\Run`, sem exigir admin).
- **ID fixo de 9 dígitos (`482 917 305`) + senha temporária renovável:** derivação determinística do fingerprint Ed25519 com normalização automática (`482 917 305` / `482-917-305` / `482917305`).
- **Pop-up de sistema sempre-no-topo com 5 opções (`host_ui.rs` + UI):** `"X quer conectar"` com **Controlar**, **Só ver**, **Por 10 min** (encerra automaticamente após 10 min), **Sempre para este PC** (salva em Dispositivos Confiáveis com auto-aprovação) e **Recusar**.
- **Faixa fixa no Host durante sessão ativa (`HostBannerHandle`):** barra sempre-no-topo exibindo `"Alguém está controlando este PC (Nome) · Ctrl+Alt+Shift+End"` + botão vermelho **"Encerrar"**.
- **Acesso desassistido com Argon2id + Dispositivos Confiáveis com revogação:** senha forte protegida com Argon2id (`POST /api/unattended/password`) e revogação instantânea (`POST /api/trusted/revoke`) em Configurações.
- **Descoberta LAN multi-NIC + Fonte única de presença + Wake-on-LAN:** broadcast UDP direcionado em TODAS as sub-redes físicas (`scan_lan_peers_with_subnets`), heartbeat centralizado a cada 15 s (consistência 100% entre Home e Amigos) e botão **"Acordar e conectar"** (`POST /api/devices/wake-connect`).
- **Correção de versão vazia em Config:** `Versão instalada` sempre preenchida a partir do binário (`v1.1.0`).

---

## [1.0.5] - 2026-12-15

### Corrigido (Eliminação da Tela Piscando Preto + Mouse/Relay Responsivo)
- **Zero tela piscando preto (`kaze-viewer`):** implementado **Double Buffering GDI offscreen** (`CreateCompatibleDC` + `CreateCompatibleBitmap` + `BitBlt` atômico) e interceptação de `WM_ERASEBKGND` (retornando `1`), fonte em cache e `Arc` lock-free para o framebuffer (sem bloquear o decoder durante `StretchDIBits`).
- **Barra flutuante sem pulo de imagem:** a barra superior auto-oculta não desloca mais o vídeo nem as coordenadas de mouse ao aparecer/sumir; clicar no banner do Relay abre a barra na hora.
- **Mouse e cliques sem travamento (`kaze-viewer`, `kaze-net`, `kaze-host`):**
  - Coalescência/throttling de `WM_MOUSEMOVE` (60 Hz em LAN/P2P, 30 Hz em Relay) com envio imediato da coordenada exata antes de cada clique, evitando congestionar o túnel WebSocket com centenas de eventos/s.
  - Loop da janela do Viewer migrado de `PeekMessageW + sleep(4ms)` para `GetMessageW + SetTimer(250ms)` (resposta instantânea e 0% CPU em espera).
  - Backpressure inteligente no `kaze-host` (`SessionSender::is_video_busy()`, fila Relay = 1, IDR limitado a 450 ms): impede tempestades de keyframes IDR sob latência alta e mantém vídeo estável e controle livre mesmo via Relay 443.

---

## [1.0.4] - 2026-12-15

### Corrigido (Segurança Crítica de Entrada Local, Processos Zumbi, Updater Separado e Menus)
- **0. Segurança da Entrada Local (`crates/kaze-input/src/lib.rs`, `kaze-host`):**
  - Hooks `WH_KEYBOARD_LL` e `WH_MOUSE_LL` reescritos para serem **100% lock-free** (apenas atomics + `GetTickCount64`, zero Mutex, zero I/O, zero rede), sempre retornando `CallNextHookEx`.
  - Adicionado **watchdog dedicado** (`kaze-hook-watchdog`): se o message loop do hook ficar sem heartbeat por > 1 s, chama `UnhookWindowsHookEx` automaticamente.
  - Adicionado `install_input_safety_panic_hook()` + rastreamento de teclas remotas seguradas + **`release_stuck_modifier_keys()`** (solta `Ctrl`/`Alt`/`Shift`/`Win` em encerramento normal, desconexão, panic ou kill forçado) — **o teclado local do usuário jamais fica travado**.
- **1. Zero Processos Zumbi & Instância Única Auto-Recuperável (`crates/kaze-app/src/main.rs`):**
  - Win32 **Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`)** anexando todos os processos filhos (`kaze-host.exe`, `kaze-viewer.exe`) ao `kaze-app.exe`.
  - Instância única verifica resposta real `HTTP 200` do app anterior; se a instância antiga estiver travada/zumbi, encerra-a automaticamente e assume — clicar no ícone **sempre abre ou foca o app**.
- **2. Atualizador Independente `kaze-updater.exe` (`crates/kaze-updater`):**
  - Binário dedicado empacotado no instalador e no ZIP portátil.
  - Verifica Ed25519 + SHA-256, grava log detalhado em **`%APPDATA%\KazeLink\logs\update.log`** e progresso em `update-progress.json`, encerra todos os processos Kaze (liberando modificadores de teclado), cria backup, instala em `/VERYSILENT`, valida `--self-check`, faz **rollback automático** em caso de falha e **relança automaticamente o `kaze-app.exe`** (e o Host em segundo plano via `--auto-start-host` se estava ativo!).
- **3. Barra do Viewer 100% Clicável com Menus + "Pedido x Entregue" + LAN 1080p60 Nativa (`kaze-viewer`, `kaze-host`):**
  - Menus popup Win32 reais na barra do Viewer: **Resolução** (`Auto`, `4K`, `2K`, `1080p`, `720p`), **FPS** (`30`, `60`, `Máx`), **Prioridade** (`Fluidez` / `Nitidez`), **Escala** (`Ajustar` / `100%` / `Tela Cheia`), **Monitor** (lista real), **Áudio** (`ON/OFF`), **Tentar Direta** e **Desconectar**.
  - HUD exibe **`Pedido x Entregue`** e o motivo de qualquer diferença (Relay, limite de encoder ou monitor).
  - Na LAN direta, o modo `Auto` usa **resolução nativa do monitor (`1080p60+`, `12 Mbps`)** sem jamais rebaixar para `720p` sem motivo.
- **4. Diagnóstico do motivo LAN no Relay & Alternativas de Internet:**
  - Banner do Relay exibe exatamente por que a LAN direta falhou + botão **"Tentar Direta"**.
  - Criado [`docs/INTERNET_RELAY_ALTERNATIVES.md`](./docs/INTERNET_RELAY_ALTERNATIVES.md) comparando IPv6 P2P, Oracle Cloud Always Free (UDP Relay São Paulo), Cloudflare TURN e VPS barata.

---

## [1.0.3] - 2026-12-15

### Corrigido (Prioridade 1 — LAN Direta, Adaptadores Virtuais e Ordem de Rotas)
- **Descoberta de IPs LAN reais (`crates/kaze-signaling/src/http_client.rs`):** reescrita usando Win32 `GetAdaptersAddresses` para listar todas as interfaces físicas Ethernet/Wi-Fi e **ignorar adaptadores virtuais/VPN** (`VirtualBox`, `Hyper-V`, `vEthernet`, `WSL`, `VMware`, `Docker`, `Tailscale`, `WireGuard`, `OpenVPN`, `ZeroTier`, `Loopback`, `169.254.x.x`).
- **Ordem estrita de preferência no Viewer (`kaze-viewer`):**
  1. **LAN Direta** (todos os candidatos LAN + beacon UDP 45890 ao vivo em paralelo por UDP/QUIC 45891 e TCP/TLS 45892, priorizando mesma sub-rede `/24`)
  2. **P2P Direto** (UDP hole punching com janela real de `3,5 s` antes de recorrer ao relay)
  3. **Relay Cloudflare 443** apenas como último recurso, em **perfil econômico (`720p30`, `1,5 Mbps`)** com faixa de aviso clara e limites documentados em [`docs/CLOUDFLARE_LIMITS.md`](./docs/CLOUDFLARE_LIMITS.md).
- Adicionado botão **"Forçar Direta"** na barra do Viewer e na tela de erro (mostra diagnóstico detalhado quando os PCs estão em sub-redes distintas, ex.: `192.168.1.x` vs `192.168.0.x`), além de **sonda automática em segundo plano** a cada `12 s` para migrar de Relay → LAN assim que a rota direta ficar acessível.

### Corrigido (Prioridade 2 — Imagem Nítida, Stride/Chroma H.264, DPI e Escala)
- **Corrigido bug da faixa verde no topo, listras coloridas e texto fantasma (`crates/kaze-codec/src/h264_mf.rs`):**
  - `MfH264Decoder` agora lê `IMF2DBuffer::Lock2D`, `MF_MT_DEFAULT_STRIDE` e `MF_MT_FRAME_SIZE` (altura alinhada em macrobloco H.264, ex.: `1080 → 1088` e `1366 → 1376`), usando `nv12_to_bgra_strided` sem deslocar o plano UV.
  - `MfH264Encoder` também respeita `in_stride` / `in_plane_h` reais via `bgra_to_nv12_strided_into`.
  - **Proteção contra corrupção H.264 (`kaze-host` + `LatestVideoRxMailbox`):** jamais envia ou entrega P-frames órfãos após descarte; aguarda/solicita IDR limpo (`RequestKeyframe`) mantendo fila zero-lag (máx. 4 frames, flush imediato em novo IDR).
  - Downscale BGRA atualizado de nearest-neighbor para **filtro bilinear 2×2** com dimensões pares.
- **DPI Awareness & Escala (`kaze-host` + `kaze-viewer`):**
  - `SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)` ativado em ambos os binários (elimina corte/zoom em escala 125%/150% do Windows).
  - Modos de escala no Viewer: **Ajustar à janela (letterbox preservando proporção — padrão)**, **100% (1:1 com rolagem por setas)** e **Tela cheia (`F11`)**.
  - `SetStretchBltMode(hdc, HALFTONE)` para texto nítido + mapeamento exato de mouse sobre o retângulo de vídeo real (`map_mouse_to_host`).

### Melhorado (Prioridade 3 — Desempenho & Telemetria)
- Perfil adaptativo por rota no `kaze-host`: **LAN Direta (`10–16 Mbps`, 60 FPS)** vs **P2P (`5–8 Mbps`)** vs **Relay (`1,5 Mbps`, 720p30)**.
- Barra e HUD do Viewer exibindo **rota colorida**, **resolução**, **FPS**, **latência (ms)**, **bitrate (Mbps)** e **codec/encoder**.

---

## [1.0.2] - 2026-12-15

### Corrigido & Melhorado (Fases 0, 1, 2 e 3 — Caminho Principal + Relay 443 + UI Limpa)
- **Fase 0 — Git & Repositório Oficial:**
  - Código publicado em `https://github.com/pureza-discord/kaze-remote` com `.gitignore` rigoroso (zero chaves privadas, tokens ou binários) e licença **CC BY-NC-ND 4.0 + Termos Kaze Link (Copyright 2026 taki — uso gratuito, proibida venda/comercialização por terceiros)**.
- **Fase 1 — Auto-Update + Cloudflare Worker:**
  - `updater.rs`, `package-windows.ps1`, `release.ps1` e `.github/workflows/release.yml` apontados para `pureza-discord/kaze-remote`.
  - Adicionado `scripts/deploy-worker.ps1` para publicar o Worker Cloudflare (`https://kaze-signaling.filipaocav.workers.dev`) com suporte a **Relay WebSocket/HTTPS 443** (`/v1/relay`, Durable Objects) e `/v1/echo`.
- **Fase 2 — Caminho Principal com Fallback Automático:**
  - **Transporte multi-caminho (`crates/kaze-net/src/transport.rs`):** corrida automática entre `(1)` LAN Direta UDP/QUIC (`45891`), `(2)` LAN Direta TCP/TLS 1.3 (`45892`), `(3)` P2P Internet UDP/QUIC com hole punching e `(4)` **Relay Cloudflare WebSocket/HTTPS 443** (atravessa qualquer CGNAT/firewall; eco real verificado em `631,4 ms`).
  - **Host (`kaze-host`):** escuta simultaneamente em `0.0.0.0` e `[::]` (UDP `45891` + TCP `45892`) + Relay 443; aprovação visível via janela Win32 sempre-no-topo (`MessageBoxW`) em corrida com o banner da interface.
  - **Viewer (`kaze-viewer`):** abre na hora com checklist de etapas (`✓`/`•`), botão `Cancelar`, erros em português simples + botão `Diagnosticar`, barra superior que some sozinha (volta ao encostar no topo), **Tela cheia (`F11`)**, indicador do caminho ativo, qualidade, FPS, monitor e áudio.
  - **Bandeja e Instância Única (`kaze-app`):** `CreateMutexW` impede instâncias duplicadas; botão `Sair` pergunta *"Minimizar para a bandeja"* vs *"Sair completamente"*; encerramento limpa `kaze-host.exe`, `kaze-viewer.exe`, janela Edge isolada e remove o ícone da bandeja (`NIM_DELETE`) antes de finalizar.
  - **Diagnóstico integrado + `scripts/diagnose.ps1`:** painel `✓/✗` em 1 clique + script standalone gerando `kaze-diagnostico-<PC>.txt`.
- **Fase 3 — Auditoria & Interface Simplificada:**
  - Home redesenhada para **2 cartões grandes** (*"Controlar outro PC"* e *"Permitir acesso a este PC"*), sem jargão técnico, com detecção automática na LAN e sem exigir IP/MAC manual.
  - Funções ainda não validadas em 2 PCs (aba `Sessão` avançada) **ocultas** na interface e documentadas em [`docs/AUDITORIA_REQUISITOS.md`](./docs/AUDITORIA_REQUISITOS.md).

---

## [1.0.3-stage-c-d] - 2026-12-14

### Adicionado & Corrigido (Etapa C — H.264 HW Real + Validação Carga Pesada/Internet)
- **Encoder H.264 Hardware padrão (`crates/kaze-codec/src/h264_mf.rs`, `kaze-host`, `kaze-viewer`):**
  - Pipeline `MfH264Encoder` (`AMDh264Encoder` / NVENC / QSV) com CBR, GOP 2s e `CODECAPI_AV_LOW_LATENCY_MODE`, somado a `MfH264Decoder` com `MF_LOW_LATENCY=1` como caminho padrão para internet/carga pesada (`CodecPreference::Auto`), mantendo `KazeTileLz4 4:4:4` para modo LAN/fallback.
  - Otimizações de passagem única 2×2 em `bgra_to_nv12_into` / `nv12_to_bgra`, gravação direta em `IMFMediaBuffer` e isolamento do encoder em thread dedicada de SO (`kaze-encode`) via canal limitado (`try_send`) em `kaze-host` para jamais bloquear o canal de input QUIC.
- **Correções críticas descobertas pelo benchmark real (`kaze-net`):**
  - Corrigido bug de enquadramento de **2 bytes** em streams `open_uni()` (`hdr.truncate(VIDEO_CHUNK_HEADER_SIZE)` em `send_video_frame`).
  - Frames H.264/HEVC agora usam sempre `open_uni()` (evitando perda em cascata de P-frames grandes sob perda de pacotes na internet), enquanto `InputDatagram` / `InputAck` e pequenos deltas `KazeTileLz4` permanecem em datagramas QUIC não-blocantes.
  - Adicionado `LatestVideoRxMailbox` consciente de keyframes IDR em `kaze-net` para impedir que P-frames fora de ordem sobrescrevam o keyframe inicial antes do decode.
- **Benchmarks reais executados (`target/release/kaze-bench.exe`, também com modo `--listen` / `--connect`):**
  - `720p60` H.264 HW carga pesada: **`56,8 fps`**, `Glass avg=33,43 ms`, `Input avg=0,303 ms` (`p99=1,179 ms`).
  - `1080p30` H.264 HW carga pesada: **`30,0 fps`** (`4,94 Mbps`), `Glass avg=63,07 ms`, `Input avg=0,286 ms` (`p99=0,766 ms`).
  - `1080p60` H.264 HW carga pesada contínua (RX 550 NV12 CPU→GPU): **`33,5 fps`** (`9,95 Mbps`, `Encode avg=26,02 ms`), `Input avg=0,338 ms` (`p99=1,378 ms`).
  - Internet simulada via proxy UDP FIFO (`30 ms + 1%` perda P2P e `50 ms + 2%` perda Relay): Input RTT `43,46 ms` / `61,19 ms` avg sem head-of-line blocking e bitrate controlado (`4,65` / `1,37 Mbps`).

### Adicionado & Validado (Etapa D — Segurança, Defender e Ciclo Completo)
- Hardening HTTP em `kaze-app` (`is_allowed_local_request` contra DNS Rebinding/CSRF + headers `X-Content-Type-Options: nosniff` e `X-Frame-Options: DENY`).
- Criados [`docs/SECURITY_AND_TRUST.md`](./docs/SECURITY_AND_TRUST.md) (SignPath Foundation, SmartScreen, mitigação Defender) e [`scripts/test-stage-d.ps1`](./scripts/test-stage-d.ps1).
- **`46/46`** testes aprovados (`cargo test --workspace`), varredura real Windows Defender (`MpCmdRun.exe -Scan -ScanType 3`) com **`0` ameaças** nos 5 binários/setup, e teste completo de instalação limpa → HTTP 403 → upgrade `1.0.0 → 1.0.1` → desinstalação mantendo dados → reinstalação → purge aprovado.
- Artefatos finais v1.0.0 atualizados: `KazeLink-Setup-v1.0.0.exe` (**3,89 MB**), `KazeLink-Portable-v1.0.0-win64.zip` (**3,62 MB**), `SHA256SUMS.txt` e `latest.json` (`VERIFY_OK`).

---

## [1.0.2-stage-b] - 2026-12-14

### Adicionado (Etapa B — Auto-Update Seguro via GitHub Releases)
- Repositório oficial apontado exclusivamente para **`pureza-discord/Kaze-Link`** (removidas todas as referências provisórias ao `Kaze-Releases`).
- Ferramenta CLI [`crates/kaze-sign`](./crates/kaze-sign/src/main.rs) (`keygen`, `sign`, `verify`) usando **Ed25519**; chave privada salva fora do Git em `%USERPROFILE%\.kaze-secrets\kaze-link-signing.key` (protegida por `.gitignore` e ACL) e chave pública embutida em [`updater.rs`](./crates/kaze-features/src/updater.rs).
- Engine de atualização em `updater.rs` + endpoints no `kaze-app.exe` + UI Svelte 5 (`TitleBar`, `SettingsView`, `WhatsNewModal`):
  - Checagem ao abrir + a cada **6h + jitter aleatório (0–30 min)** com `ETag` / `If-None-Match` (`HTTP 304`).
  - Canais **Estável** e **Beta**.
  - Bloqueio automático (`HTTP 409`) quando há sessão ativa em andamento, com opção **"Aplicar ao fechar"**.
  - Rejeição obrigatória de URLs externas, assinatura Ed25519 inválida e SHA-256 adulterado.
  - Helper isolado `--apply-helper` com backup, validação `--self-check`, **rollback automático** se a nova versão falhar e tela **"Novidades"** pós-atualização.
- Automação: [`.github/workflows/release.yml`](./.github/workflows/release.yml), [`scripts/release.ps1`](./scripts/release.ps1) e [`docs/RELEASE_GUIDE.md`](./docs/RELEASE_GUIDE.md).
- **Testes reais da Etapa B aprovados:** `ETag 304`, rejeição de assinatura/SHA-256 adulterados, bloqueio `409` em sessão ativa, upgrade real `1.0.0 → 1.0.1` com tela Novidades e rollback automático ao testar versão `1.0.2` quebrada.

---

## [1.0.1-stage-a] - 2026-12-14

### Adicionado (Etapa A — Instalador Profissional Inno Setup)
- Script completo [`installer/kaze-link.iss`](./installer/kaze-link.iss) (Inno Setup 6.7.3) em PT-BR, tema escuro moderno (`WizardStyle=modern dark`) e arte Obsidian Ink (`resources/branding/wizard-sidebar*.bmp`, `wizard-small*.bmp`), licença [`LICENSE`](./LICENSE).
- Instalação em `%LOCALAPPDATA%\Programs\KazeLink` sem exigir administrador (com opção para todos os usuários), componentes opcionais, atalhos, inicialização automática, modo Host em segundo plano, associação `kazelink://`, regras de firewall opcionais (quando admin), upgrade por cima encerrando processos ativos e preservando `%APPDATA%\KazeLink`, desinstalador com escolha de manter/apagar dados e suporte a `/VERYSILENT`.
- Empacotador [`scripts/package-windows.ps1`](./scripts/package-windows.ps1) gerando `dist/KazeLink-Setup-v1.0.0.exe` (**3,80 MB**), `dist/KazeLink-Portable-v1.0.0-win64.zip` (**3,48 MB**), `SHA256SUMS.txt` e `latest.json`.
- **Testes reais da Etapa A aprovados:** instalação limpa em `6,524 s` (`10,84 MB` RAM no `kaze-app.exe` instalado), upgrade `1.0.0 → 1.0.1` com app em execução em `8,683 s` preservando `%APPDATA%\KazeLink`, desinstalação limpa em `6,177 s`.

---

## [1.0.0] - 2026-12-14

### Adicionado (Etapas 7, 8, 9, 10 & 11)
- **Etapa 7 (`apps/desktop` + `crates/kaze-app`):**
  - Interface completa em Svelte 5 (`122 KB` / `41 KB` gzip) com os 6 temas do Kaze Launcher (`Yasuo 風`, `Jett 刃`, `Sakura 桜`, `Sumi 墨`, `Torii 鳥`, `Claro 紙`), densidade compacta/ultra-compacta e animação reduzida.
  - Card de doação Pix reaproveitado de `resources/donate/` (sem pop-ups) e binário unificado `kaze-app.exe` (`1,03 MB`, `10,85 MB` RAM em execução).
- **Etapa 8 (`kaze-features::social` + Views):**
  - Gerenciamento de **Meus Dispositivos** e **Amigos**, deep links `kazelink://connect?...` e convites prontos para WhatsApp e Discord.
- **Etapa 9 (`kaze-features`):**
  - Modo *"Dois PCs, um fluxo"* (`edge_flow.rs`), Wake-on-LAN (`wol.rs`), Telemetria de bateria Win32 (`battery.rs`), Clipboard rico com pausa de privacidade (`clipboard.rs`), Transferência segura com sanitização + SHA-256 (`files.rs`), Gravação local `.krec` (`recording.rs`), Chat/Laser/Quick Actions/Perfil por App (`annotations.rs`).
- **Etapa 10 (`installer/` + `scripts/package-windows.ps1` + `updater.rs`):**
  - Script NSIS `installer/kaze-link.nsi`, empacotador Windows gerando `dist/KazeLink-Portable-v1.0.0-win64.zip` (`3,43 MB`), `SHA256SUMS.txt` e `latest.json` com verificação SHA-256/SemVer.
- **Etapa 11 (`crates/kaze-mobile-ffi` + `docs/MOBILE.md`):**
  - Biblioteca `cdylib`/`staticlib` com header C `kaze_mobile.h` e guia completo Android (JNI/`cargo-ndk`/MediaCodec) e iOS (XCFramework/VideoToolbox).
- **Verificação Final:** `38/38` testes aprovados (`cargo test --workspace`), smoke test HTTP real em `kaze-app.exe` e benchmarks consolidados em [`BENCHMARKS.md`](./BENCHMARKS.md).

---

## [0.2.0-stage6] - 2026-12-14

### Adicionado (Etapas 3, 4, 5 & 6)
- **Etapa 3 (`kaze-signaling` + `kaze-net`):**
  - Servidor minimalista stateless em memória (`SignalingServer` + binário `kaze-signaling.exe` de `672 KB`), com TTL automático e presença online.
  - STUN RFC 5389 (`stun_discover_public_addr` + `run_stun_server`) e UDP Relay opaco E2EE (`run_udp_relay`).
  - `punch_udp_hole`, `connect_smart` (LAN → P2P → Relay) e `ReconnectPolicy` com backoff rápido.
- **Etapa 4 (`kaze-codec` + `kaze-host`):**
  - `AdaptiveController` com modos **Fluidez** (preserva FPS) vs **Nitidez** (preserva resolução) + quantização progressiva (`quant_step`) e **refinamento 4:4:4 lossless sob demanda** após `300 ms` de tela parada.
  - Troca de monitor (`SelectMonitor`) e qualidade (`QualityUpdate`) ao vivo sem derrubar a sessão QUIC.
- **Etapa 5 (`kaze-crypto` + `kaze-proto` + `kaze-host`):**
  - `AccessLevel` (`ViewOnly`, `ViewAndControl`, `FullAccess`), `SessionPolicy` com aprovação interativa, acesso não supervisionado (Argon2id + `TrustedDevice` com revogação instantânea), rate-limiter e notificações em tempo real de `OwnerStateChanged`.
- **Etapa 6 (`kaze-audio`):**
  - `KazeAudioCodec` (20 ms delta-PCM + LZ4, encode `39 µs` / decode `4 µs`), `AudioJitterBuffer` (máximo 2 pacotes = `40 ms`) e `probe_audio_devices()` via WASAPI.
- **Benchmarks Reais (`kaze-bench.exe` — 27/27 testes aprovados):**
  - RAM Idle: `9,00 MB` WS / `2,61 MB` Privada (meta `< 60 MB`)
  - RAM Sessão (Host+Cli): `43,02 MB` WS / `31,73 MB` Privada (meta `< 150 MB`)
  - CPU 1080p60: `1,61%` (meta `< 5%`)
  - Input RTT LAN: `p50 = 0,234 ms` | `p95 = 0,355 ms` | `p99 = 0,836 ms`
  - Signaling Reg+Resolve: `1,00 ms` | STUN: `0,45 ms` | Relay E2EE 1-way: `0,22 ms`

---

## [0.1.0-stage2] - 2026-12-14

### Adicionado (Etapas 1 & 2)
- Identidade visual definitiva **Kaze Link (`風連`)** em `resources/branding/` (`logo-dark.svg`, `logo-light.svg`, versões horizontais, `tray-idle/active.svg/.ico`, `icon.png`, `icon.ico`, `favicon.svg`).
- Reaproveitamento oficial do sistema de doação do Kaze Launcher em `resources/donate/` (`donate.json`, `qr-code.png`, `README.txt`).
- Workspace Rust completo (`Cargo.toml`):
  - `kaze-proto`: protocolo binário compacto separado para vídeo, input (`<= 24 B`), `InputAck` e controle.
  - `kaze-crypto`: Ed25519, TLS 1.3 efêmero para QUIC, códigos de acesso, Argon2id, rate limiter e audit log JSONL.
  - `kaze-capture`: DXGI Desktop Duplication com Dirty Rects, fallback GDI, capturador sintético e `LatestFrameMailbox` (profundidade máxima `1`).
  - `kaze-codec`: probe de Hardware Encoder MFT (`AMDh264Encoder` detectado) + codec `KazeTileLz4` 4:4:4 delta-tile e downscale BGRA.
  - `kaze-net`: transporte QUIC (`quinn`) com datagrams prioritários para input, stream/datagram híbrido zero-queue para vídeo e descoberta LAN (`LanDiscovery`).
  - `kaze-input`: `WindowsInputInjector` (`SendInput` + `KAZE_INPUT_MAGIC`) e `OwnerPriorityGuard` com hooks Win32 (`WH_MOUSE_LL` / `WH_KEYBOARD_LL`, 2s de prioridade do dono + `Ctrl+Alt+Pause`).
  - Binários: `kaze-host.exe` (2,52 MB), `kaze-viewer.exe` (2,51 MB) e `kaze-bench.exe` (2,58 MB).
- **Benchmarks Reais (`kaze-bench.exe` em i7-7700 + RX 550):**
  - RAM Idle: `9,55 MB` WS / `2,67 MB` Privada (meta `< 60 MB`)
  - RAM Sessão (Host+Cli): `52,03 MB` WS / `39,79 MB` Privada (meta `< 150 MB`)
  - CPU 1080p60: `1,14%` (meta `< 5%`)
  - Input RTT LAN: `p50 = 0,223 ms` | `p95 = 0,355 ms` | `p99 = 0,600 ms` (meta `< 20 ms`)
  - `18/18` testes automatizados aprovados (`cargo test --workspace`).

---

## [0.0.0-stage0] - 2026-12-14

### Adicionado (Etapa 0)
- Análise completa da stack e do design system do **Kaze Launcher** (`base.css`, `themes.ts`, `icons.ts`, `SettingsView.svelte`, `donate.ts` e `Kaze-Releases/assets`).
- [`DESIGN.md`](./DESIGN.md) documentando a paleta *Obsidian Ink*, os 6 temas embutidos + personalizado, tipografia, componentes base, diretrizes de animação zero-CPU, reaproveitamento do sistema de doação (`resources/donate`) e layout minimalista do novo app.
- [`ARQUITETURA.md`](./ARQUITETURA.md) com levantamento do hardware/toolchains locais, proposta de arquitetura em Rust (`DXGI` + `D3D11` zero-copy + `QUIC/quinn` + `SendInput`) com UI leve em Tauri v2 / Svelte 5 (ou alternativa nativa Rust), diagrama Mermaid e análise honesta de viabilidade das metas de desempenho.
- [`README.md`](./README.md) com visão geral e checklist das etapas 0 a 11.
