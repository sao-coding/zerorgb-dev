param([string]$Exe, [string]$Mode, [string]$OutCsv, [int]$Seconds = 145)
$env:PROBE_MODE = $Mode
$p = Start-Process -FilePath $Exe -PassThru
$root = $p.Id
$t0 = Get-Date
"t,procs,webview_procs,private_mb,workingset_mb,host_private_mb" | Out-File -Encoding utf8 $OutCsv
while (((Get-Date) - $t0).TotalSeconds -lt $Seconds) {
    $all = Get-CimInstance Win32_Process -Property ProcessId,ParentProcessId,Name,PrivatePageCount,WorkingSetSize
    $tree = @{}; $tree[[uint32]$root] = $true
    $changed = $true
    while ($changed) {
        $changed = $false
        foreach ($q in $all) {
            if (-not $tree.ContainsKey([uint32]$q.ProcessId) -and $tree.ContainsKey([uint32]$q.ParentProcessId)) {
                $tree[[uint32]$q.ProcessId] = $true; $changed = $true
            }
        }
    }
    $members = $all | Where-Object { $tree.ContainsKey([uint32]$_.ProcessId) }
    if (-not $members) { break }
    $priv = ($members | Measure-Object PrivatePageCount -Sum).Sum / 1MB
    $ws = ($members | Measure-Object WorkingSetSize -Sum).Sum / 1MB
    $wv = @($members | Where-Object { $_.Name -like 'msedgewebview2*' }).Count
    $hostp = ($members | Where-Object { $_.ProcessId -eq $root }).PrivatePageCount / 1MB
    $t = [math]::Round(((Get-Date) - $t0).TotalSeconds, 1)
    "{0},{1},{2},{3:N1},{4:N1},{5:N1}" -f $t, @($members).Count, $wv, $priv, $ws, $hostp | Out-File -Append -Encoding utf8 $OutCsv
    Start-Sleep -Milliseconds 900
}
if (-not $p.HasExited) { Stop-Process -Id $root -Force }
