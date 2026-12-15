# Segurança, Assinatura de Código, SmartScreen e Windows Defender — Kaze Link

## 1. Auditoria de Segurança do Código

| Área | Controle Implementado | Verificação |
|---|---|---|
| **Transporte & Criptografia (E2EE)** | QUIC + TLS 1.3 (`rustls` / `ring`, `X25519`, `ChaCha20-Poly1305` / `AES-256-GCM`) com identidade Ed25519 por dispositivo | `kaze-crypto`, `kaze-net` |
| **Relay UDP (Internet Fallback)** | Encaminhamento opaco de datagramas criptografados ponta-a-ponta (`run_udp_relay`); o servidor de sinalização/relay não armazena conteúdo nem tem chave de sessão | `kaze-signaling` |
| **Controle de Acesso & Permissões** | Código efêmero CSPRNG com TTL, aprovação explícita do host, acesso não supervisionado opcional com **Argon2id** + dispositivo autorizado revogável em 1 clique, `AuthRateLimiter` (bloqueio após 5 erros), log local JSONL | `kaze-crypto::SessionPolicy` |
| **Prioridade Total do Dono** | Hook `WH_MOUSE_LL` + `WH_KEYBOARD_LL` filtra eventos sem `KAZE_INPUT_MAGIC`, trava controle remoto imediatamente por `2 s` (configurável) e atalho `Ctrl+Alt+Pause` encerra na hora | `kaze-input::OwnerPriorityGuard` |
| **Auto-Update Seguro** | Exclusivo HTTPS `https://github.com/pureza-discord/Kaze-Link`, validação dupla **Ed25519 + SHA-256** antes de executar, trava `409` em sessão ativa, helper desacoplado e **rollback automático** | `kaze-features::updater`, `kaze-sign` |
| **API Local (`kaze-app`)** | Escuta apenas em `127.0.0.1`, validação estrita de `Host` (anti DNS Rebinding) e `Origin` (anti CSRF), cabeçalhos `X-Content-Type-Options: nosniff` e `X-Frame-Options: DENY` | `kaze-app::is_allowed_local_request` |
| **Transferência de Arquivos** | Sanitização contra path traversal (`../../`) em `sanitize_filename` + integridade SHA-256 | `kaze-features::files` |

---

## 2. Assinatura de Código & Windows Defender SmartScreen

Como não há certificado comercial pago (EV/OV) nesta versão inicial, os binários publicados no GitHub terão o aviso padrão *"O Windows protegeu o computador"* (SmartScreen) até ganhar reputação ou receber assinatura digital gratuita:

1. **Alternativa Gratuita Recomendada para Projetos Open Source — SignPath Foundation:**
   - O [SignPath.io](https://about.signpath.io/product/open-source) fornece **assinatura de código gratuita** para projetos open source aprovados, integrada diretamente ao GitHub Actions.
   - Alternativa comercial acessível para desenvolvedor individual: **Azure Trusted Signing** (emissão baseada em identidade verificada, sem token USB físico).
2. **Como o Usuário Valida Enquanto Sem Certificado Comercial:**
   - Todos os releases acompanham `SHA256SUMS.txt` e `latest.json` assinado em Ed25519; os updates automáticos são verificados criptograficamente pelo próprio app.
   - Na 1ª execução manual do `Setup.exe`, clicar em *"Mais informações" → "Executar assim mesmo"* após conferir o SHA-256.
   - Após publicar a v1.0.0, submeter o `KazeLink-Setup-v1.0.0.exe` em [Microsoft Security Intelligence (Submit a file)](https://www.microsoft.com/en-us/wdsi/filesubmission) acelera a liberação de reputação no SmartScreen.

---

## 3. Windows Defender & Hooks de Mouse/Teclado

- **Por que apps de acesso remoto podem gerar alertas heurísticos:** o uso legítimo de `SetWindowsHookExW(WH_MOUSE_LL / WH_KEYBOARD_LL)`, `SendInput` e captura de tela DXGI se assemelha a assinaturas comportamentais genéricas quando binários usam empacotadores (UPX) ou não têm metadados.
- **Mitigações aplicadas no Kaze Link:**
  1. Zero packers/ofuscadores (binários Rust nativos limpos compilados com `strip = true`).
  2. Nenhuma injeção de DLL em processos terceiros (`CreateRemoteThread` / `WriteProcessMemory` inexistentes).
  3. Assinatura interna `KAZE_INPUT_MAGIC` e transparência de código aberto.
  4. Varredura real validada localmente com **`MpCmdRun.exe` (Windows Defender)** em todos os binários e no `KazeLink-Setup-v1.0.0.exe` (ver [`BENCHMARKS.md`](../BENCHMARKS.md)).

---

## 4. Verificação Executada na Etapa D

- **Varredura `MpCmdRun.exe -Scan -ScanType 3`:** `0` ameaças detectadas (`ExitCode: 0`) em `KazeLink-Setup-v1.0.0.exe`, `kaze-app.exe`, `kaze-host.exe`, `kaze-viewer.exe` e `kaze-signaling.exe`.
- **Segurança HTTP em Loopback (`scripts/test-stage-d.ps1`):** validado em processo instalado que `Host: evil.com` e `Origin: https://evil.com` retornam `403 Forbidden`, enquanto requisições locais válidas recebem `200 OK` com `X-Content-Type-Options: nosniff` e `X-Frame-Options: DENY`.
- **Ciclo Completo de Vida:** instalação limpa → segurança HTTP → upgrade `1.0.0 → 1.0.1` preservando `%APPDATA%\KazeLink` → desinstalação preservando dados → reinstalação → desinstalação `/PURGEDATA` limpando binários, AppData e associação `kazelink://` aprovados sem erros.
