# Installs the latest Recodeing release on Windows (PowerShell 5.1 / PowerShell 7+) with
# SHA-256 verification, full WSL2 Linux OS-sandboxed execution (Landlock + seccomp), and native
# Windows `recode.cmd` / `recodeing.cmd` launchers on your User PATH.
#
#   irm https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.ps1 | iex
#
# Optional environment variables:
#   $env:RECODE_VERSION        Release tag (e.g. "v1.11.0"). Default: latest GitHub Release.
#   $env:RECODE_INSTALL_DIR    Windows shim folder. Default: "$HOME\.local\bin"
#   $env:RECODE_WSL_DISTRO     Target WSL2 Linux distribution. Default: active default distro.
#   $env:RECODE_NO_MODIFY_PATH Set to "1" to leave your Windows User PATH unchanged.
#   $env:RECODE_DOWNLOAD_URL   Custom mirror base URL for air-gapped / enterprise testing.

$ErrorActionPreference = "Stop"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$Repo = if ($env:RECODE_REPO) { $env:RECODE_REPO } else { "New1Direction/Recodeing" }
$InstallDir = if ($env:RECODE_INSTALL_DIR) {
    $env:RECODE_INSTALL_DIR
} else {
    Join-Path $HOME ".local\bin"
}

function Fail([string]$Message) {
    Write-Error "recode install: $Message"
    exit 1
}

function Resolve-TargetTriple {
    $arch = $env:PROCESSOR_ARCHITECTURE
    if ($env:PROCESSOR_ARCHITEW6432) {
        $arch = $env:PROCESSOR_ARCHITEW6432
    }
    switch -Regex ($arch) {
        "^(ARM64|aarch64)$" { return "aarch64-unknown-linux-musl" }
        "^(AMD64|x86_64|EM64T)$" { return "x86_64-unknown-linux-musl" }
        default { Fail "Unsupported Windows architecture '$arch'. Supported: x64 (AMD64) and ARM64." }
    }
}

function Assert-WslReady {
    $wslCmd = Get-Command "wsl.exe" -ErrorAction SilentlyContinue
    if (-not $wslCmd) {
        Fail "WSL2 is required on Windows so Recodeing can enforce Linux kernel sandboxing (bwrap/Landlock). Run 'wsl --install -d Ubuntu' in an Administrator terminal, reboot once, and re-run this installer."
    }
    $wslArgs = @()
    if ($env:RECODE_WSL_DISTRO) {
        $wslArgs += @("-d", $env:RECODE_WSL_DISTRO)
    }
    if ($env:RECODE_WSL_DISTRO -and $env:RECODE_WSL_DISTRO -notmatch '^[A-Za-z0-9_. -]+$') {
        Fail "Use a WSL distribution name without shell metacharacters."
    }
    $kernel = & wsl.exe @wslArgs -- uname -r
    if ($LASTEXITCODE -ne 0 -or $kernel -notmatch 'WSL2|microsoft-standard') {
        Fail "This installer requires WSL2. Check your distribution with wsl --list --verbose."
    }
    $wslArgs += @("--", "uname", "-s")
    $probe = & wsl.exe @wslArgs 2>$null
    if ($LASTEXITCODE -ne 0 -or (-not $probe) -or ($probe.Trim() -ne "Linux")) {
        Fail "No active WSL2 Linux distribution responded. Run 'wsl --install -d Ubuntu' (or set `$env:RECODE_WSL_DISTRO), finish first-run Linux user setup, and re-run this installer."
    }
}

function Resolve-ReleaseTag {
    if ($env:RECODE_VERSION) {
        $v = $env:RECODE_VERSION.Trim()
        if ($v -notmatch '^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$') {
            Fail "Invalid RECODE_VERSION '$v' (expected tag like v1.11.0)"
        }
        return $v
    }
    $apiUrl = "https://api.github.com/repos/$Repo/releases/latest"
    try {
        $rel = Invoke-RestMethod -Uri $apiUrl -Headers @{ "User-Agent" = "recode-install-ps1" }
        if (-not $rel.tag_name) { Fail "GitHub API returned no tag_name from $apiUrl" }
        return [string]$rel.tag_name
    } catch {
        Fail "Could not query latest release from $apiUrl : $($_.Exception.Message)"
    }
}

Assert-WslReady
$Triple = Resolve-TargetTriple
$Tag = if ($env:RECODE_DOWNLOAD_URL) {
    if ($env:RECODE_VERSION) { $env:RECODE_VERSION } else { "latest" }
} else {
    Resolve-ReleaseTag
}

$BaseUrl = if ($env:RECODE_DOWNLOAD_URL) {
    $env:RECODE_DOWNLOAD_URL.TrimEnd("/")
} else {
    "https://github.com/$Repo/releases/download/$Tag"
}

