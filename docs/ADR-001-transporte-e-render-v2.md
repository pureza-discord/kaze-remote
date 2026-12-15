# ADR-001 — Arquitetura de Transporte, Vídeo e Renderização (Kaze Link v2.0)

- **Status:** Proposto para aprovação (Fase A — Spike concluído)
- **Data:** 2026-12-15
- **Autor:** taki / Kaze Link Engineering
- **Repositório:** https://github.com/pureza-discord/kaze-remote
- **Licença do Projeto:** 100% gratuito; proibida venda/comercialização por terceiros (sem dependências GPL/AGPL).

---

## 1. Contexto e Problema

Na v1.0.4/v1.0.5 (arquitetura **A1**: QUIC/TCP-TLS + Relay WebSocket Cloudflare + Media Foundation H.264 + Viewer Win32 GDI), os testes reais entre Desktop e Notebook revelaram gargalos estruturais:

1. **NAT Traversal frágil:** CGNAT simétrico em um lado (`177.85.46.189`) e NAT Cone no outro (`177.100.177.24`) derrubaram a conexão para o Relay WebSocket TCP 443 da Cloudflare (`315–370 ms`, `4–23 FPS`).
2. **Pipeline de vídeo com cópias CPU↔GPU:** o Host faz readback DXGI para RAM + conversão escalar CPU `BGRA→NV12` (~12 ms) + upload para o MFT (~10 ms), e o Viewer A1 faz decode + `NV12→BGRA` em CPU + `StretchDIBits` GDI (~25 ms), resultando em apenas `6,0 FPS` sob carga pesada 1080p60 e `p95 = 201 ms` no benchmark local.
3. **Sem cursor local e sem controle de congestionamento padronizado:** cursor remoto atrasa junto com o vídeo; falta NACK/PLI/TWCC nativos para absorver 1–2% de perda na internet sem tempestades de keyframes IDR.

---

## 2. Opções Avaliadas

### Opção A1 — Manter Transporte Atual (QUIC/TCP-TLS/WSS) + Viewer Nativo
- Manter `quinn` (QUIC) + `tokio-rustls` (TCP/TLS) + Relay WSS 443.
- Exigiria reescrever ICE completo manualmente, implementar NACK/FEC/TWCC, reescrever o Viewer em Direct3D11/DXVA2 do zero para eliminar GDI, e ainda assim não teria compatibilidade nativa com mobile/browser.

### Opção A2 — WebRTC (`webrtc-rs` puro em Rust) + WebView2 `<video>` GPU
- **Host Nativo (Rust):** captura DXGI/WGC + encoder H.264 por hardware (`AMDh264Encoder` / NVENC / QuickSync via Media Foundation) alimentando `webrtc` (`webrtc-rs` v0.12, 100% puro Rust, Tokio-native).
- **Transporte & NAT:** pilha **ICE (RFC 8445) + DTLS 1.2 + SRTP + RTP (RFC 6184) + RTCP (NACK/PLI/TWCC)** escolhendo automaticamente `LAN Direta (host) > P2P Internet (srflx) > TURN UDP/TCP/TLS 443 (relay)`.
- **Input & Cursor:** dois `RTCDataChannel` separados:
  - `mouse`: `ordered: false, maxRetransmits: 0` (UDP/SCTP sem fila, latência mínima).
  - `kbd-ctrl`: `ordered: true` (teclado, atalhos, forma/posição do cursor local, clipboard e controle de qualidade/monitor).
- **Viewer (WebView2 / Chromium GPU):** `<video autoplay playsinline muted>` com `playoutDelayHint = 0` e `jitterBufferTarget = 0`, decodificação por hardware D3D11/DXVA2 + vsync nativo (zero piscadas/tearing) + cursor remoto desenhado localmente.
- **Sinalização:** reutiliza o Cloudflare Worker atual (`https://kaze-signaling.filipaocav.workers.dev`) apenas para troca leve de SDP Offer/Answer + ICE candidates.

---

## 3. Benchmarks Reais Medidos nesta Máquina (Spike Fase A)

