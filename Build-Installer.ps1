[CmdletBinding()]
param([string] $IsccPath)

$ErrorActionPreference = 'Stop'
if (-not $IsccPath) {
    $candidates = @(
        (Join-Path $PSScriptRoot 'build-tools\inno\ISCC.exe'),
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'),
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe')
    )
    $IsccPath = $candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
        Select-Object -First 1
}
if (-not $IsccPath) { throw 'Install Inno Setup 6 or supply -IsccPath.' }

$manifest = Join-Path $PSScriptRoot 'Cargo.toml'
$version = (Select-String -LiteralPath $manifest -Pattern '^version = "(\d+\.\d+\.\d+)"$').Matches[0].Groups[1].Value
cargo build --locked --release --manifest-path $manifest
if ($LASTEXITCODE -ne 0) { throw 'Rust build failed.' }

& $IsccPath "/DAppVersion=$version" (Join-Path $PSScriptRoot 'installer\mouse-reconnect.iss')
if ($LASTEXITCODE -ne 0) { throw 'Installer build failed.' }
Get-Item -LiteralPath (Join-Path $PSScriptRoot "dist\mouse-reconnect-$version-windows-x64-setup.exe")
