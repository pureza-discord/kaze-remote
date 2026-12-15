<script lang="ts">
  import { Sparkles } from '../lib/icons';
  import type { WhatsNewDto } from '../lib/api';

  let {
    whatsNew,
    onClose,
  }: {
    whatsNew: WhatsNewDto;
    onClose: () => Promise<void>;
  } = $props();
</script>

<div class="backdrop" role="dialog" aria-modal="true">
  <div class="box modal-card">
    <div class="head">
      <span class="badge-icon"><Sparkles size={16} /></span>
      <div>
        <div class="eyebrow">ATUALIZAÇÃO CONCLUÍDA</div>
        <h2>Novidades da v{whatsNew.version}</h2>
      </div>
    </div>

    <div class="notes">{whatsNew.release_notes}</div>

    <div class="foot">
      <button class="primary" onclick={onClose}>Entendi</button>
    </div>
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: var(--titlebar-h) 0 0 0;
    background: rgba(5, 7, 10, 0.72);
    display: grid;
    place-items: center;
    z-index: 95;
  }
  .modal-card {
    width: min(500px, 92vw);
    border-color: color-mix(in srgb, var(--accent) 45%, var(--line));
    box-shadow: 0 20px 60px rgba(0, 0, 0, 0.55);
  }
  .head { display: flex; align-items: center; gap: 10px; margin-bottom: 12px; }
  .head h2 { margin: 0; font-size: 16px; }
  .eyebrow { font-size: 10px; font-weight: 700; letter-spacing: 0.06em; color: var(--accent); }
  .badge-icon {
    width: 32px;
    height: 32px;
    display: grid;
    place-items: center;
    border-radius: 7px;
    background: color-mix(in srgb, var(--accent) 14%, var(--bg));
    border: 1px solid color-mix(in srgb, var(--accent) 45%, var(--line));
    color: var(--accent);
  }
  .notes {
    white-space: pre-wrap;
    font-size: 12px;
    line-height: 1.55;
    color: var(--text-2);
    padding: 12px;
    border-radius: var(--radius);
    background: var(--bg);
    border: 1px solid var(--line);
    max-height: 240px;
    overflow-y: auto;
  }
  .foot { display: flex; justify-content: flex-end; margin-top: 14px; }
</style>
