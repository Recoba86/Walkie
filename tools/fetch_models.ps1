# SPDX-License-Identifier: GPL-3.0-or-later
#
# Walkie — starter model fetcher (en-fa.tzf, silero_vad.onnx, tinylid.bin).
#
# Downloads the exact pinned commits matching Cargo.toml, verifies SHA-256
# checksums on each compressed archive before decompressing, and writes each
# unpacked file atomically via `.part`.
#
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/fetch_models.ps1

param(
    [string] $OutDir = "$PSScriptRoot\..\models"
)

$ErrorActionPreference = "Stop"

$OutDir = [System.IO.Path]::GetFullPath($OutDir)
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$TinyAsrBase = "https://raw.githubusercontent.com/dkaraush/tinyasr/5ee3fa3c24119d34ef9789da3b27111e1c1d40c8/models"
$TinyLidUrl  = "https://raw.githubusercontent.com/dkaraush/tinylid/64739ceb84a49d2b57bf2b017ac5a70cb6659a4f/tinylid.bin.gz"

$Items = @(
    @{ Name = "silero_vad.onnx"; Url = "$TinyAsrBase/silero_vad.onnx.gz"; Sha256 = "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13" },
    @{ Name = "en-fa.tzf";       Url = "$TinyAsrBase/en-fa.tzf.gz";       Sha256 = "026ec5da9f9eede7619f2c18e1fe2766a389dd6368f998572d2edc7cb9e36411" },
    @{ Name = "tinylid.bin";     Url = $TinyLidUrl;                       Sha256 = "bdbe2aa4284e50a3e925e9d691288dfc1a5e30ae17a4239683029a191ba773c5" }
)

function Get-VerifiedGz([string] $url, [string] $gzDest, [string] $expectedSha256) {
    if (-not (Test-Path $gzDest)) {
        Write-Host ("fetch    : {0}" -f $url)
        $tmp = "$gzDest.part"
        if (Test-Path $tmp) { Remove-Item $tmp -Force }
        [System.Net.ServicePointManager]::SecurityProtocol = [System.Net.ServicePointManager]::SecurityProtocol -bor [System.Net.SecurityProtocolType]::Tls12
        $client = New-Object System.Net.WebClient
        $client.Headers.Add("User-Agent", "Walkie/0.1")
        try {
            $client.DownloadFile($url, $tmp)
        } finally {
            $client.Dispose()
        }
        Move-Item -Force $tmp $gzDest
    }
    $actual = (Get-FileHash -Algorithm SHA256 $gzDest).Hash.ToLower()
    if ($actual -ne $expectedSha256) {
        Remove-Item $gzDest -Force
        throw ("SHA-256 mismatch for {0}: expected {1}, got {2}" -f $gzDest, $expectedSha256, $actual)
    }
}

function Expand-AtomicGz([string] $gzSrc, [string] $dest) {
    $tmp = "$dest.part"
    if (Test-Path $tmp) { Remove-Item $tmp -Force }
    $fin = [System.IO.File]::OpenRead($gzSrc)
    $fout = [System.IO.File]::Create($tmp)
    try {
        $gz = New-Object System.IO.Compression.GZipStream($fin, [System.IO.Compression.CompressionMode]::Decompress)
        try { $gz.CopyTo($fout, 1MB) } finally { $gz.Dispose() }
    } catch {
        $fout.Dispose()
        $fin.Dispose()
        if (Test-Path $tmp) { Remove-Item $tmp -Force }
        throw
    }
    $fout.Dispose()
    $fin.Dispose()
    Move-Item -Force $tmp $dest
}

foreach ($item in $Items) {
    $dest = Join-Path $OutDir $item.Name
    $gz   = "$dest.gz"
    if (Test-Path $dest) {
        Write-Host ("skip     : {0} (exists)" -f $item.Name)
        continue
    }
    Get-VerifiedGz $item.Url $gz $item.Sha256
    Write-Host ("gunzip   : {0}.gz -> {0}" -f $item.Name)
    Expand-AtomicGz $gz $dest
    Remove-Item $gz -Force
}

Write-Host ""
foreach ($item in $Items) {
    $f = Get-Item (Join-Path $OutDir $item.Name)
    $hash = (Get-FileHash -Algorithm SHA256 $f.FullName).Hash.ToLower()
    Write-Host ("{0,-18} {1,12:N0} bytes  sha256 {2}" -f $f.Name, $f.Length, $hash)
}
