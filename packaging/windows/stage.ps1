# 把 cargo 的 release 产物收集到打包暂存目录，供 Inno Setup / WiX 使用。
# 怎么用：pwsh packaging/windows/stage.ps1 -Arch x64
#          pwsh packaging/windows/stage.ps1 -Arch x86 -Triple i686-pc-windows-msvc

[CmdletBinding()]
param(
    # 目标架构：x64 或 x86。
    [ValidateSet('x64', 'x86')]
    [string]$Arch = 'x64',
    # cargo target triple，缺省按 Arch 推导。
    [string]$Triple = '',
    # cargo 产物根目录（.cargo/config.toml 里 target-dir 指到仓库外面）。
    [string]$TargetRoot = 'D:\rusttsc-build\target',
    # 暂存根目录。
    [string]$OutRoot = ''
)

$ErrorActionPreference = 'Stop'

if (-not $Triple) {
    $Triple = if ($Arch -eq 'x64') { 'x86_64-pc-windows-msvc' } else { 'i686-pc-windows-msvc' }
}

$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
if (-not $OutRoot) { $OutRoot = Join-Path $repo 'packaging\stage' }
$stage = Join-Path $OutRoot "windows-$Arch"

$relDir = Join-Path $TargetRoot (Join-Path $Triple 'release')
if (-not (Test-Path $relDir)) {
    # 不指定 --target 时 cargo 直接写在 <target-dir>\release。
    $relDir = Join-Path $TargetRoot 'release'
}
if (-not (Test-Path $relDir)) {
    throw "release directory not found: $relDir. Run 'cargo build --release -p rusttsc-cli -p rusttsc-server' first."
}

if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Path $stage -Force | Out-Null

# 必需产物：缺任何一个都直接失败，别让安装包少文件。
foreach ($exe in 'rusttsc.exe', 'rusttsc-server.exe') {
    $src = Join-Path $relDir $exe
    if (-not (Test-Path $src)) { throw "missing build output: $src" }
    Copy-Item $src (Join-Path $stage $exe)
}

# 可选产物：图形客户端还没进矩阵时不应该挡住打包。
foreach ($exe in 'rusttsc-gui.exe') {
    $src = Join-Path $relDir $exe
    if (Test-Path $src) {
        Copy-Item $src (Join-Path $stage $exe)
        Write-Host "staged optional $exe"
    } else {
        Write-Host "skip optional $exe (not built)"
    }
}

foreach ($doc in 'LICENSE', 'README.md') {
    $src = Join-Path $repo $doc
    if (Test-Path $src) { Copy-Item $src (Join-Path $stage $doc) }
}

$ico = Join-Path $repo 'packaging\icons\rusttsc.ico'
if (Test-Path $ico) {
    Copy-Item $ico (Join-Path $stage 'rusttsc.ico')
} else {
    Write-Host "skip rusttsc.ico (run packaging/icons/make-icons.py to generate it)"
}

Get-ChildItem $stage | Sort-Object Name | ForEach-Object {
    Write-Host ("staged {0,-22} {1,10} bytes" -f $_.Name, $_.Length)
}
Write-Host "stage directory: $stage"
