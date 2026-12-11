# Plays a WAV on the default output device, blocking until it has finished.
#
# The run script needs playback to start the instant --loopback-test reports that
# it is capturing, but PowerShell's cold start here is seconds long (Defender
# scanning this file), which is far too coarse to guess at. So the player warms up
# first, drops $Ready, then waits for $Go and starts immediately: the script's
# cost never lands inside the capture window.
param(
    [Parameter(Mandatory = $true)][string]$Path,
    [Parameter(Mandatory = $true)][string]$Ready,
    [Parameter(Mandatory = $true)][string]$Go
)
$ErrorActionPreference = "Stop"

$player = New-Object System.Media.SoundPlayer ((Resolve-Path $Path).Path)
$player.Load()
New-Item -ItemType File -Path $Ready -Force | Out-Null

$deadline = (Get-Date).AddSeconds(60)
while (-not (Test-Path $Go)) {
    if ((Get-Date) -gt $deadline) { throw "no go marker after 60 s" }
    Start-Sleep -Milliseconds 5
}
$player.PlaySync()
$player.Dispose()
