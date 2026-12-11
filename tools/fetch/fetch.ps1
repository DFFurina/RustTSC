# 抓取 learn.microsoft.com 规范页正文，去噪后存 txt。
# 从仓库根运行: pwsh -File tools/fetch/fetch.ps1 -Urls <url1>,<url2>
# 默认输出到 docs/proto/_raw（该目录不入库，重新获取步骤见 docs/proto/README.md）。
param(
    [string]$Out = "",
    [string[]]$Urls
)
$ErrorActionPreference = 'Continue'

# 仓库根 = 本脚本所在目录的上一级的上一级
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if ([string]::IsNullOrEmpty($Out)) { $Out = Join-Path $repo "docs\proto\_raw" }

New-Item -ItemType Directory -Force -Path $Out | Out-Null
foreach ($u in $Urls) {
    $name = ($u -split '/')[-1]
    $dst = Join-Path $Out "$name.txt"
    if (Test-Path $dst) { Write-Host "SKIP $name"; continue }
    try {
        $r = Invoke-WebRequest -Uri $u -UseBasicParsing -TimeoutSec 45
        $h = $r.Content
        $h = [regex]::Replace($h, '(?s)<script.*?</script>', '')
        $h = [regex]::Replace($h, '(?s)<style.*?</style>', '')
        $h = [regex]::Replace($h, '(?s)<nav.*?</nav>', '')
        $h = [regex]::Replace($h, '(?s)<header.*?</header>', '')
        $h = [regex]::Replace($h, '(?s)<footer.*?</footer>', '')
        $m = [regex]::Match($h, '(?s)<main[^>]*>(.*?)</main>')
        if ($m.Success) { $h = $m.Groups[1].Value }
        $h = [regex]::Replace($h, '(?i)</(p|div|tr|h1|h2|h3|h4|li|table)>', "`n")
        $h = [regex]::Replace($h, '(?i)</t[dh]>', ' | ')
        $h = [regex]::Replace($h, '(?s)<[^>]+>', '')
        $h = [System.Net.WebUtility]::HtmlDecode($h)
        $h = [regex]::Replace($h, '[ \t]+', ' ')
        $h = [regex]::Replace($h, '(\r?\n\s*){3,}', "`n`n")
        Set-Content -Path $dst -Value $h -Encoding UTF8
        Write-Host "OK $name $($h.Length)"
    } catch {
        Write-Host "ERR $name $($_.Exception.Message)"
    }
}
