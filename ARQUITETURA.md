# Arquitetura Técnica & Stack — Kaze Link (`風連`)

> **Status:** Arquitetura aprovada (**Rust Core + Janela Nativa D3D11 + QUIC + Tauri v2/Svelte 5**).
>
> **Roadmap de Funcionalidades Exclusivas (Etapa 9):** todas as 9 funcionalidades originais (*Dois PCs, um fluxo*, *Modo Economia extremo*, *Janela individual via WGC*, *Wake-on-LAN*, *Mini-mapa multi-monitor*, *Overlay de métricas*, *Chat & ponteiro-laser*, *Gravação local*, *Atalhos globais & Tela cheia*) + 9 das 10 ideias extras (*Cortina de Privacidade*, *Recorte/PiP*, *Perfil por App*, *Clipboard Rico + Histórico*, *Dropzone Instantânea*, *Telemetria de Bateria*, *Suporte Rápido Portátil*, *Quick Actions de Sistema* e *Refinamento de Texto 4:4:4 sob Demanda*). Monitor Virtual IDD fica como módulo opcional pós-MVP por exigir driver assinado com privilégios de administrador.

---

## 1. Hardware de Referência e Ambiente Local Verificado

Levantamento feito diretamente na máquina de desenvolvimento (`d:\Kaze Remote`):

| Item | Especificação Detectada | Impacto no Projeto |
|---|---|---|
| **OS** | Microsoft Windows 10 Pro (`10.0.19045`) | Alvo principal do MVP; suporta DXGI Desktop Duplication, WGC, Media Foundation e WebView2 |
| **CPU** | Intel Core i7-7700 @ 3.60 GHz (4C / 8T) | Ótimo para medir meta de `< 5%` CPU em 1080p60 com encode por hardware |
| **GPU** | AMD Radeon RX 550 (4 GB VRAM, Driver `31.0.21923.11000`) | Suporta D3D11 + **AMD AMF H.264/HEVC**. Não possui encoder HW AV1 (AV1 será habilitado dinamicamente apenas em GPUs compatíveis, ex.: RTX 40 / RX 7000 / Arc) |
| **RAM** | 16 GB | Permite validar facilmente metas de `< 60 MB` idle e `< 150 MB` em sessão |
| **WebView2** | Microsoft Edge WebView2 Runtime `158.0.4370.61` já instalado | Permite instalador Tauri enxuto sem embutir Chromium |
| **Toolchains instalados** | Node `v24.19.0`, Git, `.NET SDK 11.0`, Python `3.12.10` | Faltam **`rustup` / `cargo`** e **Visual Studio Build Tools (C++ MSVC)** — necessários para compilar a Etapa 1 |

---

## 2. Decisão de Stack: Núcleo Nativo + UI Leve

Para atingir simultaneamente **latência de LAN `< 20 ms`**, **CPU `< 5%`**, **RAM idle `< 60 MB`** e **estética idêntica ao Kaze Launcher**, propõe-se a separação estrita entre o **plano de dados (tempo real)** e o **plano de interface (UI)**.

### 2.1 Comparativo das Opções de UI

| Critério | Opção A (Recomendada): **Rust Core + Janela Vídeo D3D11 + Tauri v2 (Svelte 5)** | Opção B: **Rust Core + UI 100% Nativa (`Slint` ou `egui`)** | Electron (Descartado) |
|---|---|---|---|
| **RAM em idle (tray / daemon)** | **~10–18 MB** (WebView destruída ao fechar/minimizar para bandeja) | **~10–18 MB** | ~120–220 MB |
| **RAM com janela inicial aberta** | ~55–90 MB (processo WebView2) | **~15–30 MB** | ~150–250 MB |
| **RAM em sessão (Host)** | **~35–75 MB** (só daemon + pipeline D3D11) | **~35–75 MB** | ~180–300 MB |
| **Reuso do Design System Kaze** | **100% direto** (Svelte 5 + CSS `--bg/--accent/--gold` + Lucide) | Reescrita total fora de HTML/CSS | 100% |
| **Tamanho do instalador** | **~5–10 MB** (NSIS + binário único Rust) | **~4–8 MB** | ~80–120 MB |
| **Portabilidade Mobile (Etapa 11)** | Core Rust compila para Android/iOS (FFI); UI mobile nativa ou Tauri Mobile | Core Rust igual; UI exige adaptação | Inviável no mobile |

