<script lang="ts">
  import { Check, Copy, RefreshCw, Shield } from '../lib/icons';
  import { BUILTIN_THEMES } from '../lib/themes';
  import { api, type AppSettings, type AppStatePayload, type DonateInfo, type TrustedDevice, type UpdateStatusPayload } from '../lib/api';

  let {
    mode,
    settings,
    donate,
    logs,
    updateStatus,
    appVersion = '',
    trustedDevices = [],
    onSaveSettings,
    onCheckUpdate,
    onChangeChannel,
    onDownloadUpdate,
    onApplyUpdate,
    onStateChanged,
  }: {
    mode: 'settings' | 'donate';
    settings: AppSettings;
    donate: DonateInfo | null;
    logs: string[];
    updateStatus: UpdateStatusPayload | null;
    appVersion?: string;
    trustedDevices?: TrustedDevice[];
    onSaveSettings: (next: AppSettings) => Promise<void>;
    onCheckUpdate: () => Promise<void>;
    onChangeChannel: (ch: 'stable' | 'beta') => Promise<void>;
    onDownloadUpdate: () => Promise<void>;
    onApplyUpdate: (mode: 'now' | 'on_exit') => Promise<void>;
    onStateChanged?: (next: AppStatePayload) => void;
  } = $props();

  let pixCopied = $state(false);
  let updBusy = $state(false);
  let updProgress = $state<{ phase: string; percent: number; message: string } | null>(null);
  let updTimeoutErr = $state('');
  let uiScale = $state<'100' | '125' | '150'>(
    ((typeof localStorage !== 'undefined' ? localStorage.getItem('kaze_ui_scale') : '100') as '100' | '125' | '150') || '100'
  );
  let unattendedPwd = $state('');
  let unattendedMsg = $state('');
  let startupMsg = $state('');

  const installedVersion = $derived(
    (updateStatus?.current_version && updateStatus.current_version.trim()) || appVersion || '2.0.0'
  );

  function setUiScale(scale: '100' | '125' | '150'): void {
    uiScale = scale;
    if (typeof document !== 'undefined') {
      document.documentElement.dataset.uiScale = scale;
    }
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem('kaze_ui_scale', scale);
    }
  }

  async function updateAndRestart(): Promise<void> {
    updBusy = true;
    updTimeoutErr = '';
    updProgress = { phase: 'downloading', percent: 15, message: 'Baixando e verificando assinatura Ed25519 + SHA-256...' };
    let handedOff = false;
    const watchdog = setTimeout(() => {
      if (!handedOff) {
        updTimeoutErr = 'A atualização demorou mais de 45 s. Clique em "Abrir log" para verificar o motivo.';
        updBusy = false;
      }
    }, 45_000);
    let iv: ReturnType<typeof setInterval> | null = null;
    try {
      iv = setInterval(async () => {
        try {
          const res = await fetch('/api/update/progress');
          if (res.ok) {
            const p = await res.json();
            updProgress = p;
            if (p.done && !p.ok) {
              updTimeoutErr = p.message || 'Falha ao atualizar. Clique em "Abrir log".';
              updBusy = false;
              clearTimeout(watchdog);
              if (iv) clearInterval(iv);
            }
          }
        } catch {
          // O kaze-app.exe encerrou graciosamente para o kaze-updater.exe instalar e relançar!
          if (handedOff) {
            updProgress = {
              phase: 'installing',
              percent: 82,
              message: 'Instalando nova versão... O Kaze Link vai reabrir sozinho em instantes.',
            };
          }
        }
      }, 350);

      const res = await fetch('/api/update/start', { method: 'POST' });
      if (!res.ok) {
        const txt = await res.text();
        throw new Error(txt || `Erro HTTP ${res.status}`);
      }
      handedOff = true;
      updProgress = {
        phase: 'installing',
        percent: 55,
        message: 'Instalador verificado! Aplicando atualização e reiniciando automaticamente...',
      };
    } catch (e) {
      updTimeoutErr = e instanceof Error ? e.message : String(e);
      updBusy = false;
      clearTimeout(watchdog);
      if (iv) clearInterval(iv);
    }
  }

  async function saveUnattended(enabled: boolean): Promise<void> {
    try {
      const r = await api.setUnattendedPassword(enabled, unattendedPwd);
      unattendedPwd = '';
      unattendedMsg = r.unattended_enabled
        ? 'Senha forte salva com Argon2id! Acesso desassistido ativo.'
        : 'Acesso desassistido desativado.';
      const st = await api.state();
      onStateChanged?.(st);
    } catch (e) {
      unattendedMsg = String(e);
    }
  }

  async function toggleStartup(enabled: boolean): Promise<void> {
    try {
      await api.setWindowsStartup(enabled);
      startupMsg = enabled ? 'Kaze Link iniciará automaticamente na bandeja com o Windows.' : 'Inicialização com o Windows desativada.';
      const st = await api.state();
      onStateChanged?.(st);
    } catch (e) {
      startupMsg = String(e);
    }
  }

  async function revokeTrusted(fp: string): Promise<void> {
    const next = await api.revokeTrustedDevice(fp);
    onStateChanged?.(next);
  }

  async function runUpd(fn: () => Promise<void>, pollProgress = false): Promise<void> {
    updBusy = true;
    let iv: ReturnType<typeof setInterval> | null = null;
    if (pollProgress) {
      updProgress = { phase: 'starting', percent: 10, message: 'Iniciando kaze-updater.exe...' };
      iv = setInterval(async () => {
        try {
          const res = await fetch('/api/update/progress');
          if (res.ok) updProgress = await res.json();
        } catch {}
      }, 450);
    }
    try {
      await fn();
    } finally {
      if (iv) clearInterval(iv);
      updBusy = false;
    }
  }

  async function copyPix(): Promise<void> {
    if (!donate?.chavePix) return;
    await navigator.clipboard?.writeText(donate.chavePix);
    pixCopied = true;
    setTimeout(() => (pixCopied = false), 2200);
  }
