[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$ErrorActionPreference = 'Stop'
function Read-BatteryClass($Class) {
    try { Get-CimInstance -Namespace 'root\wmi' -ClassName $Class -ErrorAction Stop }
    catch { }
}
$status = Read-BatteryClass 'BatteryStatus' | Where-Object Active | Select-Object -First 1
$match = { -not $status -or $_.InstanceName -eq $status.InstanceName }
$static = Read-BatteryClass 'BatteryStaticData' | Where-Object $match | Select-Object -First 1
$full = Read-BatteryClass 'BatteryFullChargedCapacity' | Where-Object $match | Select-Object -First 1
$cycles = Read-BatteryClass 'BatteryCycleCount' | Where-Object $match | Select-Object -First 1
$temp = Read-BatteryClass 'BatteryTemperature' | Where-Object $match | Select-Object -First 1
$batteries = @(Get-CimInstance -ClassName Win32_Battery -ErrorAction SilentlyContinue)
$battery = if ($batteries.Count -eq 1) { $batteries[0] }
$batteryReport = if ($battery) { $battery | Select-Object EstimatedChargeRemaining, EstimatedRunTime, Status }
$statusReport = if ($status) { $status | Select-Object RemainingCapacity, PowerOnline, DischargeRate, ChargeRate }
[ordered]@{
    battery = $batteryReport
    status = $statusReport
    design = $static.DesignedCapacity
    full = $full.FullChargedCapacity
    cycles = $cycles.CycleCount
    temperature = $temp.Temperature
} | ConvertTo-Json -Depth 3 -Compress
