<script lang="ts">
  import { Shield, Zap } from '../lib/icons';
  import KazeLinkLogo from './KazeLinkLogo.svelte';

  let {
    hostRunning,
    hwEncoder,
    language,
    updateAvailableVer = null,
    onToggleLang,
    onOpenUpdates,
  }: {
    hostRunning: boolean;
    hwEncoder: string;
    language: string;
    updateAvailableVer?: string | null;
    onToggleLang: () => void;
    onOpenUpdates?: () => void;
  } = $props();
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
      <button class="pill-mini upd" onclick={onOpenUpdates} title="Nova versão disponível no GitHub">
        <span class="dot" style="background:var(--ok)"></span>
        v{updateAvailableVer} disponível
      </button>
    {/if}
    <span class="pill-mini" title="Criptografia ponta-a-ponta TLS 1.3 + Ed25519">
      <Shield size={11} /> E2EE
    </span>
    <span class="pill-mini" title="Encoder de hardware detectado">
      <Zap size={11} /> {hwEncoder}
    </span>
    <span class="pill-mini" class:live={hostRunning}>
      <span class="dot" style="background:{hostRunning ? 'var(--ok)' : 'var(--text-3)'}"></span>
      {hostRunning ? 'Host Ativo' : 'Pronto'}
    </span>
    <button class="pill-mini mono" onclick={onToggleLang}>
      {language === 'en' ? 'EN' : 'PT-BR'}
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
    height: 22px;
    padding: 0 8px;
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
</style>
