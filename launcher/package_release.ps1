param(
    [string]$Version = "2.1.0",
    [string]$Repo = ""
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$root = "c:\Users\Gibelli\Desktop\GTOMG"
$launcherSrc = Join-Path $root "launcher\Gta6XumaLauncher.cs"
$buildScript = Join-Path $root "launcher\build_launcher.ps1"
$distDir = Join-Path $root "GTA6-XUMA"
$releasesDir = Join-Path $root "releases"

# Optionally stamp DefaultUpdateRepo & Version into Gta6XumaLauncher.cs before building
$text = Get-Content -Path $launcherSrc -Raw -Encoding UTF8
$updated = $text -replace 'public const string Version = "[^"]*";', ('public const string Version = "' + $Version + '";')
if (-not [string]::IsNullOrWhiteSpace($Repo)) {
    $cleanRepo = $Repo.Trim().Trim('/')
    $updated = $updated -replace 'public const string DefaultUpdateRepo = "[^"]*";', ('public const string DefaultUpdateRepo = "' + $cleanRepo + '";')
    Write-Host "Stamped DefaultUpdateRepo = $cleanRepo"
}
if ($updated -ne $text) {
    Set-Content -Path $launcherSrc -Value $updated -Encoding UTF8
}

# Build GTA6-XUMA.exe into GTA6-XUMA\
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $buildScript
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

# Verify required runtime files (NEVER include game_scarlett_master.exe or .rpf!)
$required = @("GTA6-XUMA.exe", "xuma-runtime.exe", "xuma.dll", "LEIA-ME.txt")
foreach ($f in $required) {
    $p = Join-Path $distDir $f
    if (-not (Test-Path $p)) {
        throw "Missing required file in GTA6-XUMA: $p"
    }
}

New-Item -ItemType Directory -Force -Path $releasesDir | Out-Null
$stageDir = Join-Path $releasesDir ("stage-" + $Version)
if (Test-Path $stageDir) { Remove-Item $stageDir -Recurse -Force }
New-Item -ItemType Directory -Force -Path $stageDir | Out-Null

foreach ($f in $required) {
    Copy-Item (Join-Path $distDir $f) (Join-Path $stageDir $f) -Force
}

$zipName = "GTA6-XUMA-v$Version.zip"
$zipPath = Join-Path $releasesDir $zipName
if (Test-Path $zipPath) { Remove-Item $zipPath -Force }
Compress-Archive -Path (Join-Path $stageDir "*") -DestinationPath $zipPath -CompressionLevel Optimal
Remove-Item $stageDir -Recurse -Force

$hash = (Get-FileHash -Path $zipPath -Algorithm SHA256).Hash
$sumPath = Join-Path $releasesDir "SHA256SUMS.txt"
Set-Content -Path $sumPath -Value "$hash  $zipName" -Encoding ASCII

Write-Host ""
Write-Host "Release empacotado com sucesso!"
Write-Host "ZIP   : $zipPath"
Write-Host "SHA256: $hash"
Write-Host "Suba o arquivo $zipName e SHA256SUMS.txt em uma Release com tag v$Version no GitHub."
