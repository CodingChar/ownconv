# OwnConv (`onwc`)

Conversor local de documentos, hojas de cálculo, presentaciones, PDF, audio, imágenes, subtítulos y texto, escrito en Rust seguro
(`unsafe_code = "forbid"` en todo el código propio). Sin red ni servicios externos.

Copyright (C) 2026 CodingChar. Licencia GPL-3.0-or-later (ver `LICENSE`).
Cualquier copia o derivado debe conservar este aviso de autoría.

## Estado

Conversiones disponibles (todas locales, en Rust puro):

- Texto y tablas: CSV ↔ TSV, CSV/TSV ↔ JSON, CSV/TSV → tabla HTML o Markdown, tablas HTML/Markdown → CSV/TSV,
  TXT ↔ Markdown ↔ HTML, codificación (UTF-8, UTF-16, Windows-1252, ISO-8859-1, ASCII) y saltos de línea LF/CRLF.
- Documentos: DOCX, ODT y RTF ↔ TXT, Markdown, HTML y entre sí, sobre un modelo común
  (títulos, párrafos, listas anidadas, citas, código, tablas, enlaces, negrita, cursiva).
- DOC y PPT antiguos (solo lectura): texto, tablas y enlaces de DOC; texto de cada diapositiva de PPT.
- Presentaciones: PPTX y ODP ↔ TXT, Markdown, HTML, RTF, DOCX, ODT, DOC, PPT y entre sí; también a PDF.
  Al leer se conservan títulos, listas con niveles, tablas y notas del orador; se pierden imágenes, diseño y
  animaciones. Al escribir, cada título de nivel superior abre una diapositiva (diseño sencillo, 16:9). Las
  presentaciones generadas se verifican con LibreOffice; no se han podido probar con PowerPoint.
- Hojas de cálculo: XLSX, XLS (solo lectura), ODS ↔ CSV/TSV/HTML/JSON y entre sí; `--sheet` elige hoja,
  `--all-sheets` exporta una por archivo.
- PDF de salida: desde TXT, Markdown, HTML, RTF, DOCX, ODT, CSV, TSV, XLSX, XLS y ODS
  (maquetación propia, fuentes estándar, A4, numeración de página, enlaces).
- PDF de entrada (con texto): a TXT, Markdown, HTML, RTF, DOCX, ODT, y tablas a CSV/TSV/XLSX/ODS
  reconstruidas por posición del texto. Un PDF escaneado se rechaza con un mensaje claro: no hay OCR.
- Subtítulos: SRT, WebVTT y ASS/SSA entre sí y a TXT (se conservan negrita, cursiva y subrayado;
  se pierden posiciones, colores y efectos).
- Imágenes: PNG, JPEG, GIF, BMP, TIFF y WebP entre sí y hacia PDF (una imagen por página; los JPEG van
  sin recomprimir). JPEG y GIF avisan de sus pérdidas; WebP se escribe sin pérdida.
- Video: MP4, MOV, MKV y WebM → audio (WAV, FLAC, AIFF): se extrae la primera pista de audio.
- Audio: WAV, FLAC, AIFF, MP3, OGG Vorbis, AAC/M4A y ALAC se leen; WAV, FLAC y AIFF se escriben.
  Entre formatos sin pérdida el resultado es idéntico muestra a muestra (verificado contra ffmpeg).
  La salida se escribe en streaming (FLAC se codifica en paralelo por bloques). La entrada comprimida sí se
  lee entera en memoria (tope de 1 GiB). Medido con 10 min de estéreo 44,1 kHz: WAV→FLAC 6,6 s y 121 MB;
  MP3→FLAC 7,5 s y 27 MB; WAV→AIFF 0,7 s.

- Archivos comprimidos (todo en Rust, sin bibliotecas en C): contenedores **ZIP**, **7z** y **TAR**, y capas
  **gzip, bzip2, xz y zstd** (solas, como `notas.csv.gz`, o bajo TAR: `.tar.gz`, `.tgz`, `.tar.bz2`, `.tar.xz`,
  `.tar.zst`). Se pueden crear, listar, probar, extraer y convertir de un contenedor a otro. ZIP y 7z admiten
  contraseña (AES-256; en 7z también se cifran los nombres). Ver «Archivos comprimidos» más abajo.

