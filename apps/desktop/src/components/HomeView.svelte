<script lang="ts">
  import { Check, Copy, HeartHandshake, Laptop, Link2, Play, RefreshCw, Share2, Shield, Square, Users } from '../lib/icons';
  import { api, type AppStatePayload, type ShareInvitePayload, type StatusPayload } from '../lib/api';

  let {
    status,
    appState,
    onRenewCode,
    onToggleHost,
    onConnect,
    onInvite,
    onOpenDonate,
    onNotify,
  }: {
    status: StatusPayload;
    appState: AppStatePayload;
    onRenewCode: () => Promise<void>;
    onToggleHost: () => Promise<void>;
    onConnect: (target: string) => Promise<void>;
    onInvite: () => Promise<ShareInvitePayload>;
    onOpenDonate: () => void;
    onNotify: (msg: string) => void;
  } = $props();

  let targetInput = $state('');
  let copiedCode = $state(false);
  let copiedPermId = $state(false);
  let copiedLink = $state(false);
  let shareBox = $state<ShareInvitePayload | null>(null);
  let probeBusy = $state(false);
  let probeResult = $state<{ ok: boolean; message: string } | null>(null);

  const hostStateLabel = $derived.by(() => {
    if (!status.host_running) return 'Pausado';
    switch (status.host_status?.state) {
      case 'incoming':
        return 'Tentativa recebida...';
      case 'awaiting_approval':
        return 'Pedindo aprovação!';
      case 'connected':
        return `Conectado (${status.host_status.connected_peer?.device_name ?? 'Cliente'})`;
      case 'error':
        return 'Erro na porta/host';
      default:
        return 'Aguardando conexão';
    }
  });

  async function copyTextSafe(text: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      const ta = document.createElement('textarea');
      ta.value = text;
      ta.style.position = 'fixed';
      ta.style.opacity = '0';
      document.body.appendChild(ta);
      ta.select();
      document.execCommand('copy');
      document.body.removeChild(ta);
    }
  }

  async function copyCode(): Promise<void> {
    await copyTextSafe(status.access_code);
    copiedCode = true;
    onNotify(`Código ${status.access_code} copiado!`);
    setTimeout(() => (copiedCode = false), 2000);
  }

  async function copyPermId(): Promise<void> {
    await copyTextSafe(status.permanent_id);
    copiedPermId = true;
    onNotify(`ID permanente ${status.permanent_id} copiado!`);
    setTimeout(() => (copiedPermId = false), 2000);
  }

  async function copyInviteLink(): Promise<void> {
    try {
      const inv = await onInvite();
      shareBox = inv;
      await copyTextSafe(inv.deep_link);
      copiedLink = true;
      onNotify('Link direto kazelink:// copiado!');
      setTimeout(() => (copiedLink = false), 2200);
    } catch (e) {
      onNotify(`Erro ao gerar link: ${String(e)}`);
    }
  }

  async function openShare(): Promise<void> {
    try {
      shareBox = shareBox ? null : await onInvite();
    } catch (e) {
      onNotify(`Erro ao abrir convite: ${String(e)}`);
    }
  }

  function submitConnect(e: SubmitEvent): void {
    e.preventDefault();
    if (!targetInput.trim()) return;
    void onConnect(targetInput.trim());
  }

  async function runProbe(): Promise<void> {
    probeBusy = true;
    probeResult = null;
    try {
      const r = await api.probeTarget(targetInput.trim());
      probeResult = { ok: r.ok, message: r.message };
    } catch (err) {
      probeResult = { ok: false, message: String(err) };
    } finally {
      probeBusy = false;
    }
  }

  async function decide(approved: boolean, viewOnly = false): Promise<void> {
    const reqId = status.host_status?.pending_peer?.request_id;
    if (!reqId) return;
    await api.decideHostApproval(reqId, approved, viewOnly);
    onNotify(approved ? (viewOnly ? 'Aprovado (Somente visualização)' : 'Conexão aprovada!') : 'Conexão recusada');
  }

  async function fixFirewall(): Promise<void> {
    try {
      const r = await api.allowFirewall();
      onNotify(r.message);
    } catch (e) {
      onNotify(String(e));
    }
  }
</script>