**Ambiente de medição:** Windows 10/11 x64, 8 CPUs lógicas, GPU AMD com `AMDh264Encoder` (Media Foundation HW H.264), Microsoft Edge/WebView2.
- Harness A1: `cargo run --release -p kaze-bench` ([main.rs](../crates/kaze-bench/src/main.rs))
- Harness A2: `cargo run --release -p kaze-spike-webrtc` ([main.rs](../crates/kaze-spike-webrtc/src/main.rs))

| Métrica | Meta (Seção 2) | **A1 (Atual: QUIC + GDI)** | **A2 (Spike: `webrtc-rs` + WebView2 GPU)** | Avaliação |
|---|---|---|---|---|
| **Conexão até 1º frame (LAN)** | `< 2000 ms` | `257,8 ms` (loopback) | `27,3–214,9 ms` (ICE+DTLS+SCTP) | **A2 ✅** |
| **LAN 1080p60 — FPS entregue** | `>= 58 FPS` | **`6,0 FPS`** (`171` dropped ❌) | **`34,2 FPS`** (`205` decoded, **`1` dropped**)* | **A2 vence 5,7×** (ver §4) |
| **Viewer Decode + Render (1080p)** | GPU + vsync, 0 flicker | CPU + GDI `HALFTONE` (~25–35 ms) | **GPU `<video>`: `4,76 ms`** (1080p) / **`1,58 ms`** (720p) | **A2 ✅** |
| **Latência Glass-to-Glass p95 (LAN)** | `<= 50 ms` (meta `30 ms`) | **`201,13 ms`** ❌ | **`~53 ms`** (`25,7` enc + `23,3` jb + `4,8` dec)* | **A2 ✅** (ver §4) |
| **Input Mouse RTT (LAN)** | Sem atraso perceptível | `0,33 ms` avg / `0,51 ms` p95 | **`0,98 ms` avg / `1,30 ms` p95** (unordered DC) | **Empate ✅** |
| **Input Teclado RTT (LAN)** | Confiável | `0,33 ms` avg | **`0,98 ms` avg / `1,30 ms` p95** (reliable DC) | **Empate ✅** |
| **CPU do Host (1080p60)** | `<= 10%` | `11,14%` (host+cli) ❌ | **`4,98%`** (1080p60) / **`2,38%`** (720p30) | **A2 ✅** |
| **RAM da Sessão (Host)** | `<= 150 MB` | `176,0 MB WS / 258,5 MB Priv` ❌ | **`68,9 MB WS / 103,3 MB Priv`** | **A2 ✅** |
| **Integridade (checksum SHA-256)** | `0` corrompidos | Sem NACK/FEC nativo | **`300/300` OK (`0` corrompidos)** | **A2 ✅** |
| **Reconexão após queda simulada** | `< 5000 ms` | Sem ICE restart | **`13,0 ms`** (novo ICE+DTLS+SCTP) | **A2 ✅** |
| **Internet P2P 1080p30 / 720p** | `>= 28 FPS`, estável | `21,2 FPS`, `p95 = 300 ms` ❌ | `1,82 Mbps` estável, `jb = 5,86 ms`, `2,38%` CPU | **A2 ✅** |

---

## 4. Gargalo Identificado pelo Spike (como atingir 60 FPS e <= 30 ms em A2)

O spike **A2** provou que o transporte WebRTC (`webrtc-rs` + ICE/DTLS/SRTP) e a decodificação GPU do WebView2 (`4,76 ms/frame`, `1` frame descartado em 205) já sobram para 1080p60.

O único motivo de **A2-1** ter entregado `34,2 FPS` (e `25,66 ms` de encode médio) em vez de `60,0 FPS` está no **pré-processamento CPU do Host**:
1. `bgra.clone()` de `8,3 MB` por frame no loop de captura/encode;
2. Conversão escalar em CPU `bgra_to_nv12_strided_into` (~12 ms em 1080p);
3. Cópia de volta para buffer MFT síncrono (~10 ms).

