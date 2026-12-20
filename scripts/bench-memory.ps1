<#
.SYNOPSIS
    Reproducible Windows memory & CPU benchmark harness for MotlySCL vs browser/desktop players.

.DESCRIPTION
    Samples WorkingSetMiB, PrivateWorkingSetMiB (Task Manager "Memory" column),
    PrivateBytesMiB (Commit Size), VirtualMemoryMiB, and average CPU % every
    IntervalSeconds for DurationSeconds across Runs iterations, then prints
    median / min / max tables and optionally exports a CSV report.

    Zero external dependencies — works on Windows PowerShell 5.1+ and PowerShell 7+.

.EXAMPLE
    # Measure MotlySCL while Playing (Minimized to Tray) vs Chrome (single SoundCloud tab):
    .\scripts\bench-memory.ps1 -Scenario "Playing (Minimized to Tray)" -CompareProcess chrome -OutCsv bench-playing-tray.csv

.EXAMPLE
    # Quick single-run sanity check while Playing (Window Open) for 30s:
    .\scripts\bench-memory.ps1 -Runs 1 -DurationSeconds 30 -Scenario "Playing (Window Open)"
#>
[CmdletBinding()]
param(
    [string]$TargetProcess = "motly-scl",
    [string]$CompareProcess = "chrome",
    [string]$OptionalThirdProcess = "",
    [Alias("StateLabel")]
    [string]$Scenario = "Playing (Minimized to Tray)",
    [int]$Runs = 3,
    [int]$DurationSeconds = 60,
    [int]$IntervalSeconds = 5,
    [int]$SettleSeconds = 10,
    [string]$OutCsv = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

if ($IntervalSeconds -lt 1) { throw "IntervalSeconds must be >= 1." }
if ($DurationSeconds -lt $IntervalSeconds) { throw "DurationSeconds must be >= IntervalSeconds." }
if ($Runs -lt 1) { throw "Runs must be >= 1." }

$LogicalCores = [Environment]::ProcessorCount
$OsInfo = Get-CimInstance Win32_OperatingSystem
$CpuInfo = Get-CimInstance Win32_Processor | Select-Object -First 1
$SamplesPerRun = [Math]::Max(1, [int][Math]::Floor($DurationSeconds / $IntervalSeconds))

function Get-PrivateWorkingSetMap {
    $map = @{}
    try {
        $perf = Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -ErrorAction Stop
        foreach ($row in $perf) {
            if ($row.IDProcess -gt 0) {
                $map[[int]$row.IDProcess] = [double]$row.WorkingSetPrivate
            }
        }
    } catch {
        # Fallback cleanly if perf counters are disabled on the host.
    }
    return $map
}

function Measure-ProcessGroup {
    param(
        [string]$ProcessName,
        [hashtable]$PrivateWorkingSetMap
    )

    $procs = @(Get-Process -Name $ProcessName -ErrorAction SilentlyContinue)
    if ($procs.Count -eq 0) {
        return $null
    }

    $pwsMap = if ($null -ne $PrivateWorkingSetMap) { $PrivateWorkingSetMap } else { Get-PrivateWorkingSetMap }
    $wsBytes = 0.0
    $pwsBytes = 0.0
    $privBytes = 0.0
    $vmBytes = 0.0
    $cpuSecs = 0.0
    $pwsAvailable = $false

    foreach ($p in $procs) {
        try {
            $wsBytes += [double]$p.WorkingSet64
            $privBytes += [double]$p.PrivateMemorySize64
            $vmBytes += [double]$p.VirtualMemorySize64
            if ($null -ne $p.CPU) {
                $cpuSecs += [double]$p.CPU
            }
            if ($pwsMap.ContainsKey($p.Id)) {
                $pwsBytes += $pwsMap[$p.Id]
                $pwsAvailable = $true
            } else {
                $pwsBytes += [double]$p.WorkingSet64
            }
        } catch {
            # Process exited between enumeration and property read; skip cleanly.
        }
    }

    return [PSCustomObject]@{
        ProcessName          = $ProcessName
        ProcessCount         = $procs.Count
        WorkingSetMiB        = [Math]::Round($wsBytes / 1MB, 2)
        PrivateWorkingSetMiB = [Math]::Round($pwsBytes / 1MB, 2)
        PrivateWorkingSetExact = $pwsAvailable
        PrivateBytesMiB      = [Math]::Round($privBytes / 1MB, 2)
        VirtualMemoryMiB     = [Math]::Round($vmBytes / 1MB, 2)
        TotalCpuSeconds      = [Math]::Round($cpuSecs, 3)
    }
}

function Get-Stats {
    param([double[]]$Values)
    if ($Values.Count -eq 0) {
        return [PSCustomObject]@{ Median = 0.0; Min = 0.0; Max = 0.0 }
    }
    $sorted = @($Values | Sort-Object)
    $n = $sorted.Count
    $median = if ($n % 2 -eq 1) {
        $sorted[[int][Math]::Floor($n / 2)]
    } else {
        ($sorted[($n / 2) - 1] + $sorted[$n / 2]) / 2.0
    }
    return [PSCustomObject]@{
        Median = [Math]::Round($median, 2)
        Min    = [Math]::Round($sorted[0], 2)
        Max    = [Math]::Round($sorted[$n - 1], 2)
    }
}

$Targets = New-Object System.Collections.Generic.List[string]
$Targets.Add($TargetProcess)
if (-not [string]::IsNullOrWhiteSpace($CompareProcess)) { $Targets.Add($CompareProcess) }
if (-not [string]::IsNullOrWhiteSpace($OptionalThirdProcess)) { $Targets.Add($OptionalThirdProcess) }

Write-Host "=== MotlySCL Reproducible Memory & CPU Benchmark ===" -ForegroundColor Cyan
Write-Host ("OS       : {0} (Build {1})" -f $OsInfo.Caption.Trim(), $OsInfo.BuildNumber)
Write-Host ("CPU      : {0} ({1} logical cores)" -f $CpuInfo.Name.Trim(), $LogicalCores)
Write-Host ("Scenario : {0}" -f $Scenario)
Write-Host ("Schedule : {0} run(s) x {1}s ({2} samples every {3}s, {4}s settle)" -f $Runs, $DurationSeconds, $SamplesPerRun, $IntervalSeconds, $SettleSeconds)
Write-Host ("Targets  : {0}" -f ($Targets -join ", "))
Write-Host ""

if ($SettleSeconds -gt 0) {
    Write-Host ("Settling for {0}s before Run 1 (ensure active audio playback in '{1}' now)..." -f $SettleSeconds, $Scenario) -ForegroundColor Yellow
    Start-Sleep -Seconds $SettleSeconds
}

$AllRows = New-Object System.Collections.Generic.List[object]

for ($run = 1; $run -le $Runs; $run++) {
    Write-Host ("--- Run {0}/{1} ---" -f $run, $Runs) -ForegroundColor Green
    $prevCpu = @{}
    $prevTime = @{}

    for ($sample = 1; $sample -le $SamplesPerRun; $sample++) {
        $now = Get-Date
        $pwsMap = Get-PrivateWorkingSetMap
        foreach ($name in $Targets) {
            $snap = Measure-ProcessGroup -ProcessName $name -PrivateWorkingSetMap $pwsMap
            if ($null -eq $snap) {
                if ($sample -eq 1) {
                    Write-Warning "Process '$name' is not running during Run $run; skipping."
                }
                continue
            }

            $cpuPct = 0.0
            if ($prevCpu.ContainsKey($name)) {
                $dt = ($now - $prevTime[$name]).TotalSeconds
                $dCpu = [Math]::Max(0.0, $snap.TotalCpuSeconds - $prevCpu[$name])
                if ($dt -gt 0.1) {
                    $cpuPct = [Math]::Round(($dCpu / ($dt * $LogicalCores)) * 100.0, 2)
                }
            }
            $prevCpu[$name] = $snap.TotalCpuSeconds
            $prevTime[$name] = $now

            $row = [PSCustomObject]@{
                Timestamp            = $now.ToString("o")
                Scenario             = $Scenario
                Run                  = $run
                Sample               = $sample
                Process              = $name
                ProcessCount         = $snap.ProcessCount
                PrivateWorkingSetMiB = $snap.PrivateWorkingSetMiB
                WorkingSetMiB        = $snap.WorkingSetMiB
                PrivateBytesMiB      = $snap.PrivateBytesMiB
                VirtualMemoryMiB     = $snap.VirtualMemoryMiB
                CpuPercent           = $cpuPct
                CpuTotalSeconds      = $snap.TotalCpuSeconds
            }
            $AllRows.Add($row)
        }

        if ($sample -lt $SamplesPerRun) {
            Start-Sleep -Seconds $IntervalSeconds
        }
    }
}

Write-Host ""
Write-Host "=== Summary (Median / Min / Max across all samples) ===" -ForegroundColor Cyan

$Summary = foreach ($name in $Targets) {
    $rows = @($AllRows | Where-Object { $_.Process -eq $name })
    if ($rows.Count -eq 0) { continue }

    $pws  = Get-Stats ($rows | ForEach-Object { [double]$_.PrivateWorkingSetMiB })
    $ws   = Get-Stats ($rows | ForEach-Object { [double]$_.WorkingSetMiB })
    $priv = Get-Stats ($rows | ForEach-Object { [double]$_.PrivateBytesMiB })
    $vm   = Get-Stats ($rows | ForEach-Object { [double]$_.VirtualMemoryMiB })
    $cpuSamples = @($rows | Where-Object { $_.Sample -gt 1 } | ForEach-Object { [double]$_.CpuPercent })
    $cpu  = Get-Stats $cpuSamples
    $procsMedian = (Get-Stats ($rows | ForEach-Object { [double]$_.ProcessCount })).Median

    [PSCustomObject]@{
        Process           = $name
        Scenario          = $Scenario
        Procs             = [int]$procsMedian
        "TaskMgr_PWS_Med" = "{0} MiB ({1}-{2})" -f $pws.Median, $pws.Min, $pws.Max
        "WorkSet_Med"     = "{0} MiB ({1}-{2})" -f $ws.Median, $ws.Min, $ws.Max
        "PrivCommit_Med"  = "{0} MiB ({1}-{2})" -f $priv.Median, $priv.Min, $priv.Max
        "Virtual_Med"     = "{0} MiB" -f $vm.Median
        "CPU_Med"         = "{0}% ({1}-{2}%)" -f $cpu.Median, $cpu.Min, $cpu.Max
    }
}

$Summary | Format-Table -AutoSize

if (-not [string]::IsNullOrWhiteSpace($OutCsv)) {
    $AllRows | Export-Csv -Path $OutCsv -NoTypeInformation -Encoding UTF8
    Write-Host ("Saved {0} raw samples to {1}" -f $AllRows.Count, $OutCsv) -ForegroundColor Green
}

Write-Host ""
Write-Host "Note: Task Manager's 'Memory' column reports Private Working Set (TaskMgr_PWS_Med)." -ForegroundColor DarkGray
Write-Host "      Always report PrivateBytesMiB (Commit Size) alongside Private Working Set for transparency." -ForegroundColor DarkGray