**Recomendação:** **Opção A — Rust (Core/Host/Viewer D3D11) + Tauri v2 (Svelte 5)** com **destruição automática da WebView2 ao minimizar para a bandeja**.
- **Por que funciona:** Na prática, um app de acesso remoto fica 95% do tempo rodando como **host em segundo plano** (bandeja) ou com o **viewer em sessão** (usando janela nativa Direct3D 11 sem WebView2). Assim, o consumo real em idle/host fica na casa de **10–45 MB**, muito abaixo de 60/150 MB, mantendo 100% da beleza visual do Kaze Launcher e reaproveitando Svelte 5 + CSS + sistema de doação.
- *(Se o usuário exigir `< 60 MB` estritos mesmo com a janela inicial aberta na tela, a **Opção B** com Slint/egui é a alternativa direta, mantendo exatamente o mesmo core Rust.)*

### 2.2 Por que Rust no Core (vs. C++)
1. **Zero Garbage Collector:** nenhuma pausa imprevisível no loop de 60–144 FPS ou na fila de mouse/teclado.
2. **Acesso oficial às APIs Windows:** crate oficial `windows` da Microsoft (`DXGI`, `D3D11`, `Windows.Graphics.Capture`, `MediaFoundation`, `SendInput`, `WASAPI`) sem camada extra de abstração.
3. **Memória segura em parser de rede/codec:** reduz drasticamente risco de buffer overflow em pacotes vindos da internet (crítico em segurança).
4. **Ecossistema pronto de transporte moderno:** `quinn` (QUIC/TLS 1.3 em produção), `webrtc-rs` / STUN / ICE-lite, `tokio`.

---

## 3. Visão Geral da Arquitetura (Diagrama)

```mermaid
flowchart LR
  subgraph HOST["Host Windows (Daemon Rust ~10-45 MB)"]
    CAP["DXGI Desktop Duplication / WGC<br/>(Dirty Rects + Frame Skip)"]
    VPROC["D3D11 VideoProcessor<br/>(BGRA -> NV12 + Scale GPU)"]
    ENC["HW Encoder MFT/AMF/NVENC/QSV<br/>(Fallback OpenH264)"]
    AUD["WASAPI Loopback + Opus"]
    INJ["Input Injector (SendInput)<br/>+ Owner Priority Hook (2s)"]
    NET_H["QUIC Transport (quinn)<br/>+ E2EE TLS 1.3 + STUN/Punch"]
    CAP --> VPROC --> ENC --> NET_H
    AUD --> NET_H
    NET_H --> INJ
  end

  subgraph SIGNAL["Sinalização & NAT"]
    LAN["mDNS / UDP Broadcast<br/>(Descoberta LAN Zero-Config)"]
    SIG["Signaling Mínimo<br/>(Stateless / Sem Dados)"]
    RELAY["Relay TURN/UDP<br/>(Fallback E2EE)"]
  end

  subgraph CLIENT["Cliente (Viewer Nativo + UI Kaze)"]
    NET_C["QUIC Transport (quinn)<br/>Datagrams + Streams"]
    DEC["HW Decoder D3D11VA<br/>(Zero-Copy)"]
    SWAP["SwapChain D3D11 Flip Discard<br/>(1-Frame Mailbox)"]
    OUT["Audio Output (Opus -> WASAPI)"]
    INP_C["Mouse/Teclado Capture<br/>(Canal Dedicado)"]
    UI["Tauri v2 + Svelte 5<br/>(Estética Kaze + Tray)"]
    NET_C --> DEC --> SWAP
    NET_C --> OUT
    INP_C --> NET_C
    UI -.IPC Local.- NET_C
  end

  HOST <-->|"LAN Direta (< 20ms)"| CLIENT
  HOST <-->|"P2P Hole Punching (< 80ms)"| CLIENT
  HOST -.-> SIG -.-> CLIENT
  HOST -.-> LAN -.-> CLIENT
  HOST -.->|"Fallback se CGNAT Simétrico"| RELAY -.-> CLIENT
```

