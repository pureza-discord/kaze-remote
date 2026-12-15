# Kaze Link (`風連`)

> Aplicativo de acesso e controle remoto **100% gratuito, sem limite de sessão, sem anúncios e sem fins lucrativos**, focado em **ultra economia de RAM/CPU**, **latência mínima** e na estética limpa do ecossistema **Kaze**.

- **Repositório oficial:** `https://github.com/pureza-discord/kaze-remote`
- **Autor & Copyright:** `© 2026 taki` — Distribuído sob **CC BY-NC-ND 4.0 + Termos Kaze Link** ([`LICENSE`](./LICENSE)). Uso gratuito; **é proibida a venda, revenda, aluguel ou comercialização por terceiros**.
- **Doações:** 100% opcionais via Pix dentro do app, sem pop-ups e sem recursos bloqueados.

---

## Como Funciona a Conexão (v1.0.2)

O Kaze Link escolhe automaticamente o melhor caminho disponível entre os dois computadores, sem exigir abertura de portas no roteador:

1. **LAN Direta (UDP/QUIC — porta 45891)** — menor latência na mesma rede local
2. **LAN Direta (TCP/TLS 1.3 — porta 45892)** — fallback automático se UDP local estiver bloqueado
3. **P2P Direto pela Internet (UDP/QUIC + hole punching)** — conexão direta entre redes diferentes
4. **Relay Seguro Cloudflare (WebSocket/HTTPS porta 443)** — atravessa CGNAT simétrico e firewalls restritivos automaticamente

---

## Diagnóstico Rápido

- **Dentro do app:** clique em **Diagnosticar conexão** no cartão *Permitir acesso a este PC* para ver o checklist `✓/✗`.
- **Via PowerShell (nos dois PCs):**
  ```powershell
  .\scripts\diagnose.ps1
  ```
  Gera o arquivo `kaze-diagnostico-<NOME-DO-PC>.txt` com status da sinalização, Relay 443, portas locais, firewall e logs.

---

## Publicação de Atualizações Automáticas (GitHub Releases)

1. Cadastre a chave privada Ed25519 (salva fora do Git em `%USERPROFILE%\.kaze-secrets\kaze-link-signing.key`) como Secret **`KAZE_SIGNING_KEY`** em `Settings -> Secrets and variables -> Actions` do repositório.
2. Execute:
   ```powershell
   .\scripts\release.ps1 -Version 1.0.2
   ```
   O GitHub Actions (`.github/workflows/release.yml`) compila em `--release`, roda todos os testes, gera `KazeLink-Setup-v1.0.2.exe`, `KazeLink-Portable-v1.0.2-win64.zip`, `SHA256SUMS.txt` e `latest.json` assinado em Ed25519 e publica a Release automaticamente.
3. Para atualizar o servidor Cloudflare Worker (`workers/kaze-signaling`):
   ```powershell
   .\scripts\deploy-worker.ps1
   ```

---

## Documentação

- [`docs/AUDITORIA_REQUISITOS.md`](./docs/AUDITORIA_REQUISITOS.md) — Auditoria função por função (estado real, o que foi testado e o que está oculto aguardando validação em 2 PCs).
- [`DESIGN.md`](./DESIGN.md) — Design System *Obsidian Ink* do ecossistema Kaze e sistema de doação.
- [`ARQUITETURA.md`](./ARQUITETURA.md) — Arquitetura Rust + Multi-transporte + Svelte 5.
- [`docs/RELEASE_GUIDE.md`](./docs/RELEASE_GUIDE.md) — Guia de release, chaves Ed25519 e Secrets do GitHub.
- [`docs/SECURITY_AND_TRUST.md`](./docs/SECURITY_AND_TRUST.md) — Segurança, assinatura de código e Windows Defender.
- [`CHANGELOG.md`](./CHANGELOG.md) — Histórico de versões.
