param(
  [string]$Version = '1.0.0',
  [ValidateSet('stable', 'beta')]
  [string]$Channel = 'stable',
  [string]$ReleaseNotes = '',
  [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

if (-not $SkipBuild) {
  Write-Output '1) Building Svelte 5 frontend...'
  Push-Location (Join-Path $root 'apps\desktop')
  npm run build
  if ($LASTEXITCODE -ne 0) { Pop-Location; exit $LASTEXITCODE }
  Pop-Location

  Write-Output '2) Building Rust release workspace...'
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:LOCALAPPDATA\KazeToolchain\mingw64\bin;" + $env:PATH
  Push-Location $root
  cargo build --release --workspace
  if ($LASTEXITCODE -ne 0) { Pop-Location; exit $LASTEXITCODE }
  Pop-Location
}

Write-Output "3) Creating Portable distribution (v$Version [$Channel])..."
$distDir = Join-Path $root 'dist'
New-Item -ItemType Directory -Force -Path $distDir | Out-Null
# Remove instaladores e portateis legados de versoes anteriores antes de empacotar
Get-ChildItem -Path $distDir -Filter 'KazeLink-Setup-v*.exe' -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
Get-ChildItem -Path $distDir -Filter 'KazeLink-Portable-v*' -ErrorAction SilentlyContinue | Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
$portName = "KazeLink-Portable-v$Version-win64"
$portDir = Join-Path $distDir $portName
New-Item -ItemType Directory -Force -Path $portDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $portDir 'resources\branding') | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $portDir 'resources\donate') | Out-Null

foreach ($bin in @('kaze-app.exe', 'kaze-host.exe', 'kaze-viewer.exe', 'kaze-updater.exe', 'kaze-signaling.exe')) {
  Copy-Item (Join-Path $root "target\release\$bin") (Join-Path $portDir $bin) -Force
}
Copy-Item (Join-Path $root 'resources\branding\*') (Join-Path $portDir 'resources\branding') -Force
Copy-Item (Join-Path $root 'resources\donate\*') (Join-Path $portDir 'resources\donate') -Force
Copy-Item (Join-Path $root 'LICENSE') (Join-Path $portDir 'LICENSE') -Force

@"
@echo off
start "" "%~dp0kaze-app.exe"
"@ | Set-Content -Path (Join-Path $portDir 'Iniciar-Kaze-Link.cmd') -Encoding ASCII

@"
@echo off
echo Iniciando Kaze Link em Modo Suporte Rapido (sem instalacao)...
start "" "%~dp0kaze-host.exe"
"@ | Set-Content -Path (Join-Path $portDir 'Modo-Suporte-Rapido.cmd') -Encoding ASCII

$zipPath = Join-Path $distDir "$portName.zip"
if (Test-Path $zipPath) { Remove-Item $zipPath -Force }
Compress-Archive -Path "$portDir\*" -DestinationPath $zipPath -CompressionLevel Optimal
Remove-Item $portDir -Recurse -Force -ErrorAction SilentlyContinue

Write-Output "4) Building Inno Setup installer (KazeLink-Setup-v$Version.exe)..."
$isccCandidates = @(
  (Join-Path $env:LOCALAPPDATA 'KazeToolchain\InnoSetup6\ISCC.exe'),
  'C:\Program Files (x86)\Inno Setup 6\ISCC.exe',
  'C:\Program Files\Inno Setup 6\ISCC.exe'
)
$iscc = $isccCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) {
  $cmd = Get-Command iscc -ErrorAction SilentlyContinue
  if ($cmd) { $iscc = $cmd.Source }
}

$setupName = "KazeLink-Setup-v$Version.exe"
$setupPath = Join-Path $distDir $setupName
$setupHash = ''
if ($iscc) {
  & $iscc "/DMyAppVersion=$Version" (Join-Path $root 'installer\kaze-link.iss')
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  if (Test-Path $setupPath) {
    $setupHash = (Get-FileHash -Path $setupPath -Algorithm SHA256).Hash.ToLower()
  }
} else {
  Write-Warning 'ISCC.exe (Inno Setup 6) nao encontrado.'
}

$zipHash = (Get-FileHash -Path $zipPath -Algorithm SHA256).Hash.ToLower()
$appHash = (Get-FileHash -Path (Join-Path $portDir 'kaze-app.exe') -Algorithm SHA256).Hash.ToLower()
$hostHash = (Get-FileHash -Path (Join-Path $portDir 'kaze-host.exe') -Algorithm SHA256).Hash.ToLower()
$viewerHash = (Get-FileHash -Path (Join-Path $portDir 'kaze-viewer.exe') -Algorithm SHA256).Hash.ToLower()

$sums = @()
if ($setupHash) { $sums += "$setupHash  $setupName" }
$sums += "$zipHash  $portName.zip"
$sums += "$appHash  kaze-app.exe"
$sums += "$hostHash  kaze-host.exe"
$sums += "$viewerHash  kaze-viewer.exe"
($sums -join "`r`n") | Set-Content -Path (Join-Path $distDir 'SHA256SUMS.txt') -Encoding ASCII

if (-not $ReleaseNotes) {
  $ReleaseNotes = "Kaze Link v$Version - Instalador Windows e acesso remoto ultra leve."
}

$manifest = [ordered]@{
  version = $Version
  channel = $Channel
  release_date = (Get-Date -Format 'yyyy-MM-dd')
  windows_setup_url = "https://github.com/pureza-discord/kaze-remote/releases/download/v$Version/$setupName"
  windows_setup_sha256 = $setupHash
  windows_portable_url = "https://github.com/pureza-discord/kaze-remote/releases/download/v$Version/$portName.zip"
  windows_portable_sha256 = $zipHash
  release_notes = $ReleaseNotes
}
$manifestPath = Join-Path $distDir 'latest.json'
$jsonStr = $manifest | ConvertTo-Json -Depth 4
[System.IO.File]::WriteAllText($manifestPath, $jsonStr, [System.Text.UTF8Encoding]::new($false))

# Assina latest.json com Ed25519 (via env KAZE_SIGNING_KEY ou arquivo local fora do Git)
$kazeSign = Join-Path $root 'target\release\kaze-sign.exe'
$localKey = Join-Path $env:USERPROFILE '.kaze-secrets\kaze-link-signing.key'
if (Test-Path $kazeSign) {
  if ($env:KAZE_SIGNING_KEY) {
    & $kazeSign sign --manifest $manifestPath --key-env KAZE_SIGNING_KEY
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  } elseif (Test-Path $localKey) {
    & $kazeSign sign --manifest $manifestPath --key-file $localKey
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  } else {
    Write-Warning 'Nenhuma chave privada encontrada para assinar latest.json.'
  }
}

Get-ChildItem -LiteralPath $distDir | Select-Object Name, Length
