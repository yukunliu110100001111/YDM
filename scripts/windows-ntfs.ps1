# Run from a Windows checkout with Rust and Python 3 installed.
# All application data, downloads and temporary files use a fresh NTFS folder.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (-not $IsWindows) { throw 'This check requires Windows and NTFS.' }
$drive = [IO.DriveInfo]::new([IO.Path]::GetPathRoot([IO.Path]::GetTempPath()))
if ($drive.DriveFormat -ne 'NTFS') { throw 'Select an NTFS volume for TEMP.' }
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    cargo build --locked -p ydm-cli -p testserver
    if ($LASTEXITCODE -ne 0) { throw 'CLI build failed.' }
    $metadata = cargo metadata --locked --format-version 1 --no-deps | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Cannot locate Cargo target directory.' }
    $bin = Join-Path $metadata.target_directory 'debug'
    python -I -B (Join-Path $PSScriptRoot 'cli-file-identity.py') $bin
    if ($LASTEXITCODE -ne 0) { throw 'NTFS resume check failed.' }
} finally {
    Pop-Location
}
