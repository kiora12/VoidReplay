#requires -Version 5.1
<#
.SYNOPSIS
Собирает VOID//REPLAY для Windows x64 и складывает приложение с зависимостями в dist.
.EXAMPLE
.\build.ps1
.EXAMPLE
$env:FFMPEG_DIR = 'D:\SDK\ffmpeg'
$env:CARGO_TARGET_DIR = 'D:\Build\void-target'
.\build.ps1 -SkipBuild -OutDir 'D:\Release\VoidReplay'
#>
[CmdletBinding()]
param(
    [ValidateNotNullOrEmpty()][string]$OutDir = (Join-Path $PSScriptRoot 'dist'),
    [switch]$SkipBuild,
    [switch]$RemapPaths
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$revision = 'ffmpeg-n8.1.4-41-gffe6cbcbb3-win64-lgpl-shared-8.1'
$uri = "https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-12-16-13-58/$revision.zip"
$sha = 'A0191B4FEFE52E6F80478B59A81C04FF00EFF0A61533211DF8BC9FABE6E84088'
$destination = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
$originalFF = $env:FFMPEG_DIR
$originalTarget = $env:CARGO_TARGET_DIR
$originalFlags = $env:CARGO_ENCODED_RUSTFLAGS
$ffRoot = if ($originalFF) { $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($originalFF) }
          else { Join-Path $PSScriptRoot 'deps\ffmpeg' }
$target = if ($originalTarget) { $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($originalTarget) }
          else { Join-Path $PSScriptRoot 'target' }

function Assert-VoidMediaKit([string]$Root) {
    $required = @(
        'include\libavcodec\avcodec.h', 'include\libavformat\avformat.h', 'include\libavutil\avutil.h',
        'include\libswresample\swresample.h', 'lib\avcodec.lib', 'lib\avformat.lib', 'lib\avutil.lib',
        'lib\swresample.lib', 'include\libswscale\swscale.h', 'lib\swscale.lib', 'bin\swscale-9.dll', 'bin\ffmpeg.exe', 'bin\ffprobe.exe', 'bin\avcodec-62.dll',
        'bin\avformat-62.dll', 'bin\avutil-60.dll', 'bin\swresample-6.dll', 'LICENSE.txt'
    )
    foreach ($name in $required) {
        $path = Join-Path $Root $name
        if (!(Test-Path -LiteralPath $path -PathType Leaf) -or (Get-Item -LiteralPath $path).Length -eq 0) {
            throw "В комплекте FFmpeg отсутствует $path. Укажите корень полной shared-сборки 8.1 x64 в FFMPEG_DIR."
        }
    }
}

function Install-VoidMediaKit {
    $deps = Join-Path $PSScriptRoot 'deps'
    [void][IO.Directory]::CreateDirectory($deps)
    $tmpName = '.download-' + [guid]::NewGuid().ToString('N')
    $scratch = Join-Path $deps $tmpName
    [void][IO.Directory]::CreateDirectory($scratch)
    try {
        $archive = Join-Path $scratch 'ffmpeg.zip'
        Write-Host "Получаю $revision и проверяю SHA-256…"
        $ProgressPreference = 'SilentlyContinue'
        Invoke-WebRequest -UseBasicParsing -Uri $uri -OutFile $archive
        if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $sha) {
            throw 'Не совпадает SHA-256 архива FFmpeg. Сборка остановлена до распаковки.'
        }
        Expand-Archive -LiteralPath $archive -DestinationPath $scratch
        $unpacked = Join-Path $scratch $revision
        Assert-VoidMediaKit $unpacked
        if (Test-Path -LiteralPath $ffRoot) { throw "Папка уже существует: $ffRoot" }
        [IO.Directory]::Move($unpacked, $ffRoot)
    } finally {
        # Удаляем только собственную временную папку, не трогаем чужие сборки.
        $tempPath = [IO.Path]::GetFullPath($scratch)
        if ([IO.Path]::GetDirectoryName($tempPath) -eq [IO.Path]::GetFullPath($deps) -and
            [IO.Path]::GetFileName($tempPath) -eq $tmpName -and (Test-Path -LiteralPath $tempPath)) {
            Remove-Item -LiteralPath $tempPath -Recurse -Force
        }
    }
}

