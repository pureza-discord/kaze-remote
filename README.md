# Kaze Link (`風連`)

> Aplicativo de acesso e controle remoto **100% gratuito, sem limite de sessão, sem anúncios e sem fins lucrativos**, focado em **ultra economia de RAM/CPU**, **latência mínima** e na estética limpa do ecossistema **Kaze**.

---

## Status do Projeto

- **Nome oficial:** **Kaze Link** (`風連`)
- **Stack:** Rust Core (`DXGI` + `D3D11` + `QUIC/quinn` + `SendInput`) + Janela Nativa + Tauri v2 / Svelte 5
- **Etapa atual:** **Projeto completo para Windows (Etapas 0–11 + Instalador Etapa A + Auto-Update Etapa B + Validação H.264 HW Etapa C + Segurança/Ciclo Etapa D concluídos e verificados)** — pronto para publicação da tag `v1.0.0` em `pureza-discord/Kaze-Link` e teste físico opcional Desktop ↔ Notebook via `kaze-bench.exe --listen` / `--connect`.

---

## Pilares e Metas

- **Ultra Economia:** RAM `< 60 MB` em idle (`~10–18 MB` no daemon/tray), `< 150 MB` em sessão no host e `< 5%` de CPU em `1080p60` com encode por hardware.
- **Latência Mínima:** input dedicado `< 20 ms` na LAN, `< 80 ms` glass-to-glass P2P na internet e política **zero-queue** (descartar frames antigos em vez de atrasar o controle).
- **Prioridade Total do Dono:** qualquer movimento físico de mouse/teclado no host assume controle imediato (com tempo configurável, padrão `2 s`) + atalho de emergência para corte instantâneo.
- **Segurança Inegociável:** criptografia ponta-a-ponta (TLS 1.3 / Ed25519 / PAKE) em vídeo, áudio, input e arquivos; sem coleta de dados pessoais.
- **100% Gratuito:** sem paywalls, sem tempo limite; apoio voluntário opcional via sistema Pix reaproveitado do Kaze Launcher.

---

## Documentação

- [`DESIGN.md`](./DESIGN.md) — Análise do Kaze Launcher, Design System *Obsidian Ink*, temas, tipografia, componentes, sistema de doação e wireframes da interface.
- [`ARQUITETURA.md`](./ARQUITETURA.md) — Hardware de referência, proposta de stack (Rust + D3D11 + QUIC + Tauri v2/Svelte 5), diagrama, subsistemas técnicos e análise de viabilidade das metas.
- [`BENCHMARKS.md`](./BENCHMARKS.md) — Relatório final de benchmarks reais (RAM, CPU, latência, binários e testes).
- [`docs/RELEASE_GUIDE.md`](./docs/RELEASE_GUIDE.md) — Guia passo a passo de criação do repositório `Kaze-Link`, backup da chave Ed25519, secrets e publicação.
- [`docs/SECURITY_AND_TRUST.md`](./docs/SECURITY_AND_TRUST.md) — Auditoria de segurança, SignPath Foundation (assinatura open source gratuita), SmartScreen e varredura Windows Defender.
- [`docs/MOBILE.md`](./docs/MOBILE.md) — Arquitetura e guia de build Android/iOS via `kaze-mobile-ffi`.
- [`CHANGELOG.md`](./CHANGELOG.md) — Histórico de progresso por etapas.

---

## Progresso por Etapas

- [x] **Etapa 0:** Análise do launcher, `DESIGN.md`, `ARQUITETURA.md`
- [x] **Etapa 1:** Protótipo mínimo (captura DXGI + encode + transporte QUIC P2P na LAN + viewer nativo)
- [x] **Etapa 2:** Controle remoto (`SendInput` + hook de prioridade do dono + medição de latência)
- [x] **Etapa 3:** Sinalização, código de acesso e conexão pela internet (STUN RFC 5389 + UDP hole punching + relay E2EE)
- [x] **Etapa 4:** Seletor de qualidade/FPS + qualidade adaptativa (`AdaptiveController` + refinamento 4:4:4 + multi-monitor ao vivo)
- [x] **Etapa 5:** Sistema de permissões + aprovação explícita + regra de prioridade do mouse (`2 s`)
- [x] **Etapa 6:** Áudio bidirecional (`WASAPI` + codec 20 ms + jitter buffer <= 40 ms + toggle)
- [x] **Etapa 7:** UI final com estética Kaze (`apps/desktop` Svelte 5 + 6 temas) + logo definitiva + tela de doação Pix (`resources/donate`)
- [x] **Etapa 8:** Amigos, Meus Dispositivos, convites por deep link `kazelink://` e compartilhamento (Discord/WhatsApp)
- [x] **Etapa 9:** Funcionalidades exclusivas (`kaze-features`: Dois PCs um fluxo, Wake-on-LAN, Bateria, Clipboard Rico, Dropzone/Arquivos, Gravação `.krec`, Perfil por App, Cortina/Chat/Laser/Quick Actions)
- [x] **Etapa 10:** Segurança, hardening, script NSIS (`installer/kaze-link.nsi`), build portátil (`3,43 MB` ZIP) e manifesto de auto-update (`latest.json` + `SHA256SUMS.txt`)
- [x] **Etapa 11:** Base Mobile FFI (`crates/kaze-mobile-ffi` + `kaze_mobile.h` + `docs/MOBILE.md`) (Android / iOS)
- [x] **Etapa A:** Instalador profissional Inno Setup (`installer/kaze-link.iss`, `KazeLink-Setup-v1.0.0.exe` de `3,89 MB`, upgrade, desinstalação, `/VERYSILENT`, deep link `kazelink://`)
- [x] **Etapa B:** Auto-Update via GitHub Releases `pureza-discord/Kaze-Link` (`kaze-sign` Ed25519 + SHA-256 + `ETag 304` + lock `409` em sessão ativa + rollback + tela Novidades)
- [x] **Etapa C:** Encoder H.264 HW (`AMDh264Encoder`/NVENC/QSV) padrão no fluxo de internet, canal de input isolado, `LatestVideoRxMailbox`, benchmarks de carga pesada + rede simulada (`--listen` / `--connect` incluídos)
- [x] **Etapa D:** Hardening HTTP anti-DNS-rebinding/CSRF, guia SignPath/SmartScreen, varredura real Windows Defender (`0` ameaças), ciclo completo limpar/instalar/atualizar/desinstalar/reinstalar/purge (`scripts/test-stage-d.ps1`) e `46/46` testes aprovados
