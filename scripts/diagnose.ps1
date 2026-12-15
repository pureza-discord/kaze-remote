param(
    [string]$SignalingUrl = "https://kaze-signaling.filipaocav.workers.dev",
    [string]$OutFile = ""
)

$ErrorActionPreference = "Continue"
$pc = $env:COMPUTERNAME
if (-not $OutFile) {
    $OutFile = Join-Path (Get-Location) "kaze-diagnostico-$pc.txt"
}

$lines = New-Object System.Collections.Generic.List[string]
function Add-Line([string]$s) {
    $lines.Add($s)
    Write-Host $s
}

Add-Line "================================================================"
Add-Line "KAZE LINK - RELATORIO DE DIAGNOSTICO DE REDE E PROCESSOS"
Add-Line "Computador: $pc | Data: $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')"
Add-Line "================================================================"

# 1) Sinalizacao Cloudflare /health
Add-Line ""
Add-Line "[1] Sinalizacao Cloudflare ($SignalingUrl/health)"
try {
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $h = Invoke-RestMethod -Uri "$SignalingUrl/health" -TimeoutSec 6
    $sw.Stop()
    Add-Line "  [OK] Online ($($sw.ElapsedMilliseconds) ms) | version=$($h.version) | relay_wss=$($h.relay_wss)"
} catch {
    Add-Line "  [ERRO] Falha ao acessar /health: $_"
}

# 2) Eco HTTPS / IP publico visto pela Cloudflare
Add-Line ""
Add-Line "[2] Eco HTTPS Cloudflare ($SignalingUrl/v1/echo)"
try {
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $e = Invoke-RestMethod -Uri "$SignalingUrl/v1/echo" -TimeoutSec 6
    $sw.Stop()
    Add-Line "  [OK] Eco HTTPS ($($sw.ElapsedMilliseconds) ms) | IP publico: $($e.ip)"
} catch {
    Add-Line "  [ERRO] Falha no eco HTTPS: $_"
}

# 3) Teste rapido de conexao TCP 443 (Relay WebSocket/HTTPS)
Add-Line ""
Add-Line "[3] Conectividade TCP 443 (Relay WebSocket/HTTPS)"
try {
    $hostName = ([System.Uri]$SignalingUrl).Host
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $tcpCli = New-Object System.Net.Sockets.TcpClient
    $ar = $tcpCli.BeginConnect($hostName, 443, $null, $null)
    $ok = $ar.AsyncWaitHandle.WaitOne(4000, $false)
    if ($ok -and $tcpCli.Connected) {
        $tcpCli.EndConnect($ar)
        $sw.Stop()
        Add-Line "  [OK] Porta TCP 443 aberta para $hostName ($($sw.ElapsedMilliseconds) ms)"
    } else {
        Add-Line "  [ERRO] Porta TCP 443 bloqueada ou timeout para $hostName"
    }
    $tcpCli.Close()
} catch {
    Add-Line "  [ERRO] Falha no teste TCP 443: $_"
}

# 4) Enderecos IP locais
Add-Line ""
Add-Line "[4] Enderecos IP locais (LAN)"
try {
    $ips = Get-NetIPAddress -AddressFamily IPv4 -ErrorAction SilentlyContinue |
        Where-Object { $_.IPAddress -notlike "127.*" -and $_.IPAddress -notlike "169.254.*" } |
        Select-Object InterfaceAlias, IPAddress
    foreach ($ip in $ips) {
        Add-Line "  - $($ip.InterfaceAlias): $($ip.IPAddress)"
    }
} catch {
    Add-Line "  (nao foi possivel listar interfaces IPv4)"
}

# 5) Processos Kaze Link ativos
Add-Line ""
Add-Line "[5] Processos Kaze Link ativos"
$procs = Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.ProcessName -like "kaze-*" }
if ($procs) {
    foreach ($p in $procs) {
        $ram = [math]::Round($p.WorkingSet64 / 1MB, 1)
        Add-Line "  [OK] $($p.ProcessName) (PID=$($p.Id), RAM=${ram} MB)"
    }
} else {
    Add-Line "  [INFO] Nenhum processo kaze-* em execucao no momento."
}

