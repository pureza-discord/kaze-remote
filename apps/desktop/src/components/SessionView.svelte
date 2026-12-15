<script lang="ts">
  import { Clipboard, EyeOff, FolderUp, Lock, Mic, Monitor, MousePointer2, ShieldAlert, Sparkles, Volume2 } from '../lib/icons';
  import type { AppSettings, StatusPayload } from '../lib/api';

  let {
    status,
    settings,
    onSaveSettings,
  }: {
    status: StatusPayload;
    settings: AppSettings;
    onSaveSettings: (next: AppSettings) => Promise<void>;
  } = $props();

  let permAudio = $state(false);
  let permMic = $state(false);
  let permFiles = $state(true);
  let permClip = $state(true);
  let permPower = $state(false);
  let lockHost = $state(false);
  let ownerStateDemo = $state<'remote' | 'owner'>('remote');

  function updateField<K extends keyof AppSettings>(key: K, val: AppSettings[K]): void {
    void onSaveSettings({ ...settings, [key]: val });
  }
</script>

<div class="page">
  <h2>Sessão, Qualidade &amp; Recursos Exclusivos</h2>
  <p class="dim sub">Preferências aplicadas em tempo real ao stream QUIC, permissões e regra de prioridade do mouse.</p>

  <div class="grid2">
    <section class="box">
      <h3><Monitor size={14} /> Qualidade de Vídeo &amp; FPS</h3>
      <div class="fields">
        <label>Resolução alvo
          <select
            value={settings.quality_preset}
            onchange={(e) => updateField('quality_preset', (e.target as HTMLSelectElement).value)}
          >
            <option value="Auto">Modo Automático (Adaptativo)</option>
            <option value="Uhd4K">4K Ultra HD (2160p)</option>
            <option value="Qhd2K">2K / QHD (1440p)</option>
            <option value="Fhd1080">Full HD (1080p)</option>
            <option value="Hd720">HD (720p)</option>
          </select>
        </label>
        <label>Prioridade de Adaptação
          <select
            value={settings.priority_mode}
            onchange={(e) => updateField('priority_mode', (e.target as HTMLSelectElement).value)}
          >
            <option value="Fluidity">Fluidez (mantém 60 FPS)</option>
            <option value="Sharpness">Nitidez (texto/código 4:4:4)</option>
          </select>
        </label>
        <div class="dim" style="font-size:11px">
          Monitores detectados neste host: <strong>{status.monitors.length}</strong> ({status.monitors.map((m) => `${m.width}x${m.height}`).join(', ')})
        </div>
      </div>
    </section>

    <section class="box">
      <h3><MousePointer2 size={14} /> Regra de Prioridade do Mouse</h3>
      <div class="owner-banner" class:owner={ownerStateDemo === 'owner'}>
        <span class="dot" style="background:{ownerStateDemo === 'owner' ? 'var(--gold)' : 'var(--accent)'}"></span>
        <span>
          {ownerStateDemo === 'owner'
            ? `Dono assumiu o controle (${(settings.owner_hold_ms / 1000).toFixed(1)} s)`
            : 'Controle remoto liberado'}
        </span>
        <button
          class="pill"
          style="margin-left:auto"
          onclick={() => (ownerStateDemo = ownerStateDemo === 'remote' ? 'owner' : 'remote')}
        >
          Simular
        </button>
      </div>
      <label style="margin-top:10px">Tempo de espera após dono mexer mouse/teclado (ms)
        <input
          type="number"
          min="500"
          max="15000"
          step="250"
          value={settings.owner_hold_ms}
          onchange={(e) => updateField('owner_hold_ms', Number((e.target as HTMLInputElement).value))}
        />
      </label>
      <div class="dim" style="font-size:11px;margin-top:6px">
        Atalho de emergência no host: <kbd class="mono">Ctrl + Alt + Pause</kbd> (corta a sessão na hora).
      </div>
    </section>
  </div>

  <section class="box">
    <h3><Lock size={14} /> Permissões Granulares da Sessão</h3>
    <div class="perm-grid">
      <label class="row"><input type="checkbox" bind:checked={permAudio} /> <Volume2 size={13} /> Ouvir áudio remoto</label>
      <label class="row"><input type="checkbox" bind:checked={permMic} /> <Mic size={13} /> Microfone</label>
      <label class="row"><input type="checkbox" bind:checked={permFiles} /> <FolderUp size={13} /> Transferência de arquivos</label>
      <label class="row"><input type="checkbox" bind:checked={permClip} /> <Clipboard size={13} /> Área de transferência</label>
      <label class="row"><input type="checkbox" bind:checked={permPower} /> <ShieldAlert size={13} /> Reiniciar / desligar host</label>
      <label class="row"><input type="checkbox" bind:checked={lockHost} /> Bloquear teclado/mouse físico do host</label>
    </div>
  </section>

  <section class="box">
    <h3><Sparkles size={14} /> Funcionalidades Exclusivas Kaze Link</h3>
    <div class="perm-grid">
      <label class="row">
        <input
          type="checkbox"
          checked={settings.edge_flow_enabled}
          onchange={(e) => updateField('edge_flow_enabled', (e.target as HTMLInputElement).checked)}
        />
        Modo "Dois PCs, um fluxo" (passar cursor pela borda)
      </label>
      <label class="row">
        <input
          type="checkbox"
          checked={settings.privacy_curtain_enabled}
          onchange={(e) => updateField('privacy_curtain_enabled', (e.target as HTMLInputElement).checked)}
        />
        <EyeOff size={13} /> Cortina de privacidade no host
      </label>
      <label class="row">
        <input
          type="checkbox"
          checked={settings.unattended_enabled}
          onchange={(e) => updateField('unattended_enabled', (e.target as HTMLInputElement).checked)}
        />
        Acesso não supervisionado habilitado
      </label>
    </div>
  </section>
</div>

<style>
  .page { max-width: 920px; margin: 0 auto; display: flex; flex-direction: column; gap: 12px; }
  h2 { margin: 0; font-size: 16px; }
  h3 { margin: 0 0 10px; font-size: 13px; display: flex; align-items: center; gap: 6px; }
  .sub { margin: 0; font-size: 12px; }
  .grid2 { display: grid; grid-template-columns: repeat(auto-fit, minmax(320px, 1fr)); gap: 12px; }
  .fields { display: flex; flex-direction: column; gap: 10px; }
  .owner-banner {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 10px;
    border-radius: var(--radius);
    border: 1px solid color-mix(in srgb, var(--accent) 45%, var(--line));
    background: color-mix(in srgb, var(--accent) 10%, var(--bg));
    font-size: 12px;
  }
  .owner-banner.owner {
    border-color: color-mix(in srgb, var(--gold) 55%, var(--line));
    background: color-mix(in srgb, var(--gold) 12%, var(--bg));
    color: var(--gold);
  }
  .perm-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(230px, 1fr)); gap: 10px; }
</style>
