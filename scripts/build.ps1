param(
    [string]$Package = "",
    [switch]$Release,
    [switch]$Verify,
    [switch]$Check,
    [switch]$Test,
    [switch]$Clippy,
    [switch]$Offline,
    [string]$Vcvars = $env:VXE_VCVARS
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot

# Locate vcvars64.bat: explicit -Vcvars / VXE_VCVARS, else Visual Studio via vswhere.
# When none is found we still try plain cargo (rustc usually finds MSVC on its own).
if (-not $Vcvars) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path -LiteralPath $vswhere) {
        $install = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null | Select-Object -First 1
        if ($install) {
            $candidate = Join-Path $install "VC\Auxiliary\Build\vcvars64.bat"
            if (Test-Path -LiteralPath $candidate) { $Vcvars = $candidate }
        }
    }
}

$cargoArgs = @()
if ($Clippy) {
    $cargoArgs += "clippy"
} elseif ($Test) {
    $cargoArgs += "test"
} elseif ($Check) {
    $cargoArgs += "check"
} else {
    $cargoArgs += "build"
}
if ($Offline) {
    $cargoArgs += "--offline"
}
if ($Package) {
    $cargoArgs += @("-p", $Package)
}
if ($Verify) {
    $cargoArgs += @("--profile", "verify")
} elseif ($Release) {
    $cargoArgs += "--release"
}

$prefix = "cd /d `"$root`" && "
if ($Vcvars -and (Test-Path -LiteralPath $Vcvars)) {
    $prefix += "call `"$Vcvars`" >nul && "
}
$line = $prefix + "cargo " + ($cargoArgs -join " ")
Write-Host ">> $line"
cmd.exe /d /s /c $line
exit $LASTEXITCODE