<div class="home-wrap">
  {#if status.host_status?.pending_peer}
    <div class="box approval-banner">
      <div>
        <strong>Pedido de conexão recebido!</strong>
        <div class="dim" style="font-size:12px">
          <span class="mono">{status.host_status.pending_peer.device_name}</span>
          ({status.host_status.pending_peer.remote_addr}) deseja controlar este computador.
        </div>
      </div>
      <div class="btn-row">
        <button class="primary" onclick={() => void decide(true, false)}>Aceitar Controle</button>
        <button class="outline" onclick={() => void decide(true, true)}>Só Visualizar</button>
        <button class="outline danger" onclick={() => void decide(false, false)}>Recusar</button>
      </div>
    </div>
  {/if}

  <div class="grid-main">
    <section class="box card-host">
      <div class="card-head">
        <span class="badge-tag">ESTE COMPUTADOR · HOST</span>
        <span class="status-dot" class:on={status.host_running}>
          <span
            class="dot"
            style="background:{status.host_status?.state === 'connected'
              ? 'var(--ok)'
              : status.host_status?.state === 'awaiting_approval'
                ? 'var(--gold)'
                : status.host_running
                  ? 'var(--accent)'
                  : 'var(--text-3)'}"
          ></span>
          {hostStateLabel}
        </span>
      </div>

      <div class="perm-row">
        <span class="dim" style="font-size:11px">Meu ID permanente (Amigos/PCs):</span>
        <code class="mono perm-id">{status.permanent_id}</code>
        <button class="pill" onclick={copyPermId}>
          {#if copiedPermId}<Check size={12} /> Copiado{:else}<Copy size={12} /> Copiar ID{/if}
        </button>
      </div>

      <div class="dim" style="font-size:11px;margin:8px 0 4px">Código temporário desta sessão:</div>
      <div class="code-display mono">{status.access_code}</div>
      <div class="dim sub-meta">
        Criptografia E2EE ponta-a-ponta · Sem limite de tempo · {status.host_status?.last_event ?? 'Pronto'}
      </div>

      <div class="btn-row">
        <button class="outline" onclick={copyCode}>
          {#if copiedCode}<Check size={14} /> Copiado{:else}<Copy size={14} /> Copiar código{/if}
        </button>
        <button class="outline" onclick={onRenewCode} title="Gerar novo código">
          <RefreshCw size={14} /> Renovar
        </button>
        <button class="outline" onclick={copyInviteLink}>
          {#if copiedLink}<Check size={14} /> Link copiado{:else}<Link2 size={14} /> Link direto{/if}
        </button>
        <button class="outline" onclick={openShare}>
          <Share2 size={14} /> Convidar
        </button>
      </div>

      {#if shareBox}
        <div class="share-panel">
          <div class="dim" style="font-size:11px">Deep link &amp; Mensageiros</div>
          <code class="mono link-val">{shareBox.deep_link}</code>
          <div class="btn-row" style="margin-top:8px">
            <a class="pill" href={shareBox.whatsapp_url} target="_blank" rel="noreferrer">WhatsApp</a>
            <button
              class="pill"
              onclick={() => void navigator.clipboard?.writeText(shareBox?.discord_markdown ?? '')}
            >
              Copiar p/ Discord
            </button>
          </div>
        </div>
      {/if}

      <div class="diag-box">
        <div class="diag-row">
          <span>Porta UDP {status.host_port}:</span>
          <strong class="mono" style="color:{status.host_running ? 'var(--ok)' : 'var(--text-3)'}">
            {status.host_running ? 'Aberta' : 'Pausada'}
          </strong>
        </div>
        <div class="diag-row">
          <span>Firewall Windows:</span>
          {#if status.firewall_ok}
            <strong style="color:var(--ok)">Permitido</strong>
          {:else}
            <button class="pill gold" onclick={() => void fixFirewall()}>
              <Shield size={11} /> Liberar Firewall (UDP {status.host_port})
            </button>
          {/if}
        </div>
        <div class="diag-row">
          <span>Sinalização HTTPS:</span>
          <strong
            style="color:{status.host_status?.signaling_ok ? 'var(--ok)' : 'var(--gold)'}"
            title={status.host_status?.signaling_error ?? status.host_status?.signaling_url ?? ''}
          >
            {#if !status.host_running}
              Ative o Host para testar
            {:else if status.host_status?.signaling_ok}
              Online ({status.host_status.signaling_latency_ms ?? 0} ms)
            {:else}
              Offline ({status.host_status?.signaling_error ?? 'ver Config'})
            {/if}
          </strong>
        </div>
        <div class="diag-row">
          <span>IP LAN / NAT STUN:</span>
          <span class="mono dim" style="font-size:11px">
            {status.host_status?.lan_addrs?.[0] ?? '—'} · {status.host_status?.nat_type ?? '—'}
          </span>
        </div>
      </div>

      <div class="host-footer">
        <button class={status.host_running ? 'outline danger' : 'primary'} onclick={onToggleHost}>
          {#if status.host_running}
            <Square size={13} /> Parar Host
          {:else}
            <Play size={13} /> Ativar Host neste PC
          {/if}
        </button>
        <button class="outline" onclick={() => void api.openLogsFolder()} title={status.logs_dir}>
          Abrir pasta de logs
        </button>
      </div>
    </section>

    <section class="box card-connect">
      <div class="card-head">
        <span class="badge-tag cyan">CONECTAR REMOTAMENTE</span>
      </div>

      <form class="connect-form" onsubmit={submitConnect}>
        <input
          class="mono code-input"
          bind:value={targetInput}
          placeholder="Código (KAZ-XXX-XXX), IP:porta ou kazelink://..."
        />
        <button type="submit" class="primary connect-btn" disabled={!targetInput.trim()}>
          <Play size={14} /> Conectar
        </button>
      </form>

      <div class="probe-row">
        <button class="outline" disabled={probeBusy} onclick={() => void runProbe()}>
          {probeBusy ? 'Testando...' : 'Testar porta / código'}
        </button>
        <span class="dim" style="font-size:11px">Suporta código, ID de amigo ou IP:45891</span>
      </div>

      {#if probeResult}
        <div class="probe-box" class:ok={probeResult.ok} class:err={!probeResult.ok}>
          {probeResult.message}
        </div>
      {/if}

      <div class="quick-section">
        <div class="quick-title"><Laptop size={13} /> Meus Dispositivos</div>
        {#if appState.devices.length === 0}
          <div class="dim empty">Nenhum dispositivo salvo ainda. Cadastre seu notebook na aba PCs.</div>
        {:else}
          <div class="quick-list">
            {#each appState.devices as dev (dev.id)}
              <button class="quick-item" onclick={() => void onConnect(dev.host_addr || dev.fingerprint)}>
                <span class="dot" style="background:{dev.online ? 'var(--ok)' : 'var(--text-3)'}"></span>
                <span class="q-name">{dev.name}</span>
                <span class="dim mono q-addr">{dev.host_addr || dev.fingerprint}</span>
              </button>
            {/each}
          </div>
        {/if}
      </div>

      <div class="quick-section">
        <div class="quick-title"><Users size={13} /> Amigos</div>
        {#if appState.friends.length === 0}
          <div class="dim empty">Nenhum amigo adicionado ainda.</div>
        {:else}
          <div class="quick-list">
            {#each appState.friends as fr (fr.id)}
              <button
                class="quick-item"
                onclick={() => void onConnect(fr.code_or_fp)}
              >
                <span class="dot" style="background:{fr.online ? 'var(--ok)' : 'var(--text-3)'}"></span>
                <span class="q-name">{fr.alias}</span>
                <span class="dim mono q-addr">{fr.code_or_fp}</span>
              </button>
            {/each}
          </div>
        {/if}
      </div>
    </section>
  </div>

  <div class="donate-strip box">
    <div class="donate-strip-left">
      <span class="kanji-font gold-badge">謝</span>
      <div>
        <strong>Kaze Link é 100% gratuito e sem fins lucrativos</strong>
        <div class="dim" style="font-size:11px">
          Sem anúncios, sem limite de sessão e sem recursos bloqueados. Fechar a janela mantém o app na bandeja.
        </div>
      </div>
    </div>
    <button class="pill gold" onclick={onOpenDonate}>
      <HeartHandshake size={13} /> Apoiar o projeto
    </button>
  </div>
</div>

<style>
  .home-wrap {
    display: flex;
    flex-direction: column;
    gap: 14px;
    max-width: 1040px;
    margin: 0 auto;
  }
  .approval-banner {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
    border-color: var(--gold);
    background: color-mix(in srgb, var(--gold) 10%, var(--bg-2));
  }
  .grid-main {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(360px, 1fr));
    gap: 14px;
  }
  .card-head {
    display: flex;
    justify-content: space-between;
    align-items: center;
    margin-bottom: 10px;
  }
  .badge-tag {
    font-size: 10px;
    font-weight: 700;
    letter-spacing: 0.06em;
    color: var(--text-2);
  }
  .status-dot {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 11px;
    color: var(--text-2);
  }
  .status-dot.on { color: var(--ok); }
  .perm-row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    padding: 6px 10px;
    border-radius: var(--radius);
    background: var(--bg);
    border: 1px solid var(--line);
  }
  .perm-id {
    font-weight: 700;
    color: var(--gold);
    font-size: 13px;
    user-select: text;
  }
  .code-display {
    font-size: 26px;
    font-weight: 700;
    letter-spacing: 0.08em;
    color: var(--accent);
    padding: 8px 14px;
    border-radius: var(--radius);
    background: var(--bg);
    border: 1px solid var(--line);
    text-align: center;
    user-select: text;
  }
  .sub-meta { font-size: 11px; margin: 6px 0 10px; }
  .btn-row { display: flex; flex-wrap: wrap; gap: 6px; }
  .share-panel {
    margin-top: 10px;
    padding: 10px;
    border-radius: var(--radius);
    background: var(--bg);
    border: 1px solid var(--line);
  }
  .link-val { display: block; font-size: 11px; color: var(--accent); word-break: break-all; margin-top: 4px; user-select: text; }
  .diag-box {
    margin-top: 12px;
    padding: 8px 10px;
    border-radius: var(--radius);
    background: var(--bg);
    border: 1px solid var(--line);
    display: flex;
    flex-direction: column;
    gap: 5px;
    font-size: 11px;
  }
  .diag-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .host-footer {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-top: 14px;
    padding-top: 10px;
    border-top: 1px solid var(--line);
    gap: 8px;
    flex-wrap: wrap;
  }
  .connect-form { display: flex; gap: 8px; margin-bottom: 8px; }
  .code-input { font-size: 13px; }
  .connect-btn { flex: none; padding: 7px 16px; }
  .probe-row { display: flex; align-items: center; gap: 10px; margin-bottom: 10px; flex-wrap: wrap; }
  .probe-box {
    padding: 8px 10px;
    border-radius: var(--radius);
    font-size: 11px;
    margin-bottom: 10px;
    border: 1px solid var(--line);
  }
  .probe-box.ok { border-color: var(--ok); color: var(--ok); background: color-mix(in srgb, var(--ok) 8%, var(--bg)); }
  .probe-box.err { border-color: var(--danger); color: var(--danger); background: color-mix(in srgb, var(--danger) 8%, var(--bg)); }
  .quick-section { margin-top: 10px; }
  .quick-title {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 11px;
    font-weight: 600;
    color: var(--text-2);
    margin-bottom: 6px;
  }
  .empty { font-size: 11px; padding: 6px 0; }
  .quick-list { display: flex; flex-direction: column; gap: 6px; }
  .quick-item {
    justify-content: flex-start;
    padding: 8px 10px;
    background: var(--bg);
    border: 1px solid var(--line);
    border-radius: var(--radius);
  }
  .q-name { font-weight: 500; }
  .q-addr { margin-left: auto; font-size: 11px; }
  .donate-strip {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
    padding: 12px 16px;
    border-color: color-mix(in srgb, var(--gold) 38%, var(--line));
    background: color-mix(in srgb, var(--gold) 4%, var(--bg-2));
  }
  .donate-strip-left { display: flex; align-items: center; gap: 10px; }
  .gold-badge {
    width: 28px;
    height: 28px;
    display: grid;
    place-items: center;
    border-radius: 6px;
    background: color-mix(in srgb, var(--gold) 14%, var(--bg));
    border: 1px solid color-mix(in srgb, var(--gold) 45%, var(--line));
    color: var(--gold);
  }
</style>
