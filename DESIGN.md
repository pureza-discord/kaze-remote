# Design System & Identidade Visual — Kaze Link (`風連`)

> **Status:** Identidade oficial fixada (**Kaze Link** · `風連`), baseada no **Kaze Launcher** (`C:\Users\filip\Downloads\idle\kaze-launcher`) e nos assets de release (`C:\Users\filip\Downloads\idle\Kaze-Releases\assets`).

---

## 1. Análise do Kaze Launcher (Referência)

### 1.1 Stack Mapeada
Extraída de `package.json`, `electron.vite.config.ts` e `electron-builder.yml`:
- **Runtime / Shell:** Electron `^45.4.1`, `electron-vite ^6.0.0`, `electron-builder ^26.18.0`
- **Frontend:** Svelte `^5.59.1` (Svelte 5 Runes: `$state`, `$derived`, `$effect`, `$props`), Vite `^8.3.8`, TypeScript `^6.0.3`
- **Validação:** `valibot ^1.5.0` (ex.: validação de `ThemePaletteSchema` na importação de temas)
- **Iconografia:** `@lucide/svelte ^1.77.0` com reexportação seletiva em `src/renderer/lib/icons.ts` para manter o bundle enxuto
- **Persistência local:** SQLite + arquivos JSON em `%APPDATA%\Kaze`
- **Empacotamento e Release:** Windows x64 (`nsis` Setup + `portable`), publicado em `pureza-discord/Kaze-Releases` com auto-updater integrado

### 1.2 Por que preservar a camada visual e trocar o runtime
Embora o Kaze Launcher utilize Electron para gerenciar múltiplas `WebContentsView` de navegador, replicar Electron em um aplicativo de controle remoto violaria duas metas inegociáveis da Seção 4:
1. **RAM em idle `< 60 MB`:** Electron mantém processo main + Chromium GPU/renderer (~120–220 MB em idle).
2. **Tamanho do instalador mínimo:** Electron empacota binários Chromium completos (> 75 MB no setup).

**Decisão:** Preservar **100% da estética, tokens CSS, temas, Svelte 5 e `@lucide/svelte`** sobre uma arquitetura nativa leve em **Rust + Tauri v2 (WebView2 do sistema)** — ou UI 100% nativa Rust, conforme decisão do usuário na Etapa 0 (detalhes em [`ARQUITETURA.md`](./ARQUITETURA.md)).

---

## 2. Design System "Obsidian Ink"

Todos os tokens abaixo foram extraídos diretamente de `src/renderer/styles/base.css`, `src/shared/themes.ts` e `src/renderer/lib/theme.ts`.

### 2.1 Paleta Padrão — `yasuo` (`風` · Modo Escuro Default)

| Token CSS | Hex / Expressão | Uso Principal |
|---|---|---|
| `--bg` | `#080B10` | Canvas raiz, `TitleBar`, `Sidebar`, `StatusBar`, fundo de inputs |
| `--bg-2` | `#0D121B` | Superfícies elevadas, `.box`, `Toolbar`, `.pill`, `Modal`, `Settings nav` |
| `--bg-3` | `#141C29` | Estados `:hover`, toasts, banners de alerta, item ativo na navegação |
| `--line` | `#222D3F` | Bordas de painéis, separadores 1px, contorno de cards |
| `--line-subtle` | `color-mix(in srgb, var(--line) 65%, transparent)` | Divisórias internas suaves |
| `--text` | `#F2EFE9` | Texto primário (off-white quente de alto conforto visual) |
| `--text-2` | `#A6B4C8` | Texto secundário, labels, placeholders, botões neutros |
| `--text-3` | `#76869E` | Metadados discretos, subtítulos, créditos, estado inativo |
| `--accent` | `#5BC8E8` | Ação primária, foco, links, estado ativo (texto sobre primário: `#05131B`) |
| `--gold` | `#D9AE55` | Destaques especiais, seção de doação (`謝`), avisos de prioridade/alerta |
| `--danger` | `#F27478` | Ações destrutivas, botão fechar, erros, desconexão de emergência |
| `--ok` | `#3DD68C` | Status online, conexão P2P saudável, atualização pronta |

