# Renders Gate 1's dictation text to a 48 kHz mono 16-bit WAV with the Windows
# SAPI voice, so the microphone can be driven with real speech on a machine that
# has no loopback device. Parameters are deliberately minimal: the clip lengths
# are cut by tools/gate1-clip.py afterwards.
param(
    [Parameter(Mandatory = $true)][string]$Out,
    [string]$Voice = "Microsoft Zira Desktop",
    [int]$Rate = -1
)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Speech

$synth = New-Object System.Speech.Synthesis.SpeechSynthesizer
$synth.SelectVoice($Voice)
$synth.Rate = $Rate
$fmt = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(
    48000,
    [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen,
    [System.Speech.AudioFormat.AudioChannel]::Mono)
$synth.SetOutputToWaveFile((Join-Path (Get-Location) $Out), $fmt)

$lines = @(
    "The meeting starts at nine tomorrow morning, so please send the notes today.",
    "We need to check the report before the client arrives at noon.",
    "I will update the schedule after lunch and share it with the whole team.",
    "The server was restarted twice last night and the logs look clean now.",
    "Please remind me to call the office about the invoice on Friday morning.",
    "Everyone agreed that the plan should stay simple for the first release.",
    "She asked whether the driver could pick up the parcel on the way home.",
    "Our estimate for the second phase is four weeks including the testing."
)
foreach ($line in $lines) { $synth.Speak($line) }

$synth.SetOutputToNull()
$synth.Dispose()

$len = (Get-Item (Join-Path (Get-Location) $Out)).Length
"{0}: {1:N1} s of speech, {2} bytes" -f $Out, (($len - 44) / 2.0 / 48000.0), $len
