<#
.SYNOPSIS
  Install the PCBcraft MSI silently, check what it installed, reinstall it and remove it.

.DESCRIPTION
  Changes the machine it runs on and needs an administrator: made for the packaging job's runner.
  It refuses to start where PCBcraft is already installed. The expected version comes from the
  MSI's file name.

.EXAMPLE
  pwsh packaging/windows/check-msi.ps1 -Msi dist/preview/pcbcraft-0.3.0-windows-x64.msi
#>
param([Parameter(Mandatory)][string] $Msi)
$ErrorActionPreference = 'Stop'
$Msi = (Resolve-Path $Msi).Path
if ((Split-Path -Leaf $Msi) -notmatch '^pcbcraft-(.+)-windows-x64\.msi$') { throw "Unexpected MSI name: $Msi" }
$Version = $Matches[1]
$Dir = Join-Path $env:ProgramFiles 'PCBcraft'
$Shortcut = Join-Path $env:ProgramData 'Microsoft\Windows\Start Menu\Programs\PCBcraft.lnk'
$Log = Join-Path ([IO.Path]::GetTempPath()) 'pcbcraft-msi.log'
if ((Test-Path $Dir) -or (Test-Path 'HKLM:\Software\PCBcraft')) { throw 'PCBcraft is already installed: run this on a clean machine' }

function Invoke-Msi([string] $Action, [string] $What) {
  $p = Start-Process msiexec.exe -ArgumentList $Action, "`"$Msi`"", '/qn', '/norestart', '/l*v', "`"$Log`"" -Wait -PassThru
  if ($p.ExitCode -ne 0) {
    Get-Content $Log -Tail 60 | Write-Output
    throw "$What failed with exit code $($p.ExitCode)"
  }
  Write-Output "ok $What"
}
function Get-PathEntry { @([Environment]::GetEnvironmentVariable('Path', 'Machine') -split ';' | Where-Object { $_.TrimEnd('\') -eq $Dir }) }
function Assert-Installed {
  foreach ($f in 'pcbcraft.exe', 'pcbcraft-cli.exe', 'LICENSE-MIT', 'LICENSE-APACHE', 'ATTRIBUTION.md', 'THIRD-PARTY-LICENSES.txt', 'BUILD.txt') {
    if (-not (Test-Path (Join-Path $Dir $f))) { throw "the MSI did not install $f" }
  }
  if (-not (Test-Path $Shortcut)) { throw 'the MSI made no Start menu shortcut' }
  if ((Get-PathEntry).Count -ne 1) { throw "$Dir is on the system PATH $((Get-PathEntry).Count) times, expected once" }
  $reported = "$(& (Join-Path $Dir 'pcbcraft-cli.exe') --version)".Trim()
  if ($reported -ne "pcbcraft-cli $Version") { throw "the installed CLI printed '$reported', not 'pcbcraft-cli $Version'" }
}

Invoke-Msi '/i' 'install'
Assert-Installed
Remove-Item (Join-Path $Dir 'pcbcraft-cli.exe')
Invoke-Msi '/famus' 'reinstall'
Assert-Installed
Invoke-Msi '/x' 'uninstall'
if (Test-Path $Dir) { throw "uninstalling left $Dir behind: $((Get-ChildItem $Dir).Name -join ', ')" }
if (Test-Path $Shortcut) { throw 'uninstalling left the Start menu shortcut' }
if ((Get-PathEntry).Count -ne 0) { throw "uninstalling left $Dir on the system PATH" }
Write-Output 'ok nothing left behind'
