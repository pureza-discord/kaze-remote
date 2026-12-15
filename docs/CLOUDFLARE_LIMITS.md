# Limites do Plano Gratuito da Cloudflare para o Relay WebSocket 443

O Kaze Link usa o Worker `workers/kaze-signaling` (Cloudflare Workers + Durable Objects) como **servidor de sinalização** e, **exclusivamente como último recurso**, como **Relay WebSocket/HTTPS porta 443** quando LAN Direta e P2P UDP falham (por exemplo, CGNAT simétrico em redes diferentes).

## Limites Oficiais do Plano Gratuito (Cloudflare Workers Free + Durable Objects SQLite Free)

| Recurso | Limite Gratuito | Impacto no Kaze Link |
| --- | --- | --- |
| **Requisições HTTP / Upgrades WebSocket** | `100.000` requisições/dia | Cada abertura de túnel WebSocket conta como **1 requisição** (mensagens enviadas dentro do WebSocket aberto **não** consomem requisições de Worker). |
| **Durable Objects (Requests)** | `100.000` requisições/dia | Sinalização + heartbeats (1 a cada 25 s) + polls de conexão ficam facilmente abaixo de `5.000/dia` para uso pessoal. |
| **Durable Objects (Duração)** | `13.000 GB-s`/dia (~28 horas/dia de 1 instância de 128 MB ativa) | Com 1 sala ativa por vez, suporta horas de uso contínuo gratuito, mas sessões longas devem preferir LAN/P2P. |
| **Tamanho máximo por mensagem WebSocket** | `1 MiB` (`1.048.576` bytes) | Frames H.264 em **720p30 a 1,5 Mbps** têm média de `6–35 KB` (keyframes `40–120 KB`), ficando bem abaixo de `1 MiB`. |
| **Tempo de CPU por evento no Worker** | `10 ms` por evento | O relay apenas encaminha `ArrayBuffer` binário (`ws.send(ev.data)`) sem decodificar nem re-encodar (< `0,2 ms` por frame). |
| **Latência típica de Relay** | `80–350 ms` (ida e volta até o PoP Cloudflare + Durable Object) | Adequado para suporte/emergência, **inadequado** para 60 FPS na mesma rede local. |

## Política Aplicada no Kaze Link (v1.0.3+)

1. **Ordem estrita de rotas:** `LAN Direta (UDP/QUIC 45891 ou TCP/TLS 45892)` → `P2P Direto (UDP hole punching)` → `Relay Cloudflare 443`.
2. **Perfil econômico obrigatório no Relay:** `720p @ 30 FPS`, bitrate limitado em `1,5 Mbps` (teto `1,8 Mbps`), com aviso visível no topo do Viewer (`"Conexão via Relay Cloudflare (qualidade reduzida 720p30)"`).
3. **Upgrade automático:** durante uma sessão via Relay, o Viewer sonda os candidatos LAN a cada `12 s` e migra automaticamente se a rota direta ficar acessível (além do botão **"Forçar Direta"**).
