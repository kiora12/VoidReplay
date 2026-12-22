#requires -Version 7.2
<# Создаёт подпись канала VOID локально. Сетевых операций нет. #>
[CmdletBinding(DefaultParameterSetName = 'Sign')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Init')][switch]$InitializePublisher,
    [Parameter(Mandatory, ParameterSetName = 'Sign')][string]$ReleaseDir,
    [Parameter(Mandatory, ParameterSetName = 'Sign')][string]$Notes
)
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'Подписание выполняется в Windows под учётной записью издателя.' }
$project = Split-Path -Parent $PSScriptRoot
$public = Join-Path $project 'crates\updates\src\publisher.b64'
$vault = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'VoidReplayPublisher'
$key = Join-Path $vault 'publisher-v1.dpapi'
$scope = [Security.Cryptography.DataProtectionScope]::CurrentUser
$utf8 = [Text.UTF8Encoding]::new($false)
function Write-NewFile([string]$Path, [byte[]]$Bytes) {
    $stream = [IO.File]::Open($Path, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
    try { $stream.Write($Bytes, 0, $Bytes.Length); $stream.Flush($true) }
    finally { $stream.Dispose() }
}
function Get-UpdateAsset([string]$Name) {
    $file = Get-Item -LiteralPath (Join-Path $ReleaseDir $Name)
    if ($file.PSIsContainer -or $file.LinkType -or $file.Length -lt 1 -or $file.Length -gt 512MB) {
        throw "Некорректный пакет $Name"
    }
    return [ordered]@{ size = $file.Length; sha256 = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant() }
}
$rsa = [Security.Cryptography.RSA]::Create(3072)
$secret = $null
try {
    if ($InitializePublisher) {
        if ((Test-Path -LiteralPath $public) -or (Test-Path -LiteralPath $key)) {
            throw 'Ключ уже существует. Автоматическая замена ключа запрещена.'
        }
        [void][IO.Directory]::CreateDirectory($vault)
        $secret = $rsa.ExportPkcs8PrivateKey()
        Write-NewFile $key ([Security.Cryptography.ProtectedData]::Protect($secret, $null, $scope))
        Write-NewFile $public ($utf8.GetBytes([Convert]::ToBase64String($rsa.ExportRSAPublicKey()) + [Environment]::NewLine))
        Write-Output 'Ключ издателя VOID создан. В исходники записан только открытый ключ.'
        return
    }
    if (!(Test-Path -LiteralPath $key -PathType Leaf)) { throw 'Нет локального закрытого ключа издателя VOID.' }
    $secret = [Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes($key), $null, $scope)
    $read = 0
    $rsa.ImportPkcs8PrivateKey($secret, [ref]$read)
    if ($read -ne $secret.Length -or $rsa.KeySize -ne 3072 -or
        [Convert]::ToBase64String($rsa.ExportRSAPublicKey()) -cne [IO.File]::ReadAllText($public).Trim()) {
        throw 'Ключ не соответствует открытому ключу приложения.'
    }
    $cargo = [IO.File]::ReadAllText((Join-Path $project 'Cargo.toml'))
    $version = [regex]::Match($cargo, '(?ms)^\[workspace\.package\]\s*(?:[^\[]*?)^version\s*=\s*"(\d+\.\d+\.\d+)"').Groups[1].Value
    if (!$version -or [string]::IsNullOrWhiteSpace($Notes) -or $Notes.Length -gt 750 -or $Notes -match '\p{C}') {
        throw 'Проверьте версию и краткое описание выпуска. Нужна одна строка до 750 символов.'
    }
    $ReleaseDir = (Get-Item -LiteralPath $ReleaseDir).FullName
    $executable = Join-Path $ReleaseDir "VoidReplay-$version-x64\VoidReplay.exe"
    if ([Diagnostics.FileVersionInfo]::GetVersionInfo($executable).ProductVersion -ne $version) {
        throw 'Проверьте версию исполняемого файла.'
    }
    $prefix = "VoidReplay-$version"
    $payload = [ordered]@{
        product = 'kiora12/VoidReplay'
        schema = 1
        version = $version
        notes = $Notes.Trim()
        portable = Get-UpdateAsset "$prefix-win64.zip"
        installer = Get-UpdateAsset "$prefix-Setup-x64.msi"
        executable = Get-UpdateAsset "$prefix-x64\VoidReplay.exe"
    }
    $bytes = $utf8.GetBytes(($payload | ConvertTo-Json -Depth 4 -Compress))
    $signature = $rsa.SignData($bytes, [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pkcs1)
    $envelope = [ordered]@{
        payload = [Convert]::ToBase64String($bytes)
        signature = [Convert]::ToBase64String($signature)
    }
    $manifest = Join-Path $ReleaseDir 'VoidReplay-update.json'
    Write-NewFile $manifest ($utf8.GetBytes(($envelope | ConvertTo-Json -Compress)))
    Write-Output "Готово к локальной проверке · $manifest"
} finally {
    if ($secret) { [Array]::Clear($secret, 0, $secret.Length) }
    $rsa.Dispose()
}
