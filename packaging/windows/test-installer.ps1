param(
    [Parameter(Mandatory = $true)][string]$SetupFile,
    [Parameter(Mandatory = $true)][string]$ExpectedVersion
)

$ErrorActionPreference = 'Stop'
$setup = (Resolve-Path $SetupFile).Path
$installDir = Join-Path $env:RUNNER_TEMP 'Novel Installer Test'
$registry = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
$rawOption = [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames
$originalUserPath = $registry.GetValue('Path', $null, $rawOption)
$originalProcessPath = $env:Path
$sentinel = '%USERPROFILE%\Novel unrelated path'
$testPath = if ($originalUserPath) { "$originalUserPath;$sentinel" } else { $sentinel }

function Install-Novel {
    $process = Start-Process -FilePath $setup -ArgumentList "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /CURRENTUSER /DIR=`"$installDir`"" -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw "Installer failed: $($process.ExitCode)" }
}

try {
    $registry.SetValue('Path', $testPath, [Microsoft.Win32.RegistryValueKind]::ExpandString)
    Install-Novel
    $exe = Join-Path $installDir 'novel.exe'
    $actual = & $exe --version
    if ($LASTEXITCODE -ne 0 -or $actual -ne "novel $ExpectedVersion") { throw "Installed version: $actual" }
    $userPath = $registry.GetValue('Path', '', $rawOption)
    if ($userPath -ne "$testPath;$installDir") { throw "Installer modified unrelated PATH entries: $userPath" }

    # Model a newly opened terminal and confirm the short command resolves.
    $env:Path = "$originalProcessPath;$installDir"
    $resolved = (Get-Command novel -CommandType Application).Source
    if ($resolved -ne $exe) { throw "novel resolved to $resolved" }
    & novel --version
    if ($LASTEXITCODE -ne 0) { throw 'novel failed via PATH' }

    # Re-running a newer/same installer upgrades in place without duplicating PATH.
    Install-Novel
    if ($registry.GetValue('Path', '', $rawOption) -ne $userPath) { throw 'Repeated installation duplicated PATH' }

    $uninstaller = Join-Path $installDir 'unins000.exe'
    $process = Start-Process $uninstaller -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw "Uninstall failed: $($process.ExitCode)" }
    if ($registry.GetValue('Path', '', $rawOption) -ne $testPath) { throw 'Uninstall did not preserve unrelated PATH entries' }
    if (Test-Path $exe) { throw 'Executable remained after uninstall' }

    # A PATH entry added by the user before installation belongs to the user.
    $registry.SetValue('Path', "$testPath;$installDir", [Microsoft.Win32.RegistryValueKind]::ExpandString)
    Install-Novel
    $process = Start-Process (Join-Path $installDir 'unins000.exe') -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw 'Second uninstall failed' }
    if ($registry.GetValue('Path', '', $rawOption) -ne "$testPath;$installDir") { throw 'Uninstall removed a pre-existing PATH entry' }
    Write-Host 'Install, PATH resolution, repeated install, uninstall and pre-existing PATH verified.'
}
finally {
    $env:Path = $originalProcessPath
    if ($null -eq $originalUserPath) {
        $registry.DeleteValue('Path', $false)
    } else {
        $registry.SetValue('Path', $originalUserPath, [Microsoft.Win32.RegistryValueKind]::ExpandString)
    }
    $registry.Dispose()
}
