$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $root
$cargo = Get-Command cargo -ErrorAction SilentlyContinue
if (-not $cargo) {
    $localCargo = Join-Path $root ".cargo\bin\cargo.exe"
    if (Test-Path $localCargo) {
        $env:RUSTUP_HOME = Join-Path $root ".rustup"
        $env:CARGO_HOME = Join-Path $root ".cargo"
        $cargo = $localCargo
    } else {
        Write-Error "未找到 cargo，请先安装 Rust (https://rustup.rs) 与 Visual Studio Build Tools。"
        exit 1
    }
}
& $cargo build --release --manifest-path (Join-Path $root "native\Cargo.toml")
New-Item -ItemType Directory -Force -Path (Join-Path $root "dist") | Out-Null
Copy-Item (Join-Path $root "native\target\release\snapflow.exe") (Join-Path $root "dist\SnapFlow.exe") -Force
Write-Host "[SnapFlow] 构建完成：dist\SnapFlow.exe" -ForegroundColor Green