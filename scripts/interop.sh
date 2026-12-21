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
for f in pptx odp; do
  "$ONWC" convert -q "$T/doc.md" --to $f
  soffice --headless --convert-to pdf --outdir "$T/o_$f" "$T/doc.$f" >/dev/null 2>&1
  pdftotext -layout "$T/o_$f/doc.pdf" "$T/o_$f/doc.pdf.txt" 2>/dev/null
  check "LibreOffice abre $f (título)" "Título ñ" "$T/o_$f/doc.pdf.txt"
  check "LibreOffice abre $f (tabla)" "dos" "$T/o_$f/doc.pdf.txt"
done
for f in pptx odp; do
  # LibreOffice reescribe nuestra presentación y onwc debe poder leerla de vuelta.
  mkdir -p "$T/lo_$f"
  soffice --headless --convert-to $f --outdir "$T/lo_$f" "$T/doc.$f" >/dev/null 2>&1
  "$ONWC" convert -q "$T/lo_$f/doc.$f" --to md -o "$T/back_pres_$f.md"
  check "onwc lee $f reescrito por LibreOffice" "Título ñ" "$T/back_pres_$f.md"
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
if command -v ffmpeg >/dev/null; then
  ffmpeg -v error -y -f lavfi -i "sine=frequency=440:duration=2" -ac 2 -ar 44100 "$T/s.wav"
  ffmpeg -v error -y -i "$T/s.wav" "$T/s.mp3"
  ffmpeg -v error -y -i "$T/s.wav" -c:a alac "$T/s.m4a"
  for f in flac aiff; do
    "$ONWC" convert -q "$T/s.wav" --to $f
    ffmpeg -v error -y -i "$T/s.$f" "$T/from_$f.wav" 2>"$T/ff_$f.err"
    [ ! -s "$T/ff_$f.err" ] && echo "ok   ffmpeg lee $f de onwc sin errores" || { echo "FALLA ffmpeg se queja de $f"; fail=1; }
    cmp -s <(ffmpeg -v error -i "$T/from_$f.wav" -f s16le - | md5sum) <(ffmpeg -v error -i "$T/s.wav" -f s16le - | md5sum) \
      && echo "ok  $f idéntico muestra a muestra" || { echo "FALLA  $f difiere"; fail=1; }
  done
  "$ONWC" convert -q "$T/s.mp3" --to wav -o "$T/mp3.wav"
  "$ONWC" convert -q "$T/s.m4a" --to flac -o "$T/m4a.flac"
  ffmpeg -v error -y -f lavfi -i "testsrc=duration=1:size=64x48:rate=5" -i "$T/s.wav" -c:v mpeg4 -c:a aac -shortest "$T/v.mp4"
  ffmpeg -v error -y -i "$T/v.mp4" -c:v mpeg4 -c:a libmp3lame "$T/v.mkv"
  for src in v.mp4 v.mkv s.mp3 s.m4a; do
    cp "$T/$src" "$T/sinext_${src%.*}_${src#*.}"      # sin extensión: se detecta por firma
    "$ONWC" convert -q "$T/sinext_${src%.*}_${src#*.}" --from "${src#*.}" --to wav -o "$T/sig_$src.wav" 2>/dev/null
    "$ONWC" convert -q --force "$T/sinext_${src%.*}_${src#*.}" --to wav -o "$T/sig2_$src.wav" \
      && echo "ok   detecta $src por firma" || { echo "FALLA detección por firma de $src"; fail=1; }
  done
  for f in mp3.wav m4a.flac; do
    d=$(ffprobe -v error -show_entries format=duration -of csv=p=0 "$T/$f")
    case "$d" in 2.0*) echo "ok  duración de $f = $d";; *) echo "FALLA  duración de $f = $d"; fail=1;; esac
  done
fi
exit $fail
