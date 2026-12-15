<script lang="ts">
  import { onMount } from 'svelte';
  import { Check, Copy, Play, Plus, RefreshCw, Trash2, Users } from '../lib/icons';
  import { api, type FriendEntry, type FriendInboxPayload } from '../lib/api';

  let {
    myPermanentId,
    friends,
    onAdd,
    onRemove,
    onConnect,
    onRefreshPresence,
    onNotify,
  }: {
    myPermanentId: string;
    friends: FriendEntry[];
    onAdd: (f: Omit<FriendEntry, 'id' | 'online'>) => Promise<void>;
    onRemove: (id: string) => Promise<void>;
    onConnect: (target: string) => Promise<void>;
    onRefreshPresence: () => Promise<void>;
    onNotify: (msg: string) => void;
  } = $props();

  let alias = $state('');
  let codeOrFp = $state('');
  let copiedId = $state(false);
  let inbox = $state<FriendInboxPayload>({ incoming: [], accepted_outgoing: [] });

  async function loadInbox(): Promise<void> {
    try {
      inbox = await api.friendInbox();
    } catch {
      // sinalizacao offline
    }
  }

  onMount(() => {
    void loadInbox();
    void onRefreshPresence();
  });

  async function copyMyId(): Promise<void> {
    await navigator.clipboard?.writeText(myPermanentId);
    copiedId = true;
    setTimeout(() => (copiedId = false), 2000);
  }

  async function submit(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    const targetId = codeOrFp.trim().toUpperCase();
    if (!targetId) return;
    try {
      await api.sendFriendRequest(targetId);
      onNotify(`Solicitação enviada para ${targetId}! Ele aparecerá aqui assim que aceitar.`);
      alias = '';
      codeOrFp = '';
    } catch (err) {
      onNotify(`Falha ao enviar solicitação online: ${String(err)}`);
    }
  }

  async function respond(from_id: string, from_name: string, accept: boolean): Promise<void> {
    await api.respondFriendRequest(from_id, from_name, accept);
    onNotify(accept ? `${from_name} adicionado aos amigos!` : 'Pedido recusado');
    await loadInbox();
    await onRefreshPresence();
  }
</script>

<div class="page">
  <div class="head-row">
    <div>
      <h2>Amigos &amp; Contatos</h2>
      <p class="dim sub">Compartilhe seu ID permanente, aceite pedidos e conecte em 1 clique.</p>
    </div>
    <button class="outline" onclick={() => { void loadInbox(); void onRefreshPresence(); }}>
      <RefreshCw size={13} /> Atualizar status
    </button>
  </div>

  <div class="box my-id-card">
    <div>
      <div class="dim" style="font-size:11px">MEU ID PERMANENTE DE AMIGO</div>
      <div class="mono id-big">{myPermanentId}</div>
    </div>
    <button class="primary" onclick={copyMyId}>
      {#if copiedId}<Check size={14} /> Copiado!{:else}<Copy size={14} /> Copiar meu ID{/if}
    </button>
  </div>

  {#if inbox.incoming.length > 0}
    <div class="box">
      <strong style="font-size:12px">Pedidos de amizade recebidos ({inbox.incoming.length})</strong>
      <div class="list" style="margin-top:8px">
        {#each inbox.incoming as req (req.id)}
          <div class="item-row">
            <div class="info">
              <strong>{req.from_name}</strong>
              <span class="dim mono" style="font-size:11px;margin-left:8px">{req.from_id}</span>
            </div>
            <button class="primary" onclick={() => void respond(req.from_id, req.from_name, true)}>Aceitar</button>
            <button class="outline danger" onclick={() => void respond(req.from_id, req.from_name, false)}>Recusar</button>
          </div>
        {/each}
      </div>
    </div>
  {/if}

  <form class="box" onsubmit={submit}>
    <div class="grid2">
      <label>ID Permanente do Amigo (ex.: KAZ-482-917)
        <input class="mono" bind:value={codeOrFp} placeholder="KAZ-482-917" required />
      </label>
      <label>Apelido (opcional)
        <input bind:value={alias} placeholder="Ex.: João" />
      </label>
    </div>
    <div class="foot">
      <button type="submit" class="primary"><Plus size={14} /> Enviar Pedido / Adicionar</button>
    </div>
  </form>

  <div class="list">
    {#each friends as fr (fr.id)}
      <div class="box item-row">
        <span class="dot" style="background:{fr.online ? 'var(--ok)' : 'var(--text-3)'}"></span>
        <Users size={18} />
        <div class="info">
          <strong>{fr.alias}</strong>
          <div class="dim mono" style="font-size:11px">
            {fr.code_or_fp} · {fr.online ? 'Online' : 'Offline'}
          </div>
        </div>
        <button class="primary" onclick={() => void onConnect(fr.code_or_fp)}>
          <Play size={13} /> Conectar
        </button>
        <button class="outline danger" onclick={() => void onRemove(fr.id)}>
          <Trash2 size={13} />
        </button>
      </div>
    {:else}
      <div class="box dim">Sua lista de amigos está vazia.</div>
    {/each}
  </div>
</div>

<style>
  .page { max-width: 860px; margin: 0 auto; display: flex; flex-direction: column; gap: 12px; }
  .head-row { display: flex; justify-content: space-between; align-items: center; gap: 10px; flex-wrap: wrap; }
  h2 { margin: 0; font-size: 16px; }
  .sub { margin: 0; font-size: 12px; }
  .my-id-card { display: flex; align-items: center; justify-content: space-between; gap: 12px; border-color: color-mix(in srgb, var(--gold) 45%, var(--line)); }
  .id-big { font-size: 22px; font-weight: 700; color: var(--gold); letter-spacing: 0.08em; user-select: text; }
  .grid2 { display: grid; grid-template-columns: repeat(auto-fit, minmax(220px, 1fr)); gap: 10px; }
  .foot { display: flex; justify-content: flex-end; margin-top: 12px; }
  .list { display: flex; flex-direction: column; gap: 8px; }
  .item-row { display: flex; align-items: center; gap: 10px; }
  .info { flex: 1; }
</style>