---

## 4. Subsistemas Técnicos Detalhados

### 4.1 Captura, Processamento GPU e Encode (Zero-Copy + Zero-Queue)
1. **Captura de Tela Inteira:** `IDXGIOutputDuplication` (DXGI Desktop Duplication).
   - Lê `AcquireNextFrame` com metadados `DirtyRects` e `MoveRects`.
   - **Economia Extrema:** se `AccumulatedFrames == 0` e nenhum dirty rect foi gerado (tela estática), **nenhum frame é processado ou enviado**. Apenas um heartbeat leve mantém a conexão.
   - Suporte a múltiplos monitores (um duplicator ativo por monitor selecionado, troca rápida sem reconexão).
2. **Captura de Janela Individual (Etapa 9):** `Windows.Graphics.Capture` (`GraphicsCaptureItem::CreateForWindow`).
3. **Pipeline 100% na GPU (sem copiar pixels para a RAM da CPU):**
   - Textura capturada (`ID3D11Texture2D` BGRA) → `ID3D11VideoProcessor` realiza conversão de cor (`BGRA → NV12`) e redimensionamento (`4K / 2K / 1080p / 720p`) diretamente na VRAM.
   - A textura NV12 resultante é entregue via `IMFDXGIDeviceManager` ao **Hardware Encoder MFT** (ou SDK direto AMD AMF / NVENC / Intel QSV se necessário ajuste fino de baixa latência).
   - Configuração obrigatória de baixa latência: `CODECAPI_AVLowLatencyMode = TRUE`, `0` B-frames, controle de bitrate VBR/CBR restrito, intra-refresh ou IDR imediato sob perda de pacote (`PLI`).
   - **Fallback software:** `OpenH264` / `x264` (`preset=ultrafast`, `tune=zerolatency`) ativado apenas se a máquina não possuir encoder HW funcional.
4. **Política Zero-Queue (nunca acumular atraso):**
   - Entre **Captura → Encode**: buffer **mailbox de 1 único slot** com sobrescrita (`latest-wins`). Se o encoder ainda estiver ocupado, o frame intermediário é descartado antes de gastar energia/banda.
   - Entre **Rede → Decode → Render**: mailbox de 1 slot + `IDXGISwapChain1` com `DXGI_SWAP_EFFECT_FLIP_DISCARD`, `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT` e `SetMaximumFrameLatency(1)`.
   - **Regra de ouro:** preferir pular 1 frame de vídeo a atrasar o controle em 16 ms.

### 4.2 Transporte de Rede & NAT Traversal
Por que **QUIC (`quinn` sobre UDP)** em vez de WebRTC pesado ou TCP:
- **Zero Head-of-Line Blocking:** cada canal lógico é isolado:
  1. **QUIC Unreliable Datagrams (RFC 9221) — Prioridade 0:** eventos de mouse/teclado (não ficam presos atrás de retransmissão de vídeo).
  2. **QUIC Unreliable Datagrams / Unidirectional Streams efêmeros — Prioridade 1:** pacotes FEC/slice de vídeo (frame atrasado é cancelado via `RESET_STREAM` ou descartado por deadline) e frames Opus de áudio (20 ms).
  3. **QUIC Bidirectional Streams — Prioridade 2:** handshake, permissões dinâmicas, chat, clipboard.
  4. **QUIC Bulk Streams — Prioridade 3 (congestion-paced):** transferência de arquivos, sem saturar o canal de input nem o vídeo.
- **NAT Traversal no mesmo socket UDP:**
  - **Na LAN (PC ↔ Notebook em casa):** descoberta local via mDNS/UDP multicast + conexão direta por IP local (`< 2 ms` RTT), sem depender de internet.
  - **Na Internet:** servidor de sinalização mínimo (WebSocket HTTPS stateless) coordena troca de candidatos ICE-lite (STUN + UDP Hole Punching). Após o furo no NAT, o socket UDP é entregue ao `quinn` (sem abrir portas manualmente no roteador).
  - **Fallback Relay:** se ambos os lados estiverem atrás de NAT simétrico estrito, um relay UDP mínimo encaminha os pacotes **já criptografados ponta-a-ponta (E2EE)**.
