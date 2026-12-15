# Relatório do Gate A — Validação Medida (A2 / WebRTC + D3D11 GPU NV12)

- **Data:** 2026-12-15
- **Ambiente medido (Máquina 1 — Desktop):** Windows x64, 8 CPUs lógicas, GPU AMD (`AMDh264Encoder`), Microsoft Edge/WebView2.
- **Harness:** `crates/kaze-spike-webrtc` (modos `--bench`, `--host`, `--viewer`).
- **Status:** Validação local (1 máquina) concluída; **validação em 2 máquinas (Desktop ↔ Notebook na LAN + Notebook como Host + queda real de Wi-Fi) aguardando sua execução com o roteiro abaixo.**

---

## 1. Tabela Final: Medido × Meta (Gate A)

| # | Requisito / Métrica | Meta | **Medido (A2 — WebRTC + D3D11 GPU NV12)** | Status |
|---|---|---|---|---|
| 1a | **BGRA → NV12 na GPU (D3D11 Video Processor)** | Ativo no hardware | `AMDh264Encoder [D3D11-GPU-NV12]` (`ID3D11VideoContext::VideoProcessorBlt` + `IMFDXGIDeviceManager` + `MFCreateDXGISurfaceBuffer`) | **OK ✅** |
| 1b | **CPU do Host em 1080p60** | `<= 10%` | **`1,81% – 2,70%`** (caiu de `4,98%` CPU-NV12 e `11,14%` A1) | **OK ✅** |
| 1c | **RAM do Host na sessão** | `<= 150 MB` | **`89,9 – 91,6 MB WS`** (A2-1a) | **OK ✅** |
| 1d | **FPS entregue 1080p60 (LAN)** | `>= 58 FPS` | **Host enviou `55,8 FPS`** (`18,45 ms` encode médio); **WebView2 decodificou `34,8–70,3 FPS`** (`dropped=1`)* | **Parcial ⚠️** (ver nota abaixo) |
| 2a | **Glass-to-Glass real (barcode visual no frame)** | `p95 <= 50 ms` | **Padrão:** `min=54 / avg=121,1 / p95=184 / p99=205 ms` (`n=79, corrompidos=0`)<br>**`playoutDelayHint=0`:** `min=81 / avg=110,2 / p95=136 / p99=139 ms` (`n=122, corrompidos=0`) | **Reduziu `-48 ms` no p95; ainda > 50 ms ⚠️** (ver nota) |
| 2b | **Efeito do Jitter Buffer mínimo** | Redução comprovada | `JitterBuf`: **`35,97 ms → 27,16 ms` (`-24,5%`)**; `G2G p95`: **`184 ms → 136 ms` (`-26,1%`)** | **OK ✅** |
| 2c | **Input Mouse / Teclado (DataChannels)** | Sem atraso perceptível | Mouse (unordered, `maxRetransmits=0`): **`0,92 ms avg / 1,00 ms p95`**<br>Teclado (reliable): **`1,04 ms avg / 1,00 ms p95`** | **OK ✅** |
| 3 | **Modos `--host` / `--viewer` + ICE LAN Direta** | Par `host <-> host`, `relay=false` | Implementado; loopback provou `local=prflx <-> remote=host (udp) | relay=false`; **2 PCs pendente do seu teste** | **Pronto p/ 2 PCs ⏳** |
| 4 | **Host no Notebook (GPU/encoder, FPS, CPU)** | Relatar encoder + FPS + CPU | Modo `--host --dxgi` imprime a cada 2 s `Encoder \| Res \| FPS \| Encode ms \| CPU% \| RAM` | **Pronto p/ Notebook ⏳** |
| 5 | **Rede Degradada (`30 ms`, `±8 ms` jitter, `1,5%` perda + rajada)** | `>= 28 FPS`, `0` corrompidos | **`29,3–29,5 FPS`**, **`0` corrompidos**, `min=16 / avg=34,4 / p95=50 / p99=59 ms`, **recuperação pós-rajada: `64,5 ms`** | **OK ✅** |
| 6 | **Reconexão após queda** | `< 5000 ms` | **`12,5 – 212,4 ms`** (simulado); auto-reconexão implementada no `--viewer` para teste real de Wi-Fi | **OK local / ⏳ Wi-Fi real** |
| 7 | **Isolamento atrás de `trait` + avaliação `webrtc-rs` vs `str0m`** | Trait pronta + análise | `RtcTransport` / `RtcSession` em `crates/kaze-spike-webrtc/src/rtc_trait.rs` + análise na §2 | **OK ✅** |
| 8 | **Cloudflare Realtime TURN (Worker secrets, 0 segredo no app/Git)** | `/v1/turn-credentials` + guia | Endpoint implementado em `workers/kaze-signaling/src/index.ts` + guia na §3 | **Pronto (aguarda secrets no Cloudflare)** |
| 9 | **WebView2 Runtime no instalador** | Detectar e instalar se faltar | `IsWebView2Installed()` + `EnsureWebView2Runtime()` em `installer/kaze-link.iss` | **OK ✅** |