Rendimiento medido (CSV de 1 millón de filas): CSV→XLSX 5,3 s con 35 MB de memoria; CSV→ODS 5,3 s con 28 MB;
CSV→TSV de 79 MB en 0,3 s con 7 MB. Leer XLSX grande sí carga la hoja en memoria (≈ 470 MB por millón de filas).

## Lo que no hace (todavía)

- **RAR**: se reconoce y se explica que no está soportado. El formato es propietario y la única implementación
  completa es en C++ con una licencia que prohíbe crear compresores, así que no entra en un proyecto libre en
  Rust puro. Extraiga con 7-Zip o WinRAR; no se puede crear RAR.
- Compresión: zstd solo ofrece un nivel (el codificador en Rust puro solo implementa «rápido»); ZIP y 7z
  necesitan un archivo en disco (guardan el índice al final), no una tubería; 7z se escribe sin modo sólido
  (un bloque por archivo: se empaqueta en flujo, pero muchos archivos pequeños comprimen algo peor que con 7-Zip);
  ZIP no admite enlaces duros ni cifrar con el método antiguo (ZipCrypto solo se lee).

- OCR de PDF escaneados: se rechazan con un mensaje claro. PDF → imagen tampoco, porque exige rasterizar páginas.
- Escribir MP3, AAC, OGG, Opus o WMA (no hay codificadores en Rust puro de calidad suficiente); Opus y WMA
  tampoco se pueden leer.
- Video: solo se extrae el audio. No se recodifica ni se cambia de contenedor.
- Las rutas que no existen se informan como tal (`onwc routes ORIGEN DESTINO`).

## Uso

    onwc convert datos.csv --to json            # crea datos.json junto al original
    onwc convert *.csv --to tsv -o salida/ -j 2 # lote hacia una carpeta
    onwc convert datos.csv --to pdf --opt 'csv.input_delimiter=;'
    onwc convert libro.xlsx --to csv --opt 'csv.delimiter=;' --opt csv.bom=yes
    onwc convert informe.docx --to pdf
    onwc convert libro.xlsx --to csv --all-sheets -o hojas/
    onwc convert viejo.txt --to txt --from-encoding windows-1252 --eol lf -o nuevo.txt
    cat a.md | onwc convert - --from md --to html -o -
    onwc formats                                # formatos conocidos
    onwc routes docx pdf                        # ruta y pérdidas posibles
    onwc shell install                          # «Extraer con OwnConv…» en el menú contextual
    onwc shell uninstall
    onwc-gui archivo.docx                       # interfaz gráfica, con archivos precargados

### Salidas de documentos y tablas

Si convierte un texto a su propio formato sin indicar una salida, se añade `-convertido` al nombre.
Por ejemplo, `onwc convert notas.txt --to txt --eol lf` escribe `notas-convertido.txt`.
La CLI y la interfaz gráfica detectan los destinos duplicados de un lote incluso con reemplazo activado.
La CLI rechaza el lote entero antes de empezar (código 2); la interfaz solo marca como fallidos los trabajos
que chocan entre sí o con una entrada, y convierte los demás.
Los archivos creados tienen los permisos habituales (según `umask`), no los de un archivo privado.
Un texto que empieza por «BM» no se confunde con un BMP: la firma se valida con la cabecera completa.
Cada archivo se publica por separado. Si falla un archivo del lote, las conversiones ya terminadas se conservan.

`--all-sheets` abre el libro una vez y escribe un CSV o TSV por hoja. Si indica `-o`, debe ser una
carpeta. La opción es incompatible con `-o -` y con `--sheet`.
Los separadores CSV de entrada y salida solo afectan a los extremos de la conversión. Un CSV intermedio
usa siempre comas y UTF-8 sin BOM. Si una fila más ancha necesita un nombre de columna que ya existe,
la conversión a JSON se detiene e indica la fila y la columna.
Consulte `onwc options` para ver las opciones de CSV, PDF e imágenes.

