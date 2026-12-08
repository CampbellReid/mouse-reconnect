[CmdletBinding()]
param([string] $IsccPath)

$ErrorActionPreference = 'Stop'
if (-not $IsccPath) {
    $candidates = @(
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe')
        (Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Inno Setup 6\ISCC.exe')
        (Join-Path $PSScriptRoot 'build-tools\inno\ISCC.exe')
    )
    $IsccPath = $candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
        Select-Object -First 1
}
if (-not $IsccPath) { throw 'Install Inno Setup 6 or supply -IsccPath.' }

cargo build --locked --release --manifest-path (Join-Path $PSScriptRoot 'Cargo.toml')
if ($LASTEXITCODE -ne 0) { throw 'Rust build failed.' }
& $IsccPath (Join-Path $PSScriptRoot 'installer\mouse-pair-watch.iss')
if ($LASTEXITCODE -ne 0) { throw 'Installer build failed.' }
Get-Item -LiteralPath (Join-Path $PSScriptRoot 'dist\mouse-pair-watch-2.0.0-windows-x64-setup.exe')
