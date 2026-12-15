# Guia de Publicação no GitHub & Secrets (Kaze Link)

Este guia explica passo a passo como criar o repositório oficial **`pureza-discord/Kaze-Link`**, configurar a chave de assinatura **Ed25519** e publicar atualizações automáticas com 1 comando.

---

## 1. Backup Seguro da Chave Privada (Faça Agora!)

Durante a Etapa B, sua chave privada Ed25519 foi gerada fora do Git em:
- `C:\Users\<seu-usuario>\.kaze-secrets\kaze-link-signing.key`

**Importante:**
- A **chave pública** já está embutida no `kaze-app.exe` (`OFFICIAL_UPDATE_PUBLIC_KEY_HEX`).
- **Nunca** envie o arquivo `.key` para o GitHub e **nunca** cole seu conteúdo em chats ou logs.
- Faça um backup criptografado desse arquivo em um pendrive ou gerenciador de senhas (Bitwarden / KeePass / 1Password). Se você perder essa chave, futuras versões não conseguirão assinar updates para quem já instalou o app.

---

## 2. Criar o Repositório Público `Kaze-Link` no GitHub

1. Acesse [github.com/new](https://github.com/new) com a conta `pureza-discord`.
2. Nome do repositório: **`Kaze-Link`**
3. Visibilidade: **Public** (necessário para o auto-update baixar releases públicas sem exigir token do usuário).
4. **Não** marque "Add a README" (o repositório local já tem os arquivos).
5. No terminal em `d:\Kaze Remote`:
   ```powershell
   git init
   git branch -M main
   git add .
   git commit -m "feat: Kaze Link v1.0.0"
   git remote add origin https://github.com/pureza-discord/Kaze-Link.git
   git push -u origin main
   ```

---

## 3. Cadastrar o Secret `KAZE_SIGNING_KEY` no GitHub Actions

1. No repositório `pureza-discord/Kaze-Link`, abra **Settings → Secrets and variables → Actions**.
2. Clique em **New repository secret**.
3. Name: **`KAZE_SIGNING_KEY`**
4. Value: copie exatamente a linha única contida em `%USERPROFILE%\.kaze-secrets\kaze-link-signing.key` (use `Get-Content "$env:USERPROFILE\.kaze-secrets\kaze-link-signing.key" | Set-Clipboard` no PowerShell para copiar direto para a área de transferência sem exibir na tela).
5. Clique em **Add secret**.

---

## 4. Publicar uma Nova Versão (1 Comando)

O workflow [`.github/workflows/release.yml`](../.github/workflows/release.yml) compila automaticamente frontend + Rust + Inno Setup, assina o `latest.json` com `KAZE_SIGNING_KEY` e publica tudo na GitHub Release.

- **Versão Estável (ex.: `1.1.0`):**
  ```powershell
  .\scripts\release.ps1 -Version 1.1.0
  ```
- **Versão Beta (ex.: `1.1.0-beta.1`):**
  ```powershell
  .\scripts\release.ps1 -Version 1.1.0 -Beta
  ```
- **Testar localmente sem dar `git push`:**
  ```powershell
  .\scripts\release.ps1 -Version 1.1.0 -DryRun
  ```

---

## 5. Como o Auto-Update Funciona nos Usuários

1. Ao abrir o **Kaze Link** (e a cada **6 horas + jitter aleatório** em segundo plano), o app consulta a API do `pureza-discord/Kaze-Link` enviando `If-None-Match` (`ETag`), evitando gastar o limite de requisições do GitHub.
2. Usuários no canal **Estável** ignoram pré-lançamentos (`prerelease: true`); usuários no canal **Beta** recebem ambos.
3. Antes de baixar ou executar qualquer arquivo, o app exige:
   - URL exclusivamente `https://github.com/pureza-discord/Kaze-Link/releases/download/...`
   - Assinatura **Ed25519** válida no `latest.json`
   - Hash **SHA-256** idêntico no `Setup.exe` baixado
4. Se houver sessão remota ativa, a aplicação imediata é bloqueada até o encerramento (ou marcada para aplicar ao fechar).
5. Se a nova versão falhar no `--self-check` de inicialização, o rollback restaura automaticamente os binários anteriores.