### 2.2 Temas Embutidos (`BUILTIN_THEMES`) + Personalizado

| ID | Nome | Kanji | `--bg` | `--bg-2` | `--bg-3` | `--line` | `--accent` | `--gold` | `scheme` |
|---|---|---|---|---|---|---|---|---|---|
| `yasuo` | Yasuo | `風` | `#080B10` | `#0D121B` | `#141C29` | `#222D3F` | `#5BC8E8` | `#D9AE55` | `dark` |
| `jett` | Jett | `刃` | `#080D16` | `#0E1724` | `#162336` | `#263650` | `#7DD3FC` | `#A5B4FC` | `dark` |
| `sakura` | Sakura | `桜` | `#120A11` | `#1B101A` | `#271725` | `#3D2539` | `#F472B6` | `#FBBF24` | `dark` |
| `sumi` | Sumi | `墨` | `#07080A` | `#0E1015` | `#171B22` | `#252A35` | `#CBD5E1` | `#D4AF37` | `dark` |
| `torii` | Torii | `鳥` | `#120A0A` | `#1C1111` | `#281818` | `#402626` | `#F05A5A` | `#EAB308` | `dark` |
| `light` | Claro | `紙` | `#F4F1EA` | `#FCFBF8` | `#EAE4D8` | `#CFC7B6` | `#0284C7` | `#B45309` | `light` |
| `custom` | Personalizado | `彩` | Editável | Editável | Editável | Editável | Editável | Editável | `dark`/`light` |

- Todos os temas aplicam CSS Custom Properties em `document.documentElement.style` via `applyThemeToDom(prefs)`, incluindo `color-scheme`, `data-density`, `data-reduce-motion` e `lang` (`pt-BR` / `en`).
- Suporte a **exportação e importação de tema em JSON** validado por schema.

### 2.3 Tipografia

| Contexto | Família | Tamanho / Estilo |
|---|---|---|
| **UI Padrão** | `'Inter', 'Segoe UI', 'Yu Gothic UI', 'Meiryo', system-ui, sans-serif` | `13px` (`compact`) / `12px` (`ultra-compact`), `line-height: 1.45` |
| **Kanji Decorativo (`.kanji-font`)** | `'Noto Sans JP', 'Yu Gothic UI', 'Meiryo', sans-serif` | Pesos `600–700`, usado em emblemas (`風`, `謝`, `全`) |
| **Códigos e Métricas (`.mono`)** | `ui-monospace, SFMono-Regular, Menlo, Consolas, monospace` | `font-variant-numeric: tabular-nums` para códigos de acesso, CPU, RAM, FPS e ping |

### 2.4 Espaçamentos, Raios e Dimensões do Shell

| Variável / Regra | `compact` (padrão) | `ultra-compact` | Uso |
|---|---|---|---|
| `--radius` | `6px` | `6px` | Botões, inputs, `.pill`, toasts |
| `--radius-lg` | `9px` | `9px` | Botões de grupo da sidebar (`44×44px`) |
| Cards `.box` / `.dialog` | `8px` | `8px` | Caixas de conteúdo e modais (`padding: 14px–16px`) |
| `--titlebar-h` | `36px` | `32px` | Barra de título customizada (`frameless`) |
| `--toolbar-h` | `46px` | `40px` | Barra de ações rápidas (quando aplicável) |
| `--statusbar-h` | `26px` | `24px` | Barra de status inferior com cluster de métricas |
| `--sidebar-w` | `66px` | `58px` | Navegação vertical por ícones + rótulo `10px` |

### 2.5 Componentes Base do Kaze