Los resultados intermedios de las rutas encadenadas y de la recodificación se guardan en un temporal
cuando superan 8 MiB por búfer. Algunos códecs aún cargan un documento, libro o imagen en memoria.

### Archivos comprimidos

    onwc pack proyecto/ -o proyecto.tar.zst        # el formato sale de la extensión de -o
    onwc pack fotos/ docs/ -o todo.zip -x '*.tmp' -x node_modules
    onwc pack datos/ -o datos.7z -l 9 --password   # pide la contraseña sin mostrarla (o --password-file)
    onwc pack log.txt -o log.txt.xz                # capa suelta: un solo archivo
    onwc pack informe.pdf -o informe.zip           # un archivo suelto también va en un contenedor
    onwc list todo.zip [--json]                    # sin extraer; marca las entradas peligrosas
    onwc test *.tar.gz                             # lee todo y comprueba la integridad, sin escribir
    onwc unpack todo.zip                           # crea ./todo/ junto al archivo
    onwc unpack a.7z -o destino/ --force
    onwc unpack todo.zip --only docs/ --only '*.pdf'  # solo esa carpeta y esos archivos
    onwc unpack todo.zip --file docs/informe.pdf   # un solo archivo, suelto: ./informe.pdf
    onwc convert paquete.tar.gz -o paquete.zip     # de contenedor a contenedor, en flujo
    onwc convert notas.csv.gz --to json            # atraviesa la capa: crea notas.json
    onwc convert datos.csv --to json --compress xz # crea datos.json.xz

El formato se reconoce por el contenido, no por la extensión. Los DOCX, XLSX, PPTX y ODF son ZIP por dentro
pero se tratan como documentos, no como archivos comprimidos.

**Seguridad al extraer** (probada con archivos hostiles): se rechazan rutas con `..`, absolutas, UNC o con
unidad (`C:`), y nada se escribe a través de un enlace simbólico ni fuera del destino; un enlace que apunta fuera hace
rechazar el archivo entero (error, sin extraer nada); se quitan setuid/setgid; hay topes de bytes totales (64 GiB), de entradas (1 000 000) y de
razón de compresión (10 000×, pasado 1 GiB) que se pueden bajar con `--max-size`, `--max-files` y
`--max-ratio`; un tamaño declarado que no coincide con los datos reales se trata como corrupción. En Windows
se renombran los nombres reservados (`CON`, `NUL`, `COM1`…), los caracteres prohibidos y los nombres que solo
se distinguen por mayúsculas. La contraseña nunca se acepta como argumento (quedaría en el historial).

`--only` acepta nombres tal como los muestra `onwc list` (una carpeta incluye su contenido) o patrones con `*`
y `?`. Las rutas se conservan dentro del destino; si la carpeta de destino ya existe, lo extraído se añade a ella
siempre que no haya que reemplazar nada (o con `--force`). Un nombre que no está en el archivo es un error y no
se extrae nada. `--file` extrae una sola entrada como archivo suelto, sin sus carpetas, en `-o` o junto al
archivo comprimido. Lo que no se pide se lee igualmente: los topes de seguridad cuentan todo el archivo, y una
entrada peligrosa hace rechazarlo entero aunque no se haya pedido.

La extracción se prepara en una carpeta temporal. Cuando el destino es nuevo, se publica con un único
cambio de nombre. Al fusionar con `--force`, se comprueban los conflictos primero y se conservan copias
de los archivos reemplazados para revertir los cambios si falla un movimiento o se cancela la operación.
Si el sistema impide también la reversión, se conserva el respaldo y se informa de su ubicación.
La fusión no es atómica ante un corte de energía o un cierre abrupto del proceso.

Al probar, extraer o convertir un TAR comprimido se valida el final de la capa de compresión.
Tras el bloque de fin del TAR se admiten hasta 16 MiB de relleno de ceros. Los TAR concatenados
con contenido después del bloque final se rechazan. `pack` rechaza una salida que coincida con
una entrada explícita, incluso con `--force`.

