<#
Dev-only: generates the TASK-E01-13 Opus CELT fixture using the pinned FFmpeg.
Writes only tests/fixtures/modern/opus-celt/.

  $env:FFMPEG = 'D:\Projects\vynamp\.cache\tools\ffmpeg\bin\ffmpeg.exe'
  pwsh tools/fixtures/generate-opus-celt.ps1
#>
param([string]$FFmpeg = $env:FFMPEG)
$ErrorActionPreference = 'Stop'
if (-not $FFmpeg) { throw 'ffmpeg path missing: pass -FFmpeg or set $env:FFMPEG' }
$FFmpeg = (Resolve-Path $FFmpeg).Path
$FFprobe = Join-Path (Split-Path -Parent $FFmpeg) ('ffprobe' + [IO.Path]::GetExtension($FFmpeg))
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$out = Join-Path $root 'tests/fixtures/modern/opus-celt'
New-Item -ItemType Directory -Force $out | Out-Null
$gen = ((& $FFmpeg -version)[0]).Trim()
if ($LASTEXITCODE -ne 0) { throw 'ffmpeg -version failed' }
$src = '../../../../tools/fixtures/source-sine.wav'
$bx = @('-fflags', '+bitexact', '-flags:a', '+bitexact')
$encode = @('-stream_loop', '9', '-i', $src) + $bx + @('-c:a', 'libopus', '-application', 'audio', '-serial_offset', '0', 'in.ogg')
$decode = @('-i', 'in.ogg') + $bx + @('-c:a', 'pcm_f32le', '-f', 'wav', 'ref.wav')
Push-Location $out
try {
  Remove-Item -Force -ErrorAction SilentlyContinue in.ogg, ref.wav
  & $FFmpeg -v error -y @encode
  if ($LASTEXITCODE -ne 0) { throw 'ffmpeg Opus encode failed' }
  & $FFmpeg -v error -y @decode
  if ($LASTEXITCODE -ne 0) { throw 'ffmpeg reference decode failed' }
  $probe = & $FFprobe -v error -select_streams a:0 -show_entries stream=sample_rate,channels,duration_ts -of default=nw=1 in.ogg
  if ($LASTEXITCODE -ne 0) { throw 'ffprobe failed for in.ogg' }
  $p = @{}
  foreach ($l in $probe) { $k, $v = $l -split '=', 2; $p[$k] = $v }
  $rows = @('# arquivo|sha256|rate|channels|frames|comando|gerador')
  foreach ($name in @('in.ogg', 'ref.wav')) {
    $h = (Get-FileHash -Algorithm SHA256 $name).Hash.ToLower()
    $line = if ($name -eq 'in.ogg') { 'ffmpeg -v error -y ' + ($encode -join ' ') } else { 'ffmpeg -v error -y ' + ($decode -join ' ') }
    $rate = if ($name -eq 'in.ogg') { $p['sample_rate'] } else { $p['sample_rate'] }
    $channels = if ($name -eq 'in.ogg') { $p['channels'] } else { $p['channels'] }
    $frames = if ($name -eq 'in.ogg') { $p['duration_ts'] } else { $p['duration_ts'] }
    $rows += "$name|$h|$rate|$channels|$frames|$line|$gen"
  }
} finally { Pop-Location }
[IO.File]::WriteAllText((Join-Path $out 'MANIFEST.txt'), (($rows -join "`n") + "`n"))
Write-Host "wrote Opus CELT fixture and reference to $out"