> **\*Transparência sobre os 2 itens parciais (1d e 2a):**
> Na `v1.0.5` atual do spike, o `D3D11Nv12Converter` já faz `BGRA → NV12` na GPU (o que derrubou a CPU do Host para **1,8–2,7%**!), mas o benchmark sintético ainda faz `UpdateSubresource` de `8,3 MB` da RAM para a GPU a cada frame (`18,45 ms` de encode = teto de ~54 FPS), e o MFT assíncrono `AMDh264Encoder` segura ~2 frames internamente (~35 ms) somados aos ~27 ms do jitter buffer.
> **Solução já mapeada para a Fase C:** compartilhar o **mesmo `ID3D11Device`** entre `DxgiCapturer` e `D3d11Nv12Converter::gpu_texture_to_nv12_sample()` (zero cópia para RAM — elimina `UpdateSubresource`!) + ativar `MF_LOW_LATENCY` / drenar 1-para-1 no MFT, baixando o encode de `18,45 ms` para **`~4–6 ms`** (atingindo `>= 58 FPS` e `G2G p95 <= 50 ms`).

---

## 2. Avaliação Técnica: `webrtc-rs` vs `str0m` (Item 7)

O código WebRTC já está isolado atrás da interface `RtcTransport` / `RtcSession` em `crates/kaze-spike-webrtc/src/rtc_trait.rs`.

| Critério | **`webrtc-rs` (`webrtc 0.12` / novo `0.21` Sans-I/O)** | **`str0m` (`0.26.0`, Sans-I/O)** |
|---|---|---|
| **Licença** | **MIT OR Apache-2.0** (sem GPL/AGPL) | **MIT OR Apache-2.0** (sem GPL/AGPL) |
| **Manutenção (2025/2026)** | Ativo — projeto passou por reescrita Sans-I/O (`rtc` / `webrtc 0.21.4`), mantendo `0.12` estável | Muito ativo — lançamentos frequentes (`0.26.0`), focado em produção de baixa latência |
| **Compilação Windows (MinGW + MSVC)** | **100% puro Rust** (0 C/C++, 0 OpenSSL/CMake) — compilou limpo de primeira | Default usa `aws-lc-rs` (CMake/NASM); no Windows exige feature `wincrypto` ou `rust-crypto` (requer Rust >= 1.89) |
| **Veredito** | **Manter `webrtc-rs` no v2.0** pela compatibilidade imediata MinGW+MSVC e API madura | **Plano B pronto** graças à trait `RtcTransport` (troca isolada em 1 único arquivo adaptador) |

---

## 3. Guia Passo a Passo — Cloudflare Realtime TURN (Item 8)

O endpoint `GET /v1/turn-credentials` já foi adicionado ao Worker em `workers/kaze-signaling/src/index.ts`. Ele gera credenciais temporárias (TTL 1 h) direto da API da Cloudflare sem nunca expor segredos no app ou no Git.

**Como ativar (4 passos, 2 minutos):**
1. Acesse o painel da Cloudflare: **https://dash.cloudflare.com** → menu lateral **Realtime** (ou **Calls**) → **TURN App** → clique em **Create TURN App** (nome: `kaze-link-turn`).
2. Copie o **TURN Token ID** e o **API Token** exibidos na tela (plano gratuito: **1.000 GB / 1 TB grátis por mês**).
3. No terminal PowerShell dentro de `d:\Kaze Remote\workers\kaze-signaling`, cadastre os 2 segredos no Worker e faça o deploy:
   ```powershell
   cd "d:\Kaze Remote\workers\kaze-signaling"
   npx wrangler secret put CF_TURN_TOKEN_ID
   # (cole o TURN Token ID e dê Enter)

   npx wrangler secret put CF_TURN_API_TOKEN
   # (cole o API Token e dê Enter)

   npx wrangler deploy
   ```
4. Verifique se ativou: abra `https://kaze-signaling.filipaocav.workers.dev/health` — deve mostrar `"turn_configured": true`.

---

## 4. Roteiro Curto de Teste nas 2 Máquinas (Desktop ↔ Notebook na LAN)

1. **Garanta que os dois PCs estão no mesmo Wi-Fi/roteador** (mesma sub-rede, ex.: ambos em `192.168.0.x` ou ambos em `192.168.1.x`).
2. Copie `d:\Kaze Remote\target\release\kaze-spike-webrtc.exe` para o **Notebook** (ex.: na Área de Trabalho).
3. **Teste 1 — Notebook como Host (Itens 3 e 4):**
   - No **Notebook**, abra o PowerShell e rode:
     ```powershell
     .\kaze-spike-webrtc.exe --host --dxgi --fps 60
     ```
   - Anote o IP exibido (ex.: `192.168.0.95:45910`) e a linha `Encoder ativo: ...`.
   - No **Desktop**, rode:
     ```powershell
     .\target\release\kaze-spike-webrtc.exe --viewer 192.168.0.95:45910
     ```
   - Em ~15 segundos, o terminal do Notebook imprimirá:
     - `[host] <Encoder> | <Res> | <FPS> | encode=<ms> | CPU=<%> | RAM=<MB>`
     - `[host <- viewer report] ... | ICE: host (...) <-> host (...) relay=false | G2G avg=... p95=... p99=... | Mouse p95=...`
4. **Teste 2 — Reconexão real (Item 6):**
   - Com o Viewer ainda aberto, desligue o Wi-Fi do Notebook por 3 segundos e ligue novamente.
   - Observe o HUD mostrar `Queda detectada — reconectando WebRTC...` e depois `Reconectado automaticamente em X ms` (também impresso no terminal como `RECONNECT_OK_MS=...`).
5. Me envie a saída do terminal do Notebook/Desktop para fecharmos o Gate A e iniciarmos a **Fase B**!
