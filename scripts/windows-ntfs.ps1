# No arguments: build from a checkout for CI. On a test machine:
# .\windows-ntfs.ps1 -YdmPath .\ydm.exe -ServerPath .\testserver.exe -IncludeVault
[CmdletBinding()]
param(
    [string] $YdmPath,
    [string] $ServerPath,
    [string] $PythonPath = 'python.exe',
    [switch] $IncludeVault
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    throw 'This check requires Windows and NTFS.'
}
if ([bool]$YdmPath -xor [bool]$ServerPath) {
    throw 'Pass both -YdmPath and -ServerPath, or neither.'
}
if (-not $YdmPath) {
    Push-Location (Split-Path -Parent $PSScriptRoot)
    try {
        cargo build --locked -p ydm-cli -p testserver
        if ($LASTEXITCODE -ne 0) { throw 'CLI build failed.' }
        $metadata = cargo metadata --locked --format-version 1 --no-deps | ConvertFrom-Json
        if ($LASTEXITCODE -ne 0) { throw 'Cannot locate Cargo target directory.' }
        $bin = Join-Path $metadata.target_directory 'debug'
        $YdmPath = Join-Path $bin 'ydm.exe'
        $ServerPath = Join-Path $bin 'testserver.exe'
    } finally {
        Pop-Location
    }
}
$cli = (Resolve-Path -LiteralPath $YdmPath).ProviderPath
$server = (Resolve-Path -LiteralPath $ServerPath).ProviderPath
foreach ($file in @($cli, $server)) {
    Write-Output ("{0} SHA-256 {1}" -f [IO.Path]::GetFileName($file), (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash)
}
& $PythonPath -I -B (Join-Path $PSScriptRoot 'cli-file-identity.py') --ydm $cli --server $server
if ($LASTEXITCODE -ne 0) { throw 'NTFS resume check failed.' }
if ($IncludeVault) {
    & $PythonPath -I -B (Join-Path $PSScriptRoot 'vault-smoke.py') --ydm $cli --server $server --windows-local
    if ($LASTEXITCODE -ne 0) { throw 'Windows Credential Manager check failed.' }
}
