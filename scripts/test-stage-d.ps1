$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$setupV100 = Join-Path $root 'dist\KazeLink-Setup-v1.0.0.exe'
if (-not (Test-Path $setupV100)) { throw "Nao encontrado: $setupV100" }

$iscc = Join-Path $env:LOCALAPPDATA 'KazeToolchain\InnoSetup6\ISCC.exe'
if (-not (Test-Path $iscc)) { throw "ISCC.exe nao encontrado em $iscc" }

$installDir = Join-Path $env:LOCALAPPDATA 'Programs\KazeLink'
$appData = Join-Path $env:APPDATA 'KazeLink'
$tempOut = Join-Path $env:TEMP 'kaze-stage-d-v101'
if (Test-Path $tempOut) { Remove-Item $tempOut -Recurse -Force }
New-Item -ItemType Directory -Force -Path $tempOut | Out-Null

function Get-InstalledInfo {
  Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*' -ErrorAction SilentlyContinue |
    Where-Object { $_.DisplayName -eq 'Kaze Link' } |
    Select-Object -First 1
}

function Send-RawHttp([string]$HostIp, [int]$Port, [string]$RawRequest) {
  $client = New-Object System.Net.Sockets.TcpClient($HostIp, $Port)
  try {
    $client.ReceiveTimeout = 3000
    $stream = $client.GetStream()
    $bytes = [System.Text.Encoding]::ASCII.GetBytes($RawRequest)
    $stream.Write($bytes, 0, $bytes.Length)
    $stream.Flush()
    $reader = New-Object System.IO.StreamReader($stream, [System.Text.Encoding]::UTF8)
    $resp = $reader.ReadToEnd()
    return $resp
  } finally {
    $client.Close()
  }
}

function Invoke-SilentUninstall([string]$ExtraArgs) {
  $info = Get-InstalledInfo
  if ($info -and $info.UninstallString) {
    $exePath = $info.UninstallString.Trim('"')
    if (Test-Path $exePath) {
      $p = Start-Process -FilePath $exePath -ArgumentList $ExtraArgs -Wait -PassThru
      if ($p.ExitCode -ne 0) { throw "Uninstall ($exePath $ExtraArgs) falhou: $($p.ExitCode)" }
    }
  }
  for ($w = 0; $w -lt 30 -and (Test-Path $installDir); $w++) {
    Start-Sleep -Milliseconds 200
  }
}