$ArchiveName = "recode-$Triple.tar.gz"
$ShaName = "recode-$Triple.sha256"
$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("recode-install-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

try {
    $ArchivePath = Join-Path $TmpDir $ArchiveName
    $ShaPath = Join-Path $TmpDir $ShaName

    Write-Host "Downloading Recodeing $Tag ($Triple)..."
    Invoke-WebRequest -Uri "$BaseUrl/$ArchiveName" -OutFile $ArchivePath -UseBasicParsing
    Invoke-WebRequest -Uri "$BaseUrl/$ShaName" -OutFile $ShaPath -UseBasicParsing

    $ExpectedHash = ((Get-Content -Path $ShaPath -Raw).Trim() -split '\s+')[0].ToLowerInvariant()
    if ($ExpectedHash -notmatch '^[0-9a-f]{64}$') {
        Fail "Invalid SHA-256 checksum format in $ShaName"
    }
    $ActualHash = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($ActualHash -ne $ExpectedHash) {
        Fail "SHA-256 mismatch for $ArchiveName (expected $ExpectedHash, got $ActualHash)"
    }
    Write-Host "Verified SHA-256: $ActualHash"

    & tar.exe -xzf $ArchivePath -C $TmpDir
    if ($LASTEXITCODE -ne 0) {
        Fail "tar.exe failed extracting $ArchiveName"
    }
    $ExtractedBin = Join-Path $TmpDir "recode"
    if (-not (Test-Path $ExtractedBin)) {
        Fail "Extracted archive did not contain 'recode' binary"
    }

    $WslDistroArgs = @()
    if ($env:RECODE_WSL_DISTRO) {
        $WslDistroArgs += @("-d", $env:RECODE_WSL_DISTRO)
    }
    $WinPathForWsl = $ExtractedBin -replace '\\', '/'
    $WslSrc = (& wsl.exe @WslDistroArgs -- wslpath -u "$WinPathForWsl").Trim()
    if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($WslSrc)) {
        Fail "Could not map extracted binary path into WSL2"
    }

    & wsl.exe @WslDistroArgs -- sh -ceu 'mkdir -p "$HOME/.local/bin" && install -m 0755 "$1" "$HOME/.local/bin/recode"' sh "$WslSrc"
    if ($LASTEXITCODE -ne 0) {
        Fail "Failed installing verified binary into WSL2 ~/.local/bin/recode"
    }

    & wsl.exe @WslDistroArgs -- sh -ceu 'exec "$HOME/.local/bin/recode" --version'
    if ($LASTEXITCODE -ne 0) { Fail "The installed Linux binary failed its WSL2 startup check." }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    $DistroFlag = if ($env:RECODE_WSL_DISTRO) { "-d `"$($env:RECODE_WSL_DISTRO)`" " } else { "" }
    $ShimBody = @"
@echo off
setlocal
wsl.exe $DistroFlag--cd "%CD%" -- sh -c "exec \"`$HOME/.local/bin/recode\" \"`$@\"" recode %*
exit /b %ERRORLEVEL%
"@
    $RecodeCmd = Join-Path $InstallDir "recode.cmd"
    $RecodeingCmd = Join-Path $InstallDir "recodeing.cmd"
    Set-Content -Path $RecodeCmd -Value $ShimBody -Encoding Ascii
    Set-Content -Path $RecodeingCmd -Value $ShimBody -Encoding Ascii

    if ($env:RECODE_NO_MODIFY_PATH -ne "1") {
        $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
        $Entries = if ($UserPath) { $UserPath -split ';' | Where-Object { $_ -ne "" } } else { @() }
        $AlreadyPresent = $Entries | Where-Object { $_.TrimEnd('\') -ieq $InstallDir.TrimEnd('\') }
        if (-not $AlreadyPresent) {
            $Updated = if ($UserPath) { "$InstallDir;$UserPath" } else { $InstallDir }
            [Environment]::SetEnvironmentVariable("Path", $Updated, "User")
            Write-Host "Added $InstallDir to your Windows User PATH."
        }
        if (($env:Path -split ';') -notcontains $InstallDir) {
            $env:Path = "$InstallDir;$env:Path"
        }
    }

    $VerOut = & $RecodeCmd --version
    Write-Host ""
    Write-Host "Installed $VerOut"
    Write-Host "  Windows shim : $RecodeCmd"
    Write-Host "  WSL2 binary  : ~/.local/bin/recode (version check passed)"
    Write-Host ""
    Write-Host "Run 'recode' in any project folder or 'recode dashboard' to open Recodeing Studio."
} finally {
    Remove-Item -Recurse -Force -Path $TmpDir -ErrorAction SilentlyContinue
}
