$ErrorActionPreference = 'Stop'
$architecture = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
if ($architecture -notin 'X64', 'Arm64') { throw 'Marteko needs 64-bit Windows.' }
if ($architecture -eq 'Arm64') { Write-Host 'Using the x64 build through Windows x64 emulation.' }

$installDir = if ($env:MARTEKO_INSTALL_DIR) { $env:MARTEKO_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Marteko' }
if (![IO.Path]::IsPathRooted($installDir)) { throw 'Use an absolute MARTEKO_INSTALL_DIR.' }
$installDir = [IO.Path]::GetFullPath($installDir)
$parent = Split-Path -Parent $installDir
New-Item -ItemType Directory -Force $parent | Out-Null
$parent = (Resolve-Path -LiteralPath $parent).Path
$stage = Join-Path $parent ('.marteko-install-' + [guid]::NewGuid())
New-Item -ItemType Directory $stage | Out-Null
$previous = Join-Path $stage 'previous'

try {
    $asset = 'marteko-windows-x64.zip'
    $release = 'https://github.com/aspirebrian-lab/marteko/releases/latest/download'
    foreach ($file in $asset, "$asset.sha256") {
        if ($env:MARTEKO_RELEASE_DIR) {
            Copy-Item -LiteralPath (Join-Path $env:MARTEKO_RELEASE_DIR $file) -Destination $stage
        } else {
            Invoke-WebRequest -UseBasicParsing "$release/$file" -OutFile (Join-Path $stage $file)
        }
    }
    $archive = Join-Path $stage $asset
    $expected = (Get-Content -LiteralPath "$archive.sha256" -Raw).Trim()
    $sha256 = [Security.Cryptography.SHA256]::Create()
    $stream = [IO.File]::OpenRead($archive)
    try {
        $actual = [BitConverter]::ToString($sha256.ComputeHash($stream)).Replace('-', '')
    } finally {
        $stream.Dispose()
        $sha256.Dispose()
    }
    if ($actual -ne $expected) {
        throw 'The Marteko download failed its SHA-256 check.'
    }
    $bundle = Join-Path $stage 'bundle'
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [IO.Compression.ZipFile]::ExtractToDirectory($archive, $bundle)
    if (!(Test-Path -LiteralPath "$bundle/sdk/marteko/Cargo.toml" -PathType Leaf)) { throw 'The Marteko SDK is missing from the download.' }
    & "$bundle/bin/marteko.exe" --version
    if ($LASTEXITCODE) { throw 'The downloaded Marteko binary cannot run.' }

    $cargoDir = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
    $cargoBin = Join-Path $cargoDir 'bin'
    $env:Path = "$cargoBin;$env:Path"
    $cargoReady = $false
    if (Get-Command cargo -ErrorAction SilentlyContinue) {
        & cargo --version 2>$null
        $cargoReady = $LASTEXITCODE -eq 0
    }
    if (!$cargoReady) {
        Write-Host 'Installing the Rust toolchain for Marteko...'
        $rustup = Join-Path $stage 'rustup-init.exe'
        Invoke-WebRequest -UseBasicParsing 'https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-gnu/rustup-init.exe' -OutFile $rustup
        & $rustup -y --default-host x86_64-pc-windows-gnu --profile minimal --default-toolchain stable --no-modify-path
        if ($LASTEXITCODE) { throw 'Rust installation failed.' }
    }
    if (Get-Command rustup -ErrorAction SilentlyContinue) {
        & rustup target add wasm32-unknown-unknown
        if ($LASTEXITCODE) { throw 'Could not install the Rust WebAssembly target.' }
    } else {
        $wasmLib = & rustc --print target-libdir --target wasm32-unknown-unknown
        if ($LASTEXITCODE -or !(Test-Path -LiteralPath $wasmLib -PathType Container)) {
            throw 'Your Rust installation needs the wasm32-unknown-unknown standard library.'
        }
    }

    if (Test-Path -LiteralPath $installDir) {
        $existing = Get-Item -LiteralPath $installDir
        if (($existing.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
            !(Test-Path -LiteralPath "$installDir/bin/marteko.exe" -PathType Leaf) -or
            !(Test-Path -LiteralPath "$installDir/sdk/marteko/Cargo.toml" -PathType Leaf)) {
            throw "The folder $installDir already exists and is not a Marteko installation."
        }
        Move-Item -LiteralPath $installDir -Destination $previous
    }
    try {
        Move-Item -LiteralPath $bundle -Destination $installDir
    } catch {
        if (Test-Path -LiteralPath $previous) { Move-Item -LiteralPath $previous -Destination $installDir }
        throw
    }

    $bin = Join-Path $installDir 'bin'
    if ($env:MARTEKO_NO_PATH -ne '1') {
        $userPath = [Environment]::GetEnvironmentVariable('Path', 'User') -split ';'
        $entries = @($bin, $cargoBin) + @($userPath | Where-Object { $_ -and $_ -notin $bin, $cargoBin })
        [Environment]::SetEnvironmentVariable('Path', ($entries -join ';'), 'User')
    }
    $env:Path = "$bin;$env:Path"
    Write-Host "Installed in $bin. Run: marteko new my-app"
} finally {
    $resolved = (Resolve-Path -LiteralPath $stage).Path
    if ((Test-Path -LiteralPath $previous) -and !(Test-Path -LiteralPath $installDir)) {
        Write-Warning "Previous installation is saved in $previous"
    } elseif ($resolved -eq $stage -and (Split-Path -Parent $resolved) -eq $parent) {
        Remove-Item -LiteralPath $resolved -Recurse -Force
    }
}
