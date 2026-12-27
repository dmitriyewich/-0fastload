# Read-only timing probe for GTA SA 1.0 US. Run once per sample; close the
# game normally between samples. No game files or memory are modified.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$GameExe,
    [ValidateSet('Menu', 'World')][string]$Until = 'Menu',
    [string]$GameArguments = '',
    [ValidateRange(1, 600)][int]$TimeoutSeconds = 120,
    [ValidateRange(10, 1000)][int]$PollMilliseconds = 20
)
$ErrorActionPreference = 'Stop'
$exe = Get-Item -LiteralPath $GameExe
if ($exe.Name -ine 'gta_sa.exe') { throw 'Specify gta_sa.exe (1.0 US).' }
if (Get-Process -Name gta_sa -ErrorAction SilentlyContinue) {
    throw 'Close all running GTA SA instances before measuring.'
}
# Native absolute addresses are meaningful only for a matching host.
if (-not ('FastloadTiming.Probe' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
namespace FastloadTiming {
    public static class Probe {
        [DllImport("kernel32.dll", SetLastError=true)]
        public static extern IntPtr OpenProcess(uint access, bool inherit, int id);
        [DllImport("kernel32.dll", SetLastError=true)]
        public static extern bool CloseHandle(IntPtr handle);
        [DllImport("kernel32.dll", SetLastError=true)]
        static extern bool ReadProcessMemory(IntPtr handle, IntPtr address,
            byte[] buffer, UIntPtr length, out UIntPtr read);
        public static int Read(IntPtr handle, int address, int size) {
            byte[] b = new byte[size]; UIntPtr read;
            if (!ReadProcessMemory(handle, new IntPtr(address), b,
                new UIntPtr((uint)size), out read) || read.ToUInt64() != (ulong)size)
                return -1;
            return size == 1 ? b[0] : BitConverter.ToInt32(b, 0);
        }
    }
}
'@
}
$timer = [Diagnostics.Stopwatch]::StartNew()
$launch = @{ FilePath = $exe.FullName; WorkingDirectory = $exe.DirectoryName; PassThru = $true }
if ($GameArguments) { $launch.ArgumentList = $GameArguments }
$process = Start-Process @launch
$handle = [FastloadTiming.Probe]::OpenProcess(0x1010, $false, $process.Id)
if ($handle -eq [IntPtr]::Zero) { throw 'Could not open GTA for read-only observation.' }
$events = [ordered]@{}
$reached = $false
$verified = $false
try {
    while (-not $process.HasExited -and $timer.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        if (-not $verified) {
            $signature = @(0xa1,0xc0,0xd4,0xc8,0x00,0x83,0xf8,0x09,0x0f,0x87,0x02,0x03,0,0,0xff,0x24,0x85,0xf8,0x8e,0x74,0)
            for ($i = 0; $i -lt $signature.Length; $i++) {
                if ([FastloadTiming.Probe]::Read($handle, (0x748A93 + $i), 1) -ne $signature[$i]) {
                    throw 'GTA state dispatcher does not match the supported 1.0 US host.'
                }
            }
            $verified = $true
        }
        $state = [FastloadTiming.Probe]::Read($handle, 0xC8D4C0, 4)
        if ($state -ge 0 -and $state -le 9) {
            $active = [FastloadTiming.Probe]::Read($handle, 0xBA67A4, 1)
            $pause = [FastloadTiming.Probe]::Read($handle, 0xB7CB49, 1)
            $ms = [Math]::Round($timer.Elapsed.TotalMilliseconds, 1)
            $key = "state$state"
            if (-not $events.Contains($key)) { $events[$key] = $ms }
            if ($state -eq 7 -and $active -eq 1 -and -not $events.Contains('menuActive')) {
                $events['menuActive'] = $ms
            }
            if ($state -eq 9 -and $active -eq 0 -and $pause -eq 0 -and -not $events.Contains('worldUnpaused')) {
                $events['worldUnpaused'] = $ms
            }
            if (($Until -eq 'Menu' -and $events.Contains('menuActive')) -or
                ($Until -eq 'World' -and $events.Contains('worldUnpaused'))) {
                $reached = $true
                break
            }
        }
        Start-Sleep -Milliseconds $PollMilliseconds
        $process.Refresh()
    }
} finally {
    [void][FastloadTiming.Probe]::CloseHandle($handle)
}
# Hash after the measurement; reading the executable first would warm the
# filesystem cache and distort a cold-start comparison.
$hash = (Get-FileHash -LiteralPath $exe.FullName -Algorithm SHA256).Hash
[pscustomobject]@{
    exeSha256 = $hash
    processId = $process.Id
    sampleUtc = [DateTime]::UtcNow.ToString('o')
    until = $Until
    reached = $reached
    pollMs = $PollMilliseconds
    eventsMs = $events
} | ConvertTo-Json -Depth 4
# State 9 means the engine has entered gameplay, not that a multiplayer
# server has authenticated the player or that all textures are displayed.