1. **Botões (`button`)**:
   - Padrão: transparente com `border: 1px solid transparent`, hover `var(--bg-3)`.
   - `.primary`: fundo `var(--accent)`, texto `#05131B`, `font-weight: 600`, sombra sutil.
   - `.outline`: `border-color: var(--line)`, fundo `var(--bg-2)`, hover realça borda com `55%` de `--accent`.
   - `.danger`: hover em `var(--danger)`.
   - `.icon`: `padding: 5px`, cor `var(--text-2)` → `var(--text)`.
   - Foco acessível universal: `box-shadow: 0 0 0 2px color-mix(in srgb, var(--accent) 32%, transparent)`.
2. **Pills (`.pill`)**:
   - Altura `28px`, `padding: 0 10px`, `font-size: 12px`, `border: 1px solid var(--line)`, fundo `var(--bg-2)`.
   - Variantes `.active` (`--accent` com 14% tint), `.gold` (`--gold` com 14% tint) e `.danger` (`--danger` com 14% tint).
3. **Cartões (`.box`) & Modais (`Modal.svelte`)**:
   - `.box`: `background: var(--bg-2); border: 1px solid var(--line); border-radius: 8px; padding: 14px;`.
   - `Modal`: backdrop `rgba(5, 7, 10, 0.7)` abaixo da titlebar, diálogo `min(520px, 92vw)`, borda `var(--line)`, fecha com `Esc` ou clique fora.
4. **TitleBar (`TitleBar.svelte`)**:
   - Sem moldura do SO (`frameless`), região `-webkit-app-region: drag`, marca à esquerda (`Logo + Nome`), pílulas discretas à direita (update, idioma `PT-BR`/`EN`, perfil de economia) e controles de janela (`Minimizar`, `Maximizar/Restaurar`, `Fechar` com hover `--danger`).
5. **Sidebar (`Sidebar.svelte`)**:
   - Largura fixa (`66px`), botões utilitários `52×44px` com ícone `16px` + rótulo `10px`, indicador lateral dourado/ciano no item ativo e badges numéricos `.count` (`9px`).
6. **StatusBar (`StatusBar.svelte`)**:
   - Ponto de status online (`7px`, `--ok`), resumo do estado atual à esquerda; à direita, **`.health-cluster`** com CPU%, RAM + barra de progresso (`28×3px`) e FPS/Ping em `.mono`.
7. **Elementos Zen / Atmosfera**:
   - **`Enso.svelte`:** indicador circular zen em SVG (`stroke-linecap: round`) com rotação opcional (`1.15s linear infinite`).
   - **`SeigaihaBg.svelte`:** padrão geométrico japonês de ondas em SVG com `opacity: 0.035` e `pointer-events: none`, custo de renderização nulo quando estático.
8. **Scrollbar Minimalista:** `6px` de largura/altura, trilho transparente, thumb `var(--line)` → `var(--text-3)`.

### 2.6 Animações (Zero Custo de CPU)
- Duração global padrão: `--anim-ms: 110ms` (`ease`).
- Apenas propriedades leves de composição/cor (`background`, `border-color`, `color`, `opacity`, `box-shadow`). **Proibido** `backdrop-filter: blur` contínuo sobre vídeo ao vivo ou animações JS em `requestAnimationFrame` durante idle.
- Suporte nativo a:
  - `:root[data-reduce-motion='1'] { --anim-ms: 0ms; }`
  - `:root[data-kaze-resting='1']` pausa `animation-play-state` e `transition-duration: 0ms` quando a janela está minimizada ou em segundo plano.

### 2.7 Iconografia & Assets de Release
- **`src/renderer/lib/icons.ts`:** importação individual de ícones `@lucide/svelte/icons/*` (evita carregar todo o pacote no bundle).
- **`Kaze-Releases/assets/`:** o repositório de releases utiliza estética complementar em SVG escuro/ciano/dourado (`badge-free.svg`, `badge-windows.svg`, `badge-autoupdate.svg`, `btn-download-pt.svg`, `btn-download-en.svg`, `divider.svg`, `icons/*.svg`). Seguiremos essa mesma linguagem visual para o futuro kit de identidade, badges do README e página de download.

