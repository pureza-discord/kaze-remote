$ErrorActionPreference = 'Stop'
[System.Net.ServicePointManager]::Expect100Continue = $false
$root = Split-Path -Parent $PSScriptRoot
$tmp = Join-Path $env:TEMP 'KazeStageBTest'
if (Test-Path $tmp) { Remove-Item $tmp -Recurse -Force }
New-Item -ItemType Directory -Force -Path $tmp | Out-Null

$installDir = Join-Path $env:LOCALAPPDATA 'Programs\KazeLink'
$appDataDir = Join-Path $env:APPDATA 'KazeLink'
$regUninst = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{7B6C8D3E-4F2A-4A1E-9C5D-8E1F2A3B4C5D}_is1'
$iscc = Join-Path $env:LOCALAPPDATA 'KazeToolchain\InnoSetup6\ISCC.exe'
$kazeSign = Join-Path $root 'target\release\kaze-sign.exe'
$keyFile = Join-Path $env:USERPROFILE '.kaze-secrets\kaze-link-signing.key'
$pubKey = '0ef0dec6f3e1de3f3cb6824f9ef304d61578b079c54a703d7ae16cfd0acbf327'

# 0) Garante estado limpo
if (Test-Path (Join-Path $installDir 'unins000.exe')) {
  Start-Process -FilePath (Join-Path $installDir 'unins000.exe') -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -Wait
}
Remove-Item (Join-Path $appDataDir 'update-state.json') -Force -ErrorAction SilentlyContinue
Remove-Item (Join-Path $appDataDir 'updates') -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item (Join-Path $appDataDir 'rollback') -Recurse -Force -ErrorAction SilentlyContinue

# 1) Instala v1.0.0 limpa
$setup100 = Join-Path $root 'dist\KazeLink-Setup-v1.0.0.exe'
Start-Process -FilePath $setup100 -ArgumentList '/CURRENTUSER','/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -Wait
$verBefore = (Get-ItemProperty $regUninst).DisplayVersion
$sentinel = Join-Path $appDataDir 'stage-b-preserve.json'
'{"ok":true}' | Set-Content -Path $sentinel -Encoding UTF8

# 2) Gera Setup v1.0.1 real e v1.0.2 quebrado (para testar rollback)
$srvDir = Join-Path $tmp 'srv'
New-Item -ItemType Directory -Force -Path $srvDir | Out-Null
& $iscc '/DMyAppVersion=1.0.1' "/O$srvDir" (Join-Path $root 'installer\kaze-link.iss') | Out-Null
$setup101 = Join-Path $srvDir 'KazeLink-Setup-v1.0.1.exe'
$sha101 = (Get-FileHash -Path $setup101 -Algorithm SHA256).Hash.ToLower()

# Copia Setup 1.0.1 adulterado (1 byte alterado no final)
$tamperedSetup = Join-Path $srvDir 'KazeLink-Setup-v1.0.1-tampered.exe'
Copy-Item $setup101 $tamperedSetup -Force
$bytes = [IO.File]::ReadAllBytes($tamperedSetup)
$bytes[$bytes.Length - 1] = $bytes[$bytes.Length - 1] -bxor 0xFF
[IO.File]::WriteAllBytes($tamperedSetup, $bytes)

