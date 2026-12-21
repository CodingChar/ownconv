#!/usr/bin/env bash
# Crea un paquete de Linux autocontenido: dist/onwc-<versión>-linux-<arquitectura>.tar.gz
# Uso: scripts/package.sh
set -euo pipefail
cd "$(dirname "$0")/.."
ver=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
[ -n "$ver" ] || ver=$(cargo metadata --no-deps --format-version 1 | sed -n 's/.*"name":"onwc-cli","version":"\([^"]*\)".*/\1/p')
arch=$(uname -m)
name="onwc-${ver:-0}-linux-$arch"
cargo build --locked --release -p onwc-cli -p onwc-gui
out="dist/$name"
rm -rf "dist/$name"
mkdir -p "$out"
cp target/release/onwc target/release/onwc-gui "$out/"
cp LICENSE README.md "$out/"
cp packaging/onwc-gui.desktop "$out/"
cat > "$out/install.sh" <<'EOF'
#!/bin/sh
# Instala OwnConv para el usuario actual (sin permisos de administrador).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bin="$HOME/.local/bin"
apps="$HOME/.local/share/applications"
mkdir -p "$bin" "$apps"
cp "$here/onwc" "$here/onwc-gui" "$bin/"
cp "$here/onwc-gui.desktop" "$apps/"
"$bin/onwc" shell install || echo "No se pudo añadir el menú contextual; puede intentarlo luego con: onwc shell install --all"
echo "Instalado en $bin (asegúrese de que esté en su PATH)."
EOF
cat > "$out/uninstall.sh" <<'EOF'
#!/bin/sh
set -eu
bin="$HOME/.local/bin"
"$bin/onwc" shell uninstall || true
rm -f "$bin/onwc" "$bin/onwc-gui" "$HOME/.local/share/applications/onwc-gui.desktop"
echo "OwnConv desinstalado."
EOF
chmod +x "$out/install.sh" "$out/uninstall.sh"
tar -C dist -czf "dist/$name.tar.gz" "$name"
echo "dist/$name.tar.gz ($(du -h "dist/$name.tar.gz" | cut -f1))"
