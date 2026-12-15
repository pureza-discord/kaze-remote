<script lang="ts">
  import { Activity, HeartHandshake, Home, Laptop, Settings, Users } from '../lib/icons';

  export type ScreenId = 'home' | 'devices' | 'friends' | 'session' | 'settings' | 'donate';

  let {
    screen = $bindable<ScreenId>(),
    devicesCount,
    friendsOnline,
  }: {
    screen: ScreenId;
    devicesCount: number;
    friendsOnline: number;
  } = $props();
</script>

<nav class="sidebar">
  <button class="nav-btn" class:active={screen === 'home'} onclick={() => (screen = 'home')}>
    <Home size={16} />
    <span>Início</span>
  </button>

  <button class="nav-btn" class:active={screen === 'devices'} onclick={() => (screen = 'devices')}>
    <Laptop size={16} />
    <span>PCs</span>
    {#if devicesCount > 0}<span class="badge mono">{devicesCount}</span>{/if}
  </button>

  <button class="nav-btn" class:active={screen === 'friends'} onclick={() => (screen = 'friends')}>
    <Users size={16} />
    <span>Amigos</span>
    {#if friendsOnline > 0}<span class="badge accent mono">{friendsOnline}</span>{/if}
  </button>

  <button class="nav-btn" class:active={screen === 'session'} onclick={() => (screen = 'session')}>
    <Activity size={16} />
    <span>Sessão</span>
  </button>

  <div class="spacer"></div>

  <button class="nav-btn donate" class:active={screen === 'donate'} onclick={() => (screen = 'donate')}>
    <HeartHandshake size={16} />
    <span>Apoiar</span>
  </button>

  <button class="nav-btn" class:active={screen === 'settings'} onclick={() => (screen = 'settings')}>
    <Settings size={16} />
    <span>Config</span>
  </button>
</nav>

<style>
  .sidebar {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 8px;
    padding: 10px 0;
    background: var(--bg);
    border-right: 1px solid var(--line);
  }
  .nav-btn {
    position: relative;
    width: 52px;
    height: 44px;
    padding: 4px 2px;
    flex-direction: column;
    gap: 3px;
    border: 1px solid var(--line);
    border-radius: 9px;
    background: var(--bg-2);
    color: var(--text-2);
  }
  .nav-btn span { font-size: 10px; line-height: 1; }
  .nav-btn:hover { color: var(--text); border-color: color-mix(in srgb, var(--accent) 45%, var(--line)); }
  .nav-btn.active {
    color: var(--accent);
    border-color: var(--accent);
    background: color-mix(in srgb, var(--accent) 14%, var(--bg-2));
  }
  .nav-btn.active::before {
    content: "";
    position: absolute;
    left: -7px;
    top: 8px;
    bottom: 8px;
    width: 2px;
    background: var(--accent);
    border-radius: 1px;
  }
  .nav-btn.donate.active,
  .nav-btn.donate:hover {
    color: var(--gold);
    border-color: var(--gold);
  }
  .badge {
    position: absolute;
    right: -4px;
    bottom: -4px;
    min-width: 16px;
    height: 14px;
    padding: 0 3px;
    font-size: 9px !important;
    line-height: 12px !important;
    border-radius: 7px;
    background: var(--bg-3);
    border: 1px solid var(--line);
    color: var(--text-2);
  }
  .badge.accent {
    background: var(--accent);
    border-color: var(--accent);
    color: #05131B;
    font-weight: 700;
  }
  .spacer { flex: 1; }
</style>