function Find-VoidCrt {
    $bases = @()
    if ($env:VCToolsRedistDir) { $bases += $env:VCToolsRedistDir }
    $finder = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (Test-Path -LiteralPath $finder) {
        $vs = & $finder -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if ($vs) {
            $redist = Join-Path $vs 'VC\Redist\MSVC'
            if (Test-Path -LiteralPath $redist) {
                $bases += @(Get-ChildItem -LiteralPath $redist -Directory |
                    Where-Object { $_.Name -match '^\d+\.\d+\.\d+$' } |
                    Sort-Object { [version]$_.Name } -Descending | Select-Object -ExpandProperty FullName)
            }
        }
    }
    foreach ($base in $bases) {
        $x64 = Join-Path $base 'x64'
        if (!(Test-Path -LiteralPath $x64 -PathType Container)) { continue }
        foreach ($crt in (Get-ChildItem -LiteralPath $x64 -Directory -Filter 'Microsoft.VC*.CRT')) {
            if (Test-Path -LiteralPath (Join-Path $crt.FullName 'vcruntime140_1.dll')) { return $crt.FullName }
        }
    }
    throw 'Не найдены библиотеки MSVC x64. Установите средства сборки C++ с VC Redist или задайте VCToolsRedistDir.'
}

function Copy-VoidCrateNotices([string]$Notices) {
    $homeDir = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
    $registry = Join-Path $homeDir 'registry\src'
    $lock = Join-Path $PSScriptRoot 'Cargo.lock'
    Copy-Item -LiteralPath $lock -Destination $Notices -Force
    if (!(Test-Path -LiteralPath $registry)) {
        Write-Warning 'Нет локального реестра Cargo. Доступны только Cargo.lock и общие уведомления.'
        return
    }
    $sources = @(Get-ChildItem -LiteralPath $registry -Directory -Filter 'index.crates.io-*')
    $crates = Join-Path $Notices 'crates'
    [void][IO.Directory]::CreateDirectory($crates)
    $packages = [regex]::Matches([IO.File]::ReadAllText($lock), '(?m)^\[\[package\]\]\s+name = "([\w-]+)"\s+version = "([\w.+-]+)"\s+source = "registry\+https://github.com/rust-lang/crates.io-index"')
    $index = foreach ($pkg in $packages) {
        $id = $pkg.Groups[1].Value + '-' + $pkg.Groups[2].Value
        foreach ($src in $sources) {
            $folder = Join-Path $src.FullName $id
            if (!(Test-Path -LiteralPath $folder -PathType Container)) { continue }
            $manifest = [IO.File]::ReadAllText((Join-Path $folder 'Cargo.toml'))
            $terms = [regex]::Match($manifest, '(?m)^license\s*=\s*"([^"]+)"').Groups[1].Value
            $files = @(Get-ChildItem -LiteralPath $folder -File | Where-Object {
                $_.Name -match '^(LICENSE|LICENCE|COPYRIGHT|COPYING|NOTICE|UNLICENSE|AUTHORS|PATENTS|LGPL|GPL)'
            })
            if ($files.Count) {
                $dir = Join-Path $crates $id
                [void][IO.Directory]::CreateDirectory($dir)
                foreach ($file in $files) { Copy-Item -LiteralPath $file.FullName -Destination $dir -Force }
            }
            "$id   $terms"
            break
        }
    }
    if ($index) { Set-Content -LiteralPath (Join-Path $Notices 'cargo-licenses.txt') -Value $index -Encoding UTF8 }
}

