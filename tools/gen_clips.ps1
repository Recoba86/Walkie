# SPDX-License-Identifier: GPL-3.0-or-later
#
# TinyPTT Phase 0 — test clip generator.
#
# Renders English speech with the installed SAPI voice directly to 
# 16 kHz / mono / 16-bit PCM WAV, which is exactly tinyasr's audio contract
# (mono f32, 16 000 Hz, [-1, 1]). No resampling is performed, because a
# resampled clip would measure our resampler rather than the engine.
#
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/gen_clips.ps1
#
# Clips are written to clips/ and are generous in length; the Phase 0 binary
# trims each one to the exact benchmark duration (3 s, 10 s, 30 s).

param(
    [string] $OutDir = "$PSScriptRoot\..\clips",
    [string] $Voice  = "",
    [int]    $Rate   = 0
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Speech

$OutDir = [System.IO.Path]::GetFullPath($OutDir)
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$synth = New-Object System.Speech.Synthesis.SpeechSynthesizer
if ($Voice -ne "") {
    $synth.SelectVoice($Voice)
}
$synth.Rate = $Rate

$chosen = $synth.Voice.VoiceInfo
Write-Host ("voice    : {0} ({1})" -f $chosen.Name, $chosen.Culture)

# 16 kHz, mono, 16-bit PCM — tinyasr's required input format.
$format = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(
    16000,
    [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen,
    [System.Speech.AudioFormat.AudioChannel]::Mono)

# Roughly 2.4 words/second at rate 0, so each passage is deliberately ~30 %
# longer than the duration it is used for. The benchmark trims to exact length.
$clips = @(
    @{ Name = "clip_3s.wav";  Text = "The small microphone picks up every word you say, and the engine turns those words into text on this computer without sending anything to a server." },
    @{ Name = "clip_10s.wav"; Text = "Push to talk dictation works best when the audio pipeline is simple and predictable. Hold the shortcut key, speak a normal sentence at a normal pace, and release the key when you are finished. The engine decodes the audio while you are still speaking, so the final text appears quickly after you let go of the key. Nothing leaves the machine, and nothing is written to disk." },
    @{ Name = "clip_30s.wav"; Text = "This passage is long enough to measure how the decoder behaves over a longer utterance. When you dictate a paragraph, the engine keeps a streaming pass running over the whole recording and periodically re decodes the sentence that is still open, using full context. Sentences that the model believes are finished are frozen and never change again, which is what keeps the release latency roughly constant no matter how long you speak. A thirty second clip is a fair test of that behaviour, because it contains several sentence boundaries and a couple of natural pauses. If the real time factor stays comfortably below one, then the application can afford to run the live session while the user speaks, and the remaining work is audio capture, keyboard handling and text insertion. Numbers matter more than adjectives here, so every stage of the pipeline is timed and reported." }
)

# Note: no Persian voice is available through SAPI on a default Windows install, so
# Phase 0 measures English only. The model declares en + fa and both are exercised
# as allowed languages, but Persian accuracy is a phase-5 question.

foreach ($clip in $clips) {
    $path = Join-Path $OutDir $clip.Name
    if (Test-Path $path) { Remove-Item $path -Force }
    $synth.SetOutputToWaveFile($path, $format)
    $synth.Speak($clip.Text)
    $synth.SetOutputToNull()

    # Duration is read back from the WAV header (16-bit mono => bytes/32000).
    $bytes = (Get-Item $path).Length
    $seconds = [math]::Round(($bytes - 44) / 32000.0, 2)
    Write-Host ("wrote    : {0}  {1,7:N0} bytes  ~{2,5:N2} s" -f $clip.Name, $bytes, $seconds)
}

$synth.Dispose()
Write-Host "done."
