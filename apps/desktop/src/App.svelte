<script lang="ts">
  import { onMount } from 'svelte';
  import { api, type AppSettings, type AppStatePayload, type DonateInfo, type StatusPayload, type UpdateStatusPayload } from './lib/api';
  import { applyTheme } from './lib/themes';
  import TitleBar from './components/TitleBar.svelte';
  import Sidebar, { type ScreenId } from './components/Sidebar.svelte';
  import StatusBar from './components/StatusBar.svelte';
  import HomeView from './components/HomeView.svelte';
  import DevicesView from './components/DevicesView.svelte';
  import FriendsView from './components/FriendsView.svelte';
  import SettingsView from './components/SettingsView.svelte';
  import WhatsNewModal from './components/WhatsNewModal.svelte';
  import SeigaihaBg from './components/SeigaihaBg.svelte';
  import Enso from './components/Enso.svelte';

  let screen = $state<ScreenId>('home');
  let status = $state<StatusPayload | null>(null);
  let appState = $state<AppStatePayload | null>(null);
  let donate = $state<DonateInfo | null>(null);
  let updateStatus = $state<UpdateStatusPayload | null>(null);
  let logs = $state<string[]>([]);
  let toastMsg = $state<string | null>(null);
  let showCloseModal = $state(false);

  function showToast(msg: string): void {
    toastMsg = msg;
    setTimeout(() => {
      if (toastMsg === msg) toastMsg = null;
    }, 3000);
  }

  async function refreshAll(): Promise<void> {
    const [st, stateData] = await Promise.all([api.status(), api.state()]);
    status = st;
    appState = stateData;
    applyTheme(stateData.settings.theme, stateData.settings.density, stateData.settings.reduce_animations);
  }

  onMount(() => {
    void refreshAll();
    void api.donate().then((d) => (donate = d));
    void api.logs().then((l) => (logs = l.lines));
    void api.updateStatus().then((u) => (updateStatus = u));
    const timer = setInterval(() => {
      void api.status().then((st) => (status = st));
    }, 2000);
    return () => clearInterval(timer);
  });

  async function renewCode(): Promise<void> {
    const r = await api.renewCode();
    if (status) status = { ...status, access_code: r.access_code };
    showToast(`Novo código: ${r.access_code}`);
  }

  async function toggleHost(): Promise<void> {
    if (!status) return;
    if (status.host_running) {
      await api.stopHost();
      showToast('Acesso pausado neste PC');
    } else {
      await api.startHost();
      showToast('Este PC está ouvindo e pronto para conexões');
    }
    status = await api.status();
  }

  async function connectTarget(target: string): Promise<void> {
    await api.connectViewer(target);
    showToast(`Abrindo tela de conexão para ${target}...`);
  }

  async function saveSettings(next: AppSettings): Promise<void> {
    appState = await api.saveSettings(next);
    applyTheme(next.theme, next.density, next.reduce_animations);
  }

  function minimizeToTray(): void {
    showCloseModal = false;
    window.close();
  }

  async function quitCompletely(): Promise<void> {
    showCloseModal = false;
    try {
      await api.quitApp();
    } catch {}
    window.close();
  }
</script>

