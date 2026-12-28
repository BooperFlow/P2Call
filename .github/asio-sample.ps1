# Собирает учебный драйвер из официального ASIO SDK и записывает его в реестр. Карты с ASIO у машин
# GitHub нет, а этот драйвер грузится и работает так же, как настоящий: отдаёт тон и принимает звук.
$ErrorActionPreference = "Stop"
$work = Join-Path $env:RUNNER_TEMP "asio"
git init -q $work
git -C $work fetch -q --depth 1 https://github.com/audiosdk/asio 496a0765b8bb9c26f764f22f9a9712a937177db2
git -C $work checkout -q FETCH_HEAD
if ($LASTEXITCODE) { throw "SDK не скачался" }
$studio = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -property installationPath
Push-Location $work
@"
call "$studio\VC\Auxiliary\Build\vcvars64.bat" || exit /b 1
cl /nologo /LD /EHsc /w /DWIN32 /DNDEBUG /D_WINDOWS /D_CRT_SECURE_NO_DEPRECATE /Icommon /Idriver\asiosample ^
  driver\asiosample\asiosmpl.cpp driver\asiosample\wintimer.cpp common\combase.cpp common\dllentry.cpp common\register.cpp ^
  /Fe:ASIOSample.dll /link /EXPORT:DllGetClassObject,PRIVATE /EXPORT:DllCanUnloadNow,PRIVATE ^
  winmm.lib user32.lib ole32.lib advapi32.lib gdi32.lib || exit /b 1
"@ | Set-Content -Encoding ascii build.cmd
cmd /c build.cmd
if ($LASTEXITCODE) { throw "драйвер не собрался" }
Pop-Location
# Так записывают себя все драйверы ASIO.
$id = "{188135E1-D565-11d2-854F-00A0C99F5D19}"
New-Item -Force "HKLM:\SOFTWARE\ASIO\ASIO Sample Driver" | New-ItemProperty -Name CLSID -Value $id | Out-Null
$server = New-Item -Force "HKLM:\SOFTWARE\Classes\CLSID\$id\InprocServer32"
$server | Set-ItemProperty -Name "(default)" -Value (Join-Path $work "ASIOSample.dll")
$server | New-ItemProperty -Name ThreadingModel -Value Apartment | Out-Null