# 6) Portas escutando (UDP 45891, TCP 45892, UDP 45890)
Add-Line ""
Add-Line "[6] Portas locais do Host (UDP 45891 / TCP 45892)"
$udp = Get-NetUDPEndpoint -LocalPort 45891 -ErrorAction SilentlyContinue
if ($udp) {
    foreach ($u in $udp) {
        Add-Line "  [OK] UDP $($u.LocalAddress):$($u.LocalPort) (PID=$($u.OwningProcess))"
    }
} else {
    Add-Line "  [INFO] UDP 45891 nao esta escutando (Host pausado ou fechado)."
}
$tcp = Get-NetTCPConnection -LocalPort 45892 -State Listen -ErrorAction SilentlyContinue
if ($tcp) {
    foreach ($t in $tcp) {
        Add-Line "  [OK] TCP $($t.LocalAddress):$($t.LocalPort) (PID=$($t.OwningProcess))"
    }
} else {
    Add-Line "  [INFO] TCP 45892 nao esta escutando (Host pausado ou fechado)."
}

# 7) Regras de Firewall do Windows
Add-Line ""
Add-Line "[7] Firewall do Windows"
$fwProfiles = Get-NetFirewallProfile -ErrorAction SilentlyContinue
foreach ($fp in $fwProfiles) {
    Add-Line "  - Perfil $($fp.Name): Enabled=$($fp.Enabled)"
}
$kazeRules = Get-NetFirewallRule -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName -like "*Kaze Link*" }
if ($kazeRules) {
    foreach ($r in $kazeRules) {
        Add-Line "  [OK] Regra: $($r.DisplayName) (Enabled=$($r.Enabled), Action=$($r.Action))"
    }
} else {
    Add-Line "  [INFO] Nenhuma regra explicita 'Kaze Link' (Relay 443 funciona mesmo assim)."
}

# 8) Estado do Host (host-status.json)
$appData = Join-Path $env:APPDATA "KazeLink"
$hsPath = Join-Path $appData "host-status.json"
Add-Line ""
Add-Line "[8] Ultimo host-status.json ($hsPath)"
if (Test-Path $hsPath) {
    Add-Line (Get-Content -Raw $hsPath)
} else {
    Add-Line "  (arquivo host-status.json nao encontrado)"
}

# 9) Ultimas 30 linhas de cada log
$logsDir = Join-Path $appData "logs"
Add-Line ""
Add-Line "[9] Ultimos logs ($logsDir)"
foreach ($name in @("kaze-app.log", "kaze-host.log", "kaze-viewer.log")) {
    $p = Join-Path $logsDir $name
    Add-Line "--- $name ---"
    if (Test-Path $p) {
        Get-Content $p -Tail 30 | ForEach-Object { Add-Line "  $_" }
    } else {
        Add-Line "  (nao existe)"
    }
}

[System.IO.File]::WriteAllText($OutFile, ($lines -join "`r`n"), [System.Text.UTF8Encoding]::new($false))
$zipOut = [System.IO.Path]::ChangeExtension($OutFile, ".zip")
$stageDir = Join-Path $env:TEMP ("kaze-diag-" + (Get-Random))
New-Item -ItemType Directory -Force -Path $stageDir | Out-Null
Copy-Item $OutFile $stageDir -Force
if (Test-Path $logsDir) {
    Copy-Item (Join-Path $logsDir "*") $stageDir -Force -ErrorAction SilentlyContinue
}
if (Test-Path $hsPath) {
    Copy-Item $hsPath $stageDir -Force -ErrorAction SilentlyContinue
}
if (Test-Path $zipOut) { Remove-Item $zipOut -Force }
Compress-Archive -Path "$stageDir\*" -DestinationPath $zipOut -Force
Remove-Item $stageDir -Recurse -Force -ErrorAction SilentlyContinue
Write-Host ""
Write-Host "Relatorio salvo em: $OutFile" -ForegroundColor Cyan
Write-Host "Pacote completo (.zip) salvo em: $zipOut" -ForegroundColor Green
