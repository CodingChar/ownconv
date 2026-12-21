# Crea dist\onwc-<versión>-windows-x86_64.zip con onwc.exe, onwc-gui.exe, LICENSE, README e instalador por usuario.
# NOTA: este script no se ha podido ejecutar en una máquina Windows durante el desarrollo.
$ErrorActionPreference = "Stop"
Set-Location (Split-Path -Parent $PSScriptRoot)
$ver = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"').Matches[0].Groups[1].Value
$name = "onwc-$ver-windows-x86_64"
cargo build --locked --release -p onwc-cli -p onwc-gui
if ($LASTEXITCODE -ne 0) { throw "Falló la compilación de OwnConv" }
$out = "dist\$name"
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory -Force $out | Out-Null
Copy-Item target\release\onwc.exe, target\release\onwc-gui.exe, LICENSE, README.md $out
@'
# Instala OwnConv para el usuario actual (sin permisos de administrador).
$ErrorActionPreference = "Stop"
$dest = Join-Path $env:LOCALAPPDATA "OwnConv"
New-Item -ItemType Directory -Force $dest | Out-Null
Copy-Item "$PSScriptRoot\onwc.exe", "$PSScriptRoot\onwc-gui.exe" $dest -Force
& "$dest\onwc.exe" shell install
$path = [Environment]::GetEnvironmentVariable("Path", "User")
if ($path -notlike "*$dest*") { [Environment]::SetEnvironmentVariable("Path", "$path;$dest", "User") }
Write-Host "Instalado en $dest. Abra una terminal nueva para usar el comando onwc."
'@ | Set-Content -Encoding UTF8 "$out\instalar.ps1"
@'
$dest = Join-Path $env:LOCALAPPDATA "OwnConv"
if (Test-Path "$dest\onwc.exe") { & "$dest\onwc.exe" shell uninstall }
Remove-Item -Recurse -Force $dest -ErrorAction SilentlyContinue
Write-Host "OwnConv desinstalado."
'@ | Set-Content -Encoding UTF8 "$out\desinstalar.ps1"
Compress-Archive -Force -Path $out -DestinationPath "dist\$name.zip"
Write-Host "dist\$name.zip"