---

## 3. Reaproveitamento do Sistema de Doação (`resources/donate`)

Analisado em `resources/donate/` e `src/main/security/donate.ts` + `SettingsView.svelte`:

### 3.1 Arquivos Reaproveitados vs. Ignorados
| Arquivo no Kaze Launcher | Ação no Novo App | Motivo |
|---|---|---|
| `resources/donate/donate.json` | **Reaproveitar** | Configuração oficial do autor (`beneficiario: "taki"`, `tipoChave: "Aleatória"`, `chavePix: "dcd986cd-2943-4e49-b45a-f3d4ce2bb86f"`, `qrImagem: "qr-code.png"`) |
| `resources/donate/qr-code.png` | **Reaproveitar** | QR Code Pix correspondente (13.366 B) |
| `resources/donate/README.txt` | **Reaproveitar / Adaptar** | Documenta o override externo em `%APPDATA%\<AppName>\donate\` |
| `resources/donate/chave-pix-zeph.txt` | **Não copiar** | Específico da extensão *Hunt for LoL Idle* (`1zephzrx`) |
| `resources/donate/qr-code-zeph.png` | **Não copiar** | Específico da extensão *Hunt for LoL Idle* (`1zephzrx`) |

### 3.2 Regras Preservadas do Sistema de Doação
- **Carregamento dinâmico sem recompilar:** ao iniciar, o app copia o padrão empacotado para `%APPDATA%\<AppName>\donate\` (se ainda não existir) e lê primeiro os arquivos do diretório do usuário (`donate.json` + imagem configurada até 2 MB).
- **Ocultação automática:** se `chavePix` estiver vazia após sanitização (`trim`), o cartão **"Apoie o projeto"** é ocultado automaticamente.
- **Visual do Card (`.donate-card`):**
  - Borda dourada sutil (`color-mix(in srgb, var(--gold) 45%, var(--line))`), fundo `color-mix(in srgb, var(--gold) 5%, var(--bg-2))`.
  - Cabeçalho com emblema kanji `謝` (`30×30px`), badge `"APOIE O PROJETO"` e título.
  - QR Code em moldura branca (`112×112px`, `padding: 5px`, `border-radius: 6px`) para leitura confiável por câmera.
  - Texto honesto reforçando que o projeto é **100% gratuito e sem fins lucrativos** e que doar é totalmente opcional.
  - Chave Pix selecionável + botão `.pill.donate-btn` ("Copiar chave Pix" → "Copiado!" por `2200 ms`).
- **Política anti-incômodo:** acessível na barra lateral/sobre ou botão discreto na home; **jamais** exibir pop-ups, banners bloqueantes ou lembretes interrompendo sessões.

---

## 4. Identidade Própria & Arquitetura de Telas do Novo App

### 4.1 Kit de Identidade Visual (`resources/branding/`)
- **Conceito:** Preserva o DNA visual do Kaze Launcher (`#080B10` → `#132230`, borda `#5BC8E8` → `#276E88`, `rx="48"` em `256×256`), substituindo o kanji `風` isolado por duas lâminas de vento interligadas (stream Host → Cliente e retorno Cliente → Host) com núcleo dourado (`#D9AE55`).
- **Arquivos gerados:**
  - `resources/branding/logo-dark.svg` e `resources/branding/logo-light.svg`
  - `resources/branding/logo-horizontal-dark.svg` e `resources/branding/logo-horizontal-light.svg`
  - `resources/branding/tray-idle.svg` e `resources/branding/tray-active.svg`
  - `resources/branding/favicon.svg`
  - `resources/branding/icon.png` (256×256) e `resources/branding/icon.ico` (16/24/32/48/64/128/256 px) + `tray-idle.ico` / `tray-active.ico`
  - `resources/branding/wizard-sidebar.bmp` (`164×314`), `wizard-sidebar-200.bmp` (`328×628`), `wizard-small.bmp` (`55×58`) e `wizard-small-200.bmp` (`110×116`) para o assistente escuro Inno Setup.

