# Windows PowerShell 5.1+ (64 bit). Default is read-only. Pin the manifest
# from the build machine and add -Apply only for a disposable test run.
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$ManifestSha256,
    [switch]$Apply
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$report = [ordered]@{
    schema = 1
    phase = 'preflight'
    apply = [bool]$Apply
    ok = $false
    checks = @()
}
$created = $false
$installed = $false

function Assert-Check([bool]$Pass, [string]$Name) {
    if (-not $Pass) { throw "Failed: $Name" }
    $report.checks += $Name
}

function File-Digest([string]$File) {
    $item = Get-Item -LiteralPath $File -Force
    if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Expected a regular file'
    }
    (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Check-Setup($Package, [string]$Expected) {
    Assert-Check ($Package.name -ceq $Expected) "fixed installer name $Expected"
    Assert-Check ($Package.installer_version -match '^\d+\.\d+\.\d+$') "version $Expected"
    Assert-Check ((File-Digest (Join-Path $PSScriptRoot $Expected)) -eq $Package.installer_sha256) "installer SHA256 $Expected"
    $names = @($Package.files.PSObject.Properties.Name)
    Assert-Check (($names -ccontains 'ydm-app.exe') -and ($names -ccontains 'ydm-native-host.exe')) "required binaries $Expected"
    foreach ($entry in $Package.files.PSObject.Properties) {
        if ($entry.Name -cnotin @('ydm-app.exe','ydm-native-host.exe','WebView2Loader.dll') -or
            $entry.Value -notmatch '^[a-f0-9]{64}$') { throw 'Invalid package inventory' }
    }
}

function Assert-Idle {
    $running = @(Get-Process -Name 'ydm-app','ydm-native-host','ydm' -ErrorAction SilentlyContinue)
    Assert-Check ($running.Count -eq 0) 'no existing YDM processes'
}

function Read-Production {
    # Never invoke or register a real host. Compare only registration metadata.
    $keys = @('Software\YDM\YDM Desktop',
        'Software\Microsoft\Windows\CurrentVersion\Uninstall\YDM Desktop')
    foreach ($brand in @('Google\Chrome','Microsoft\Edge','Chromium','Mozilla')) {
        $keys += "Software\$brand\NativeMessagingHosts\app.ydm.host"
    }
    $result = foreach ($name in $keys) {
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($name)
        if ($null -eq $key) { "$name absent"; continue }
        try {
            foreach ($valueName in $key.GetValueNames()) { "$name|$valueName|$($key.GetValue($valueName))" }
        } finally { $key.Close() }
    }
    $result -join '|'
}


function Assert-PlainDirectory([string]$Path) {
    $dir = Get-Item -LiteralPath $Path -Force
    if (-not $dir.PSIsContainer -or ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Expected a plain test directory'
    }
}

function Assert-Preserved {
    Assert-PlainDirectory $root
    Assert-PlainDirectory $installDir
    Assert-PlainDirectory $library
    foreach ($path in $sentinels.Keys) {
        Assert-Check ((File-Digest $path) -eq $sentinels[$path]) "preserved $([IO.Path]::GetFileName($path))"
    }
    Assert-Check ((Read-Production) -ceq $before) 'production installation and native host registrations unchanged'
}

function Invoke-Disposable([string]$File, [string]$Arguments, [string]$Digest) {
    Assert-Idle
    Assert-Preserved
    Assert-Check ((File-Digest $File) -eq $Digest) 'verified executable before launch'
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $File
    $start.Arguments = $Arguments
    $start.WorkingDirectory = $root
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['YDM_NSIS_ID'] = $identity
    $start.EnvironmentVariables['YDM_NSIS_PATH'] = $installDir
    $start.EnvironmentVariables['YDM_DATA_DIR'] = $library
    $process = [Diagnostics.Process]::Start($start)
    try {
        if (-not $process.WaitForExit(90000)) { throw 'NSIS timed out' }
        $report.exitCodes += $process.ExitCode
        Assert-Check ($process.ExitCode -eq 0) "zero NSIS exit code $($report.phase)"
    } finally { $process.Dispose() }
}

function Assert-Ownership {
    $record = Get-ItemProperty -LiteralPath $uninstallKey
    $location = (Get-Item -LiteralPath $productKey).GetValue('')
    Assert-Check (($record.DisplayName -ceq $product) -and ($record.Publisher -ceq $publisher) -and
        ($location -eq $installDir) -and ($record.InstallLocation.Trim('"') -eq $installDir) -and
        ($record.MainBinaryName -ceq 'ydm-app.exe') -and ($record.UninstallString.Trim('"') -eq $uninstaller)) 'test install ownership'
}

function Install-Test($Package, [string]$Stage) {
    $report.phase = $Stage
    $options = '/S /NS'
    if ($installed) {
        Assert-Ownership
        if ($Stage -eq 'upgrade') { $options += ' /UPDATE' }
    }
    # NSIS consumes /D= verbatim to end of the command, even for paths with spaces.
    Invoke-Disposable (Join-Path $PSScriptRoot $Package.name) "$options /D=$installDir" $Package.installer_sha256
    Assert-Ownership
    $script:uninstallerHash = File-Digest $uninstaller
    $script:installed = $true
    $version = (Get-ItemProperty -LiteralPath $uninstallKey).DisplayVersion
    Assert-Check ($version -ceq $Package.installer_version) "registered version $version"
    $observed = [ordered]@{}
    foreach ($entry in $Package.files.PSObject.Properties) {
        $observed[$entry.Name] = File-Digest (Join-Path $installDir $entry.Name)
        Assert-Check ($observed[$entry.Name] -eq $entry.Value) "installed SHA256 $($entry.Name)"
    }
    Assert-Preserved
    $report.stages += [ordered]@{action=$Stage; version=$version; installer_sha256=$Package.installer_sha256; files=$observed}
}

function Uninstall-Test {
    Assert-Ownership
    $script:installed = $false
    Invoke-Disposable $uninstaller '/S' $uninstallerHash
    # The original NSIS uninstaller can exit before its self-copy has finished.
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    while ((Test-Path -LiteralPath $uninstallKey) -or (Test-Path -LiteralPath $publisherKey) -or
           (Test-Path -LiteralPath $uninstaller)) {
        if ([DateTime]::UtcNow -gt $deadline) { throw 'Uninstall left test registry entries or uninstaller' }
        Start-Sleep -Milliseconds 200
    }
    foreach ($name in @('ydm-app.exe','ydm-native-host.exe','WebView2Loader.dll')) {
        Assert-Check (-not (Test-Path -LiteralPath (Join-Path $installDir $name))) "removed $name"
    }
    Assert-Preserved
    Assert-Idle
    $report.stages += [ordered]@{action='uninstall'; registry_removed=$true; files_removed=$true}
}

$report.stages = @()
$report.exitCodes = @()
$sentinels = @{}
try {
    $manifest = Join-Path $PSScriptRoot 'manifest.json'
    Assert-Check ((File-Digest $manifest) -eq $ManifestSha256) 'pinned manifest SHA256'
    $plan = Get-Content -LiteralPath $manifest -Encoding UTF8 -Raw | ConvertFrom-Json
    Assert-Check (($plan.schema -eq 1) -and ($plan.token -cmatch '^[0-9a-f]{16}$')) 'isolated test identity'
    Check-Setup $plan.current 'current.exe'
    if ($null -ne $plan.previous) {
        Check-Setup $plan.previous 'previous.exe'
        Assert-Check (($plan.mode -cin @('previous-version-upgrade','test-version-upgrade')) -and
            ([version]$plan.previous.installer_version -lt [version]$plan.current.installer_version) -and
            ($plan.previous.files.'ydm-app.exe' -ne $plan.current.files.'ydm-app.exe')) 'increasing installer versions and distinct binaries'
    } else {
        Assert-Check ($plan.mode -ceq 'repair') 'same-version repair only'
    }
    $report.manifest_sha256 = $ManifestSha256
    $report.mode = $plan.mode
    $report.source_version = $plan.source_version
    $report.prior_source_version = $plan.prior_source_version
    Assert-Check (([Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT) -and [Environment]::Is64BitProcess) 'Windows 64-bit PowerShell'
    Assert-Idle
    $token = $plan.token
    $product = "YDM Acceptance $token"
    $publisher = "YDM Tests $token"
    $identity = "app.ydm.acceptance.$token"
    $report.identity = $identity
    $publisherKey = "HKCU:\Software\$publisher"
    $productKey = "$publisherKey\$product"
    $uninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$product"
    $runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    $root = Join-Path ([IO.Path]::GetTempPath()) "YDM-NSIS-$token"
    $installDir = Join-Path $root 'app'
    $library = Join-Path $root 'data'
    $uninstaller = Join-Path $installDir 'uninstall.exe'
    Assert-Check (($root -match '^[A-Za-z]:\\') -and ($root.Length -lt 200) -and
        (-not (Test-Path -LiteralPath $root))) 'new local temporary path'
    Assert-Check ((-not (Test-Path -LiteralPath $publisherKey)) -and
        (-not (Test-Path -LiteralPath $uninstallKey)) -and
        ((-not (Test-Path -LiteralPath $runKey)) -or ((Get-Item -LiteralPath $runKey).GetValueNames() -notcontains $product))) 'test registration absent'
    $before = Read-Production
    if ($Apply) {
        $report.phase = 'prepare'
        New-Item -ItemType Directory -Path $root | Out-Null
        $created = $true
        New-Item -ItemType Directory -Path $installDir,$library | Out-Null
        foreach ($path in @("$installDir\ydm-acceptance-canary.bin", "$library\ydm.db", "$library\settings.json")) {
            [IO.File]::WriteAllText($path, [Guid]::NewGuid().ToString())
            $sentinels[$path] = File-Digest $path
        }
        if ($null -ne $plan.previous) {
            Install-Test $plan.previous 'install'
            Install-Test $plan.current 'upgrade'
        } else {
            Install-Test $plan.current 'install'
        }
        # A missing sidecar must really be restored, even at the same version.
        $sidecar = Join-Path $installDir 'ydm-native-host.exe'
        Assert-Check ((File-Digest $sidecar) -eq $plan.current.files.'ydm-native-host.exe') 'owned sidecar before repair'
        [IO.File]::Delete($sidecar)
        Install-Test $plan.current 'repair'
        $report.phase = 'uninstall'
        Uninstall-Test
        $report.phase = 'complete'
    }
    $report.ok = $true
} catch {
    $report.error = $_.Exception.Message
    $report.line = $_.InvocationInfo.ScriptLineNumber
} finally {
    if ($created) {
        try {
            if ($installed) { Uninstall-Test }
            Assert-Preserved
            foreach ($path in $sentinels.Keys) { [IO.File]::Delete($path) }
            foreach ($dir in @($library,$installDir,$root)) { [IO.Directory]::Delete($dir,$false) }
            $report.cleaned = $true
        } catch {
            $report.ok = $false
            $report.cleaned = $false
            $report.cleanup_error = $_.Exception.Message
        }
    }
}
$report | ConvertTo-Json -Compress -Depth 8
if (-not $report.ok) { exit 1 }