El formato de origen se detecta por el contenido (firmas y estructura interna) y, si no se reconoce, por la extensión:
un `.doc` que en realidad es DOCX se convierte bien. `--json` imprime un objeto por archivo para scripts.
Códigos de salida: 0 todo bien, 1 algún archivo falló, 2 uso incorrecto.

No sobrescribe archivos existentes salvo con `--force`; escribe en un temporal y
renombra al terminar. Los avisos de pérdida salen por stderr (`-q` los oculta).

## Interfaz gráfica

Arrastre archivos a la ventana, use «Añadir archivos…» o «Pegar» (también Ctrl+V con archivos copiados en el
explorador). Cada archivo tiene su propia casilla y su propio desplegable de formato, así que se puede convertir
solo una parte de la lista y cada uno a un formato distinto:

- Casilla o clic en el nombre para seleccionar; Ctrl + clic suma o quita, Mayús + clic marca un rango y
  Ctrl+A marca todo. «Aplicar a selección» cambia el formato de todos los marcados a la vez.
- «Convertir selección» procesa solo los marcados; «Convertir todo», la lista entera. Un archivo de formato
  desconocido aparece con «Elegir…»: se omite (y se avisa) hasta que se le elija un formato de compresión.
- «Guardar en» muestra dónde se guardarán los resultados. Con «Cambiar…» se elige una carpeta para toda la
  lista y con «Restablecer» se vuelve a guardar junto a cada original. En «Opciones…» se controla el reemplazo
  de archivos, la contraseña de los comprimidos, la codificación y los saltos de línea.
- El botón «…» de cada fila y el clic derecho abren el menú del archivo. Si está marcado, las acciones se
  aplican a la selección. Desde ahí se puede convertir, convertir a otro
  formato, abrir, **abrir la carpeta del original o del resultado** (el explorador deja el archivo seleccionado),
  copiar, cortar, pegar, copiar la ruta, renombrar, propiedades, quitar de la lista y eliminar del disco
  (con confirmación; es definitivo).
- Cada archivo muestra lo que pasó con su último intento, con el formato al que se intentó: «En cola», «Convirtiendo
  a DOCX…» (con indicador giratorio), «Convertido a DOCX: archivo.docx», avisos de pérdida en ámbar o «No se pudo
  convertir a DOCX: …» en rojo, con una sugerencia cuando se sabe (un PDF escaneado, o un archivo que ya existe).
  La fila lleva una franja de color y el intento se numera si se repite. Al cambiar el formato de un archivo, su
  resultado anterior se borra: el nuevo intento empieza limpio. Abajo hay una barra de avance durante la tanda y,
  al terminar, un resumen con el color del resultado. El total de conversiones incluye las que tienen avisos.
  «Reintentar fallidos» procesa solo los archivos con error de la última tanda.
- Un PDF escaneado (sin texto) falla con cualquier formato de salida, y la interfaz lo explica: hace falta OCR, que
  aún no existe.
- **Archivos comprimidos y carpetas** van en la misma lista. Un ZIP, 7z, TAR o TAR.GZ… ofrece «Extraer» (a una
  carpeta junto al archivo, o a la carpeta de salida elegida) y convertirse a otro contenedor; una carpeta
  (botón «Añadir carpeta…» o arrastrada) se comprime a ZIP, 7z, TAR.GZ, TAR.XZ, TAR.ZST, TAR.BZ2 o TAR; una
  capa suelta como `notas.csv.gz` se descomprime o se convierte lo de dentro.
- **Cualquier archivo suelto** se puede comprimir desde su fila: el desplegable tiene, después de sus
  conversiones, el grupo «Comprimir como» con los contenedores (`informe.zip`) y las capas GZ, XZ, ZST y BZ2
  (`informe.pdf.gz`). «Comprimir juntos…» (abajo, con varios marcados, o en el menú «…») crea **un solo**
  archivo comprimido con todo lo marcado, con el nombre y el formato que se elijan; «Aplicar a selección →
  ZIP», en cambio, crea un ZIP por elemento.
