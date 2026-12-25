# Ставит P2Call установщиком, запускает и удаляет — как это сделал бы человек.
# Аргумент — папка, в которой лежит *-setup.exe.
param([Parameter(Mandatory)][string]$Folder)
$ErrorActionPreference = 'Stop'

$setup = Get-ChildItem $Folder -Recurse -Filter '*-setup.exe' | Select-Object -First 1
if (!$setup) { throw "нет установщика в $Folder" }
$run = Start-Process $setup.FullName -ArgumentList '/S' -Wait -PassThru
if ($run.ExitCode) { throw "установщик завершился с кодом $($run.ExitCode)" }

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"').Matches[0].Groups[1].Value
$programs = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*'
$entry = Get-ItemProperty $programs | Where-Object DisplayName -eq 'P2Call'
if (!$entry) { throw 'P2Call нет в списке установленных программ' }
if ($entry.DisplayVersion -ne $version) { throw "версия $($entry.DisplayVersion) вместо $version" }

$home_ = $entry.InstallLocation.Trim('"')
$exe = Get-ChildItem $home_ -Filter '*.exe' | Where-Object Name -ne 'uninstall.exe'
$menu = Get-ChildItem "$env:APPDATA\Microsoft\Windows\Start Menu" -Recurse -Filter 'P2Call.lnk'
if (!$menu) { throw 'нет ярлыка в меню «Пуск»' }
"Установлено: $($exe.FullName), ярлык: $($menu.FullName)"

$app = Start-Process $exe.FullName -PassThru
$deadline = (Get-Date).AddSeconds(40)
do {
    Start-Sleep 1
    $app.Refresh()
    if ($app.HasExited) { throw "P2Call закрылся сам, код $($app.ExitCode)" }
} until ($app.MainWindowTitle -or (Get-Date) -gt $deadline)
if ($app.MainWindowTitle -ne 'P2Call') { throw 'окно P2Call не появилось' }
Start-Sleep 5
$app.Refresh()
if ($app.HasExited) { throw 'P2Call закрылся сразу после появления окна' }
"Окно: $($app.MainWindowTitle)"
Stop-Process $app
$app.WaitForExit()

Start-Process (Join-Path $home_ 'uninstall.exe') -ArgumentList '/S' -Wait
$deadline = (Get-Date).AddSeconds(30)
while ((Test-Path $exe.FullName) -and (Get-Date) -lt $deadline) { Start-Sleep 1 }
if (Test-Path $exe.FullName) { throw 'после удаления программа осталась на диске' }
'Удаляется чисто'
