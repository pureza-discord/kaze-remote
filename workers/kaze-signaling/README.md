# Kaze Signaling — Cloudflare Workers (Grátis, Sem Cartão)

Servidor minimalista HTTPS de sinalização, coordenação de UDP hole punching e presença online para o **Kaze Link**.
- **Zero armazenamento** de vídeo, áudio, input ou arquivos (todo tráfego de sessão vai criptografado ponta-a-ponta via QUIC TLS 1.3).
- Compatível com o plano **Cloudflare Workers Free** (sem exigir cartão de crédito).

## Como publicar em 3 passos (~2 minutos)

1. Crie uma conta gratuita em https://dash.cloudflare.com/sign-up (não precisa de cartão).
2. No PowerShell, dentro desta pasta (`d:\Kaze Remote\workers\kaze-signaling`):
   ```powershell
   npm install
   npx wrangler login
   npx wrangler deploy
   ```
3. Ao terminar, o Wrangler exibirá sua URL pública HTTPS, por exemplo:
   ```text
   https://kaze-signaling.<seu-subdominio>.workers.dev
   ```
4. Teste se está no ar:
   ```powershell
   Invoke-RestMethod "https://kaze-signaling.<seu-subdominio>.workers.dev/health"
   ```
   Deve retornar `ok: True`.
5. Cole essa URL em **Kaze Link → Configurações → Servidor de Sinalização** (ou passe no build com `KAZE_SIGNALING_URL`).
