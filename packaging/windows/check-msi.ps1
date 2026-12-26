<#
.SYNOPSIS
  Install the PCBcraft MSI silently, check what it installed, reinstall it and remove it:
  once for the current user and once for everyone.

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
$Log = Join-Path ([IO.Path]::GetTempPath()) 'pcbcraft-msi.log'

function Invoke-Msi([string] $Action, [string[]] $Scope, [string] $What) {
  $p = Start-Process msiexec.exe -ArgumentList (@($Action, "`"$Msi`"", '/qn', '/norestart', '/l*v', "`"$Log`"") + $Scope) -Wait -PassThru
  if ($p.ExitCode -ne 0) {
    Get-Content $Log -Tail 60 | Write-Output
    throw "$What failed with exit code $($p.ExitCode)"
  }
  Write-Output "ok $What"
}
function Get-PathEntry($Copy) {
  @([Environment]::GetEnvironmentVariable('Path', $Copy.Path) -split ';' | Where-Object { $_.TrimEnd('\') -eq $Copy.Dir })
}
function Assert-Installed($Copy) {
  $Dir = $Copy.Dir
  foreach ($f in 'pcbcraft.exe', 'pcbcraft-cli.exe', 'LICENSE-MIT', 'LICENSE-APACHE', 'ATTRIBUTION.md', 'THIRD-PARTY-LICENSES.txt', 'BUILD.txt') {
    if (-not (Test-Path (Join-Path $Dir $f))) { throw "the MSI did not install $f" }
  }
  if (-not (Test-Path $Copy.Shortcut)) { throw 'the MSI made no Start menu shortcut' }
  $n = (Get-PathEntry $Copy).Count
  if ($n -ne 1) { throw "$Dir is on the $($Copy.Path) PATH $n times, expected once" }
  $reported = "$(& (Join-Path $Dir 'pcbcraft-cli.exe') --version)".Trim()
  if ($reported -ne "pcbcraft-cli $Version") { throw "the installed CLI printed '$reported', not 'pcbcraft-cli $Version'" }
}

# A silent install is for the current user; ALLUSERS=1 is for everyone.
$User = @{
  Name = 'only for me'; Scope = @(); Path = 'User'
  Dir = Join-Path $env:LOCALAPPDATA 'Programs\PCBcraft'
  Shortcut = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\PCBcraft.lnk'
}
$Machine = @{
  Name = 'everyone'; Scope = @('ALLUSERS=1'); Path = 'Machine'
  Dir = Join-Path $env:ProgramFiles 'PCBcraft'
  Shortcut = Join-Path $env:ProgramData 'Microsoft\Windows\Start Menu\Programs\PCBcraft.lnk'
}
foreach ($p in $User.Dir, $Machine.Dir, 'HKCU:\Software\PCBcraft', 'HKLM:\Software\PCBcraft') {
  if (Test-Path $p) { throw "$p already exists: run this on a clean machine" }
}

foreach ($pair in @(@($User, $Machine), @($Machine, $User))) {
  $copy, $other = $pair
  Invoke-Msi '/i' $copy.Scope "install, $($copy.Name)"
  Assert-Installed $copy
  Remove-Item (Join-Path $copy.Dir 'pcbcraft-cli.exe')
  Invoke-Msi '/famus' $copy.Scope "reinstall, $($copy.Name)"
  Assert-Installed $copy
  Invoke-Msi '/x' $copy.Scope "uninstall, $($copy.Name)"
  if (Test-Path $copy.Dir) { throw "uninstalling left $($copy.Dir) behind: $((Get-ChildItem $copy.Dir).Name -join ', ')" }
  if (Test-Path $copy.Shortcut) { throw 'uninstalling left the Start menu shortcut' }
  if ((Get-PathEntry $copy).Count -ne 0) { throw "uninstalling left $($copy.Dir) on the PATH" }
  if ((Test-Path $other.Dir) -or (Test-Path $other.Shortcut)) { throw "installing for $($copy.Name) also wrote the other scope's files" }
}
Write-Output 'ok nothing left behind'