- **Reconexão automática:** QUIC Connection Migration / reconexão rápida em caso de troca de Wi-Fi ou queda momentânea sem encerrar a sessão visual do usuário.

### 4.3 Qualidade Adaptativa & Perfis (Seção 5)
- Resoluções selecionáveis: **4K (2160p)**, **2K (1440p)**, **1080p**, **720p** e **Automático**.
- FPS selecionável: **30**, **60**, **Máximo do monitor/hardware** (ex.: 120/144 Hz).
- Preferência de adaptação:
  - **Fluidez:** reduz resolução/qualidade antes de reduzir FPS (mantém 60 FPS estáveis).
  - **Nitidez:** reduz FPS antes de reduzir resolução (mantém texto/código nítido).
- Loop de controle adaptativo (a cada 250 ms): observa RTT, jitter, perda de datagrams e tempo de fila de envio → ajusta bitrate alvo no encoder em tempo real sem reinicializar o pipeline.

### 4.4 Input Dedicado & Regra de Prioridade do Mouse (Seção 6)
- **Captura no Cliente:** captura de mouse (absoluto normalizado `[0..65535]` e relativo quando em cursor travado/jogos) + teclado por scan code físico (evita bugs de layout ABNT2 vs US) + roda do mouse + atalhos de sistema configuráveis.
- **Injeção no Host:** `SendInput` Win32 marcando todos os eventos com `dwExtraInfo = 0x4B415A45` (`"KAZE"`).
- **Regra de Prioridade Total do Dono (Host):**
  - Thread dedicada no host instala hooks leves `WH_MOUSE_LL` e `WH_KEYBOARD_LL`.
  - Sempre que chega um evento **físico** do dono (onde `LLMHF_INJECTED` / `LLKHF_INJECTED` é falso **e** `dwExtraInfo != 0x4B415A45`):
    1. O host muda instantaneamente o estado para `OwnerOverride` (duração padrão: `2000 ms`, configurável pelo usuário).
    2. Todo pacote de input remoto é **ignorado imediatamente** enquanto o timer estiver ativo (zero briga de cursor!).
    3. Um datagrama de status é enviado ao cliente e ao overlay do host exibindo quem detém o controle e o tempo restante até liberar.
  - **Atalho de emergência:** combinação local no host (ex.: `Ctrl+Alt+Pause`) monitorada no mesmo hook corta a sessão imediatamente e revoga temporariamente novas conexões até liberação manual.
- **Permissões dinâmicas em sessão:** alternância em tempo real de *Visualizar*, *Controlar*, *Áudio*, *Microfone*, *Clipboard*, *Arquivos*, *Bloquear entrada física do host* (apenas quando explicitamente autorizado) e *Reiniciar/Desligar*.

### 4.5 Segurança & Privacidade (Seção 8)
- **Identidade Criptográfica:** cada instalação gera localmente um par de chaves **Ed25519** (armazenado no Windows DPAPI / cofre local).
- **E2EE Real em Tudo:** sessão QUIC usa **TLS 1.3 (X25519 + ChaCha20-Poly1305 / AES-256-GCM)**. Para conexões via código curto, a autenticação usa **PAKE (SPAKE2)** sobre o código efêmero + verificação de identidade; para dispositivos salvos ("Meus Dispositivos") e amigos, usa pinning de chave pública Ed25519 mútua.
- **Código de Acesso:** gerado via CSPRNG, renovável a qualquer momento, com expiração configurável e **rate-limit + backoff/bloqueio progressivo** após tentativas erradas.
- **Acesso Não Supervisionado (Notebook do usuário):** desativado por padrão; exige senha própria (hash **Argon2id** com salt local) + lista explícita de dispositivos autorizados (revogáveis com 1 clique).
- **Auditoria Local:** log em JSONL/SQLite registrando dispositivo remoto, fingerprint, horários de início/fim e permissões concedidas. Zero telemetria externa, zero coleta de dados pessoais.

---

## 5. Análise Honesta de Viabilidade das Metas (Seção 4)

