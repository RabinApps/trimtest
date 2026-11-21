# Install a prebuilt trimtest binary from GitHub Releases (Windows, x86_64 and arm64).
#   irm https://raw.githubusercontent.com/RabinApps/trimtest/main/install.ps1 | iex
# Environment:
#   TRIMTEST_VERSION      a release tag such as v0.1.0 (default: the latest release)
#   TRIMTEST_INSTALL_DIR  where to put trimtest.exe (default: %LOCALAPPDATA%\trimtest\bin)
#   TRIMTEST_BASE_URL     override the download location, an https URL or a file: URL (used by the tests)
$ErrorActionPreference = 'Stop'

function Say([string]$Message) { Write-Host "trimtest-install: $Message" }

# Wrapped in a function so a failure `throw`s instead of closing the terminal when run through `iex`.
function Install-Trimtest {
    $repo = 'RabinApps/trimtest'

    $arch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
    switch ($arch) {
        'X64'   { $target = 'x86_64-pc-windows-msvc' }
        'Arm64' { $target = 'aarch64-pc-windows-msvc' }
        default { throw "no prebuilt binary for Windows/$arch (try: cargo install --git https://github.com/$repo trimtest)" }
    }

    if ($env:TRIMTEST_BASE_URL) { $base = $env:TRIMTEST_BASE_URL.TrimEnd('/') }
    elseif ($env:TRIMTEST_VERSION) { $base = "https://github.com/$repo/releases/download/$($env:TRIMTEST_VERSION)" }
    else { $base = "https://github.com/$repo/releases/latest/download" }

    $name = "trimtest-$target"
    $dir = if ($env:TRIMTEST_INSTALL_DIR) { $env:TRIMTEST_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'trimtest\bin' }
    $tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("trimtest-install-" + [System.Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $tmp | Out-Null

    try {
        function Get-Asset([string]$File) {
            $dest = Join-Path $tmp $File
            if ($base -like 'file:*') {
                Copy-Item -LiteralPath (Join-Path ([Uri]$base).LocalPath $File) -Destination $dest
            } else {
                Invoke-WebRequest -UseBasicParsing -Uri "$base/$File" -OutFile $dest
            }
            return $dest
        }

        Say "downloading $name.zip from $base"
        try {
            $zip = Get-Asset "$name.zip"
            $sumFile = Get-Asset "$name.zip.sha256"
        } catch {
            throw "could not download $base/$name.zip or its checksum: $($_.Exception.Message)"
        }

        $want = ((Get-Content -LiteralPath $sumFile -Raw).Trim() -split '\s+')[0].ToLowerInvariant()
        $got = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
        if (-not $want -or $want -ne $got) { throw "checksum mismatch (expected $want, got $got); not installing" }

        Expand-Archive -LiteralPath $zip -DestinationPath $tmp -Force
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
        $exe = Join-Path $dir 'trimtest.exe'
        $staged = "$exe.new"
        Copy-Item -LiteralPath (Join-Path $tmp "$name\trimtest.exe") -Destination $staged -Force
        Move-Item -LiteralPath $staged -Destination $exe -Force
        Say "installed $(& $exe --version) to $exe"

        # Put the directory on the user's PATH for new terminals, and on this session's PATH now.
        $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
        $entries = if ($userPath) { $userPath -split ';' } else { @() }
        if ($entries -notcontains $dir) {
            [Environment]::SetEnvironmentVariable('Path', (($entries + $dir) | Where-Object { $_ }) -join ';', 'User')
            Say "added $dir to your PATH (open a new terminal to pick it up)"
        }
        if (($env:Path -split ';') -notcontains $dir) { $env:Path = "$dir;$env:Path" }
    } finally {
        Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }
}

Install-Trimtest
