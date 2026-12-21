# OwnConv (`onwc`)

Conversor local de documentos, audio, video y texto, escrito en Rust seguro
(`unsafe_code = "forbid"` en todo el código propio). Sin red ni servicios externos.

Copyright (C) 2026 CodingChar. Licencia GPL-3.0-or-later (ver `LICENSE`).
Cualquier copia o derivado debe conservar este aviso de autoría.

## Estado: fase 1 (texto, tablas y marcado)

Conversiones disponibles:

- CSV ↔ TSV
- CSV, TSV ↔ JSON (JSON → tabla solo si cada registro es una fila plana)
- CSV, TSV → tabla HTML, tabla Markdown
- TXT ↔ Markdown, TXT ↔ HTML, Markdown ↔ HTML
- Codificación (UTF-8, UTF-16, Windows-1252, ISO-8859-1, ASCII) y saltos de línea (LF/CRLF)
  en cualquier conversión de texto. Los caracteres que el destino no admite se informan.

Pendiente de la fase 1: tablas HTML/Markdown → CSV/TSV, RTF, ASCII↔UTF-8 con avisos por muestra.
Si el destino es HTML y se pide otra codificación distinta de UTF-8, el `<meta charset>` seguirá diciendo UTF-8.

## Uso

    onwc convert datos.csv --to json            # crea datos.json junto al original
    onwc convert *.csv --to tsv -o salida/ -j 2 # lote hacia una carpeta
    onwc convert viejo.txt --to txt --from-encoding windows-1252 --eol lf -o nuevo.txt
    cat a.md | onwc convert - --from md --to html -o -
    onwc formats                                # formatos conocidos
    onwc routes csv txt                         # ruta y pérdidas posibles

No sobrescribe archivos existentes salvo con `--force`; escribe en un temporal y
renombra al terminar. Los avisos de pérdida salen por stderr (`-q` los oculta).

## Estructura

- `onwc-core`: formatos, errores, registro y grafo de conversiones, tubería de ejecución.
- `onwc-codecs-text`: códecs de esta familia (`register_all`). Cada familia nueva es un crate nuevo.
- `onwc-cli`: el binario `onwc`.

Medido con 79 MiB de CSV: CSV→TSV en 0,4 s y CSV→JSON en 1 s, con unos 3,6 MiB de memoria
pico; binario de 1,4 MiB.

## Seguridad

Markdown → HTML muestra el HTML en bruto como texto y anula enlaces `javascript:`,
`vbscript:` y `data:`. HTML → Markdown/TXT no ejecuta nada: solo recorre etiquetas.
