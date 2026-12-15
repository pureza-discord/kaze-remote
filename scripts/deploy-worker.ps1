$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$workerDir = Join-Path $root 'workers\kaze-signaling'

Push-Location $workerDir
try {
  if (-not (Test-Path 'node_modules')) {
    Write-Output '1) Instalando dependencias do Worker...'
    npm install
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  }
  Write-Output '2) Publicando Cloudflare Worker (kaze-signaling)...'
  npx wrangler deploy
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  Write-Output '3) Verificando /health...'
  $h = Invoke-RestMethod 'https://kaze-signaling.filipaocav.workers.dev/health'
  $h | ConvertTo-Json
} finally {
  Pop-Location
}