</script>

<div class="page">
  {#if mode === 'donate'}
    <h2>Apoiar o Kaze Link <span class="kanji-font gold">謝</span></h2>
    <p class="dim sub">100% gratuito, sem anúncios, sem limite de tempo e sem coleta de dados.</p>

    {#if donate?.chavePix}
      <article class="box donate-card">
        <div class="donate-head">
          <span class="donate-kanji kanji-font">謝</span>
          <div>
            <div class="donate-badge">APOIE O PROJETO</div>
            <h3>Apoie o Kaze Link 風連</h3>
          </div>
        </div>

        <div class="donate-grid">
          {#if donate.qrDataUrl}
            <div class="qr-frame">
              <img src={donate.qrDataUrl} alt="Pix QR Code" />
            </div>
          {/if}
          <div class="donate-info">
            <p class="donate-text">
              O Kaze Link é um projeto <strong>100% gratuito e sem fins lucrativos</strong>, feito por taki.
              Doar é totalmente opcional: todos os recursos continuam livres e completos para todo mundo.
            </p>
            <div class="pix-row">
              <span class="dim">Chave Pix:</span>
              <code class="mono pix-val">{donate.chavePix}</code>
              {#if donate.beneficiario}
                <span class="dim">· Beneficiário:</span>
                <strong>{donate.beneficiario}</strong>
              {/if}
            </div>
            <div class="donate-foot">
              <button class="pill gold" onclick={copyPix}>
                {#if pixCopied}<Check size={12} /> Copiado!{:else}<Copy size={12} /> Copiar chave Pix{/if}
              </button>
              <span class="gold" style="font-size:11px">Obrigado por fazer parte! — taki</span>
            </div>
          </div>
        </div>
      </article>
    {:else}
      <div class="box dim">Nenhuma chave Pix configurada em resources/donate/donate.json.</div>
    {/if}
  {:else}
    <h2>Aparência, Segurança &amp; Rede</h2>
    <p class="dim sub">Mesma linguagem visual do Kaze Launcher com escolha dos 6 temas integrados.</p>

    <section class="box">
      <h3>Temas Kaze</h3>
      <div class="theme-grid">
        {#each BUILTIN_THEMES as tm (tm.id)}
          <button
            class="tcard"
            class:active={settings.theme === tm.id}
            style="--t-bg:{tm.palette.bg};--t-bg2:{tm.palette.bg2};--t-line:{tm.palette.line};--t-accent:{tm.palette.accent};--t-gold:{tm.palette.gold};--t-text:{tm.palette.text};"
            onclick={() => void onSaveSettings({ ...settings, theme: tm.id })}
          >
            <div class="tcard-top">
              <span class="kanji-font" style="color:var(--t-accent)">{tm.kanji}</span>
              <span>{tm.name}</span>
            </div>
            <div class="t-dots">
              <span style="background:{tm.palette.bg}"></span>
              <span style="background:{tm.palette.bg2}"></span>
              <span style="background:{tm.palette.accent}"></span>
              <span style="background:{tm.palette.gold}"></span>
            </div>
          </button>
        {/each}
      </div>

      <div class="row-opts">
        <button
          class="pill"
          class:active={settings.density === 'compact'}
          onclick={() => void onSaveSettings({ ...settings, density: 'compact' })}
        >
          Compacto
        </button>
        <button
          class="pill"
          class:active={settings.density === 'ultra-compact'}
          onclick={() => void onSaveSettings({ ...settings, density: 'ultra-compact' })}
        >
          Ultra-compacto
        </button>
        <span class="dim" style="font-size:12px;margin-left:6px">Escala da UI:</span>
        {#each (['100', '125', '150'] as const) as sc}
          <button class="pill" class:active={uiScale === sc} onclick={() => setUiScale(sc)}>
            {sc}%
          </button>
        {/each}
        <label class="row">
          <input
            type="checkbox"
            checked={settings.reduce_animations}
            onchange={(e) =>
              void onSaveSettings({ ...settings, reduce_animations: (e.target as HTMLInputElement).checked })}
          />
          Reduzir animações (economia extrema)
        </label>
      </div>
    </section>

    <section class="box">
      <h3>Acesso, Inicialização &amp; Dispositivos Confiáveis</h3>
      <div class="row-opts" style="margin-bottom:10px">
        <label class="row">
          <input
            type="checkbox"
            checked={Boolean(settings.start_with_windows)}
            onchange={(e) => void toggleStartup((e.target as HTMLInputElement).checked)}
          />
          Iniciar Kaze Link com o Windows (em segundo plano na bandeja)
        </label>
      </div>
      {#if startupMsg}
        <div class="dim" style="font-size:12px;margin-bottom:10px">{startupMsg}</div>
      {/if}

      <div style="border-top:1px solid var(--line);padding-top:10px;margin-top:6px">
        <strong style="font-size:13px">Acesso desassistido (senha fixa protegida com Argon2id)</strong>
        <div class="dim" style="font-size:12px;margin:2px 0 8px">
          Permite conectar ao seu próprio PC/notebook sem aprovação manual usando uma senha forte.
        </div>
        <div class="row-opts">
          <input
            type="password"
            bind:value={unattendedPwd}
            placeholder="Nova senha forte (mín. 6 caracteres)"
            style="min-width:240px"
          />
          <button class="primary" onclick={() => void saveUnattended(true)}>Salvar senha (Argon2id)</button>
          {#if settings.unattended_enabled}
            <button class="outline danger" onclick={() => void saveUnattended(false)}>Desativar</button>
          {/if}
        </div>
        {#if unattendedMsg}
          <div class="dim" style="font-size:12px;margin-top:6px">{unattendedMsg}</div>
        {/if}
      </div>

      <div style="border-top:1px solid var(--line);padding-top:10px;margin-top:12px">
        <strong style="font-size:13px">Dispositivos confiáveis ("Sempre para este PC")</strong>
        {#if trustedDevices.length === 0}
          <div class="dim" style="font-size:12px;margin-top:4px">
            Nenhum dispositivo autorizado permanentemente. Ao aprovar uma conexão, você pode escolher "Sempre para este PC".
          </div>
        {:else}
          <div style="display:flex;flex-direction:column;gap:6px;margin-top:8px">
            {#each trustedDevices as td (td.fingerprint)}
              <div class="upd-row">
                <div>
                  <strong>{td.device_name}</strong>
                  <span class="dim mono" style="font-size:11px;margin-left:8px">{td.id}</span>
                </div>
                <button class="outline danger" onclick={() => void revokeTrusted(td.fingerprint)}>
                  Revogar acesso
                </button>
              </div>
            {/each}
          </div>
        {/if}
      </div>
    </section>

    <section class="box">
      <h3>Atualizações Automáticas (GitHub · pureza-discord/kaze-remote)</h3>
      {#if updateStatus}
        <div class="upd-row">
          <div>
            <div style="font-size:12px">
              Versão instalada: <strong class="mono">v{installedVersion}</strong>
              · Verificação automática ao abrir e a cada 6h (ETag)
            </div>
            <div class="dim" style="font-size:11px">
              <Shield size={11} /> Verificação obrigatória SHA-256 + Assinatura Ed25519
            </div>
          </div>
          <div class="row-opts">
            <button
              class="pill"
              class:active={updateStatus.channel === 'stable'}
              disabled={updBusy}
              onclick={() => void runUpd(() => onChangeChannel('stable'))}
            >
              Estável
            </button>
            <button
              class="pill"
              class:active={updateStatus.channel === 'beta'}
              disabled={updBusy}
              onclick={() => void runUpd(() => onChangeChannel('beta'))}
            >
              Beta
            </button>
          </div>
        </div>

        {#if updateStatus.available}
          <div class="upd-avail">
            <div>
              <strong class="ok-txt">Nova versão disponível: v{updateStatus.available.version}</strong>
              <span class="dim"> ({updateStatus.available.channel})</span>
              <div class="dim" style="font-size:11px;margin-top:3px">{updateStatus.available.release_notes}</div>
            </div>
            <div class="row-opts" style="margin-top:8px">
              <button
                class="primary"
                disabled={updBusy || updateStatus.session_active}
                onclick={() => void updateAndRestart()}
              >
                Atualizar e reiniciar
              </button>
              <button class="outline" onclick={() => void api.openLogsFolder()}>
                Abrir log
              </button>
            </div>
            {#if updProgress && updProgress.percent > 0}
              <div class="dim" style="font-size:12px;margin-top:8px">
                Progresso: <strong class="mono">{updProgress.percent}%</strong> — {updProgress.message}
              </div>
            {/if}
            {#if updTimeoutErr}
              <div style="color:var(--danger);font-size:12px;margin-top:6px">
                {updTimeoutErr}
              </div>
            {/if}
            {#if updateStatus.session_active}
              <div class="gold" style="font-size:12px;margin-top:6px">
                Sessão remota ativa: encerre a sessão para atualizar e reiniciar.
              </div>
            {/if}
          </div>
        {/if}

        {#if updateStatus.last_rollback}
          <div class="gold" style="font-size:12px;margin-top:8px">{updateStatus.last_rollback}</div>
        {/if}
        {#if updateStatus.last_error}
          <div style="color:var(--danger);font-size:12px;margin-top:8px">{updateStatus.last_error}</div>
        {/if}

        <div style="margin-top:10px">
          <button class="outline" disabled={updBusy} onclick={() => void runUpd(onCheckUpdate)}>
            <RefreshCw size={14} /> Verificar atualizações
          </button>
        </div>
      {/if}
    </section>

    <section class="box">
      <h3>Servidor de Sinalização (Cloudflare Workers · P2P Internet)</h3>
      <label>URL HTTPS do Servidor de Sinalização
        <input
          class="mono"
          value={settings.signaling_url}
          placeholder="https://kaze-signaling.seu-subdominio.workers.dev"
          onchange={(e) =>
            void onSaveSettings({ ...settings, signaling_url: (e.target as HTMLInputElement).value.trim() })}
        />
      </label>
      <div class="row-opts" style="margin-top:8px">
        <label class="row" style="font-size:12px">
          <input
            type="checkbox"
            checked={settings.minimize_to_tray ?? true}
            onchange={(e) =>
              void onSaveSettings({ ...settings, minimize_to_tray: (e.target as HTMLInputElement).checked })}
          />
          Manter Kaze Link rodando na bandeja do sistema ao fechar a janela
        </label>
        <button class="outline" onclick={() => void api.openLogsFolder()}>
          Abrir pasta de logs
        </button>
      </div>
    </section>

    <section class="box">
      <h3>Sobre, Licença &amp; Termos de Uso</h3>
      <div class="dim" style="font-size:12px;line-height:1.55">
        <strong>Kaze Link (風連)</strong> — Copyright © 2026 <strong>taki</strong>. Todos os direitos reservados.<br />
        Licenciado sob <strong>Creative Commons Atribuição-NãoComercial-SemDerivações 4.0 Internacional (CC BY-NC-ND 4.0)</strong> combinado aos Termos do Kaze Link:<br />
        • <strong>100% Gratuito</strong> para uso pessoal e geral, sem anúncios e sem limite de tempo.<br />
        • <strong>Proibido uso comercial por terceiros:</strong> é proibido vender, revender, alugar, cobrar por acesso, embutir em produto pago ou comercializar o app ou derivados.<br />
        • <strong>Créditos obrigatórios:</strong> proibido remover créditos ao autor <strong>taki</strong>, marca ou logo.<br />
        • <strong>Redistribuição:</strong> somente gratuita, sem modificações e mantendo os créditos originais.<br />
        • <strong>Doações:</strong> voluntárias, sem contrapartida ou garantia de direitos.<br />
        <em>Aviso: este resumo não substitui aconselhamento jurídico; recomenda-se revisão por advogado.</em>
      </div>
    </section>

    <section class="box">
      <h3>Log Local de Sessões (Auditoria)</h3>
      <div class="log-box mono">
        {#each logs as line}
          <div class="dim">{line}</div>
        {:else}
          <div class="dim">Nenhuma sessão registrada ainda neste dispositivo.</div>
        {/each}
      </div>
    </section>
  {/if}
</div>

<style>
  .page { max-width: 920px; margin: 0 auto; display: flex; flex-direction: column; gap: 12px; }
  h2 { margin: 0; font-size: 16px; }
  h3 { margin: 0 0 10px; font-size: 13px; }
  .sub { margin: 0; font-size: 12px; }
  .theme-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(120px, 1fr)); gap: 8px; margin-bottom: 12px; }
  .tcard {
    flex-direction: column;
    align-items: stretch;
    gap: 8px;
    padding: 10px;
    background: var(--t-bg2);
    border: 1px solid var(--t-line);
    color: var(--t-text);
    border-radius: 8px;
  }
  .tcard.active { border-color: var(--t-accent); box-shadow: 0 0 0 1px var(--t-accent); }
  .tcard-top { display: flex; align-items: center; gap: 6px; font-size: 12px; font-weight: 500; }
  .t-dots { display: flex; gap: 4px; }
  .t-dots span { width: 14px; height: 6px; border-radius: 2px; border: 1px solid rgba(255,255,255,0.12); }
  .row-opts { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
  .donate-card {
    border: 1px solid color-mix(in srgb, var(--gold) 45%, var(--line));
    background: color-mix(in srgb, var(--gold) 5%, var(--bg-2));
  }
  .donate-head { display: flex; align-items: center; gap: 10px; margin-bottom: 12px; }
  .donate-head h3 { margin: 0; }
  .donate-kanji {
    width: 30px;
    height: 30px;
    display: grid;
    place-items: center;
    border-radius: 6px;
    border: 1px solid color-mix(in srgb, var(--gold) 50%, var(--line));
    background: color-mix(in srgb, var(--gold) 12%, var(--bg));
    color: var(--gold);
    font-size: 15px;
  }
  .donate-badge { font-size: 10px; letter-spacing: 0.05em; color: var(--gold); font-weight: 600; }
  .donate-grid { display: flex; gap: 14px; align-items: flex-start; flex-wrap: wrap; }
  .qr-frame { width: 112px; height: 112px; padding: 5px; border-radius: 6px; background: #fff; border: 1px solid var(--line); flex: none; }
  .qr-frame img { width: 100%; height: 100%; object-fit: contain; display: block; }
  .donate-info { flex: 1; min-width: 240px; display: flex; flex-direction: column; gap: 8px; }
  .donate-text { margin: 0; font-size: 12px; color: var(--text-2); line-height: 1.5; }
  .pix-row {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
    font-size: 11px;
    padding: 6px 8px;
    border-radius: var(--radius);
    background: var(--bg);
    border: 1px solid var(--line);
  }
  .pix-val { color: var(--gold); user-select: text; word-break: break-all; }
  .donate-foot { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
  .log-box { max-height: 160px; overflow-y: auto; font-size: 11px; display: flex; flex-direction: column; gap: 4px; }
  .upd-row { display: flex; justify-content: space-between; align-items: center; gap: 10px; flex-wrap: wrap; }
  .upd-avail {
    margin-top: 10px;
    padding: 10px 12px;
    border-radius: var(--radius);
    border: 1px solid color-mix(in srgb, var(--ok) 45%, var(--line));
    background: color-mix(in srgb, var(--ok) 8%, var(--bg));
  }
</style>
