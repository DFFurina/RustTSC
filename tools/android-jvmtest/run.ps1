# JVM test harness for the Android frame store (Windows / Windows PowerShell 5.1).
#
# What it does: compiles the REAL FrameView.kt / Native.kt / CrashLog.kt with a minimal set
# of Android stubs and runs the assertions on a plain JVM, so FrameStore.blit / ensureTile /
# serial semantics actually execute once instead of being read.
#
# Usage:
#   powershell -NoProfile -File tools/android-jvmtest/run.ps1
#   powershell -NoProfile -File tools/android-jvmtest/run.ps1 -ShowWarnings -Keep
#
# Exit codes: 0 = every case passed, 1 = at least one assertion failed, 2 = build/env problem.
#
# IMPORTANT: android.jar is deliberately NOT on the classpath. FrameView.kt has
# `import android.graphics.*`; with android.jar present the real Android classes would shadow
# the stubs and the stubs would stop working. The stubs declare `package android.*` themselves,
# which satisfies that import.
#
# NOTE: this file is ASCII only on purpose. Windows PowerShell 5.1 reads a BOM-less .ps1 as
# the local ANSI code page; non-ASCII characters (Chinese comments) get mangled and the
# parser then reports bogus line numbers and null variables. Chinese notes live in the
# README and in the Kotlin sources.

param(
    [switch]$ShowWarnings,
    [switch]$SkipSources,
    [switch]$Keep
)

# 'Continue', not 'Stop': kotlinc/java are native commands and the JVM writes warnings to
# stderr. Under 'Stop' PS 5.1 turns that into a terminating error. Success = exit code.
$ErrorActionPreference = 'Continue'

$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$here = $PSScriptRoot

# Toolchain (fixed on this machine, overridable by env vars).
# JAVA_HOME is PINNED to JDK 17: this box has JDK 25 first on PATH, and kotlinc 2.0.21 dies on
# it (com.intellij.util.lang.JavaVersion.parse("25.0.3")). kotlinc.bat prepends %JAVA_HOME%\bin
# to PATH, so setting it here is what actually picks the JDK.
$kotlinc = if ($env:KOTLINC) { $env:KOTLINC } else { 'D:/RustTSC/tools/scratch/toolchain/kotlinc-x/kotlinc/bin/kotlinc.bat' }
$jdk = if ($env:JVMTEST_JDK) { $env:JVMTEST_JDK } else { 'C:/Java/jdk17' }
$java = Join-Path $jdk 'bin/java.exe'
$env:JAVA_HOME = ($jdk -replace '/', '\')

if (-not (Test-Path $kotlinc)) { Write-Output "kotlinc not found: $kotlinc"; exit 2 }
if (-not (Test-Path $java)) { Write-Output "java 17 not found: $java (set JVMTEST_JDK)"; exit 2 }
$jdkReal = (& $java -version 2>&1 | Select-Object -First 1)
Write-Output "jdk: $jdk ($jdkReal)"

$out = Join-Path $here 'build/classes'
$lib = Join-Path $here 'build/lib'
if (-not $Keep) {
    Remove-Item $out -Recurse -Force -ErrorAction SilentlyContinue
}
New-Item -ItemType Directory -Force -Path $out, $lib | Out-Null

# Stubs + tests (this directory's own code)
$stubFiles = @(Get-ChildItem (Join-Path $here 'stubs') -Recurse -Filter '*.kt' | ForEach-Object { $_.FullName })
$testFiles = @(Get-ChildItem (Join-Path $here 'tests') -Recurse -Filter '*.kt' | ForEach-Object { $_.FullName })

# Sources under test: added AS-IS, never copied (a copy would drift and the test would be
# testing the copy instead of the shipped code).
$prodFiles = @()
if (-not $SkipSources) {
    $srcDir = Join-Path $repo 'packaging/android/app/src/main/java/dev/rusttsc/android'
    foreach ($f in @('FrameView.kt', 'Native.kt', 'CrashLog.kt')) {
        $p = Join-Path $srcDir $f
        if (-not (Test-Path $p)) { Write-Output "source missing: $p"; exit 2 }
        $prodFiles += @(((Resolve-Path $p).Path -as [string]))
    }
}

$files = @($stubFiles) + @($prodFiles) + @($testFiles)
foreach ($f in $files) { if (-not (Test-Path $f)) { Write-Output "input missing: $f"; exit 2 } }

# kotlin-stdlib for the runtime classpath: take it from the kotlinc distribution under
# tools/scratch/toolchain. Skip anything under this directory's own build/ (an earlier run
# copies it there, and copying a file onto itself fails).
$cand = Join-Path $repo 'tools/scratch/toolchain'
if (-not (Test-Path $cand)) { Write-Output "toolchain dir not found: $cand"; exit 2 }
$stdlibFound = Get-ChildItem $cand -Recurse -Filter 'kotlin-stdlib.jar' -ErrorAction SilentlyContinue |
    Where-Object { $_.FullName -notlike "$here*" } | Select-Object -First 1
if (-not $stdlibFound) { Write-Output "kotlin-stdlib.jar not found under $cand"; exit 2 }
$libSrc = $stdlibFound.Directory.FullName
foreach ($j in @('kotlin-stdlib.jar', 'kotlin-stdlib-jdk7.jar', 'kotlin-stdlib-jdk8.jar', 'annotations-13.0.jar')) {
    $src = Join-Path $libSrc $j
    $dst = Join-Path $lib $j
    if ((Test-Path $src) -and ($src -ne $dst)) { Copy-Item $src $dst -Force }
}
if (-not (Test-Path (Join-Path $lib 'kotlin-stdlib.jar'))) {
    Write-Output "kotlin-stdlib.jar not found under $libSrc"
    exit 2
}

$kotlincArgs = @('-d', $out)
if (-not $ShowWarnings) { $kotlincArgs += '-nowarn' }
$kotlincArgs += $files

Write-Output "kotlinc: $kotlinc"
Write-Output "kotlin-stdlib: $libSrc"
Write-Output "inputs: stubs=$($stubFiles.Count) product=$($prodFiles.Count) tests=$($testFiles.Count)"
foreach ($f in $prodFiles) { Write-Output "  product: $f" }

# Native command output goes to a file, never through a pipeline: in PS 5.1 a cmdlet in the
# pipeline resets $LASTEXITCODE to empty, which would hide the real exit code.
$klog = Join-Path $here 'build/kotlinc.out.txt'
& $kotlinc @kotlincArgs > $klog 2>&1
$kexit = $LASTEXITCODE
if (Test-Path $klog) { Get-Content $klog -Encoding UTF8 | ForEach-Object { "$_" } }
if ($kexit -ne 0) {
    Write-Output "kotlinc FAILED (exit=$kexit)"
    exit 2
}
Write-Output "kotlinc ok (exit=0)"

$cp = $out + [IO.Path]::PathSeparator + ((Get-ChildItem $lib -Filter '*.jar' | ForEach-Object { $_.FullName }) -join [IO.Path]::PathSeparator)
$javaArgs = @('-Dfile.encoding=UTF-8', '-cp', $cp, 'jvmtest.MainKt')
Write-Output "run: java $($javaArgs -join ' ')"
Write-Output '--- test output ---'
$jlog = Join-Path $here 'build/java.out.txt'
Push-Location $here
try {
    & $java @javaArgs > $jlog 2>&1
    $jexit = $LASTEXITCODE
} finally {
    Pop-Location
}
if (Test-Path $jlog) { Get-Content $jlog -Encoding UTF8 | ForEach-Object { "$_" } }
Write-Output '--- end ---'
Write-Output "java exit=$jexit"
exit $jexit
