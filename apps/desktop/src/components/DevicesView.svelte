<script lang="ts">
  import { Laptop, Play, Plus, Power, RefreshCw, Trash2 } from '../lib/icons';
  import { api, type LanPeerDto, type MyDevice } from '../lib/api';

  let {
    devices,
    onAdd,
    onRemove,
    onConnect,
    onWol,
    onNotify,
  }: {
    devices: MyDevice[];
    onAdd: (d: Omit<MyDevice, 'id' | 'online'>) => Promise<void>;
    onRemove: (id: string) => Promise<void>;
    onConnect: (addr: string) => Promise<void>;
    onWol: (mac: string) => Promise<void>;
    onNotify: (msg: string) => void;
  } = $props();

  let name = $state('');
  let deviceId = $state('');
  let hostAddr = $state('');
  let macAddr = $state('');
  let allowUnattended = $state(true);
  let scanning = $state(false);
  let lanPeers = $state<LanPeerDto[]>([]);

  async function submit(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    if (!name.trim() || (!deviceId.trim() && !hostAddr.trim())) return;
    await onAdd({
      name: name.trim(),
      fingerprint: deviceId.trim().toUpperCase() || 'LAN-TRUSTED',
      host_addr: hostAddr.trim() || deviceId.trim().toUpperCase(),
      mac_addr: macAddr.trim() || null,
      allow_unattended: allowUnattended,
    });
    name = '';
    deviceId = '';
    hostAddr = '';
    macAddr = '';
  }

  async function scanLan(): Promise<void> {
    scanning = true;
    try {
      const r = await api.scanLanPeers();
      lanPeers = r.peers;
      onNotify(r.peers.length > 0 ? `${r.peers.length} dispositivo(s) encontrado(s) na LAN` : 'Nenhum host Kaze Link encontrado na LAN');
    } finally {
      scanning = false;
    }
  }

  function pickLanPeer(p: LanPeerDto): void {
    name = p.device_name;
    hostAddr = p.addr;
    deviceId = p.fingerprint;
  }
</script>

<div class="page">
  <div class="head-row">
    <div>
      <h2>Meus Dispositivos</h2>
      <p class="dim sub">Cadastre seu notebook pelo ID permanente (sem exigir IP/MAC) ou detecte automaticamente na LAN.</p>
    </div>
    <button class="outline" disabled={scanning} onclick={() => void scanLan()}>
      <RefreshCw size={13} /> {scanning ? 'Procurando LAN...' : 'Detectar na Rede Local'}
    </button>
  </div>

  {#if lanPeers.length > 0}
    <div class="box">
      <div class="dim" style="font-size:11px;margin-bottom:6px">Dispositivos detectados na rede local (clique para preencher):</div>
      <div class="list">
        {#each lanPeers as p}
          <button class="outline item-row" onclick={() => pickLanPeer(p)}>
            <Laptop size={15} />
            <strong>{p.device_name}</strong>
            <span class="dim mono" style="margin-left:auto;font-size:11px">{p.addr}</span>
          </button>
        {/each}
      </div>
    </div>
  {/if}

  <form class="box add-form" onsubmit={submit}>
    <div class="grid3">
      <label>Nome do dispositivo
        <input bind:value={name} placeholder="Ex.: Meu Notebook" required />
      </label>
      <label>ID Permanente (ex.: KAZ-482-917)
        <input class="mono" bind:value={deviceId} placeholder="KAZ-482-917" />
      </label>
      <label>IP:porta direto (opcional)
        <input class="mono" bind:value={hostAddr} placeholder="192.168.1.25:45891" />
      </label>
    </div>
    <div class="grid2" style="margin-top:8px">
      <label>MAC Wake-on-LAN (opcional)
        <input class="mono" bind:value={macAddr} placeholder="AA:BB:CC:DD:EE:FF" />
      </label>
    </div>
    <div class="form-foot">
      <label class="row">
        <input type="checkbox" bind:checked={allowUnattended} />
        Permitir acesso não supervisionado (com senha fixa)
      </label>
      <button type="submit" class="primary"><Plus size={14} /> Salvar Dispositivo</button>
    </div>
  </form>

  <div class="list">
    {#each devices as dev (dev.id)}
      <div class="box item-row">
        <span class="dot" style="background:{dev.online ? 'var(--ok)' : 'var(--text-3)'}"></span>
        <Laptop size={18} />
        <div class="info">
          <strong>{dev.name}</strong>
          <div class="dim mono" style="font-size:11px">
            {dev.fingerprint !== 'LAN-TRUSTED' ? dev.fingerprint : ''} {dev.host_addr && dev.host_addr !== dev.fingerprint ? `· ${dev.host_addr}` : ''} {dev.mac_addr ? `· WOL ${dev.mac_addr}` : ''}
          </div>
        </div>
        <div class="actions">
          {#if dev.mac_addr}
            <button class="outline" onclick={() => void onWol(dev.mac_addr!)} title="Acordar via Wake-on-LAN">
              <Power size={13} /> Acordar
            </button>
          {/if}
          <button class="primary" onclick={() => void onConnect(dev.host_addr || dev.fingerprint)}>
            <Play size={13} /> Conectar
          </button>
          <button class="outline danger" onclick={() => void onRemove(dev.id)} title="Revogar e remover">
            <Trash2 size={13} />
          </button>
        </div>
      </div>
    {:else}
      <div class="box dim">Nenhum dispositivo cadastrado ainda.</div>
    {/each}
  </div>
</div>

<style>
  .page { max-width: 860px; margin: 0 auto; display: flex; flex-direction: column; gap: 12px; }
  .head-row { display: flex; justify-content: space-between; align-items: center; gap: 10px; flex-wrap: wrap; }
  h2 { margin: 0; font-size: 16px; }
  .sub { margin: 0; font-size: 12px; }
  .grid3 { display: grid; grid-template-columns: repeat(auto-fit, minmax(200px, 1fr)); gap: 10px; }
  .grid2 { display: grid; grid-template-columns: repeat(auto-fit, minmax(240px, 1fr)); gap: 10px; }
  .form-foot { display: flex; justify-content: space-between; align-items: center; margin-top: 12px; flex-wrap: wrap; gap: 8px; }
  .list { display: flex; flex-direction: column; gap: 8px; }
  .item-row { display: flex; align-items: center; gap: 12px; }
  .info { flex: 1; min-width: 0; }
  .actions { display: flex; gap: 6px; }
</style>
