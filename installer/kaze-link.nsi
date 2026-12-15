; Script NSIS do Instalador Kaze Link (Windows x64)
!define APP_NAME "Kaze Link"
!define APP_EXE "kaze-app.exe"
!define APP_VERSION "1.0.0"

Name "${APP_NAME} ${APP_VERSION}"
OutFile "..\dist\KazeLink-Setup-${APP_VERSION}-win64.exe"
InstallDir "$LOCALAPPDATA\Programs\KazeLink"
RequestExecutionLevel user
ShowInstDetails show

Section "Kaze Link" SecMain
  SetOutPath "$INSTDIR"
  File "..\target\release\kaze-app.exe"
  File "..\target\release\kaze-host.exe"
  File "..\target\release\kaze-viewer.exe"
  File "..\target\release\kaze-signaling.exe"
  SetOutPath "$INSTDIR\resources\branding"
  File /r "..\resources\branding\*.*"
  SetOutPath "$INSTDIR\resources\donate"
  File /r "..\resources\donate\*.*"

  ; Atalhos
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\resources\branding\icon.ico"
  CreateShortCut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\resources\branding\icon.ico"

  ; Registrar protocolo deep-link kazelink://
  WriteRegStr HKCU "Software\Classes\kazelink" "" "URL:Kaze Link Protocol"
  WriteRegStr HKCU "Software\Classes\kazelink" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\kazelink\DefaultIcon" "" "$INSTDIR\resources\branding\icon.ico,0"
  WriteRegStr HKCU "Software\Classes\kazelink\shell\open\command" "" '"$INSTDIR\${APP_EXE}" "%1"'

  WriteUninstaller "$INSTDIR\Uninstall.exe"
SectionEnd

Section "Uninstall"
  Delete "$DESKTOP\${APP_NAME}.lnk"
  RMDir /r "$SMPROGRAMS\${APP_NAME}"
  DeleteRegKey HKCU "Software\Classes\kazelink"
  RMDir /r "$INSTDIR"
SectionEnd
