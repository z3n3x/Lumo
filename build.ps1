param([switch]$Launch)
$ErrorActionPreference = 'Stop'

if ($env:OS -ne 'Windows_NT' -or -not [Environment]::Is64BitOperatingSystem) {
    throw 'Run this on 64-bit Windows with the MSVC x64 Rust toolchain.'
}

$destination = 'X:\fastbrowser'
if (-not (Test-Path -LiteralPath 'X:\' -PathType Container)) {
    throw 'X: is not available in this Windows session.'
}
if (Test-Path -LiteralPath $destination) {
    throw "The destination already exists: $destination. No files were overwritten."
}

$source = $PSScriptRoot
$target = 'x86_64-pc-windows-msvc'
$cargo = Get-Command cargo.exe -CommandType Application -ErrorAction Stop
Push-Location -LiteralPath $source
try {
    & $cargo.Source build --locked --release --target $target --target-dir target
    if ($LASTEXITCODE -ne 0) {
        throw "Cargo build failed (exit code $LASTEXITCODE). Nothing was deployed."
    }
} finally {
    Pop-Location
}
$binary = Join-Path $source "target\$target\release\gpu-browser.exe"
if (-not (Test-Path -LiteralPath $binary -PathType Leaf)) {
    throw 'Expected executable not found. Nothing was deployed.'
}

# Stage beside the final directory on the same drive. Directory.Move will
# refuse to replace a destination created during the build.
$stage = Join-Path 'X:\' ('fastbrowser-stage-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $stage | Out-Null
Copy-Item -LiteralPath $binary -Destination (Join-Path $stage 'Lumo.exe')
foreach ($name in @('LICENSE', 'README.md')) {
    Copy-Item -LiteralPath (Join-Path $source $name) -Destination $stage
}
[IO.Directory]::Move($stage, $destination)
$app = Join-Path $destination 'Lumo.exe'
Write-Host "Built and copied to $app"
if ($Launch) {
    Start-Process -FilePath $app -WorkingDirectory $destination
}