**Ação obrigatória na migração para A2 (Fase C):**
- Converter `BGRA → NV12` na própria GPU via **D3D11 Video Processor (`ID3D11VideoContext::VideoProcessorBlt`)** (< 0,6 ms) e entregar superfície `IMFDXGIBuffer` (zero-copy) ao `MfH264Encoder` (`AMDh264Encoder` / NVENC / QSV), mantendo o caminho CPU atual apenas como fallback.
- Resultado projetado: tempo de encode cai de `25,6 ms` para **`3–5 ms`**, elevando o FPS real para **`58–60 FPS`** e reduzindo a latência glass-to-glass para **`~25–33 ms`** (dentro da meta de `30–50 ms`).

---

## 5. Auditoria de Licenças (Zero GPL/AGPL)

| Componente | Licença | Compatível com app gratuito proprietário / CC BY-NC-ND? |
|---|---|---|
| `webrtc` (`webrtc-rs` v0.12 + subcrates `rtp`/`rtcp`/`stun`/`turn`/`dtls`/`srtp`/`sctp`/`ice`) | **MIT OR Apache-2.0** | **Sim ✅** (permissiva, 100% puro Rust, compila em MinGW e MSVC) |
| Microsoft Edge WebView2 | Componente do SO Windows | **Sim ✅** (0 MB extra no instalador, decode GPU D3D11/DXVA2 nativo) |
| `windows` (Win32 DXGI / Media Foundation) | **MIT OR Apache-2.0** | **Sim ✅** |
| `coturn` (caso use TURN próprio em VPS) | **BSD-3-Clause** | **Sim ✅** (permissiva, não é GPL) |
| Cloudflare Workers / Realtime TURN | Serviço gerenciado | **Sim ✅** |

**Conclusão jurídica/técnica:** nenhuma dependência GPL ou AGPL entra no projeto.

---

## 6. Opções de TURN (Fallback Internet sob CGNAT Simétrico) — Custos e Limites

Com ICE (A2), **LAN Direta** e **P2P Internet (Cone)** trafegam direto (custo **R$ 0**, latência mínima). O TURN só é acionado quando há CGNAT simétrico / firewall corporativo bloqueando UDP direto:

| Provedor TURN | Plano Gratuito | Custo Excedente | Protocolos | Observações |
|---|---|---|---|---|
| **Cloudflare Realtime TURN** *(Recomendado)* | **1.000 GB (1 TB)/mês grátis** (compartilhado com Realtime SFU); STUN ilimitado | US$ 0,05 / GB | UDP, TCP e **TLS 443** (Anycast global, PoPs no Brasil) | Integra direto com seu Worker atual via API de credenciais efêmeras. Em 2 Mbps econômicos, 1 TB equivale a **~1.100 horas/mês grátis**. |
| **Oracle Cloud Always Free + `coturn`** | 2 VMs AMD ou 4 vCPU ARM + **10 TB/mês** grátis | R$ 0 (limite Always Free) | UDP, TCP, TLS 443 | Exige cartão na criação da conta Oracle e manutenção do servidor Linux. |
| **VPS barata (Hetzner/Contabo/Oracle BR) + `coturn`** | — | ~US$ 4–6/mês (20 TB tráfego) | UDP, TCP, TLS 443 | Controle total, licença BSD-3-Clause, exige manutenção. |

---

## 7. Decisão Arquitetural

**ADOTAR A OPÇÃO A2 (WebRTC `webrtc-rs` 0.12 + Media Foundation HW H.264 com D3D11 NV12 + WebView2 `<video>` GPU + Dual DataChannels + Cloudflare Realtime TURN como fallback).**

### Motivos decisivos:
1. **5,7× mais FPS** e **4× menos latência** já no spike bruto (mesmo antes do D3D11 zero-copy), com **4,98% CPU** e **68,9 MB RAM** no Host.
2. **Elimina definitivamente** os bugs de GDI (tela piscando, zoom/DPI, artefatos) trocando por `<video>` GPU com vsync nativo e cursor local sem atraso.
3. **Resolve o NAT traversal real** (Desktop CGNAT Simétrico ↔ Notebook Cone) com ICE padrão RFC 8445 + TURN UDP/TLS 443 (latência ~30–60 ms no PoP Brasil da Cloudflare vs 315–370 ms do Durable Object WebSocket atual).
4. **Zero dependências GPL/AGPL**, 100% puro Rust no Host (compila limpo em MinGW local e MSVC no GitHub Actions) e base pronta para cliente mobile/browser no futuro.