| Meta do Projeto | Viabilidade | Estimativa Esperada | Ressalvas / Condições Reais |
|---|---|---|---|
| **RAM idle `< 60 MB`** | **Viável** | `10–18 MB` (tray/daemon) / `55–90 MB` (janela UI aberta) | Com Tauri v2, ao fechar/minimizar para a bandeja destruímos a WebView2 mantendo o daemon Rust vivo. Se precisar `< 60 MB` até com a janela aberta, usar Opção B (UI nativa Slint/egui). |
| **RAM sessão (host) `< 150 MB`** | **Viável** | `35–75 MB` | Sem WebView2 aberta durante a sessão, apenas buffers D3D11 + encoder MFT + QUIC. |
| **CPU 1080p60 `< 5%`** | **Viável (com HW)** | `1,5% – 4,5%` no i7-7700 + RX 550 | Depende de pipeline **zero-copy GPU** (`DXGI → VideoProcessor → HW MFT`). Em fallback software (CPU pura) será ~15–35%. |
| **4K60 na RX 550** | **A validar em benchmark** | `4K30` garantido; `4K60` depende da VCE 3.4 | A Radeon RX 550 (Polaris/VCE 3.4) possui limite de throughput em 4K60 H.264/HEVC dependendo da complexidade da cena; testaremos na Etapa 4 com fallback automático para 4K30 ou 1440p60. |
| **Latência input LAN `< 20 ms`** | **Viável** | `1 – 5 ms` | Cabo Ethernet ou Wi-Fi 5/6 bom usando datagrams QUIC prioritários + `SendInput`. |
| **Latência glass-to-glass internet `< 80 ms`** | **Viável (condicional ao RTT)** | `~18–30 ms + RTT` (P2P direto) | Captura + encode HW + decode HW + Flip Discard somam ~15–28 ms. Em rotas P2P com RTT `< 50 ms` fica abaixo de 80 ms; em rotas interestaduais/internacionais ou relay com RTT `> 60 ms`, a física da rede impede `< 80 ms`. |
| **Zero frames acumulados em fila** | **Viável** | `0–1` frame em voo | Garantido por mailbox de 1 slot com descarte + `FLIP_DISCARD` (`latency=1`). |
| **Tamanho do instalador** | **Viável** | `~5 – 10 MB` (Setup NSIS) | Usando WebView2 já instalada no Windows 10/11 ou UI nativa Rust. |

---

## 6. Estrutura de Diretórios Planejada (Workspace Cargo + App)

```text
d:\Kaze Remote\
├── DESIGN.md                  # Design system Obsidian Ink & identidade
├── ARQUITETURA.md             # Este documento
├── README.md                  # Visão geral e progresso por etapas
├── CHANGELOG.md               # Histórico de versões e entregas por etapa
├── Cargo.toml                 # Workspace Rust (quando iniciar Etapa 1)
├── crates/
│   ├── kaze-proto/            # Mensagens binárias, codecs de controle e versões
│   ├── kaze-crypto/           # Ed25519, TLS 1.3, SPAKE2, Argon2id, logs locais
│   ├── kaze-capture/          # DXGI Desktop Duplication, dirty rects, WGC
│   ├── kaze-codec/            # D3D11 VideoProcessor, MFT HW Encode/Decode, OpenH264 fallback
│   ├── kaze-net/              # QUIC (quinn), mDNS LAN, STUN/ICE-lite, hole punching, ABR
│   ├── kaze-input/            # SendInput, scan codes, Priority Hook (2s), emergência
│   ├── kaze-audio/            # WASAPI loopback/playback + Opus (Etapa 6)
│   ├── kaze-host/             # Serviço/Daemon do host
│   ├── kaze-viewer/           # Janela nativa D3D11 + captura de input do cliente
│   └── kaze-signaling/        # Servidor de sinalização mínimo + relay (Etapa 3)
├── apps/
│   └── desktop/               # Tauri v2 + Svelte 5 (UI Kaze + Tray + Updater)
├── resources/
│   ├── branding/              # Logos SVG (claro/escuro), ícones tray, .ico
│   └── donate/                # Reaproveitado de kaze-launcher/resources/donate
└── scripts/
    └── bench/                 # Scripts automatizados de benchmark por etapa
```

---

## 7. Plano de Execução e Critérios de Benchmark por Etapa