- **Ver contenido…** (menú «…» o doble clic en un archivo comprimido) lista lo que hay dentro sin extraer, con
  búsqueda. Se pueden marcar archivos y carpetas y pulsar «Extraer elegidos» (se conservan sus carpetas, dentro
  de la carpeta de extracción habitual) o el botón «Extraer» de una fila para sacar solo ese archivo, suelto,
  junto al comprimido (o en la carpeta de «Guardar en»). Si el archivo trae rutas peligrosas, se marcan en rojo
  y no se extrae nada. Para archivos protegidos, y para
  cifrar los ZIP y 7z que se creen, escriba la contraseña en «Opciones…» bajo «Archivos comprimidos». No se guarda en disco.
  «Cancelar» detiene también un archivo grande a medias, sin dejar restos.
- Copiar deja los archivos en el portapapeles del sistema para pegarlos en el explorador. Cortar los saca de la
  lista y los deja en el portapapeles, pero no mueve ni borra nada del disco. Renombrar nunca pisa un archivo
  existente.

## Menú contextual

`onwc shell install` actúa solo sobre el usuario actual, sin permisos de administrador. Añade dos entradas:
**«Extraer con OwnConv…»** en archivos (documentos y archivos comprimidos) y **«Comprimir con OwnConv…»** en
archivos y carpetas, que abre directamente el diálogo de nombre y formato (`onwc-gui --comprimir …`). En Linux se instalan para los gestores detectados (Dolphin, Nautilus, Caja, Nemo, Thunar; `--all`
para todos). En Windows escriben claves en `HKCU\Software\Classes` (`SystemFileAssociations` para cada
extensión, `*` para comprimir cualquier archivo y `Directory` para carpetas) mediante `reg.exe`; en Windows 11 aparecen en «Mostrar más opciones».
Las entradas abren `onwc-gui` con lo elegido ya cargado. El código de Windows solo está probado como
generación de texto; no se ha podido ejecutar en una máquina Windows.

## Instalación en Linux

`scripts/package.sh` genera `dist/onwc-<versión>-linux-<arquitectura>.tar.gz` con `onwc`, `onwc-gui`,
una entrada de escritorio y `install.sh` / `uninstall.sh` (instalan en `~/.local`, sin administrador).

## Instalación en Windows

`scripts/package.ps1` genera un `.zip` con los dos ejecutables y `instalar.ps1`, que copia todo a
`%LOCALAPPDATA%\OwnConv`, añade la carpeta al `PATH` del usuario y registra el menú contextual. Ni el script
ni el registro se han podido ejecutar en Windows durante el desarrollo (solo se prueba el texto que generan).

## Estructura

- `onwc-core`: formatos, errores, registro y grafo de conversiones, tubería de ejecución.
- `onwc-codecs-text`, `-office`, `-pdf`, `-subs`, `-audio`, `-image`: una familia de códecs por crate.
- `onwc-codecs-archive`: capas gz/bz2/xz/zst y contenedores TAR, ZIP y 7z; `onwc-core::archive` fija los
  contratos y la política de seguridad (rutas, límites, extractor a disco) que comparten todos.
- `onwc-engine`: registro completo, conversión de archivos (escritura atómica) e integración con el shell.
- `onwc-cli`: el binario `onwc`. `onwc-gui`: interfaz clásica (egui) con la lógica separada y probada.

## Verificación

    cargo fmt --all -- --check
    cargo clippy --locked --workspace --all-targets -- -D warnings
    cargo test --locked --workspace
    cargo build --locked -p onwc-cli
    ./scripts/interop.sh

En Linux, la CI instala las herramientas de referencia para archivos comprimidos y ejecuta
`scripts/interop.sh` con LibreOffice, Poppler y FFmpeg. El flujo de publicación exige que pase
la CI del mismo commit, incluidas las pruebas de Windows y la comprobación de dependencias.

## Seguridad

Markdown → HTML muestra el HTML en bruto como texto y anula enlaces `javascript:`,
`vbscript:` y `data:`. HTML → Markdown/TXT no ejecuta nada: solo recorre etiquetas.
