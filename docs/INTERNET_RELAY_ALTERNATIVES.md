# Alternativas ao Relay WebSocket da Cloudflare para Vídeo pela Internet

O Relay WebSocket sobre HTTPS 443 da Cloudflare (Durable Objects) é excelente para **garantir conexão em 100% das redes sem custo**, mas não foi projetado para vídeo de baixa latência (TCP head-of-line blocking + hop até o Durable Object resulta em `100–350 ms` e `10–25 FPS`).

Abaixo estão as melhores alternativas reais para vídeo pela internet (especialmente quando há CGNAT simétrico), ordenadas por custo-benefício:

| Alternativa | Transporte | Custo | Limites / Latência típica (BR) | Prós & Contras |
| --- | --- | --- | --- | --- |
| **1. IPv6 Direto P2P (Recomendado grátis)** | UDP/QUIC direto (`[::]:45891`) | **\$0 / mês** | Ilimitado · **15–35 ms** | No seu PC Desktop já existe IPv6 global (`2804:1690:...`). IPv6 elimina CGNAT! Basta o outro PC também ter IPv6 ativo no roteador e o Worker anunciar `public_ipv6`. Zero relay! |
| **2. Oracle Cloud Always Free VPS + `kaze-signaling.exe` (UDP Relay nativo)** | UDP opaco E2EE (já implementado em `crates/kaze-signaling`) | **\$0 / mês** (Always Free) | 2 VMs AMD ou 4 vCPUs ARM + **10 TB/mês** de tráfego · **20–45 ms** (região São Paulo `sa-saopaulo-1`) | Melhor opção 100% gratuita de baixa latência real: roda nosso binário nativo `kaze-signaling.exe` (672 KB, ~5 MB RAM) em São Paulo encaminhando pacotes QUIC/UDP sem TCP head-of-line! Requer cartão apenas para verificação de conta Oracle. |
| **3. Cloudflare Calls / Realtime TURN** | TURN/UDP (RFC 5766) | **\$0 até 1 TB/mês** (depois \$0,05/GB) | 1 TB/mês grátis · **20–40 ms** (edge PoP local no Brasil) | Rede Anycast em São Paulo/Rio/Curitiba usando UDP de verdade (sem TCP WebSocket); requer habilitar Realtime TURN no dashboard Cloudflare. |
| **4. VPS barata BR/LATAM (Hetzner / Contabo / Magalu / Hostinger)** | UDP Relay nativo (`kaze-signaling.exe`) ou `coturn` | **~R\$ 20–30 / mês** (ou ~€3,79/mês) | 20 TB/mês · **15–40 ms** | Controle total, zero limites de Durable Objects, suporta centenas de sessões simultâneas em 1080p60. |
| **5. Cloudflare Worker WebSocket 443 (atual)** | TCP/TLS WebSocket | **\$0 / mês** (sem cartão) | `100k` req/dia, `13k GB-s`/dia, `1 MiB`/msg · **150–350 ms** | Mantido como **último fallback universal** (atravessa até firewalls corporativos que só abrem porta 443). |

## Próximo passo recomendado após validar a LAN Direta na v1.0.4
1. **Curto prazo (\$0, sem servidor extra):** adicionar anúncio de **IPv6 global** no `kaze-host` e tentativa **P2P IPv6 UDP/QUIC** antes do Relay (como sua fibra já entrega IPv6 `/64`, isso atravessa o CGNAT IPv4 de graça com ~20 ms!).
2. **Médio prazo (\$0 com conta Oracle Free em São Paulo):** subir `kaze-signaling.exe` numa VM `sa-saopaulo-1` como relay UDP nativo para casos sem IPv6 + CGNAT duplo.
