# The setup program: installs, updates while the app runs, and uninstalls.
$ErrorActionPreference = 'Stop'
$setup = Resolve-Path RustyLobby-windows-x86_64-setup.exe
$dir = "$env:LOCALAPPDATA\Programs\Rusty Lobby"; $exe = "$dir\rusty-lobby.exe"
$link = [Environment]::GetFolderPath('Programs') + '\Rusty Lobby.lnk'
$desk = [Environment]::GetFolderPath('Desktop') + '\Rusty Lobby.lnk'
$data = "$env:APPDATA\rusty-lobby"
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$toast = 'HKCU:\Software\Classes\AppUserModelId\FantasticDave.RustyLobby'
function Open($file, $list) { $a = @{}; if ($list) { $a.ArgumentList = $list }; $p = Start-Process $file @a -PassThru; $null = $p.Handle; $p }
function Go($file, $list) { $p = Open $file $list; if (-not $p.WaitForExit(120000)) { throw "$file $list didn't finish" }; $p.ExitCode }
function Need($ok, $what) { if (-not $ok) { Get-Content setup.log -Tail 40 -ErrorAction Ignore; throw $what }; "ok: $what" }
function Copies { @(Get-Process rusty-lobby -ErrorAction Ignore).Count }
$quiet = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/LOG=setup.log'

Need ((Go $setup ($quiet + '/TASKS=desktop,autostart')) -eq 0) 'installs without asking'
Need ((Test-Path $exe) -and (Test-Path $link) -and (Test-Path $desk)) 'the app and its shortcuts are there'
$start = (Get-ItemProperty $run).'Rusty Lobby'
Need ($start -eq "`"$exe`" --background") 'it starts with Windows when asked to'
Need ((Get-ItemProperty $toast).DisplayName -eq 'Rusty Lobby') 'notifications have a name'
$entry = Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*' | Where-Object DisplayName -eq 'Rusty Lobby'
Need ($entry.DisplayVersion -eq $args[0]) "it's in the list of apps as version $($args[0])"

# As at sign-in: running, but without a window until it's opened.
$p = Open $exe '--background'; Start-Sleep 10; $p.Refresh()
"after starting quietly: ended $($p.HasExited), window '$($p.MainWindowTitle)'"
# The part that handles events has an invisible window without a title.
Need (-not $p.HasExited -and $p.MainWindowTitle -notlike '*Rusty Lobby*') 'starts quietly'
Need ((Go $exe @()) -eq 0) 'a second copy hands over'
Start-Sleep 3; $p.Refresh()
Need ($p.MainWindowTitle -like '*Rusty Lobby*') 'and the window opens'

Need ((Go $setup ($quiet + '/TASKS=')) -eq 0) 'updates while the app is running'
Need ((Copies) -eq 0 -and $p.ExitCode -eq 0) 'the old copy closed by itself'
Need ($null -eq (Get-ItemProperty $run).'Rusty Lobby') 'it no longer starts with Windows'
$q = Open $exe; Start-Sleep 8; $q.Refresh()
Need ($q.MainWindowTitle -like '*Rusty Lobby*') 'the updated app opens'

# What someone would have after using it.
New-Item -Force -ItemType Directory "$data\plugins\x" | Out-Null; Set-Content "$data\plugins\x\kept.json" '{}'
Set-Content "$data\mine.txt" 'not the app''s'
Need ((Go $exe @('--forget')) -ne 0 -and (Test-Path "$data\plugins\x")) "doesn't delete anything while it's running"
Need ((Go "$dir\unins000.exe" $quiet) -eq 0) 'uninstalls'
for ($i = 0; $i -lt 20 -and (Test-Path $exe); $i++) { Start-Sleep 1 }
Need (-not (Test-Path $exe) -and -not (Test-Path $link) -and -not (Test-Path $desk) -and -not (Test-Path $toast) -and (Copies) -eq 0) 'nothing of the app is left'
Need (Test-Path "$data\plugins\x\kept.json") "the person's own data stays unless they say otherwise"
Need ((Go (Resolve-Path target\release\rusty-lobby.exe) @('--forget')) -eq 0) 'deletes the data when told to'
Need (-not (Test-Path "$data\plugins") -and -not (Test-Path "$data\settings.json") -and (Test-Path "$data\mine.txt")) 'only its own files'
Remove-Item "$data\mine.txt"