<div class="shell">
  <TitleBar
    hostRunning={status?.host_running ?? false}
    hostState={status?.host_status?.state ?? 'paused'}
    updateAvailableVer={updateStatus?.available?.version ?? null}
    onOpenUpdates={() => (screen = 'settings')}
    onRequestClose={() => (showCloseModal = true)}
  />

  <div class="body">
    <Sidebar
      bind:screen
      devicesCount={appState?.devices.length ?? 0}
      friendsOnline={appState?.friends.filter((f) => f.online).length ?? 0}
    />

    <main class="main">
      <SeigaihaBg />
      <div class="main-inner">
        {#if status && appState}
          {#if screen === 'home'}
            <HomeView
              {status}
              {appState}
              onRenewCode={renewCode}
              onToggleHost={toggleHost}
              onConnect={connectTarget}
              onOpenDonate={() => (screen = 'donate')}
              onNotify={showToast}
            />
          {:else if screen === 'devices'}
            <DevicesView
              devices={appState.devices}
              onAdd={async (d) => { appState = await api.addDevice(d); showToast('Computador salvo'); }}
              onRemove={async (id) => { appState = await api.removeDevice(id); }}
              onConnect={connectTarget}
              onNotify={showToast}
            />
          {:else if screen === 'friends'}
            <FriendsView
              myPermanentId={status.permanent_id}
              friends={appState.friends}
              onAdd={async (f) => { appState = await api.addFriend(f); }}
              onRemove={async (id) => { appState = await api.removeFriend(id); }}
              onConnect={connectTarget}
              onRefreshPresence={async () => { appState = await api.refreshPresence(); }}
              onNotify={showToast}
            />
          {:else if screen === 'settings'}
            <SettingsView
              mode="settings"
              settings={appState.settings}
              {donate}
              {logs}
              {updateStatus}
              onSaveSettings={saveSettings}
              onCheckUpdate={async () => {
                updateStatus = await api.checkUpdate();
                showToast(updateStatus.available ? `Nova versão v${updateStatus.available.version}` : 'Você já está na versão mais recente');
              }}
              onChangeChannel={async (ch) => { updateStatus = await api.setUpdateChannel(ch); }}
              onDownloadUpdate={async () => {
                updateStatus = await api.downloadUpdate();
                showToast('Atualização baixada e verificada (Ed25519 + SHA-256)');
              }}
              onApplyUpdate={async (mode) => {
                updateStatus = await api.applyUpdate(mode);
                showToast(mode === 'on_exit' ? 'Atualização agendada para ao sair' : 'Aplicando atualização...');
              }}
            />
          {:else if screen === 'donate'}
            <SettingsView
              mode="donate"
              settings={appState.settings}
              {donate}
              {logs}
              {updateStatus}
              onSaveSettings={saveSettings}
              onCheckUpdate={async () => { updateStatus = await api.checkUpdate(); }}
              onChangeChannel={async (ch) => { updateStatus = await api.setUpdateChannel(ch); }}
              onDownloadUpdate={async () => { updateStatus = await api.downloadUpdate(); }}
              onApplyUpdate={async (mode) => { updateStatus = await api.applyUpdate(mode); }}
              appVersion={status.version}
              trustedDevices={appState.trusted_devices ?? []}
              onStateChanged={(next) => { appState = next; }}
            />
          {/if}
        {:else}
          <div class="loading"><Enso size={42} spin={true} /></div>
        {/if}
      </div>
    </main>
  </div>

  <StatusBar {status} />

  {#if showCloseModal}
    <div class="modal-backdrop" role="dialog" aria-modal="true">
      <div class="box modal-card">
        <h3>Fechar Kaze Link</h3>
        <p class="dim" style="font-size:12px;margin:6px 0 14px">
          Deseja apenas minimizar a janela para a bandeja (mantendo o acesso ativo) ou sair completamente encerrando todos os processos?
        </p>
        <div class="modal-actions">
          <button class="outline" onclick={() => (showCloseModal = false)}>Cancelar</button>
          <button class="primary" onclick={minimizeToTray}>Minimizar para a bandeja</button>
          <button class="outline danger" onclick={() => void quitCompletely()}>Sair completamente</button>
        </div>
      </div>
    </div>
  {/if}

  {#if updateStatus?.whats_new && !updateStatus.whats_new.dismissed}
    <WhatsNewModal
      whatsNew={updateStatus.whats_new}
      onClose={async () => { updateStatus = await api.dismissWhatsNew(); }}
    />
  {/if}

  {#if toastMsg}
    <div class="toast">{toastMsg}</div>
  {/if}
</div>

<style>
  .shell {
    display: grid;
    grid-template-rows: var(--titlebar-h) 1fr var(--statusbar-h);
    height: 100%;
  }
  .body {
    display: grid;
    grid-template-columns: var(--sidebar-w) 1fr;
    min-height: 0;
  }
  .main {
    position: relative;
    overflow-y: auto;
    background: var(--bg);
  }
  .main-inner {
    position: relative;
    z-index: 1;
    padding: 18px 22px;
  }
  .loading {
    min-height: 360px;
    display: grid;
    place-items: center;
  }
  .modal-backdrop {
    position: fixed;
    inset: 0;
    background: rgba(5, 8, 12, 0.72);
    display: grid;
    place-items: center;
    z-index: 100;
  }
  .modal-card {
    width: min(440px, 92vw);
    padding: 18px;
  }
  .modal-card h3 { margin: 0; font-size: 16px; }
  .modal-actions { display: flex; flex-wrap: wrap; gap: 8px; justify-content: flex-end; }
  .toast {
    position: fixed;
    left: 50%;
    bottom: calc(var(--statusbar-h) + 14px);
    transform: translateX(-50%);
    background: var(--bg-3);
    border: 1px solid var(--line);
    border-left: 3px solid var(--accent);
    padding: 8px 14px;
    border-radius: var(--radius);
    z-index: 90;
  }
</style>
