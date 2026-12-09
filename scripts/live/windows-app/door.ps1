# Sends one line to the test door of a ConsensFlow 4 window built with the `test-door` feature
# (apps/desktop/src/test_door.rs), on this Windows machine, and writes the one line it answers.
# The Mac's scripts/live/app-run-windows.sh runs it over ssh; it is the Windows side of
# scripts/live/mac-app/door.py.
#
#   powershell -NoProfile -File door.ps1 -Pipe <pipe name, without \\.\pipe\> -Line64 <the line, UTF-8, base64>
#
# The line is passed in base64 so that no quoting between the Mac, ssh and PowerShell changes it.
param(
    [Parameter(Mandatory = $true)][string]$Pipe,
    [Parameter(Mandatory = $true)][string]$Line64
)
$ErrorActionPreference = "Stop"
$utf8 = New-Object System.Text.UTF8Encoding($false)
$line = $utf8.GetString([Convert]::FromBase64String($Line64))
$client = New-Object System.IO.Pipes.NamedPipeClientStream(".", $Pipe, [System.IO.Pipes.PipeDirection]::InOut)
try {
    $client.Connect(10000)
    $writer = New-Object System.IO.StreamWriter($client, $utf8)
    $writer.AutoFlush = $true
    $reader = New-Object System.IO.StreamReader($client, $utf8)
    $writer.Write($line + "`n")
    $answer = $reader.ReadLine()
    $out = [Console]::OpenStandardOutput()
    $bytes = $utf8.GetBytes($answer + "`n")
    $out.Write($bytes, 0, $bytes.Length)
    $out.Flush()
} finally {
    $client.Dispose()
}
