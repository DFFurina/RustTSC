# 用 Inno Setup 6 的 ISCC 打出 EXE 安装包。
# 怎么用：pwsh packaging/windows/inno/build-inno.ps1 -Arch x64
# 依赖：  choco install innosetup -y
#         没装 ISCC 时脚本会报出缺什么和安装命令，不做静默跳过。

[CmdletBinding()]
param(
    # 目标架构：x64 或 x86。
    [ValidateSet('x64', 'x86')]
    [string]$Arch = 'x64',
    # 已收集好的产物目录（含 rusttsc.exe、rusttsc-server.exe）。
    [string]$StageDir = '',
    # 安装包输出目录。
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

$iscc = (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
if (-not $iscc) {
    foreach ($p in 'C:\Program Files (x86)\Inno Setup 6\ISCC.exe', 'C:\Program Files\Inno Setup 6\ISCC.exe') {
        if (Test-Path $p) { $iscc = $p; break }
    }
}
if (-not $iscc) {
    throw "ISCC.exe not found. Install it with: choco install innosetup -y"
}

New-Item -ItemType Directory -Path $OutDir -Force | Out-Null

$iss = Join-Path $PSScriptRoot 'rusttsc.iss'
Write-Host "ISCC $iss arch=$Arch version=$Version"
& $iscc "/DSrcDir=$StageDir" "/DOutDir=$OutDir" "/DVersion=$Version" "/DArch=$Arch" $iss
if ($LASTEXITCODE -ne 0) { throw "ISCC failed with exit code $LASTEXITCODE" }

$name = "RustTSC-$Version-$Arch-setup.exe"
$out = Join-Path $OutDir $name
if (-not (Test-Path $out)) { throw "installer not produced: $out" }
$f = Get-Item $out
Write-Host ("built {0} ({1} bytes)" -f $f.FullName, $f.Length)
