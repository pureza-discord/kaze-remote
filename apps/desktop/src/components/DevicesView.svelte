<script lang="ts">
  import { onMount } from 'svelte';
  import { Laptop, Play, Plus, RefreshCw, Trash2 } from '../lib/icons';
  import { api, type LanPeerDto, type MyDevice } from '../lib/api';

  let {
    devices,
    onAdd,
    onRemove,
    onConnect,
    onNotify,
  }: {
    devices: MyDevice[];
    onAdd: (d: Omit<MyDevice, 'id' | 'online'>) => Promise<void>;
    onRemove: (id: string) => Promise<void>;
    onConnect: (addr: string) => Promise<void>;
    onNotify: (msg: string) => void;
  } = $props();

  let name = $state('');
  let deviceId = $state('');
  let scanning = $state(false);
  let lanPeers = $state<LanPeerDto[]>([]);

  async function submit(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    if (!name.trim() || !deviceId.trim()) return;
    const cleanId = deviceId.trim().toUpperCase();
    await onAdd({
      name: name.trim(),
      fingerprint: cleanId,
      host_addr: cleanId,
      mac_addr: null,
      allow_unattended: false,
    });
    name = '';
    deviceId = '';
  }

  async function scanLan(): Promise<void> {
    scanning = true;
    try {
      const r = await api.scanLanPeers();
      lanPeers = r.peers;
    } finally {
      scanning = false;
    }
  }

  async function saveLanPeer(p: LanPeerDto): Promise<void> {
    await onAdd({
      name: p.device_name,
      fingerprint: p.fingerprint || 'LAN-TRUSTED',
      host_addr: p.addr,
      mac_addr: null,
      allow_unattended: false,
    });
    onNotify(`${p.device_name} salvo em Meus PCs!`);
  }

  onMount(() => {
    void scanLan();
  });
</script>

<div class="page">
  <div class="head-row">
    <div>
      <h2>Meus Computadores</h2>
      <p class="dim sub">Salve seu notebook ou desktop usando apenas o ID fixo de 9 dígitos (ex.: 482 917 305), ou conecte aos PCs detectados na rede local.</p>
    </div>
    <button class="outline" disabled={scanning} onclick={() => void scanLan()}>
      <RefreshCw size={13} /> {scanning ? 'Procurando...' : 'Atualizar rede local'}
    </button>
  </div>

  {#if lanPeers.length > 0}
    <div class="box">
      <div class="dim" style="font-size:11px;margin-bottom:8px">Encontrados automaticamente na sua rede local:</div>
      <div class="list">
        {#each lanPeers as p}
          <div class="item-row lan-row">
            <span class="dot" style="background:var(--ok)"></span>
            <Laptop size={16} />
            <strong style="flex:1">{p.device_name}</strong>
            <button class="outline" onclick={() => void saveLanPeer(p)}><Plus size={12} /> Salvar</button>
            <button class="primary" onclick={() => void onConnect(p.addr)}><Play size={12} /> Conectar</button>
          </div>
        {/each}
      </div>
    </div>
  {/if}

  <form class="box add-form" onsubmit={submit}>
    <div class="grid2">
      <label>Nome do computador
        <input bind:value={name} placeholder="Ex.: Meu Notebook" required />
      </label>
      <label>ID Fixo (9 dígitos) do outro PC
        <input class="mono" bind:value={deviceId} placeholder="482 917 305" required />
      </label>
    </div>
    <div class="form-foot">
      <span class="dim" style="font-size:11px">Não precisa digitar IP nem MAC — funciona em redes diferentes pela internet.</span>
      <button type="submit" class="primary"><Plus size={14} /> Salvar PC</button>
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
            {dev.fingerprint !== 'LAN-TRUSTED' ? dev.fingerprint : dev.host_addr}
          </div>
        </div>
        <div class="actions">
          {#if dev.mac_addr && !dev.online}
            <button
              class="outline"
              onclick={() => void api.wakeAndConnect(dev.mac_addr!, dev.fingerprint !== 'LAN-TRUSTED' ? dev.fingerprint : dev.host_addr).then((r) => onNotify(r.message)).catch((e) => onNotify(String(e)))}
              title="Acordar PC via Wake-on-LAN e conectar automaticamente"
            >
              Acordar e conectar
            </button>
          {/if}
          <button class="primary" onclick={() => void onConnect(dev.fingerprint !== 'LAN-TRUSTED' ? dev.fingerprint : dev.host_addr)}>
            <Play size={13} /> Conectar
          </button>
          <button class="outline danger" onclick={() => void onRemove(dev.id)} title="Remover">
            <Trash2 size={13} />
          </button>
        </div>
      </div>
    {:else}
      <div class="box dim">Nenhum computador salvo ainda.</div>
    {/each}
  </div>
</div>

<style>
  .page { max-width: 860px; margin: 0 auto; display: flex; flex-direction: column; gap: 12px; }
  .head-row { display: flex; justify-content: space-between; align-items: center; gap: 10px; flex-wrap: wrap; }
  h2 { margin: 0; font-size: 16px; }
  .sub { margin: 2px 0 0; font-size: 12px; }
  .grid2 { display: grid; grid-template-columns: repeat(auto-fit, minmax(240px, 1fr)); gap: 10px; }
  .form-foot { display: flex; justify-content: space-between; align-items: center; margin-top: 12px; flex-wrap: wrap; gap: 8px; }
  .list { display: flex; flex-direction: column; gap: 8px; }
  .item-row { display: flex; align-items: center; gap: 12px; }
  .lan-row { padding: 6px 8px; border-radius: var(--radius); background: var(--bg); border: 1px solid var(--line); }
  .info { flex: 1; min-width: 0; }
  .actions { display: flex; gap: 6px; }
</style>