### 4.2 Fluxo de Telas Minimalista

```text
+------------------------------------------------------------------------------+
| [Logo] <Nome>  · P2P Direto                    [PT-BR] [Eco] [ _ ] [ □ ] [ X ]|  <- TitleBar (36px)
+--------+---------------------------------------------------------------------+
|        |                                                                     |
| [Iníc] |  +-------------------------------+  +----------------------------+  |
|        |  | ESTE COMPUTADOR (HOST)        |  | CONECTAR REMOTAMENTE       |  |
| [Disp] |  |                               |  |                            |  |
|        |  | Código:  KAZ - 482 - 917      |  | [ Digite código ou link  ] |  |
| [Amig] |  | [Copiar] [Renovar] [Link] [↗] |  | [       Conectar         ] |  |
|        |  |                               |  |                            |  |
| [Logs] |  | ● Pronto para receber         |  | MEUS DISPOSITIVOS          |  |
|        |  | [ ] Acesso não supervisionado |  | • Notebook (LAN · 1ms) [→] |  |
|        |  +-------------------------------+  |                            |  |
|        |                                     | AMIGOS ONLINE              |  |
| [Conf] |                                     | • nenhum online agora      |  |
| [謝]   |                                     +----------------------------+  |
+--------+---------------------------------------------------------------------+
| ● Pronto (LAN + P2P) · E2EE        CPU 0,4% | RAM 18 MB   v0.1.0 · Made by taki | <- StatusBar (26px)
+------------------------------------------------------------------------------+
```

### 4.3 HUD de Sessão Ativa & Indicador de Prioridade do Mouse
Durante uma sessão remota:
- **No Cliente (Viewer):**
  - Janela de vídeo nativa sem bordas extras desperdiçando área útil.
  - **Barra flutuante superior retrátil** (aparece ao encostar no topo ou por atalho):
    - Seletor rápido de Monitor (`1`, `2`, Mini-mapa)
    - Qualidade (`Auto`, `4K`, `2K`, `1080p`, `720p`) + FPS (`30`, `60`, `Max`) + Modo (`Fluidez` / `Nitidez`)
    - Toggles de sessão: Áudio (`Volume2`/`VolumeX`), Microfone, Transferência de Arquivos, Clipboard, Tela Cheia, Overlay de Métricas
    - **Pill de Controle em Tempo Real:**
      - `● Você no controle` (`--accent`)
      - `● Dono assumiu (1,8s)` (`--gold`) — contagem regressiva visual enquanto o mouse/teclado físico do host está com prioridade
      - `● Somente visualização` (`--text-2`)
- **No Host (Banner Discreto Sempre Visível + Tray):**
  - Pequena pílula flutuante no canto superior (arrastável, baixa intrusão, com transparência sutil):
    - Mostra quem está conectado, nível de permissão e **quem está com o controle no momento**.
    - Botão 1-clique para **Pausar Controle**, **Ajustar Permissões** ou **Cortar Sessão** (além do atalho global de emergência configurável, ex.: `Ctrl+Alt+Pause`).

### 4.4 Entrega Final & Assistente do Instalador (Etapas 7 & A)
- Interface final Svelte 5 empacotada dentro de `kaze-app.exe` (`assets/index-CY-cvj4q.js` + CSS inline/bundled, ~`10,8 MB` RAM) mantendo os **6 temas Obsidian Ink**, densidade compacta/ultra-compacta, tela **Novidades** pós-update e painel discreto de apoio Pix (`resources/donate/`).
- Assistente Inno Setup 6 (`installer/kaze-link.iss`) em **tema escuro moderno** (`WizardStyle=modern dark`) com barras laterais `wizard-sidebar*.bmp` e `wizard-small*.bmp` geradas a partir da identidade **Kaze Link (`風連`)**.