Push-Location -LiteralPath $PSScriptRoot
try {
    if (!$originalFF -and !(Test-Path -LiteralPath $ffRoot)) { Install-VoidMediaKit }
    Assert-VoidMediaKit $ffRoot
    $env:FFMPEG_DIR = $ffRoot
    $env:CARGO_TARGET_DIR = $target
    $bin = Join-Path $ffRoot 'bin'
    $release = Join-Path $target 'release'
    $app = Join-Path $release 'void-replay.exe'
    $updater = Join-Path $release 'void-updates.exe'
    $crt = Find-VoidCrt
    if ($RemapPaths -and $SkipBuild) { throw 'Замена путей требует новой компиляции. Уберите -SkipBuild.' }
    if ($RemapPaths) {
        # Encoded flags keep paths with spaces intact. rustc uses the last matching prefix.
        $flags = @()
        if ($originalFlags) { $flags += $originalFlags }
        elseif ($env:RUSTFLAGS) { $flags += $env:RUSTFLAGS.Trim() -split '\s+' }
        $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
        $flags += "--remap-path-prefix=$env:USERPROFILE=profile"
        $flags += "--remap-path-prefix=$cargoHome=cargo"
        $flags += "--remap-path-prefix=$PSScriptRoot=VoidReplay"
        $flags += "--remap-path-prefix=$target=target"
        $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
    }
    if (!$SkipBuild) {
        Write-Host 'Собираю VoidReplay в режиме Release…'
        & cargo build --release --locked -p void-replay -p void-updates
        if ($LASTEXITCODE -ne 0) { throw "Ошибка cargo build, код $LASTEXITCODE." }
    }
    if (!(Test-Path -LiteralPath $app -PathType Leaf)) { throw "Нет файла $app. Сначала выполните сборку без -SkipBuild." }
    # Refuse to package a previous release left in the shared Cargo target directory.
    $manifest = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'Cargo.toml'))
    $expected = [regex]::Match($manifest, '(?ms)^\[workspace\.package\]\s*(?:[^\[]*?)^version\s*=\s*"(\d+\.\d+\.\d+)"').Groups[1].Value
    $info = [Diagnostics.FileVersionInfo]::GetVersionInfo($app)
    $upInfo = [Diagnostics.FileVersionInfo]::GetVersionInfo($updater)
    if ($upInfo.ProductVersion -ne $expected -or $upInfo.FileVersion -ne $expected) {
        throw "Версия VoidUpdate.exe не совпадает с Cargo.toml ($expected). Повторите сборку без -SkipBuild."
    }
    if (!$expected -or $info.ProductVersion -ne $expected -or $info.FileVersion -ne $expected) {
        throw "Версия EXE ($($info.ProductVersion)) не совпадает с Cargo.toml ($expected). Повторите сборку без -SkipBuild."
    }
    [void][IO.Directory]::CreateDirectory($destination)
    $notices = Join-Path $destination 'licenses'
    [void][IO.Directory]::CreateDirectory($notices)
    Copy-Item -LiteralPath $app -Destination (Join-Path $destination 'VoidReplay.exe') -Force
    Copy-Item -LiteralPath $updater -Destination (Join-Path $destination 'VoidUpdate.exe') -Force
    foreach ($file in (Get-ChildItem -LiteralPath $bin -File -Filter '*.dll')) {
        Copy-Item -LiteralPath $file.FullName -Destination $destination -Force
    }
    foreach ($name in 'ffmpeg.exe','ffprobe.exe') {
        Copy-Item -LiteralPath (Join-Path $bin $name) -Destination $destination -Force
    }
    foreach ($name in 'msvcp140.dll','vcruntime140.dll','vcruntime140_1.dll') {
        Copy-Item -LiteralPath (Join-Path $crt $name) -Destination $destination -Force
    }
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'crates/ui/fonts/OFL.txt') -Destination (Join-Path $notices 'VoidSC-OFL.txt') -Force
    Copy-Item -LiteralPath (Join-Path $ffRoot 'LICENSE.txt') -Destination (Join-Path $notices 'FFmpeg-LICENSE.txt') -Force
    foreach ($doc in 'README.md','TESTS.md','VERSIONING.md','THIRD-PARTY.md') {
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot $doc) -Destination $destination -Force
    }
    foreach ($subdir in 'dox','assets') {
        [void][IO.Directory]::CreateDirectory((Join-Path $destination $subdir))
    }
    foreach ($code in 'ru','en','zh-CN','fa') {
        $ext = if ($code -eq 'ru') { 'png' } else { 'svg' }
        foreach ($item in "dox/$code.md","assets/widgets-$code.$ext") {
            Copy-Item -LiteralPath (Join-Path $PSScriptRoot $item) -Destination (Join-Path $destination $item) -Force
        }
    }
    Copy-VoidCrateNotices $notices
    $version = & (Join-Path $destination 'ffmpeg.exe') -version
    if ($LASTEXITCODE -ne 0) { throw 'Проверка ffmpeg.exe завершилась ошибкой. Проверьте комплект DLL.' }
    Set-Content -LiteralPath (Join-Path $notices 'ffmpeg-version.txt') -Value $version -Encoding UTF8
    $null = & (Join-Path $destination 'ffprobe.exe') -version
    if ($LASTEXITCODE -ne 0) { throw 'Проверка ffprobe.exe завершилась ошибкой. Проверьте комплект DLL.' }
    Write-Host "Готово. Запускайте $(Join-Path $destination 'VoidReplay.exe')"
} finally {
    $env:FFMPEG_DIR = $originalFF
    $env:CARGO_TARGET_DIR = $originalTarget
    $env:CARGO_ENCODED_RUSTFLAGS = $originalFlags
    Pop-Location
}
