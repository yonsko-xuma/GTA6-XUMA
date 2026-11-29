$ErrorActionPreference = "Stop"
$csc = "C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
$wpf = "C:\Windows\Microsoft.NET\Framework64\v4.0.30319\WPF"
$fx  = "C:\Windows\Microsoft.NET\Framework64\v4.0.30319"

$src = "c:\Users\Gibelli\Desktop\GTOMG\launcher\Gta6XumaLauncher.cs"
$dist = "c:\Users\Gibelli\Desktop\GTOMG\GTA6-XUMA"
New-Item -ItemType Directory -Force -Path $dist | Out-Null
$outExe = Join-Path $dist "GTA6-XUMA.exe"

& $csc `
    /nologo `
    /target:winexe `
    /optimize+ `
    /platform:x64 `
    /out:"$outExe" `
    /r:"$wpf\PresentationFramework.dll" `
    /r:"$wpf\PresentationCore.dll" `
    /r:"$wpf\WindowsBase.dll" `
    /r:"$fx\System.Xaml.dll" `
    /r:"$fx\System.Management.dll" `
    /r:"$fx\System.IO.Compression.FileSystem.dll" `
    /r:"$fx\System.Core.dll" `
    "$src"

if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Write-Host "Built $outExe"
