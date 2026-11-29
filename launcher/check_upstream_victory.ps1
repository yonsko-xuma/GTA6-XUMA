param(
    [string]$CurrentBase = "2026.11.29.05"
)

$ErrorActionPreference = "Stop"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$rel = Invoke-RestMethod -Uri "https://api.github.com/repos/trustno1-coder/VIctory-NVIDIA/releases/latest" -Headers @{ "User-Agent" = "GTA6-XUMA-Upstream-Watcher" }
$tag = ($rel.tag_name -replace '^v', '').Trim()
Write-Host ("Upstream VIctory-NVIDIA latest: " + $tag + " | Local base: " + $CurrentBase)
if ($tag -ne $CurrentBase) {
    Write-Host ("NEW_UPSTREAM_AVAILABLE=" + $tag)
    Write-Host ("URL=" + $rel.html_url)
} else {
    Write-Host "UP_TO_DATE"
}
