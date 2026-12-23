# Sample the installed recorder without changing settings or accessing clip contents.
[CmdletBinding()]
param(
    [ValidateRange(2, 7200)][int]$Seconds = 120,
    [ValidateRange(1, 60)][int]$Interval = 2,
    [string]$Csv
)
$ErrorActionPreference = 'Stop'
$exe = Join-Path $env:LOCALAPPDATA 'Programs\ProjectEcho\projectecho.exe'
$instances = @(Get-CimInstance Win32_Process -Filter "Name='projectecho.exe'" | Where-Object {
    $_.ExecutablePath -eq $exe -and $_.CommandLine -notmatch '--native-worker'
})
if ($instances.Count -ne 1) {throw 'Expected one installed ProjectEcho instance'}
$rootId = $instances[0].ProcessId
$clock = [Diagnostics.Stopwatch]::StartNew()
$previous = $null
$samples = @()
$signature = $null
do {
    # Include save/export helpers as well as the UI and the persistent worker.
    $children = @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$rootId" | Where-Object {
        $_.Name -in 'projectecho.exe','ffmpeg.exe'
    })
    $capture = @($children | Where-Object {$_.CommandLine -match '--native-worker|gfxcapture='})
    if ($capture.Count -ne 1) {throw 'Capture is stopped or restarting. Discard this run.'}
    if ($null -ne $signature -and $signature -ne $capture[0].ProcessId) {throw 'Capture worker changed. Discard this run.'}
    $signature = $capture[0].ProcessId
    $ids = @($rootId) + @($children | ForEach-Object ProcessId)
    $processes = @(Get-Process -Id $ids -ErrorAction SilentlyContinue)
    $gpu = @(Get-CimInstance Win32_PerfFormattedData_GPUPerformanceCounters_GPUProcessMemory |
        Where-Object { $_.Name -match '^pid_(\d+)_' -and [int]$Matches[1] -in $ids })
    if (!$gpu.Count) {throw 'No GPU memory counters available'}
    $time = $clock.Elapsed.TotalSeconds
    $cpuTime = ($processes | Measure-Object CPU -Sum).Sum
    $workerSet = ($processes.Id | Sort-Object) -join ','
    $cpu = if ($previous -and $previous.Set -eq $workerSet) {
        [math]::Round(100 * ($cpuTime - $previous.CPU) / ($time - $previous.Time) / [Environment]::ProcessorCount, 3)
    }
    $previous = @{CPU=$cpuTime;Time=$time;Set=$workerSet}
    $samples += [pscustomobject]@{
        Seconds = [math]::Round($time,2)
        Engine = if ($capture[0].Name -eq 'projectecho.exe') {'Native'} else {'FFmpeg'}
        Processes = $processes.Count
        CPUPercent = $cpu
        WorkingSetMiB = [math]::Round(($processes | Measure-Object WorkingSet64 -Sum).Sum / 1MB, 2)
        CommitMiB = [math]::Round(($processes | Measure-Object PrivateMemorySize64 -Sum).Sum / 1MB, 2)
        DedicatedMiB = [math]::Round(($gpu | Measure-Object DedicatedUsage -Sum).Sum / 1MB, 2)
        SharedMiB = [math]::Round(($gpu | Measure-Object SharedUsage -Sum).Sum / 1MB, 2)
    }
    if ($time -ge $Seconds) {break}
    Start-Sleep -Seconds $Interval
} while ($true)
if ($Csv) {$samples | Export-Csv -LiteralPath $Csv -NoTypeInformation -NoClobber}
Write-Output "$($samples[0].Engine) worker $signature, $($samples.Count) samples over $($samples[-1].Seconds) seconds"
foreach ($key in 'WorkingSetMiB','CommitMiB','DedicatedMiB','SharedMiB','CPUPercent') {
    $values = @($samples | Where-Object {$null -ne $_.$key} | ForEach-Object $key | Sort-Object)
    if (!$values.Count) {continue}
    [pscustomobject]@{
        Counter = $key
        Median = $values[[math]::Ceiling($values.Count * 0.50)-1]
        P95 = $values[[math]::Ceiling($values.Count * 0.95)-1]
        Peak = $values[-1]
    }
}