Nenhuma etapa avança sem **testes unitários + integração + teste real Desktop ↔ Notebook** e relatório com medições reais:

- **Etapa 0 (Atual):** `DESIGN.md`, `ARQUITETURA.md`, escolha do nome, stack de UI e roadmap de funcionalidades exclusivas.
- **Etapa 1 (Protótipo Vídeo LAN):** Captura DXGI + VideoProcessor + HW Encode H.264 + QUIC LAN + Janela D3D11. *Bench: RAM idle/sessão, CPU 1080p60, zero fila.*
- **Etapa 2 (Input & Latência):** Canal dedicado de mouse/teclado + `SendInput` + timestamp de medição real. *Bench: latência de input LAN `< 20 ms`.*
- **Etapa 3 (Sinalização & Internet P2P):** Código curto, servidor de sinalização mínimo, STUN + hole punching + fallback relay E2EE. *Bench: glass-to-glass internet `< 80 ms` em P2P.*
- **Etapa 4 (Qualidade & ABR):** Seletor 4K/2K/1080p/720p/Auto, 30/60/Max FPS, Fluidez vs Nitidez, multi-monitor.
- **Etapa 5 (Permissões & Prioridade do Mouse):** Aprovação do host, permissões granulares ao vivo, regra dos `2 s` do dono, atalho de emergência.
- **Etapa 6 (Áudio):** WASAPI loopback + Opus + toggle bidirecional (áudio remoto e microfone).
- **Etapa 7 (UI Final Kaze + Logo + Doação):** Interface Svelte 5 completa com os 6 temas Kaze, logo definitiva e card de doação reaproveitado.
- **Etapa 8 (Amigos, Dispositivos & Convites):** Meus dispositivos, senha fixa para acesso não supervisionado, amigos online, deep link `kaze://` e compartilhamento.
- **Etapa 9 (Funcionalidades Exclusivas):** Implementação por prioridade aprovada pelo usuário.
- **Etapa 10 (Segurança, Hardening, Instalador & Auto-Update):** Auditoria criptográfica, rate-limit, instalador leve NSIS + portátil + auto-update.
- **Etapa 11 (Mobile):** Cliente Android/iOS reutilizando o core Rust via FFI.

---

## 8. Estado Final Implementado & Descobertas Reais (Etapas A–D)

- **Codec Híbrido Real (`kaze-codec`):**
  - `HybridVideoEncoder` / `HybridVideoDecoder` usam **`MfH264Encoder` / `MfH264Decoder`** (Media Foundation hardware MFT: `AMDh264Encoder`, NVENC, QuickSync) com CBR/GOP/low-latency por padrão para internet/streaming, mantendo `KazeTileLz4 4:4:4` para LAN com refinamento lossless.
  - Em `kaze-host`, a codificação roda em thread de SO dedicada (`kaze-encode`) separada do runtime Tokio/QUIC, impedindo qualquer bloqueio no canal prioritário de `InputDatagram` (`avg 0,28–0,37 ms` na LAN mesmo com 70 Mbps de vídeo).
- **Transporte & Mailbox (`kaze-net`):**
  - `send_video_frame` envia frames H.264/HEVC por streams unidirecionais QUIC efêmeros (`open_uni`) com recuperação transparente de perda de pacotes, enquanto `InputDatagram` / `InputAck` e pequenos deltas `KazeTileLz4` usam datagramas não-blocantes.
  - `LatestVideoRxMailbox` garante profundidade zero-queue preservando keyframes IDR não consumidos mesmo com chegada assíncrona fora de ordem.
- **Hardware Reality Check (AMD Radeon RX 550):**
  - No estágio atual, a conversão BGRA→NV12 acontece na CPU com upload via `MFCreateMemoryBuffer`: **720p60** sustenta **`56,8 fps`** (`13,49 ms` encode) e **1080p30** sustenta **`30,0 fps`** (`4,94 Mbps`), enquanto **1080p60 com movimento contínuo em 100% da tela** atinge **`33,5 fps`** (`26,02 ms` encode). Próxima evolução natural pós-v1.0.0: passagem zero-copy GPU (`IMFDXGIBuffer`) direto de `IDXGIOutputDuplication` para o encoder MFT.
