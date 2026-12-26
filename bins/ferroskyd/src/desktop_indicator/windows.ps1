# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$endpointFile = $env:FERROSKY_INDICATOR_ENDPOINT
$daemonPid = [int]$env:FERROSKY_INDICATOR_PID
$gui = $env:FERROSKY_INDICATOR_GUI

function Read-FerroskyEndpoint {
    try {
        $record = Get-Content -LiteralPath $endpointFile -Raw -ErrorAction Stop | ConvertFrom-Json
        if ($record.pid -ne $daemonPid -or $record.address -notmatch '^127\.0\.0\.1:[1-9][0-9]{0,4}$') {
            return $null
        }
        return $record
    } catch {
        return $null
    }
}

function Invoke-FerroskyGet($record, $path) {
    $request = [System.Net.HttpWebRequest]::Create("http://$($record.address)/api/v1$path")
    $request.Proxy = $null
    $request.AllowAutoRedirect = $false
    $request.Timeout = 2000
    $request.Headers['Authorization'] = "Bearer $($record.token)"
    $response = $request.GetResponse()
    try {
        $reader = New-Object System.IO.StreamReader($response.GetResponseStream())
        return $reader.ReadToEnd() | ConvertFrom-Json
    } finally {
        $response.Close()
    }
}

# Describe running work, or $null when the daemon is idle. An unreadable status counts as
# active so the user is still asked.
function Get-FerroskyActivity($record) {
    try {
        $work = @()
        $jobs = Invoke-FerroskyGet $record '/jobs?state=running&limit=20'
        foreach ($job in $jobs.items) {
            if ($job.kind -eq 'sequence.run') { $work += 'a sequence' }
            elseif ($job.kind -like '*capture*' -or $job.kind -like '*liveView*') { $work += 'a capture' }
            else { $work += "a $($job.kind) job" }
        }
        $guider = Invoke-FerroskyGet $record '/guider/state'
        if (@('looping', 'selected', 'calibrating', 'guiding', 'lostLock', 'reacquiring') -contains $guider.state) {
            $work += 'guiding'
        }
        if ($work.Count -eq 0) { return $null }
        return (($work | Select-Object -Unique) -join ', ')
    } catch {
        return 'work whose status could not be read'
    }
}

$icon = New-Object System.Windows.Forms.NotifyIcon
$icon.Icon = [System.Drawing.Icon]::ExtractAssociatedIcon($gui)
if ($null -eq $icon.Icon) { $icon.Icon = [System.Drawing.SystemIcons]::Information }
$icon.Text = 'Ferrosky running'
$menu = New-Object System.Windows.Forms.ContextMenuStrip
$open = $menu.Items.Add('Open Ferrosky')
$open.add_Click({ Start-Process -FilePath $gui })
$icon.add_DoubleClick({ Start-Process -FilePath $gui })
$stop = $menu.Items.Add('Stop Ferrosky')
$stop.add_Click({
    $record = Read-FerroskyEndpoint
    if ($null -eq $record) { return }
    $activity = Get-FerroskyActivity $record
    if ($null -ne $activity) {
        $answer = [System.Windows.Forms.MessageBox]::Show(
            "Ferrosky is running $activity. Stopping now aborts it. Stop Ferrosky?",
            'Stop Ferrosky',
            [System.Windows.Forms.MessageBoxButtons]::YesNo,
            [System.Windows.Forms.MessageBoxIcon]::Warning,
            [System.Windows.Forms.MessageBoxDefaultButton]::Button2)
        if ($answer -ne [System.Windows.Forms.DialogResult]::Yes) { return }
    }
    try {
        $request = [System.Net.HttpWebRequest]::Create("http://$($record.address)/api/v1/system/shutdown")
        $request.Proxy = $null
        $request.AllowAutoRedirect = $false
        $request.Method = 'POST'
        $request.ContentLength = 0
        $request.Timeout = 2000
        $request.Headers['Authorization'] = "Bearer $($record.token)"
        $request.GetResponse().Close()
    } catch {}
})
$icon.ContextMenuStrip = $menu
$icon.Visible = $true
$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 1000
$timer.add_Tick({
    $daemon = Get-Process -Id $daemonPid -ErrorAction SilentlyContinue
    if ($daemon.ProcessName -ne 'ferroskyd' -or $null -eq (Read-FerroskyEndpoint)) {
        [System.Windows.Forms.Application]::Exit()
    }
})
$timer.Start()
try {
    [System.Windows.Forms.Application]::Run()
} finally {
    $timer.Dispose()
    $icon.Dispose()
    $menu.Dispose()
}
