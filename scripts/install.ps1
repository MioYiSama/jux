Param(
    [switch]$AddToPath
)

$ErrorActionPreference = "Stop"

function Assert-SafeAssetName {
    param(
        [string]$Name,
        [string]$Target
    )
    if ([string]::IsNullOrEmpty($Name) -or
        $Name -match '[/\\]' -or
        $Name.Contains('..') -or
        $Name.StartsWith('.') -or
        $Name.StartsWith('-') -or
        [System.IO.Path]::GetFileName($Name) -ne $Name) {
        throw "Invalid release asset name: $Name"
    }
    $pattern = '^jux-[0-9A-Za-z][0-9A-Za-z0-9._+-]*-' + [regex]::Escape($Target) + '\.zip$'
    if ($Name -cnotmatch $pattern) {
        throw "Invalid release asset name: $Name"
    }
}

function Assert-PathWithinDirectory {
    param(
        [string]$Path,
        [string]$Directory
    )
    $trimChars = [char[]]@(
        [System.IO.Path]::DirectorySeparatorChar,
        [System.IO.Path]::AltDirectorySeparatorChar
    )
    $root = [System.IO.Path]::GetFullPath($Directory).TrimEnd($trimChars) + [System.IO.Path]::DirectorySeparatorChar
    $full = [System.IO.Path]::GetFullPath($Path)
    if (-not $full.StartsWith($root, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing to write outside temporary directory: $Path"
    }
}

$version = if ($env:JUX_VERSION) { $env:JUX_VERSION } else { "latest" }
$installDir = if ($env:JUX_INSTALL_DIR) { $env:JUX_INSTALL_DIR } else { Join-Path $HOME ".local\bin" }
$baseUrl = if ($env:JUX_DOWNLOAD_BASE_URL) { $env:JUX_DOWNLOAD_BASE_URL } else { "https://github.com/MioYiSama/jux/releases" }
$baseUrl = $baseUrl.TrimEnd('/')

$rawArch = $env:PROCESSOR_ARCHITECTURE
if ($env:PROCESSOR_ARCHITEW6432) {
    $rawArch = $env:PROCESSOR_ARCHITEW6432
}
if (-not $rawArch) {
    throw "PROCESSOR_ARCHITECTURE is not set"
}
switch -Regex ($rawArch) {
    '^(AMD64|x86_64|X64)$' { $target = "x86_64-pc-windows-msvc" }
    '^(ARM64|aarch64)$' { $target = "aarch64-pc-windows-msvc" }
    default { throw "Unsupported Windows architecture: $rawArch" }
}

$tagVersion = $null
$asset = $null
if ($version -eq "latest") {
    $releaseUrl = "$baseUrl/latest/download"
} else {
    $tagVersion = $version -replace '^v', ''
    if ($tagVersion -notmatch '^[0-9A-Za-z][0-9A-Za-z0-9.+-]*$') {
        throw "Invalid JUX_VERSION: $version"
    }
    $releaseUrl = "$baseUrl/download/v$tagVersion"
    $asset = "jux-$tagVersion-$target.zip"
}

$tempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("jux-install-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $tempDir -Force | Out-Null
try {
    if (-not $asset) {
        $sumsPath = Join-Path $tempDir "SHA256SUMS.txt"
        Invoke-WebRequest -UseBasicParsing -Uri "${releaseUrl}/SHA256SUMS.txt" -OutFile $sumsPath
        foreach ($line in Get-Content -LiteralPath $sumsPath) {
            $trimmed = $line.Trim()
            if (-not $trimmed -or $trimmed.StartsWith("#")) {
                continue
            }
            $parts = @($trimmed -split '\s+', 2)
            if ($parts.Count -lt 2) {
                continue
            }
            $name = $parts[1].Trim() -replace '^\*', ''
            if ($name -match ('^jux-.+-' + [regex]::Escape($target) + '\.zip$')) {
                $asset = $name
                break
            }
        }
        if (-not $asset) {
            throw "Could not find a jux archive for $target in SHA256SUMS.txt"
        }
    }

    Assert-SafeAssetName -Name $asset -Target $target
    $archivePath = Join-Path $tempDir $asset
    $checksumPath = Join-Path $tempDir ($asset + ".sha256")
    Assert-PathWithinDirectory -Path $archivePath -Directory $tempDir
    Assert-PathWithinDirectory -Path $checksumPath -Directory $tempDir
    Invoke-WebRequest -UseBasicParsing -Uri "${releaseUrl}/${asset}" -OutFile $archivePath
    Invoke-WebRequest -UseBasicParsing -Uri "${releaseUrl}/${asset}.sha256" -OutFile $checksumPath

    $checksumLine = (Get-Content -LiteralPath $checksumPath -Raw).Trim()
    if (-not $checksumLine) {
        throw "Invalid checksum file for $asset"
    }
    $checksumParts = @($checksumLine -split '\s+', 2)
    $expected = $checksumParts[0].Trim().ToLowerInvariant()
    if ($expected -notmatch '^[0-9a-f]{64}$') {
        throw "Invalid checksum file for $asset"
    }
    $actual = (Get-FileHash -Algorithm SHA256 -Path $archivePath).Hash.ToLowerInvariant()
    if ($actual -ne $expected) {
        throw "Checksum mismatch for ${asset}: expected $expected, got $actual"
    }

    $extractDir = Join-Path $tempDir "extract"
    Expand-Archive -LiteralPath $archivePath -DestinationPath $extractDir -Force
    $binaryPath = Join-Path $extractDir "jux.exe"
    if (-not (Test-Path -LiteralPath $binaryPath -PathType Leaf)) {
        throw "Archive $asset does not contain jux.exe"
    }

    if (-not (Test-Path -LiteralPath $installDir)) {
        New-Item -ItemType Directory -Path $installDir -Force | Out-Null
    }
    $destination = Join-Path $installDir "jux.exe"
    $staging = Join-Path $installDir (".jux-" + [Guid]::NewGuid().ToString("N") + ".exe")
    try {
        Copy-Item -LiteralPath $binaryPath -Destination $staging -Force
        if (Test-Path -LiteralPath $destination) {
            [System.IO.File]::Replace($staging, $destination, $null)
        } else {
            [System.IO.File]::Move($staging, $destination)
        }
    } finally {
        if (Test-Path -LiteralPath $staging) {
            Remove-Item -LiteralPath $staging -Force -ErrorAction SilentlyContinue
        }
    }

    Write-Host "Installed jux to $destination"

    $addToPath = $AddToPath.IsPresent
    if (-not $addToPath -and $env:JUX_ADD_TO_PATH) {
        $addToPath = $env:JUX_ADD_TO_PATH -match '^(1|true|yes)$'
    }
    if ($addToPath) {
        $normalizedInstall = $installDir.TrimEnd('\')
        $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
        $entries = @()
        if ($userPath) {
            $entries = @($userPath -split ';')
        }
        $present = $false
        foreach ($entry in $entries) {
            if ($entry -and $entry.TrimEnd('\').Equals($normalizedInstall, [System.StringComparison]::OrdinalIgnoreCase)) {
                $present = $true
                break
            }
        }
        if ($present) {
            Write-Host "$installDir is already on the user PATH."
        } else {
            $newUserPath = if ($userPath) { $userPath.TrimEnd(';') + ';' + $normalizedInstall } else { $normalizedInstall }
            [Environment]::SetEnvironmentVariable("Path", $newUserPath, "User")
            Write-Host "Added $installDir to the user PATH. Restart your terminal for it to take effect."
        }
    } else {
        Write-Host "Add $installDir to your PATH to invoke jux from any terminal."
        Write-Host 'Re-run with -AddToPath (or set $env:JUX_ADD_TO_PATH=1) to add it automatically.'
    }
    Write-Host 'Optional: run "jux jdk setup-proxies" to configure JDK proxy integration.'
} finally {
    if (Test-Path -LiteralPath $tempDir) {
        Remove-Item -LiteralPath $tempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
