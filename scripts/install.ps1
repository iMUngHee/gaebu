# Build gaebu in release mode and install it into ~/.local/bin.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$bin = if ($env:GAEBU_BIN_DIR) { $env:GAEBU_BIN_DIR } else { Join-Path $HOME '.local\bin' }
cargo build --release --locked --manifest-path (Join-Path $root 'Cargo.toml')
# 'Stop' does not cover a program's exit code, and an old build may still be there.
if ($LASTEXITCODE -ne 0) { throw "cargo build failed (exit $LASTEXITCODE)" }
New-Item -ItemType Directory -Force -Path $bin | Out-Null
$exe = Join-Path $bin 'gaebu.exe'
$new = "$exe.new-$PID"
$old = "$exe.old-$PID"
# Windows does not overwrite a running program but lets it be renamed, and live
# sessions run `gaebu mcp` from this file.
try {
    Copy-Item (Join-Path $root 'target\release\gaebu.exe') $new
    if (Test-Path -LiteralPath $exe) { Move-Item -LiteralPath $exe -Destination $old -Force }
    Move-Item -LiteralPath $new -Destination $exe
} finally {
    # Here and not in a catch, which Ctrl+C skips.
    if (-not (Test-Path -LiteralPath $exe) -and (Test-Path -LiteralPath $old)) {
        Move-Item -LiteralPath $old -Destination $exe
    }
    Remove-Item -LiteralPath $new -Force -ErrorAction SilentlyContinue
}
# A copy that a session still runs stays until a later install. An interrupted
# install may have left the only good one, so none goes before the new one is in.
Get-ChildItem -LiteralPath $bin -Filter 'gaebu.exe.old-*' |
    Remove-Item -Force -ErrorAction SilentlyContinue
Write-Output "installed $exe"
& $exe --version
