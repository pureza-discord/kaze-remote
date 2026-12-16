$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$rel = Join-Path $root "target\release"
$dist = Join-Path $root "dist"

Write-Host "=== TESTE A: Job Object (Zero Zumbis) + Kill Forcado + Seguranca do Teclado ==="
$app = Start-Process -FilePath (Join-Path $rel "kaze-app.exe") -ArgumentList "--headless","--no-auto-check","--auto-start-host","--port","45971" -PassThru -WindowStyle Hidden
Start-Sleep -Seconds 2
$hostBefore = Get-Process kaze-host -ErrorAction SilentlyContinue
if (-not $hostBefore) {
    Stop-Process -Id $app.Id -Force -ErrorAction SilentlyContinue
    throw "kaze-host.exe nao iniciou com --auto-start-host!"
}
Write-Host "  Antes do kill: kaze-app PID=$($app.Id) | kaze-host PID=$($hostBefore.Id)"

# Mata kaze-app A FORCA (simula crash/fechamento abrupto)
Stop-Process -Id $app.Id -Force
Start-Sleep -Milliseconds 800
$hostAfter = Get-Process kaze-host -ErrorAction SilentlyContinue
if ($hostAfter) {
    Stop-Process -Name kaze-host -Force -ErrorAction SilentlyContinue
    throw "FALHA: kaze-host.exe ficou zumbi apos matar kaze-app.exe!"
}
Write-Host "  [OK] Job Object encerrou kaze-host.exe automaticamente (0 zumbis)!"

# Verifica que nenhuma tecla modificadora (Ctrl/Alt/Shift/Win) ficou presa no sistema
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class KbCheck {
    [DllImport("user32.dll")] public static extern short GetAsyncKeyState(int vKey);
}
"@
$stuck = @()
foreach ($vk in @(0x10, 0x11, 0x12, 0x5B, 0x5C)) {
    if (([KbCheck]::GetAsyncKeyState($vk) -band 0x8000) -ne 0) { $stuck += $vk }
}
if ($stuck.Count -gt 0) {
    throw "FALHA: Teclas modificadoras presas detectadas: $($stuck -join ',')"
}
Write-Host "  [OK] Teclado local 100% livre (nenhum modificador preso)!"

Write-Host ""
Write-Host "=== TESTE B: kaze-updater.exe ponta-a-ponta com Host + Viewer abertos + Relancamento ==="
$sandboxInstall = Join-Path $env:TEMP "KazeUpdaterTestInstall"
$sandboxData = Join-Path $env:TEMP "KazeUpdaterTestData"
Remove-Item $sandboxInstall -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item $sandboxData -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $sandboxInstall | Out-Null
New-Item -ItemType Directory -Force -Path $sandboxData | Out-Null

# Copia binarios atuais para simular instalacao anterior rodando
foreach ($b in @("kaze-app.exe","kaze-host.exe","kaze-viewer.exe","kaze-updater.exe")) {
    Copy-Item (Join-Path $rel $b) (Join-Path $sandboxInstall $b) -Force
}

# Inicia kaze-app (com Host ativo) + kaze-viewer na pasta simulada
$oldApp = Start-Process -FilePath (Join-Path $sandboxInstall "kaze-app.exe") -ArgumentList "--headless","--no-auto-check","--auto-start-host","--port","45972" -PassThru -WindowStyle Hidden
$oldViewer = Start-Process -FilePath (Join-Path $sandboxInstall "kaze-viewer.exe") -ArgumentList "127.0.0.1:45999" -PassThru
Start-Sleep -Seconds 2
Write-Host "  Simulando update com kaze-app (PID=$($oldApp.Id)) + kaze-host + kaze-viewer (PID=$($oldViewer.Id)) abertos..."

$updaterRun = Join-Path $env:TEMP "kaze-updater-test-run.exe"
Copy-Item (Join-Path $rel "kaze-updater.exe") $updaterRun -Force

