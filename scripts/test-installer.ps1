# Installs, updates and uninstalls uncoil with its real installer and checks each step. For a throwaway
# Windows machine (GitHub Actions): it stops, replaces and removes uncoil, so it refuses to run where uncoil
# is already installed. Needs administrator rights.
#
#   powershell -ExecutionPolicy Bypass -File scripts\test-installer.ps1 -Setup path\to\setup.exe
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = 'Stop'

$bin = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'uncoil'
$key = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\uncoil'
$built = Join-Path $PSScriptRoot '..\target\release'

if ((Test-Path -LiteralPath $bin) -or (Get-ScheduledTask -TaskName 'uncoil*' -ErrorAction SilentlyContinue)) {
    throw 'uncoil is already installed on this PC; this test would remove it'
}

function Assert([bool]$Ok, [string]$What) {
    if (-not $Ok) {
        Get-Content -LiteralPath (Join-Path $bin 'install.log') -ErrorAction SilentlyContinue | Write-Host
        throw "FAILED: $What"
    }
    Write-Host "ok: $What"
}

function Wait-Until([scriptblock]$Condition) {
    foreach ($i in 1..40) {
        if (& $Condition) { return $true }
        Start-Sleep -Milliseconds 500
    }
    return $false
}

function Install {
    $p = Start-Process -FilePath $Setup -ArgumentList '/S' -Wait -PassThru
    Assert ($p.ExitCode -eq 0) "installer exit code is 0 (was $($p.ExitCode))"
}

function Get-Engine { Get-Process uncoild -ErrorAction SilentlyContinue }

function Assert-Installed {
    foreach ($f in 'uncoil-app.exe', 'uncoild.exe', 'uncoil.exe', 'uninstall.exe') {
        Assert (Test-Path -LiteralPath (Join-Path $bin $f)) "$f is installed"
    }
    foreach ($f in 'uncoild.exe', 'uncoil.exe') {
        $same = (Get-FileHash (Join-Path $bin $f)).Hash -eq (Get-FileHash (Join-Path $built $f)).Hash
        Assert $same "$f is the one that was built"
    }
    $task = Get-ScheduledTask -TaskName 'uncoil'
    Assert ($task.Actions[0].Execute -eq (Join-Path $bin 'uncoild.exe')) 'the logon task runs the installed engine'
    Assert ($task.Principal.RunLevel -eq 'Limited') 'the engine is set to run unelevated'
    Assert (($task.Principal.UserId -split '\\')[-1] -eq $env:USERNAME) "the task is for $env:USERNAME (is $($task.Principal.UserId))"
    Assert (Wait-Until { Get-Engine }) 'the engine is running'
}

Write-Host '--- first install'
Install
Assert-Installed
$first = (Get-Engine).Id

Write-Host '--- update over it, with the OpenRGB task turned off'
$action = New-ScheduledTaskAction -Execute (Join-Path $bin 'uncoild.exe') -Argument '--openrgb-once'
Register-ScheduledTask -TaskName 'uncoil-openrgb' -Action $action -RunLevel Highest -User $env:USERNAME | Out-Null
Disable-ScheduledTask -TaskName 'uncoil-openrgb' | Out-Null
Install
Assert-Installed
Assert ((Get-Engine).Id -ne $first) 'the engine was restarted'
Assert ((Get-ScheduledTask -TaskName 'uncoil-openrgb').State -eq 'Disabled') 'the OpenRGB task is still there and still off'

Write-Host '--- uninstall'
Start-Process -FilePath (Join-Path $bin 'uninstall.exe') -ArgumentList '/S' -Wait
# the uninstaller continues from a copy of itself in the temp folder
Assert (Wait-Until { -not (Test-Path -LiteralPath $bin) }) "$bin is gone"
Assert (-not (Get-Engine)) 'the engine is stopped'
Assert (-not (Get-ScheduledTask -TaskName 'uncoil*' -ErrorAction SilentlyContinue)) 'both tasks are gone'
Assert (-not (Test-Path -LiteralPath $key)) 'uncoil is gone from installed apps'
Write-Host 'all checks passed'
