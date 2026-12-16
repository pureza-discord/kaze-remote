; Instalador Profissional Kaze Link (Inno Setup 6.7+)
; Suporta instalacao sem admin (%LOCALAPPDATA%\Programs\KazeLink) e opcao todos os usuarios,
; upgrade preservando %APPDATA%\KazeLink, modo silencioso (/VERYSILENT) e desinstalacao limpa.

#ifndef MyAppVersion
  #define MyAppVersion "2.1.1"
#endif

#define MyAppName "Kaze Link"
#define MyAppPublisher "taki"
#define MyAppURL "https://github.com/pureza-discord/kaze-remote"
#define MyAppExeName "kaze-app.exe"

[Setup]
AppId={{7B6C8D3E-4F2A-4A1E-9C5D-8E1F2A3B4C5D}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} v{#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}
AppUpdatesURL={#MyAppURL}
DefaultDirName={autopf}\KazeLink
DefaultGroupName={#MyAppName}
AllowNoIcons=yes
LicenseFile=..\LICENSE
OutputDir=..\dist
OutputBaseFilename=KazeLink-Setup-v{#MyAppVersion}
SetupIconFile=..\resources\branding\icon.ico
UninstallDisplayIcon={app}\resources\branding\icon.ico
UninstallDisplayName={#MyAppName}
Compression=lzma2/ultra64
SolidCompression=yes
LZMAUseSeparateProcess=yes

; Estetica escura Kaze (Inno Setup 6.6+) + arte Obsidian Ink
WizardStyle=modern dark
WizardImageFile=..\resources\branding\wizard-sidebar.bmp,..\resources\branding\wizard-sidebar-200.bmp
WizardSmallImageFile=..\resources\branding\wizard-small.bmp,..\resources\branding\wizard-small-200.bmp
WizardSizePercent=105
DisableWelcomePage=no
DisableDirPage=no
DisableProgramGroupPage=auto
DisableReadyPage=no
DisableFinishedPage=no

; Sem exigir admin por padrao (%LOCALAPPDATA%\Programs\KazeLink), com escolha para todos os usuarios
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
UsePreviousAppDir=yes
UsePreviousTasks=yes
UsePreviousGroup=yes
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "ptbr"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"

[CustomMessages]
ptbr.LaunchApp=Abrir o Kaze Link agora
ptbr.TaskDesktop=Criar atalho na Area de Trabalho
ptbr.TaskStartMenu=Criar atalhos no Menu Iniciar
ptbr.TaskDeepLink=Associar links diretos kazelink://
ptbr.TaskStartup=Iniciar Kaze Link junto com o Windows
ptbr.TaskHostBg=Iniciar Host em segundo plano com o Windows (acesso nao supervisionado)
ptbr.TaskFirewall=Criar regras no Firewall do Windows (requer instalacao como Administrador)
ptbr.CompCore=Kaze Link Core (App, Host DXGI/QUIC e Viewer nativo)
ptbr.CompSignaling=Servidor de Sinalizacao / Relay auto-hospedavel
ptbr.CompQuickSupport=Atalho Modo Suporte Rapido (sem instalacao extra)
ptbr.ConfirmPurgeData=Deseja apagar tambem suas configuracoes, dispositivos confiaveis, amigos e logs salvos em %APPDATA%\KazeLink?%n%nClique em "Nao" para manter seus dados para uma futura reinstalacao.

[Types]
Name: "full"; Description: "Instalacao completa (Recomendada)"
Name: "compact"; Description: "Instalacao enxuta (apenas App, Host e Viewer)"
Name: "custom"; Description: "Instalacao personalizada"; Flags: iscustom

[Components]
Name: "core"; Description: "{cm:CompCore}"; Types: full compact custom; Flags: fixed
Name: "signaling"; Description: "{cm:CompSignaling}"; Types: full
Name: "quicksupport"; Description: "{cm:CompQuickSupport}"; Types: full

[Tasks]
Name: "desktopicon"; Description: "{cm:TaskDesktop}"; GroupDescription: "Atalhos:"; Flags: checkedonce
Name: "startmenu"; Description: "{cm:TaskStartMenu}"; GroupDescription: "Atalhos:"; Flags: checkedonce
Name: "deeplink"; Description: "{cm:TaskDeepLink}"; GroupDescription: "Integracao com o Windows:"; Flags: checkedonce
Name: "startup"; Description: "{cm:TaskStartup}"; GroupDescription: "Inicializacao:"; Flags: unchecked
Name: "hostbg"; Description: "{cm:TaskHostBg}"; GroupDescription: "Inicializacao:"; Flags: unchecked
Name: "firewall"; Description: "{cm:TaskFirewall}"; GroupDescription: "Rede e Firewall:"; Flags: unchecked; Check: IsAdminInstallMode

[Files]
Source: "..\target\release\kaze-app.exe"; DestDir: "{app}"; Components: core; Flags: ignoreversion
Source: "..\target\release\kaze-host.exe"; DestDir: "{app}"; Components: core; Flags: ignoreversion
Source: "..\target\release\kaze-viewer.exe"; DestDir: "{app}"; Components: core; Flags: ignoreversion
Source: "..\target\release\kaze-updater.exe"; DestDir: "{app}"; Components: core; Flags: ignoreversion
Source: "..\target\release\kaze-signaling.exe"; DestDir: "{app}"; Components: signaling; Flags: ignoreversion
Source: "..\resources\branding\*"; DestDir: "{app}\resources\branding"; Components: core; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\resources\donate\*"; DestDir: "{app}\resources\donate"; Components: core; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\LICENSE"; DestDir: "{app}"; Components: core; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\resources\branding\icon.ico"; Tasks: startmenu
Name: "{group}\Kaze Link (Modo Suporte Rapido)"; Filename: "{app}\kaze-host.exe"; IconFilename: "{app}\resources\branding\icon.ico"; Components: quicksupport; Tasks: startmenu
Name: "{group}\Desinstalar {#MyAppName}"; Filename: "{uninstallexe}"; Tasks: startmenu
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\resources\branding\icon.ico"; Tasks: desktopicon

[Registry]
; Deep link kazelink://
Root: HKA; Subkey: "Software\Classes\kazelink"; ValueType: string; ValueName: ""; ValueData: "URL:Kaze Link Protocol"; Flags: uninsdeletekey; Tasks: deeplink
Root: HKA; Subkey: "Software\Classes\kazelink"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""; Tasks: deeplink
Root: HKA; Subkey: "Software\Classes\kazelink\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\resources\branding\icon.ico,0"; Tasks: deeplink
Root: HKA; Subkey: "Software\Classes\kazelink\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: deeplink

; Inicializacao automatica opcional
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "KazeLink"; ValueData: """{app}\{#MyAppExeName}"""; Flags: uninsdeletevalue; Tasks: startup
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "KazeLinkHost"; ValueData: """{app}\kaze-host.exe"""; Flags: uninsdeletevalue; Tasks: hostbg

[Run]
; Regras de firewall criadas somente se o usuario marcou a opcao E instalou com privilegio admin
Filename: "netsh"; Parameters: "advfirewall firewall delete rule name=""Kaze Link Host (QUIC/LAN)"""; Tasks: firewall; Check: IsAdminInstallMode; Flags: runhidden
Filename: "netsh"; Parameters: "advfirewall firewall add rule name=""Kaze Link Host (QUIC/LAN)"" dir=in action=allow program=""{app}\kaze-host.exe"" enable=yes profile=any"; Tasks: firewall; Check: IsAdminInstallMode; Flags: runhidden
Filename: "netsh"; Parameters: "advfirewall firewall delete rule name=""Kaze Link Viewer"""; Tasks: firewall; Check: IsAdminInstallMode; Flags: runhidden
Filename: "netsh"; Parameters: "advfirewall firewall add rule name=""Kaze Link Viewer"" dir=in action=allow program=""{app}\kaze-viewer.exe"" enable=yes profile=any"; Tasks: firewall; Check: IsAdminInstallMode; Flags: runhidden

; Botao final "Abrir Kaze Link agora" (instalacao interativa) e relancamento silencioso apenas quando nao orquestrado pelo kaze-updater
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchApp}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\{#MyAppExeName}"; Parameters: "--after-update"; Flags: nowait postinstall; Check: ShouldSilentAutoLaunch

[UninstallRun]
Filename: "netsh"; Parameters: "advfirewall firewall delete rule name=""Kaze Link Host (QUIC/LAN)"""; Check: IsAdminInstallMode; Flags: runhidden; RunOnceId: "DelFwHost"
Filename: "netsh"; Parameters: "advfirewall firewall delete rule name=""Kaze Link Viewer"""; Check: IsAdminInstallMode; Flags: runhidden; RunOnceId: "DelFwViewer"

[Code]
procedure StopRunningKazeProcesses();
var
  ResultCode: Integer;
begin
  Exec('taskkill.exe', '/F /IM kaze-app.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec('taskkill.exe', '/F /IM kaze-host.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec('taskkill.exe', '/F /IM kaze-viewer.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec('taskkill.exe', '/F /IM kaze-signaling.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

function IsWebView2Installed(): Boolean;
var
  Ver: String;
begin
  Result := False;
  if RegQueryStringValue(HKLM, 'SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', Ver) and (Ver <> '') and (Ver <> '0.0.0.0') then
    Result := True
  else if RegQueryStringValue(HKLM, 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', Ver) and (Ver <> '') and (Ver <> '0.0.0.0') then
    Result := True
  else if RegQueryStringValue(HKCU, 'Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', Ver) and (Ver <> '') and (Ver <> '0.0.0.0') then
    Result := True;
end;

procedure EnsureWebView2Runtime();
var
  SetupPath: String;
  ResultCode: Integer;
begin
  if IsWebView2Installed() then
  begin
    Log('Microsoft Edge WebView2 Runtime ja instalado.');
    Exit;
  end;
  Log('WebView2 Runtime ausente — baixando Evergreen Bootstrapper oficial da Microsoft...');
  SetupPath := ExpandConstant('{tmp}\MicrosoftEdgeWebview2Setup.exe');
  if Exec('curl.exe', '-sSL --max-time 60 -o "' + SetupPath + '" "https://go.microsoft.com/fwlink/p/?LinkId=2124703"', '', SW_HIDE, ewWaitUntilTerminated, ResultCode) and (ResultCode = 0) and FileExists(SetupPath) then
  begin
    Log('Executando instalador silencioso do WebView2 Runtime...');
    Exec(SetupPath, '/silent /install', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
    Log('WebView2 Bootstrapper finalizou com codigo ' + IntToStr(ResultCode));
  end
  else
  begin
    Log('Aviso: nao foi possivel baixar o WebView2 Bootstrapper automaticamente (sem internet?).');
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    EnsureWebView2Runtime();
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopRunningKazeProcesses();
  Sleep(250);
  Result := '';
end;

function HasCmdSwitch(const SwitchName: String): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
  begin
    if CompareText(ParamStr(I), SwitchName) = 0 then
    begin
      Result := True;
      Exit;
    end;
  end;
end;

function ShouldSilentAutoLaunch(): Boolean;
begin
  Result := WizardSilent and (not HasCmdSwitch('/NOAUTOLAUNCH'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  DataDir: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    StopRunningKazeProcesses();
    Sleep(200);
  end
  else if CurUninstallStep = usPostUninstall then
  begin
    DataDir := ExpandConstant('{userappdata}\KazeLink');
    if DirExists(DataDir) then
    begin
      if UninstallSilent then
      begin
        if HasCmdSwitch('/PURGEDATA') then
          DelTree(DataDir, True, True, True);
      end
      else
      begin
        if MsgBox(ExpandConstant('{cm:ConfirmPurgeData}'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
          DelTree(DataDir, True, True, True);
      end;
    end;
  end;
end;