$setupItem = Get-ChildItem -Path $dist -Filter "KazeLink-Setup-v*.exe" | Sort-Object LastWriteTime -Descending | Select-Object -First 1
if (-not $setupItem) { throw "Nenhum KazeLink-Setup-v*.exe encontrado em $dist" }
$setupFile = $setupItem.FullName
$manifestFile = Join-Path $dist "latest.json"
$argLine = "--setup `"$setupFile`" --manifest `"$manifestFile`" --install-dir `"$sandboxInstall`" --data-dir `"$sandboxData`" --parent-pid $($oldApp.Id) --relaunch-host --relaunch-headless"
$procUpd = Start-Process -FilePath $updaterRun -ArgumentList $argLine -PassThru
if (-not $procUpd.WaitForExit(45000)) {
    throw "Timeout aguardando kaze-updater.exe!"
}
if ($procUpd.ExitCode -ne 0) {
    throw "kaze-updater.exe retornou ExitCode=$($procUpd.ExitCode)"
}
Start-Sleep -Seconds 2

$newApp = Get-Process kaze-app -ErrorAction SilentlyContinue
$newHost = Get-Process kaze-host -ErrorAction SilentlyContinue
$logPath = Join-Path $sandboxData "logs\update.log"
Write-Host "  --- Conteudo real de update.log ---"
Get-Content $logPath -Encoding UTF8 | ForEach-Object { Write-Host "  $_" }

if (-not $newApp) { throw "FALHA: kaze-app.exe nao foi relancado automaticamente!" }
if (-not $newHost) { throw "FALHA: kaze-host.exe nao foi relancado automaticamente com --auto-start-host!" }
Write-Host "  [OK] Relancamento automatico comprovado: kaze-app PID=$($newApp.Id) + kaze-host PID=$($newHost.Id)!"

Write-Host ""
Write-Host "=== TESTE C: Rejeicao de instalador adulterado (1 byte modificado) ==="
$tampered = Join-Path $env:TEMP "KazeLink-Setup-tampered.exe"
Copy-Item $setupFile $tampered -Force
$bytes = [System.IO.File]::ReadAllBytes($tampered)
$bytes[$bytes.Length - 1] = $bytes[$bytes.Length - 1] -bxor 0xFF
[System.IO.File]::WriteAllBytes($tampered, $bytes)
$tamperData = Join-Path $env:TEMP "KazeUpdaterTamperData"
Remove-Item $tamperData -Recurse -Force -ErrorAction SilentlyContinue
$argTamper = "--setup `"$tampered`" --manifest `"$manifestFile`" --install-dir `"$sandboxInstall`" --data-dir `"$tamperData`" --no-relaunch"
$procTamper = Start-Process -FilePath $updaterRun -ArgumentList $argTamper -PassThru
$null = $procTamper.WaitForExit(15000)
if ($procTamper.ExitCode -eq 0) {
    throw "FALHA CRITICA: kaze-updater aceitou instalador adulterado!"
}
$tamperLog = Get-Content (Join-Path $tamperData "logs\update.log") -Encoding UTF8 -Raw
if ($tamperLog -notmatch "SHA-256 divergente") {
    throw "FALHA: update.log nao registrou rejeicao por SHA-256 divergente!"
}
Write-Host "  [OK] Instalador adulterado REJEITADO com ExitCode=$($procTamper.ExitCode) (SHA-256 divergente)!"
Remove-Item $tampered -Force -ErrorAction SilentlyContinue
Remove-Item $tamperData -Recurse -Force -ErrorAction SilentlyContinue

# Limpeza limpa da sandbox
Stop-Process -Name kaze-app -Force -ErrorAction SilentlyContinue
Stop-Process -Name kaze-host -Force -ErrorAction SilentlyContinue
Stop-Process -Name kaze-viewer -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 400
Remove-Item $sandboxInstall -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item $sandboxData -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item $updaterRun -Force -ErrorAction SilentlyContinue
Write-Host ""
Write-Host "TODOS OS TESTES CRITICOS DE v1.0.4 APROVADOS!" -ForegroundColor Green
