<script lang="ts">
  import { Power, Shield } from '../lib/icons';
  import KazeLinkLogo from './KazeLinkLogo.svelte';

  let {
    hostRunning,
    hostState = 'paused',
    updateAvailableVer = null,
    onOpenUpdates,
    onRequestClose,
  }: {
    hostRunning: boolean;
    hostState?: string;
    updateAvailableVer?: string | null;
    onOpenUpdates?: () => void;
    onRequestClose?: () => void;
  } = $props();

  const statusText = $derived.by(() => {
    if (!hostRunning) return 'Pausado';
    if (hostState === 'connected') return 'Conectado';
    if (hostState === 'awaiting_approval') return 'Pedido recebido';
    return 'Ouvindo';
  });
</script>

<header class="titlebar">
  <div class="brand">
    <KazeLinkLogo size={20} />
    <span class="title">Kaze Link</span>
    <span class="kanji-font kanji">風連</span>
    <span class="by">· 100% Gratuito</span>
  </div>
  <div class="spacer"></div>
  <div class="right">
    {#if updateAvailableVer}
      <button class="pill-mini upd" onclick={onOpenUpdates} title="Nova versão pronta para atualizar">
        <span class="dot" style="background:var(--ok)"></span>
        Atualizar para v{updateAvailableVer}
      </button>
    {/if}
    <span class="pill-mini" title="Conexão criptografada de ponta a ponta">
      <Shield size={11} /> Seguro
    </span>
    <span class="pill-mini" class:live={hostRunning}>
      <span class="dot" style="background:{hostRunning ? 'var(--ok)' : 'var(--text-3)'}"></span>
      {statusText}
    </span>
    <button
      class="pill-mini close-btn"
      onclick={onRequestClose}
      title="Minimizar para a bandeja ou sair completamente"
    >
      <Power size={11} /> Sair
    </button>
  </div>
</header>

<style>
  .titlebar {
    display: flex;
    align-items: center;
    height: var(--titlebar-h);
    padding: 0 12px;
    background: var(--bg);
    border-bottom: 1px solid var(--line);
  }
  .brand { display: flex; align-items: center; gap: 8px; }
  .title { font-weight: 600; color: var(--text); }
  .kanji { color: var(--accent); font-size: 13px; font-weight: 700; }
  .by { color: var(--text-3); font-size: 11px; }
  .spacer { flex: 1; }
  .right { display: flex; align-items: center; gap: 6px; }
  .pill-mini {
    height: 24px;
    padding: 0 9px;
    font-size: 11px;
    display: inline-flex;
    align-items: center;
    gap: 5px;
    border-radius: var(--radius);
    border: 1px solid var(--line);
    background: var(--bg-2);
    color: var(--text-2);
  }
  .pill-mini.live {
    color: var(--ok);
    border-color: color-mix(in srgb, var(--ok) 45%, var(--line));
  }
  .pill-mini.upd {
    color: var(--ok);
    border-color: color-mix(in srgb, var(--ok) 55%, var(--line));
    background: color-mix(in srgb, var(--ok) 14%, var(--bg-2));
    font-weight: 600;
  }
  .pill-mini.close-btn:hover {
    color: var(--danger);
    border-color: color-mix(in srgb, var(--danger) 55%, var(--line));
  }
</style>
