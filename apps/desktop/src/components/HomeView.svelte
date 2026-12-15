<script lang="ts">
  import { onMount } from 'svelte';
  import {
    Activity,
    Check,
    Copy,
    HeartHandshake,
    Laptop,
    Play,
    RefreshCw,
    Shield,
    Square,
    Users,
  } from '../lib/icons';
  import {
    api,
    type AppStatePayload,
    type DiagnosePayload,
    type LanPeerDto,
    type StatusPayload,
  } from '../lib/api';

  let {
    status,
    appState,
    onRenewCode,
    onToggleHost,
    onConnect,
    onOpenDonate,
    onNotify,
  }: {
    status: StatusPayload;
    appState: AppStatePayload;
    onRenewCode: () => Promise<void>;
    onToggleHost: () => Promise<void>;
    onConnect: (target: string) => Promise<void>;
    onOpenDonate: () => void;
    onNotify: (msg: string) => void;
  } = $props();

  let targetInput = $state('');
  let copiedCode = $state(false);
  let copiedPermId = $state(false);
  let lanPeers = $state<LanPeerDto[]>([]);
  let scanningLan = $state(false);
  let diagBusy = $state(false);
  let diagResult = $state<DiagnosePayload | null>(null);

  const hostStateLabel = $derived.by(() => {
    if (!status.host_running) return 'Aceitar conexões: Desligado';
    switch (status.host_status?.state) {
      case 'incoming':
        return 'Recebendo conexão...';
      case 'awaiting_approval':
        return 'Aguardando sua aprovação';
      case 'connected':
        return `Conectado com ${status.host_status.connected_peer?.device_name ?? 'outro PC'}`;
      case 'error':
        return 'Erro ao ouvir';
      default:
        return 'Pronto para receber';
    }
  });

  const hostListenLabel = $derived.by(() => {
    if (!status.host_running) return 'Ligue "Aceitar conexões" para permitir acessos a este PC.';
    return 'Pronto em segundo plano — qualquer conexão nova pede sua aprovação.';
  });

  async function refreshLan(): Promise<void> {
    scanningLan = true;
    try {
      const r = await api.scanLanPeers();
      lanPeers = r.peers;
    } catch {
      lanPeers = [];
    } finally {
      scanningLan = false;
    }
  }

  onMount(() => {
    void refreshLan();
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
    onNotify(`ID ${status.permanent_id} copiado!`);
    setTimeout(() => (copiedPermId = false), 2000);
  }

  function submitConnect(e: SubmitEvent): void {
    e.preventDefault();
    if (!targetInput.trim()) return;
    void onConnect(targetInput.trim());
  }

  async function runDiagnostics(): Promise<void> {
    diagBusy = true;
    try {
      diagResult = await api.diagnose();
    } catch (e) {
      onNotify(`Falha ao diagnosticar: ${String(e)}`);
    } finally {
      diagBusy = false;
    }
  }

  async function decide(
    mode: 'control' | 'view_only' | 'timed_10m' | 'always_trust' | 'reject'
  ): Promise<void> {
    const reqId = status.host_status?.pending_peer?.request_id;
    if (!reqId) return;
    const approved = mode !== 'reject';
    const viewOnly = mode === 'view_only';
    await api.decideHostApproval(reqId, approved, viewOnly, mode);
    const msgs: Record<typeof mode, string> = {
      control: 'Acesso liberado (Controlar)',
      view_only: 'Acesso liberado (Só ver)',
      timed_10m: 'Acesso liberado por 10 minutos',
      always_trust: 'Acesso liberado e salvo em Dispositivos Confiáveis',
      reject: 'Conexão recusada',
    };
    onNotify(msgs[mode]);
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
        <strong style="font-size:15px">
          {status.host_status.pending_peer.device_name} quer conectar a este PC
        </strong>
        <div class="dim" style="font-size:12px;margin-top:2px">
          Origem: {status.host_status.pending_peer.remote_addr}
          {#if status.host_status.pending_peer.transport_path}
            · {status.host_status.pending_peer.transport_path}
          {/if}
        </div>
      </div>
      <div class="btn-row">
        <button class="primary" onclick={() => void decide('control')}>Controlar</button>
        <button class="outline" onclick={() => void decide('view_only')}>Só ver</button>
        <button class="outline" onclick={() => void decide('timed_10m')}>Por 10 min</button>
        <button class="outline" onclick={() => void decide('always_trust')}>Sempre para este PC</button>
        <button class="outline danger" onclick={() => void decide('reject')}>Recusar</button>
      </div>
    </div>
  {/if}

  <div class="hero-grid">
    <!-- CARTÃO 1: CONTROLAR OUTRO PC -->
    <section class="box hero-card">
      <div class="card-top">
        <div>
          <span class="eyebrow cyan">CONTROLAR OUTRO PC</span>
          <h2>Acesse qualquer computador</h2>
        </div>
      </div>

      <p class="dim lead">
        Digite o código ou o ID permanente do outro computador. A conexão escolhe automaticamente o melhor caminho (rede local, P2P ou Relay seguro).
      </p>

      <form class="connect-form" onsubmit={submitConnect}>
        <input
          class="mono code-input"
          bind:value={targetInput}
          placeholder="ID de 9 dígitos (ex.: 482 917 305) ou senha temporária"
        />
        <button type="submit" class="primary big-btn">
          <Play size={15} /> Conectar
        </button>
      </form>

      <div class="quick-block">
        <div class="quick-head">
          <span class="quick-title"><Laptop size={13} /> Detectados na rede local</span>
          <button class="link-btn" disabled={scanningLan} onclick={() => void refreshLan()}>
            <RefreshCw size={11} /> {scanningLan ? 'Buscando...' : 'Atualizar'}
          </button>
        </div>
        {#if lanPeers.length === 0}
          <div class="dim empty">Nenhum outro PC com Kaze Link ativo encontrado na mesma rede Wi-Fi/cabo.</div>
        {:else}
          <div class="quick-list">
            {#each lanPeers as p}
              <button class="quick-item" onclick={() => void onConnect(p.addr)}>
                <span class="dot" style="background:var(--ok)"></span>
                <span class="q-name">{p.device_name}</span>
                <span class="pill">Conectar</span>
              </button>
            {/each}
          </div>
        {/if}
      </div>

      {#if appState.devices.length > 0 || appState.friends.length > 0}
        <div class="quick-block">
          <div class="quick-head">
            <span class="quick-title"><Users size={13} /> Acesso rápido (Meus PCs e Amigos)</span>
          </div>
          <div class="quick-list">
            {#each appState.devices as dev (dev.id)}
              <button class="quick-item" onclick={() => void onConnect(dev.fingerprint !== 'LAN-TRUSTED' ? dev.fingerprint : dev.host_addr)}>
                <span class="dot" style="background:{dev.online ? 'var(--ok)' : 'var(--text-3)'}"></span>
                <span class="q-name">{dev.name}</span>
                <span class="dim mono q-id">{dev.fingerprint !== 'LAN-TRUSTED' ? dev.fingerprint : dev.host_addr}</span>
              </button>
            {/each}
            {#each appState.friends as fr (fr.id)}
              <button class="quick-item" onclick={() => void onConnect(fr.code_or_fp)}>
                <span class="dot" style="background:{fr.online ? 'var(--ok)' : 'var(--text-3)'}"></span>
                <span class="q-name">{fr.alias}</span>
                <span class="dim mono q-id">{fr.code_or_fp}</span>
              </button>
            {/each}
          </div>
        </div>
      {/if}
    </section>

    <!-- CARTÃO 2: PERMITIR ACESSO A ESTE PC -->
    <section class="box hero-card">
      <div class="card-top">
        <div>
          <span class="eyebrow">PERMITIR ACESSO A ESTE PC</span>
          <h2>Receba controle com sua aprovação</h2>
        </div>
        <span class="state-badge" class:live={status.host_running} class:connected={status.host_status?.state === 'connected'}>
          <span
            class="dot"
            style="background:{status.host_status?.state === 'connected'
              ? 'var(--ok)'
              : status.host_running
                ? 'var(--accent)'
                : 'var(--text-3)'}"
          ></span>
          {hostStateLabel}
        </span>
      </div>

      <p class="dim lead">{hostListenLabel}</p>

      <div class="code-panel">
        <div class="code-label">Seu ID deste PC (fixo · 9 dígitos)</div>
        <div class="code-value mono">{status.permanent_id}</div>
        <div class="btn-row center">
          <button class="primary" onclick={copyPermId}>
            {#if copiedPermId}<Check size={13} /> Copiado{:else}<Copy size={13} /> Copiar ID{/if}
          </button>
        </div>
      </div>

      <div class="id-strip">
        <div>
          <div class="dim" style="font-size:11px">Senha temporária renovável desta sessão</div>
          <strong class="mono perm-id">{status.access_code}</strong>
        </div>
        <div class="btn-row">
          <button class="outline" onclick={copyCode}>
            {#if copiedCode}<Check size={12} /> Copiado{:else}<Copy size={12} /> Copiar{/if}
          </button>
          <button class="outline" onclick={onRenewCode}>
            <RefreshCw size={12} /> Renovar
          </button>
        </div>
      </div>

      <div class="host-actions">
        <button
          class={status.host_running ? 'outline big-btn full' : 'primary big-btn full'}
          onclick={onToggleHost}
        >
          {#if status.host_running}
            <Square size={14} /> Aceitar conexões: LIGADO (clique para desligar)
          {:else}
            <Play size={14} /> Aceitar conexões: DESLIGADO (clique para ligar)
          {/if}
        </button>
      </div>

      <div class="utility-row">
        <button class="outline" disabled={diagBusy} onclick={() => void runDiagnostics()}>
          <Activity size={13} /> {diagBusy ? 'Diagnosticando...' : 'Diagnosticar conexão'}
        </button>
        {#if !status.firewall_ok}
          <button class="outline" onclick={() => void fixFirewall()}>
            <Shield size={13} /> Liberar Firewall
          </button>
        {/if}
        <button class="outline" onclick={() => void api.openLogsFolder()}>
          Abrir logs
        </button>
      </div>
    </section>
  </div>

  {#if diagResult}
    <section class="box diag-panel">
      <div class="diag-head">
        <div>
          <strong>Diagnóstico de conexão</strong>
          <div class="dim" style="font-size:12px">{diagResult.summary}</div>
        </div>
        <button class="outline" onclick={() => (diagResult = null)}>Fechar</button>
      </div>
      <div class="diag-list">
        {#each diagResult.checks as item (item.id)}
          <div class="diag-item">
            <span class="mark" class:ok={item.ok} class:fail={!item.ok}>
              {item.ok ? '✓' : '✗'}
            </span>
            <div class="diag-body">
              <div class="diag-label">{item.label}</div>
              <div class="dim diag-detail">{item.detail}</div>
            </div>
          </div>
        {/each}
      </div>
    </section>
  {/if}

  <div class="donate-strip box">
    <div class="donate-left">
      <span class="kanji-font gold-badge">謝</span>
      <div>
        <strong>Kaze Link é 100% gratuito e sem limite de tempo</strong>
        <div class="dim" style="font-size:11px">
          Sem anúncios, sem bloqueio de recursos. Se quiser apoiar o projeto, doe opcionalmente via Pix.
        </div>
      </div>
    </div>
    <button class="pill gold" onclick={onOpenDonate}>
      <HeartHandshake size={13} /> Apoiar
    </button>
  </div>
</div>

<style>
  .home-wrap {
    display: flex;
    flex-direction: column;
    gap: 16px;
    max-width: 1080px;
    margin: 0 auto;
  }
  .approval-banner {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
    border-color: var(--gold);
    background: color-mix(in srgb, var(--gold) 12%, var(--bg-2));
  }
  .hero-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(400px, 1fr));
    gap: 16px;
  }
  .hero-card {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 18px;
  }
  .card-top {
    display: flex;
    justify-content: space-between;
    align-items: flex-start;
    gap: 10px;
  }
  .eyebrow {
    display: inline-block;
    font-size: 10px;
    font-weight: 700;
    letter-spacing: 0.08em;
    color: var(--text-3);
    margin-bottom: 4px;
  }
  .eyebrow.cyan { color: var(--accent); }
  h2 { margin: 0; font-size: 18px; font-weight: 600; color: var(--text); }
  .lead { margin: 0; font-size: 12px; line-height: 1.45; }
  .state-badge {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 4px 10px;
    border-radius: 999px;
    font-size: 11px;
    font-weight: 600;
    background: var(--bg);
    border: 1px solid var(--line);
    color: var(--text-2);
    white-space: nowrap;
  }
  .state-badge.live { color: var(--accent); border-color: color-mix(in srgb, var(--accent) 45%, var(--line)); }
  .state-badge.connected { color: var(--ok); border-color: color-mix(in srgb, var(--ok) 45%, var(--line)); }
  .connect-form {
    display: flex;
    gap: 8px;
  }
  .code-input {
    flex: 1;
    font-size: 15px;
    padding: 10px 12px;
  }
  .big-btn {
    padding: 10px 18px;
    font-size: 14px;
    font-weight: 600;
  }
  .big-btn.full { width: 100%; justify-content: center; }
  .code-panel {
    padding: 14px;
    border-radius: var(--radius);
    background: var(--bg);
    border: 1px solid var(--line);
    text-align: center;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .code-label { font-size: 11px; color: var(--text-3); }
  .code-value {
    font-size: 30px;
    font-weight: 700;
    letter-spacing: 0.1em;
    color: var(--accent);
    user-select: text;
  }
  .btn-row { display: flex; flex-wrap: wrap; gap: 8px; }
  .btn-row.center { justify-content: center; }
  .id-strip {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 10px 12px;
    border-radius: var(--radius);
    background: var(--bg);
    border: 1px solid var(--line);
  }
  .perm-id { color: var(--gold); font-size: 14px; user-select: text; }
  .host-actions { margin-top: 2px; }
  .utility-row { display: flex; flex-wrap: wrap; gap: 8px; }
  .quick-block {
    padding-top: 8px;
    border-top: 1px solid var(--line);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .quick-head { display: flex; align-items: center; justify-content: space-between; }
  .quick-title {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 11px;
    font-weight: 600;
    color: var(--text-2);
  }
  .link-btn {
    background: transparent;
    border: none;
    color: var(--accent);
    font-size: 11px;
    padding: 2px 4px;
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .empty { font-size: 11px; padding: 4px 0; }
  .quick-list { display: flex; flex-direction: column; gap: 6px; }
  .quick-item {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    text-align: left;
    padding: 8px 10px;
    background: var(--bg);
    border: 1px solid var(--line);
    border-radius: var(--radius);
  }
  .quick-item:hover { border-color: var(--accent); }
  .q-name { flex: 1; font-weight: 500; color: var(--text); }
  .q-id { font-size: 11px; }
  .diag-panel { display: flex; flex-direction: column; gap: 10px; }
  .diag-head { display: flex; justify-content: space-between; align-items: center; gap: 10px; }
  .diag-list { display: grid; grid-template-columns: repeat(auto-fit, minmax(300px, 1fr)); gap: 8px; }
  .diag-item {
    display: flex;
    gap: 10px;
    align-items: flex-start;
    padding: 8px 10px;
    border-radius: var(--radius);
    background: var(--bg);
    border: 1px solid var(--line);
  }
  .mark {
    width: 20px;
    height: 20px;
    border-radius: 50%;
    display: grid;
    place-items: center;
    font-weight: 700;
    font-size: 12px;
    flex-shrink: 0;
  }
  .mark.ok { background: color-mix(in srgb, var(--ok) 20%, transparent); color: var(--ok); }
  .mark.fail { background: color-mix(in srgb, var(--danger) 20%, transparent); color: var(--danger); }
  .diag-label { font-size: 12px; font-weight: 600; color: var(--text); }
  .diag-detail { font-size: 11px; margin-top: 2px; line-height: 1.35; }
  .donate-strip {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
  }
  .donate-left { display: flex; align-items: center; gap: 10px; }
  .gold-badge {
    width: 30px;
    height: 30px;
    display: grid;
    place-items: center;
    border-radius: 8px;
    color: var(--gold);
    background: color-mix(in srgb, var(--gold) 14%, var(--bg));
    border: 1px solid color-mix(in srgb, var(--gold) 45%, var(--line));
    font-size: 15px;
    font-weight: 700;
  }
</style>
