//! Ejecución completa de una conversión: codificación de entrada,
//! ruta de formatos y codificación/saltos de línea de salida.
use crate::{convert::Route, error::*, options::Options, text};
use std::io::{BufRead, Cursor, Write};

fn is_utf8(label: &str) -> bool {
    matches!(label.trim().to_ascii_lowercase().as_str(), "utf-8" | "utf8")
}

/// Descarta una marca de orden de bytes UTF-8 al inicio.
pub fn skip_bom(input: &mut dyn BufRead) -> std::io::Result<()> {
    if input.fill_buf()?.starts_with(&[0xEF, 0xBB, 0xBF]) {
        input.consume(3);
    }
    Ok(())
}

fn run_inner(
    route: &Route<'_>,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
    opts: &Options,
) -> Result<()> {
    route.validate_options(opts)?;
    let pre = !is_utf8(&opts.from_encoding);
    let post = !is_utf8(&opts.to_encoding) || opts.eol.is_some();
    if (pre && !route.from.is_text()) || (post && !route.to.is_text()) {
        return Err(Error::Invalid(
            "las opciones de codificación y saltos de línea solo se aplican a formatos de texto"
                .into(),
        ));
    }
    // Camino rápido: todo en flujo, sin cargar el archivo en memoria.
    if !pre && !post {
        skip_bom(input)?;
        return route.run(input, output, opts);
    }
    let decoded;
    let mut src: Box<dyn BufRead + '_> = if pre {
        let mut raw = Vec::new();
        input.read_to_end(&mut raw)?;
        decoded = text::decode(&raw, &opts.from_encoding)?;
        Box::new(Cursor::new(decoded.as_bytes()))
    } else {
        skip_bom(input)?;
        Box::new(input)
    };
    if !post {
        return route.run(&mut *src, output, opts);
    }
    let mut buf = Vec::new();
    route.run(&mut *src, &mut buf, opts)?;
    let s = String::from_utf8(buf)
        .map_err(|_| Error::Invalid("el resultado no es texto UTF-8 válido".into()))?;
    let s = match opts.eol {
        Some(e) => text::convert_line_endings(&s, e),
        None => s,
    };
    output.write_all(&text::encode(&s, &opts.to_encoding)?)?;
    Ok(())
}

/// Ejecuta la conversión. Un archivo dañado puede hacer fallar a un analizador
/// externo; aquí ese fallo se convierte en un error normal en vez de cerrar el programa.
pub fn run(
    route: &Route<'_>,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
    opts: &Options,
) -> Result<()> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_inner(route, input, output, opts)
    }))
    .unwrap_or_else(|_| {
        Err(Error::Invalid(
            "el archivo está dañado o tiene una estructura que no se puede procesar".into(),
        ))
    })
}
