# Speaks each phrase of a script with Windows SAPI and records where every word starts.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File speech.ps1 -Script talking-head.txt -OutDir <dir> [-Voice "Microsoft David Desktop"]
#
# Script format: one phrase per line. Lines like "[pause 1.5]" are pauses (seconds) and are
# skipped here; generate.sh puts them back when it joins the phrases. Blank lines and lines
# starting with # are ignored.
#
# Writes <dir>\phrase1.wav, phrase2.wav, ... (48 kHz, 16-bit, mono) and <dir>\words.json:
#   [{"phrase":1,"text":"...","words":[{"text":"Hey","ms":12,"pos":0,"len":3}, ...]}, ...]
# where ms is the word's start inside that phrase's WAV, from SAPI's SpeakProgress event.

param(
    [Parameter(Mandatory = $true)][string]$Script,
    [Parameter(Mandatory = $true)][string]$OutDir,
    [string]$Voice = "",
    [int]$Rate = 0
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Speech

$code = @"
using System;
using System.Collections.Generic;
using System.Speech.AudioFormat;
using System.Speech.Synthesis;
using System.Text;
using System.Threading;

public static class RazorSpeech {
    static string Esc(string s) {
        return s.Replace("\\", "\\\\").Replace("\"", "\\\"");
    }

    public static string Run(string[] lines, string outDir, string voice, int rate) {
        var sb = new StringBuilder();
        sb.Append("[");
        for (int i = 0; i < lines.Length; i++) {
            var words = new List<string>();
            var done = new ManualResetEvent(false);
            using (var s = new SpeechSynthesizer()) {
                if (voice.Length > 0) s.SelectVoice(voice);
                s.Rate = rate;
                s.SpeakProgress += (o, e) => {
                    // SAPI works AudioPosition out as if the output were 16 kHz 16-bit mono
                    // (32000 bytes a second) whatever format is set, so at 48 kHz every position
                    // comes out 3x too late. Checked against the audio onsets on 2026-12-08.
                    double ms = e.AudioPosition.TotalMilliseconds * 16000.0 / 48000.0;
                    lock (words) {
                        words.Add(String.Format("{{\"text\":\"{0}\",\"ms\":{1},\"pos\":{2},\"len\":{3}}}",
                            Esc(e.Text), (long)Math.Round(ms), e.CharacterPosition, e.CharacterCount));
                    }
                };
                s.SpeakCompleted += (o, e) => done.Set();
                string path = System.IO.Path.Combine(outDir, String.Format("phrase{0}.wav", i + 1));
                s.SetOutputToWaveFile(path, new SpeechAudioFormatInfo(48000, AudioBitsPerSample.Sixteen, AudioChannel.Mono));
                s.SpeakAsync(lines[i]);
                done.WaitOne();
                s.SetOutputToNull();
            }
            if (i > 0) sb.Append(",");
            sb.Append(String.Format("{{\"phrase\":{0},\"text\":\"{1}\",\"words\":[{2}]}}", i + 1, Esc(lines[i]), String.Join(",", words.ToArray())));
        }
        sb.Append("]");
        return sb.ToString();
    }
}
"@

Add-Type -TypeDefinition $code -ReferencedAssemblies System.Speech

$lines = Get-Content -LiteralPath $Script -Encoding UTF8 |
    Where-Object { $_.Trim() -ne "" -and -not $_.StartsWith("#") -and -not $_.Trim().StartsWith("[pause") }

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$json = [RazorSpeech]::Run([string[]]$lines, (Resolve-Path $OutDir).Path, $Voice, $Rate)
[System.IO.File]::WriteAllText((Join-Path (Resolve-Path $OutDir).Path "words.json"), $json, (New-Object System.Text.UTF8Encoding($false)))
Write-Output ("spoke " + $lines.Count + " phrases into " + $OutDir)