# Compila stub C quebrado que falha no --self-check para testar rollback v1.0.2
$badSrc = Join-Path $tmp 'bad_app.c'
'int main(void) { return 1; }' | Set-Content -Path $badSrc -Encoding ASCII
$badExe = Join-Path $tmp 'kaze-app.exe'
$gcc = Join-Path $env:LOCALAPPDATA 'KazeToolchain\mingw64\bin\gcc.exe'
& $gcc $badSrc -o $badExe
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$badIss = Join-Path $tmp 'bad102.iss'
@"
[Setup]
AppId={{7B6C8D3E-4F2A-4A1E-9C5D-8E1F2A3B4C5D}
AppName=Kaze Link
AppVersion=1.0.2
DefaultDirName={autopf}\KazeLink
PrivilegesRequired=lowest
OutputDir=$srvDir
OutputBaseFilename=KazeLink-Setup-v1.0.2-bad
[Files]
Source: "$badExe"; DestDir: "{app}"; Flags: ignoreversion
[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
var R: Integer;
begin
  Exec('taskkill.exe', '/F /IM kaze-app.exe', '', SW_HIDE, ewWaitUntilTerminated, R);
  Sleep(250);
  Result := '';
end;
"@ | Set-Content -Path $badIss -Encoding ASCII
& $iscc $badIss | Out-Null
$setup102Bad = Join-Path $srvDir 'KazeLink-Setup-v1.0.2-bad.exe'
$sha102Bad = (Get-FileHash -Path $setup102Bad -Algorithm SHA256).Hash.ToLower()

# 3) Sobe servidor HTTP local com suporte a ETag / If-None-Match (304)
$pySrv = Join-Path $tmp 'mock_gh.py'
@"
import http.server, os, sys

DIR = sys.argv[1]
PORT = int(sys.argv[2])
ETAG_COUNTER = {"304_hits": 0}

class Handler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=DIR, **kwargs)
    def log_message(self, fmt, *args):
        pass
    def do_GET(self):
        if self.path == "/stats":
            body = str(ETAG_COUNTER["304_hits"]).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        full = os.path.join(DIR, self.path.lstrip("/"))
        if self.path.endswith(".json") and os.path.exists(full):
            with open(full, "rb") as f:
                data = f.read()
            import hashlib
            etag = '"' + hashlib.sha256(data).hexdigest()[:16] + '"'
            if self.headers.get("If-None-Match") == etag:
                ETAG_COUNTER["304_hits"] += 1
                self.send_response(304)
                self.send_header("ETag", etag)
                self.end_headers()
                return
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("ETag", etag)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
            return
        super().do_GET()

http.server.ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
"@ | Set-Content -Path $pySrv -Encoding UTF8

$mockPort = 45960
$pyProc = Start-Process -FilePath 'python' -ArgumentList $pySrv,$srvDir,$mockPort -PassThru -WindowStyle Hidden
Start-Sleep -Milliseconds 500

function Write-Manifest($ver, $url, $sha, $notes, $sign) {
  $mPath = Join-Path $srvDir 'latest.json'
  $obj = [ordered]@{
    version = $ver
    channel = 'stable'
    release_date = '2026-12-14'
    windows_setup_url = $url
    windows_setup_sha256 = $sha
    windows_portable_url = $url
    windows_portable_sha256 = $sha
    release_notes = $notes
  }
  $jsonStr = $obj | ConvertTo-Json -Depth 4
  [IO.File]::WriteAllText($mPath, $jsonStr, [Text.UTF8Encoding]::new($false))
  if ($sign) {
    & $kazeSign sign --manifest $mPath --key-file $keyFile | Out-Null
  }
  return $mPath
}

function Wait-UpdaterHelper() {
  Start-Sleep -Milliseconds 700
  while (Get-Process -Name 'kaze-updater-helper' -ErrorAction SilentlyContinue) {
    Start-Sleep -Milliseconds 300
  }
}

try {
  # Sobe kaze-app.exe instalado apontando para mock local + chave publica oficial
  $installedApp = Join-Path $installDir 'kaze-app.exe'
  $appProc = Start-Process -FilePath $installedApp -ArgumentList '--headless','--no-auto-check','--port','45952','--update-manifest-url',"http://127.0.0.1:$mockPort/latest.json",'--update-pubkey',$pubKey -PassThru -WindowStyle Hidden
  Start-Sleep -Milliseconds 900

  # TESTE 1: Assinatura invalida / adulterada rejeitada
  $mBadSig = Write-Manifest '1.0.1' "http://127.0.0.1:$mockPort/KazeLink-Setup-v1.0.1.exe" $sha101 'Notas' $true
  $rawM = Get-Content $mBadSig -Raw | ConvertFrom-Json
  $rawM.version = '1.0.9' # altera sem reassinar!
  [IO.File]::WriteAllText($mBadSig, ($rawM | ConvertTo-Json -Depth 4), [Text.UTF8Encoding]::new($false))
  $stBadSig = Invoke-RestMethod -Uri 'http://127.0.0.1:45952/api/update/check' -Method Post
  $badSigRejected = ($null -eq $stBadSig.available) -and ($stBadSig.last_error -match 'assinatura')

  # TESTE 2: SHA-256 adulterado rejeitado no download
  Write-Manifest '1.0.1' "http://127.0.0.1:$mockPort/KazeLink-Setup-v1.0.1-tampered.exe" $sha101 'Notas' $true | Out-Null
  $stChkTamp = Invoke-RestMethod -Uri 'http://127.0.0.1:45952/api/update/check' -Method Post
  $tamperHttpStatus = 0
  try {
    Invoke-RestMethod -Uri 'http://127.0.0.1:45952/api/update/download' -Method Post | Out-Null
  } catch {
    $tamperHttpStatus = [int]$_.Exception.Response.StatusCode
  }
  $tamperDeletedFile = -not (Test-Path (Join-Path $appDataDir 'updates\KazeLink-Setup-v1.0.1.exe'))

  # TESTE 3: ETag 304 + Bloqueio com Sessao Ativa (409)
  Write-Manifest '1.0.1' "http://127.0.0.1:$mockPort/KazeLink-Setup-v1.0.1.exe" $sha101 "- Melhorias na Etapa B`n- Auto-update assinado Ed25519" $true | Out-Null
  $st1 = Invoke-RestMethod -Uri 'http://127.0.0.1:45952/api/update/check' -Method Post
  $st2 = Invoke-RestMethod -Uri 'http://127.0.0.1:45952/api/update/check' -Method Post
  $etag304Hits = [int](Invoke-RestMethod -Uri "http://127.0.0.1:$mockPort/stats")

  $stDl = Invoke-RestMethod -Uri 'http://127.0.0.1:45952/api/update/download' -Method Post
  Invoke-RestMethod -Uri 'http://127.0.0.1:45952/api/host/start' -Method Post | Out-Null
  Start-Sleep -Milliseconds 300
  $sessionLockStatus = 0
  try {
    Invoke-RestMethod -Uri 'http://127.0.0.1:45952/api/update/apply' -Method Post -Body '{"mode":"now"}' -ContentType 'application/json' | Out-Null
  } catch {
    $sessionLockStatus = [int]$_.Exception.Response.StatusCode
  }
  Invoke-RestMethod -Uri 'http://127.0.0.1:45952/api/host/stop' -Method Post | Out-Null

  # TESTE 4: Upgrade real 1.0.0 -> 1.0.1 + Tela Novidades
  $null = Invoke-RestMethod -Uri 'http://127.0.0.1:45952/api/update/apply' -Method Post -Body '{"mode":"now"}' -ContentType 'application/json'
  Wait-UpdaterHelper
  $verAfter101 = (Get-ItemProperty $regUninst).DisplayVersion
  & $installedApp --self-check | Out-Null
  $selfCheck101Ok = ($LASTEXITCODE -eq 0)

  # Sobe nova instancia v1.0.1 e valida tela Novidades + testa Rollback (v1.0.2 quebrada)
  $appProc2 = Start-Process -FilePath $installedApp -ArgumentList '--headless','--no-auto-check','--port','45953','--update-manifest-url',"http://127.0.0.1:$mockPort/latest.json",'--update-pubkey',$pubKey -PassThru -WindowStyle Hidden
  Start-Sleep -Milliseconds 900
  $stAfter = Invoke-RestMethod -Uri 'http://127.0.0.1:45953/api/update/status'
  $whatsNewShown = ($stAfter.whats_new.version -eq '1.0.1') -and (-not $stAfter.whats_new.dismissed)
  $stDismissed = Invoke-RestMethod -Uri 'http://127.0.0.1:45953/api/update/dismiss-whats-new' -Method Post

  # TESTE 5: Rollback automatico quando v1.0.2 falha no --self-check
  Write-Manifest '1.0.2' "http://127.0.0.1:$mockPort/KazeLink-Setup-v1.0.2-bad.exe" $sha102Bad 'Broken build' $true | Out-Null
  $null = Invoke-RestMethod -Uri 'http://127.0.0.1:45953/api/update/check' -Method Post
  $null = Invoke-RestMethod -Uri 'http://127.0.0.1:45953/api/update/download' -Method Post
  $null = Invoke-RestMethod -Uri 'http://127.0.0.1:45953/api/update/apply' -Method Post -Body '{"mode":"now"}' -ContentType 'application/json'
  Wait-UpdaterHelper
  & $installedApp --self-check | Out-Null
  $restoredSelfCheckOk = ($LASTEXITCODE -eq 0)
  $updStateRaw = Get-Content (Join-Path $appDataDir 'update-state.json') -Raw | ConvertFrom-Json
  $rollbackRecorded = [bool]($updStateRaw.last_rollback -match 'Rollback')
  $sentinelStillOk = Test-Path $sentinel

  Write-Output "=== ETAPA B - RELATORIO REAL ==="
  Write-Output "Initial version           : $verBefore"
  Write-Output "Tampered signature reject : $badSigRejected"
  Write-Output "Tampered SHA-256 reject   : status=$tamperHttpStatus deleted=$tamperDeletedFile"
  Write-Output "ETag 304 Not Modified     : $etag304Hits hit(s)"
  Write-Output "Download + Verify OK      : $($stDl.downloaded_verified)"
  Write-Output "Active session blocked    : status=$sessionLockStatus (expected 409)"
  Write-Output "Upgraded DisplayVersion   : $verAfter101 (selfCheck=$selfCheck101Ok)"
  Write-Output "WhatsNew screen ready     : $whatsNewShown (dismissed=$($stDismissed.whats_new.dismissed))"
  Write-Output "Broken v1.0.2 rolled back : restoredSelfCheck=$restoredSelfCheckOk recorded=$rollbackRecorded"
  Write-Output "User AppData preserved    : $sentinelStillOk"
} finally {
  Get-Process -Name 'kaze-app','kaze-host' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
  Stop-Process -Id $pyProc.Id -Force -ErrorAction SilentlyContinue
  if (Test-Path (Join-Path $installDir 'unins000.exe')) {
    Start-Process -FilePath (Join-Path $installDir 'unins000.exe') -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -Wait
  }
  Remove-Item $sentinel -Force -ErrorAction SilentlyContinue
  Remove-Item (Join-Path $appDataDir 'update-state.json') -Force -ErrorAction SilentlyContinue
  Remove-Item (Join-Path $appDataDir 'updates') -Recurse -Force -ErrorAction SilentlyContinue
  Remove-Item (Join-Path $appDataDir 'rollback') -Recurse -Force -ErrorAction SilentlyContinue
  Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}
