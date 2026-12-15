<script lang="ts">
  import { BatteryCharging } from '../lib/icons';
  import type { StatusPayload } from '../lib/api';

  let { status }: { status: StatusPayload | null } = $props();

  const listenAddr = $derived.by(() => {
    if (!status?.host_running) return 'Pronto para conectar';
    const lan = status.host_status?.lan_addrs?.[0];
    return lan ? `Ouvindo em ${lan}` : `Ouvindo na porta ${status.host_port}`;
  });
</script>

<footer class="status">
  <span class="item ok">
    <span class="dot" style="background: {status?.host_running ? 'var(--ok)' : 'var(--accent)'}"></span>
    {listenAddr}
  </span>
  {#if status}
    <span class="item muted">Monitores: {status.monitors.length}</span>
    {#if status.host_status?.connected_peer?.transport_path}
      <span class="item muted">Via {status.host_status.connected_peer.transport_path}</span>
    {/if}
  {/if}
  <span class="spacer"></span>
  {#if status}
    <div class="health-cluster mono">
      <span>RAM {status.ram_mb.toFixed(0)} MB</span>
      {#if status.battery.has_battery && status.battery.percent !== null}
        <span class="sep"></span>
        <span class="bat" class:warn={status.battery.low_battery_alert}>
          <BatteryCharging size={11} />
          {status.battery.percent}%{status.battery.charging ? '+' : ''}
        </span>
      {/if}
    </div>
  {/if}
  <span class="dim">v{status?.version ?? '1.0.2'} · Made by taki</span>
</footer>

<style>
  .status {
    display: flex;
    align-items: center;
    gap: 12px;
    height: var(--statusbar-h);
    padding: 0 12px;
    font-size: 11px;
    background: var(--bg);
    border-top: 1px solid var(--line);
  }
  .item { display: inline-flex; align-items: center; gap: 5px; white-space: nowrap; }
  .ok { color: var(--ok); font-weight: 500; }
  .spacer { flex: 1; }
  .health-cluster {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    padding: 1px 8px;
    border-radius: var(--radius);
    border: 1px solid color-mix(in srgb, var(--line) 75%, transparent);
    background: color-mix(in srgb, var(--bg-2) 70%, var(--bg));
    color: var(--text-2);
  }
  .sep { width: 1px; height: 11px; background: var(--line); }
  .bat { display: inline-flex; align-items: center; gap: 3px; }
  .bat.warn { color: var(--gold); font-weight: 600; }
</style>
