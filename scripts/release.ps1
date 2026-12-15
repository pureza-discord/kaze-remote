param(
  [Parameter(Mandatory = $true)]
  [string]$Version,
  [switch]$Beta,
  [switch]$DryRun
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$cleanVer = $Version.Trim().TrimStart('v')
if ($Beta -and $cleanVer -notmatch '-') {
  $cleanVer = "$cleanVer-beta.1"
}
if ($cleanVer -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$') {
  Write-Error "Versao invalida: $cleanVer (use SemVer ex.: 1.1.0 ou 1.1.0-beta.1)"
  exit 1
}

$tag = "v$cleanVer"
Write-Output "=== Preparando Release $tag ==="

# 1) Atualiza versao no Cargo.toml e apps/desktop/package.json
$cargoToml = Join-Path $root 'Cargo.toml'
$cargoTxt = Get-Content $cargoToml -Raw
$cargoTxt = $cargoTxt -replace '(?m)^version = "[^"]+"', "version = `"$cleanVer`""
[System.IO.File]::WriteAllText($cargoToml, $cargoTxt, [System.Text.UTF8Encoding]::new($false))

$pkgJson = Join-Path $root 'apps\desktop\package.json'
$pkgObj = Get-Content $pkgJson -Raw | ConvertFrom-Json
$pkgObj.version = $cleanVer
[System.IO.File]::WriteAllText($pkgJson, ($pkgObj | ConvertTo-Json -Depth 5), [System.Text.UTF8Encoding]::new($false))

# 2) Build frontend + testes completos
Push-Location (Join-Path $root 'apps\desktop')
npm run build
if ($LASTEXITCODE -ne 0) { Pop-Location; exit $LASTEXITCODE }
Pop-Location

$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:LOCALAPPDATA\KazeToolchain\mingw64\bin;" + $env:PATH
Push-Location $root
cargo test --workspace
if ($LASTEXITCODE -ne 0) { Pop-Location; exit $LASTEXITCODE }

if ($DryRun) {
  Write-Output "[DryRun] Versao atualizada e testes aprovados para $tag. Nenhum commit/push efetuado."
  Pop-Location
  exit 0
}

git add Cargo.toml apps/desktop/package.json
git commit -m "release: $tag"
git tag -a $tag -m "Kaze Link $tag"
git push origin HEAD --tags
Pop-Location
Write-Output "Release $tag publicada para o GitHub Actions!"
