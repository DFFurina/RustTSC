# 抓取 learn.microsoft.com 规范页正文，去噪后存 txt。用法: .\_fetch.ps1 -Out dir -Urls a,b,c
param(
    [string]$Out = "D:\RustTSC\docs\proto\_raw",
    [string[]]$Urls
)
$ErrorActionPreference = 'Continue'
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