try {
  Write-Output '1) Compilando Setup temporario v1.0.1 para teste de upgrade...'
  & $iscc '/DMyAppVersion=1.0.1' "/O$tempOut" (Join-Path $root 'installer\kaze-link.iss') | Out-Null
  if ($LASTEXITCODE -ne 0) { throw "Falha compilando v1.0.1" }
  $setupV101 = Join-Path $tempOut 'KazeLink-Setup-v1.0.1.exe'
  if (-not (Test-Path $setupV101)) { throw "Nao gerado: $setupV101" }

  # Garante maquina limpa antes de instalar v1.0.0 do zero
  Invoke-SilentUninstall '/VERYSILENT /NORESTART /PURGEDATA'
  if (Test-Path $installDir) {
    Get-ChildItem -Force $installDir -Filter 'unins*.exe' | ForEach-Object {
      Start-Process -FilePath $_.FullName -ArgumentList '/VERYSILENT /NORESTART /PURGEDATA' -Wait -ErrorAction SilentlyContinue
    }
    Start-Sleep -Milliseconds 500
    if (Test-Path $installDir) { Remove-Item $installDir -Recurse -Force -ErrorAction SilentlyContinue }
  }
  if (Test-Path $appData) { Remove-Item $appData -Recurse -Force -ErrorAction SilentlyContinue }

  Write-Output '2) Instalando v1.0.0 do zero (CurrentUser, /VERYSILENT)...'
  $p = Start-Process -FilePath $setupV100 -ArgumentList '/VERYSILENT /NORESTART /CURRENTUSER' -Wait -PassThru
  if ($p.ExitCode -ne 0) { throw "Install v1.0.0 falhou: $($p.ExitCode)" }
  $reg1 = Get-InstalledInfo
  if (-not $reg1 -or $reg1.DisplayVersion -ne '1.0.0') { throw "DisplayVersion esperada 1.0.0, obtida: $($reg1.DisplayVersion)" }
  $exe = Join-Path $installDir 'kaze-app.exe'
  if (-not (Test-Path $exe)) { throw "Binario nao encontrado apos install: $exe" }
  Write-Output "   OK instalado: $($reg1.DisplayName) v$($reg1.DisplayVersion) em $installDir"

  Write-Output '3) Testando seguranca HTTP local do app instalado (DNS rebinding, CSRF, headers)...'
  $port = 45198
  $proc = Start-Process -FilePath $exe -ArgumentList "--headless --no-auto-check --port $port" -PassThru
  try {
    $ready = $false
    for ($i = 0; $i -lt 30; $i++) {
      try {
        $probe = New-Object System.Net.Sockets.TcpClient('127.0.0.1', $port)
        $probe.Close()
        $ready = $true
        break
      } catch {
        Start-Sleep -Milliseconds 150
      }
    }
    if (-not $ready) { throw "kaze-app instalado nao abriu porta $port" }

    $rOk = Send-RawHttp '127.0.0.1' $port "GET /api/status HTTP/1.1`r`nHost: 127.0.0.1:$port`r`nConnection: close`r`n`r`n"
    if ($rOk -notmatch 'HTTP/1\.1 200 OK') { throw "Esperado 200 OK em loopback valido, obtido:`n$rOk" }
    if ($rOk -notmatch '(?im)^X-Content-Type-Options:\s*nosniff') { throw "Header X-Content-Type-Options ausente" }
    if ($rOk -notmatch '(?im)^X-Frame-Options:\s*DENY') { throw "Header X-Frame-Options ausente" }

    $rHost = Send-RawHttp '127.0.0.1' $port "GET /api/status HTTP/1.1`r`nHost: evil.com`r`nConnection: close`r`n`r`n"
    if ($rHost -notmatch 'HTTP/1\.1 403') { throw "Esperado 403 para Host evil.com, obtido:`n$rHost" }

    $rOriginBody = '{"channel":"beta"}'
    $rOriginLen = [System.Text.Encoding]::UTF8.GetByteCount($rOriginBody)
    $rOrigin = Send-RawHttp '127.0.0.1' $port ("POST /api/update/channel HTTP/1.1`r`nHost: 127.0.0.1:$port`r`nOrigin: https://evil.com`r`nContent-Length: $rOriginLen`r`nConnection: close`r`n`r`n" + $rOriginBody)
    if ($rOrigin -notmatch 'HTTP/1\.1 403') { throw "Esperado 403 para Origin evil.com, obtido:`n$rOrigin" }
    Write-Output '   OK HTTP seguranca: 200 OK + nosniff + X-Frame-Options=DENY | Host:evil.com -> 403 | Origin:evil.com -> 403'
  } finally {
    if ($proc -and -not $proc.HasExited) {
      Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
      Start-Sleep -Milliseconds 300
    }
  }

  Write-Output '4) Gravando sentinela de dados do usuario em %APPDATA%\KazeLink e atualizando para v1.0.1...'
  New-Item -ItemType Directory -Force -Path $appData | Out-Null
  $sentinel = Join-Path $appData 'stage-d-sentinel.json'
  $sentinelBody = '{"sentinel":"kaze-stage-d-preserved"}'
  [System.IO.File]::WriteAllText($sentinel, $sentinelBody, [System.Text.UTF8Encoding]::new($false))

  $p2 = Start-Process -FilePath $setupV101 -ArgumentList '/VERYSILENT /NORESTART /CURRENTUSER' -Wait -PassThru
  if ($p2.ExitCode -ne 0) { throw "Upgrade v1.0.1 falhou: $($p2.ExitCode)" }
  $reg2 = Get-InstalledInfo
  if (-not $reg2 -or $reg2.DisplayVersion -ne '1.0.1') { throw "DisplayVersion esperada 1.0.1, obtida: $($reg2.DisplayVersion)" }
  if (-not (Test-Path $sentinel) -or ([System.IO.File]::ReadAllText($sentinel) -ne $sentinelBody)) {
    throw "Sentinela perdido durante upgrade"
  }
  Write-Output "   OK upgrade para v$($reg2.DisplayVersion) preservou $sentinel"

  Write-Output '5) Desinstalando mantendo dados (/VERYSILENT)...'
  Invoke-SilentUninstall '/VERYSILENT /NORESTART'
  if (Test-Path $installDir) { throw "Diretorio $installDir ainda existe apos desinstalacao" }
  if (-not (Test-Path $sentinel)) { throw "Sentinela apagado sem /PURGEDATA" }
  Write-Output "   OK binarios removidos e dados preservados em $appData"

  Write-Output '6) Reinstalando v1.0.0 e verificando dados preservados...'
  $p3 = Start-Process -FilePath $setupV100 -ArgumentList '/VERYSILENT /NORESTART /CURRENTUSER' -Wait -PassThru
  if ($p3.ExitCode -ne 0) { throw "Reinstall v1.0.0 falhou: $($p3.ExitCode)" }
  $reg3 = Get-InstalledInfo
  if (-not $reg3 -or $reg3.DisplayVersion -ne '1.0.0') { throw "DisplayVersion esperada 1.0.0 na reinstalacao" }
  if (-not (Test-Path $sentinel) -or ([System.IO.File]::ReadAllText($sentinel) -ne $sentinelBody)) {
    throw "Sentinela perdido na reinstalacao"
  }
  Write-Output "   OK reinstalacao v$($reg3.DisplayVersion) manteve dados intactos"

  Write-Output '7) Desinstalando com remocao completa (/VERYSILENT /PURGEDATA)...'
  Invoke-SilentUninstall '/VERYSILENT /NORESTART /PURGEDATA'
  if (Test-Path $installDir) { throw "Diretorio $installDir nao foi removido no purge" }
  if (Test-Path $appData) { throw "Dados $appData nao foram removidos com /PURGEDATA" }
  if (Test-Path 'HKCU:\Software\Classes\kazelink') { throw "Associacao kazelink:// nao foi removida" }
  Write-Output '   OK purge completo: diretorio, AppData e protocolo kazelink:// removidos.'

  Write-Output '=== STAGE D LIFECYCLE & SECURITY TEST PASSED ==='
} finally {
  if (Test-Path $tempOut) { Remove-Item $tempOut -Recurse -Force -ErrorAction SilentlyContinue }
}
