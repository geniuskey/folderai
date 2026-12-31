# Fails if an exe needs a Visual C++ runtime DLL. Windows does not come with
# them: on a PC where no other program brought them, the exe does not start.
# Build machines have them, so only looking at the imports shows it.
param([Parameter(Mandatory)][string]$Exe)
$ErrorActionPreference = 'Stop'
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
# A newer Visual Studio installation may lack the C++ toolchain.
$dumpbin = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -find 'VC\Tools\MSVC\**\bin\Hostx64\x64\dumpbin.exe' | Select-Object -Last 1
if (-not $dumpbin) { throw 'dumpbin.exe was not found.' }
$dlls = & $dumpbin /nologo /dependents $Exe | ForEach-Object { if ($_ -match '^\s+(\S+\.dll)\s*$') { $Matches[1] } }
if ($LASTEXITCODE -or -not $dlls) { throw "The DLLs of $Exe could not be read." }
$dlls | Sort-Object
$missing = $dlls | Where-Object { $_ -match '^(msvc[pr]|vcruntime|vccorlib|concrt|vcomp|vcamp|mfc|ucrtbased)' }
if ($missing) { throw "Not part of Windows: $($missing -join ', ')" }
