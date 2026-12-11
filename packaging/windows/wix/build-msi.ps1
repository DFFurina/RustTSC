# 用 WiX v3.14 的 candle + light 打出 MSI。
# 怎么用：pwsh packaging/windows/wix/build-msi.ps1 -Arch x64
# 依赖：  choco install wixtoolset -y
#         没装 candle/light 时脚本会报出缺什么和安装命令，不做静默跳过。

[CmdletBinding()]
param(
    # 目标架构：x64 或 x86。
    [ValidateSet('x64', 'x86')]
    [string]$Arch = 'x64',
    # 已收集好的产物目录（含 rusttsc.exe、rusttsc-server.exe）。
    [string]$StageDir = '',
    # MSI 输出目录。
    [string]$OutDir = '',
    # 版本号，缺省从根 Cargo.toml 的 workspace.package.version 读。
    [string]$Version = ''
)

$ErrorActionPreference = 'Stop'

$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..')).Path
if (-not $StageDir) { $StageDir = Join-Path $repo "packaging\stage\windows-$Arch" }
if (-not $OutDir) { $OutDir = Join-Path $repo 'packaging\dist' }
if (-not $Version) {
    $toml = Get-Content (Join-Path $repo 'Cargo.toml') -Raw
    if ($toml -match '(?m)^version\s*=\s*"([^"]+)"') { $Version = $Matches[1] } else { $Version = '0.0.0' }
}

if (-not (Test-Path $StageDir)) {
    throw "stage directory not found: $StageDir. Run 'pwsh packaging/windows/stage.ps1 -Arch $Arch' first."
}
foreach ($exe in 'rusttsc.exe', 'rusttsc-server.exe') {
    if (-not (Test-Path (Join-Path $StageDir $exe))) { throw "missing staged file: $exe" }
}

# 找 WiX：先 PATH，再默认安装目录。
$wix = @{}
foreach ($tool in 'candle', 'light') {
    $cmd = Get-Command $tool -ErrorAction SilentlyContinue
    if ($cmd) { $wix[$tool] = $cmd.Source; continue }
    foreach ($base in 'C:\Program Files (x86)\WiX Toolset v3.14\bin', 'C:\Program Files\WiX Toolset v3.14\bin') {
        $p = Join-Path $base "$tool.exe"
        if (Test-Path $p) { $wix[$tool] = $p; break }
    }
}
$missing = @('candle', 'light') | Where-Object { -not $wix.ContainsKey($_) }
if ($missing.Count -gt 0) {
    throw ("WiX v3 toolset not found (missing: {0}). Install it with: choco install wixtoolset -y" -f ($missing -join ', '))
}

New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
# 中间文件放在 stage 下，dist 里只留最终安装包（light 会在产物旁边生成 .wixpdb）。
$objDir = Join-Path $repo "packaging\stage\obj-msi-$Arch"
New-Item -ItemType Directory -Path $objDir -Force | Out-Null

$defs = @(
    "-dVersion=$Version",
    "-dStageDir=$StageDir",
    "-dPlatform=$Arch",
    "-dWin64=$(if ($Arch -eq 'x64') { 'yes' } else { 'no' })"
)
# 可选产物存在才定义对应的预处理变量。
if (Test-Path (Join-Path $StageDir 'rusttsc-gui.exe')) { $defs += '-dGuiExe=1'; Write-Host "including rusttsc-gui.exe" }
if (Test-Path (Join-Path $StageDir 'rusttsc.ico')) { $defs += "-dIcoPath=$(Join-Path $StageDir 'rusttsc.ico')" }

$wxs = Join-Path $PSScriptRoot 'rusttsc.wxs'
$wixobj = Join-Path $objDir 'rusttsc.wixobj'

Write-Host "candle $Arch version=$Version"
& $wix['candle'] -nologo -arch $Arch -ext WixFirewallExtension @defs -out $wixobj $wxs
if ($LASTEXITCODE -ne 0) { throw "candle failed with exit code $LASTEXITCODE" }

$msi = Join-Path $OutDir "RustTSC-$Version-$Arch.msi"
# light 的输出与其 .wixpdb 同级，所以先落在 objDir 再拷最终 msi。
$msiTmp = Join-Path $objDir "RustTSC-$Version-$Arch.msi"
Write-Host "light -> $msi"
& $wix['light'] -nologo -ext WixFirewallExtension -out $msiTmp $wixobj
if ($LASTEXITCODE -ne 0) { throw "light failed with exit code $LASTEXITCODE" }
Copy-Item $msiTmp $msi -Force
Remove-Item $msiTmp -Force

$f = Get-Item $msi
Write-Host ("built {0} ({1} bytes)" -f $f.FullName, $f.Length)
