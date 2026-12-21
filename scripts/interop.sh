#!/usr/bin/env bash
# Prueba de interoperabilidad: los archivos que escribe onwc deben abrirse en
# LibreOffice, y los que escribe LibreOffice deben leerse con onwc.
# Uso: scripts/interop.sh   (requiere `soffice` y un `cargo build` previo)
set -euo pipefail
cd "$(dirname "$0")/.."
ONWC=target/debug/onwc
[ -x "$ONWC" ] || cargo build -q
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
cat > "$T/doc.md" <<'MD'
# Título ñ

Hola **negrita**, *cursiva* y `código` con [enlace](http://x.org/a).

- uno
- dos
  - sub a

3. tres
4. cuatro

| a | b |
| --- | --- |
| 1 | dos |

Fin € ¿qué?
MD
printf 'id,nombre,precio\n007,"Ana, ñ",12.5\n' > "$T/t.csv"
fail=0
check() { if grep -q "$2" "$3"; then echo "ok   $1"; else echo "FALLA $1 (falta «$2»)"; fail=1; fi; }
for f in docx odt rtf; do
  "$ONWC" convert -q "$T/doc.md" --to $f
  soffice --headless --convert-to txt:Text --outdir "$T/o_$f" "$T/doc.$f" >/dev/null 2>&1
  check "LibreOffice abre $f" "Título ñ" "$T/o_$f/doc.txt"
  check "LibreOffice lista $f" "3. tres" "$T/o_$f/doc.txt"
done
for f in xlsx ods; do
  "$ONWC" convert -q "$T/t.csv" --to $f
  soffice --headless --convert-to csv --outdir "$T/o_$f" "$T/t.$f" >/dev/null 2>&1
  check "LibreOffice abre $f" '007,"Ana, ñ",12.5' "$T/o_$f/t.csv"
done
for f in xls xlsx ods; do
  soffice --headless --convert-to $f --outdir "$T/lo" "$T/t.csv" >/dev/null 2>&1
  "$ONWC" convert -q "$T/lo/t.$f" --to csv -o "$T/back_$f.csv"
  check "onwc lee $f de LibreOffice" 'Ana, ñ' "$T/back_$f.csv"
done
for f in docx odt rtf; do
  # LibreOffice reescribe nuestro RTF; el nivel de título se pierde en su exportador RTF.
  soffice --headless --convert-to $f --outdir "$T/lo" "$T/doc.rtf" >/dev/null 2>&1
  "$ONWC" convert -q "$T/lo/doc.$f" --to md -o "$T/back_$f.md"
  want="# Título ñ"; [ "$f" = rtf ] && want="Título ñ"
  check "onwc lee $f de LibreOffice" "$want" "$T/back_$f.md"
done
if command -v pdftotext >/dev/null; then
  for f in md csv; do
    src="$T/doc.md"; [ $f = csv ] && src="$T/t.csv"
    "$ONWC" convert -q "$src" --to pdf -o "$T/$f.pdf"
    pdftotext -layout "$T/$f.pdf" "$T/$f.pdf.txt"
    want="Título ñ"; [ $f = csv ] && want="Ana, ñ"
    check "pdftotext lee el PDF de $f" "$want" "$T/$f.pdf.txt"
  done
fi
exit $fail
