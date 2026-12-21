//! Ejecución completa de una conversión: codificación de entrada,
//! ruta de formatos y codificación/saltos de línea de salida.
use crate::{convert::Route, error::*, options::Options, text};
use std::io::{BufRead, BufReader, Read, Seek, Write};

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
    if !pre {
        if route.from.is_text() {
            skip_bom(input)?;
        }
        return write_output(output, opts, |out| route.run(input, out, opts));
    }
    let mut decoded = tempfile::spooled_tempfile(8 << 20);
    decode_input(input, &mut decoded, &opts.from_encoding)?;
    decoded.rewind()?;
    write_output(output, opts, |out| {
        route.run(&mut BufReader::new(decoded), out, opts)
    })
}

// El decodificador conserva el estado entre bloques, incluso para UTF-16 y su BOM.
fn decode_input(input: &mut dyn BufRead, out: &mut dyn Write, label: &str) -> Result<()> {
    let mut bytes = [0; 32768];
    if text::strict_limit(label).is_some() {
        loop {
            let n = input.read(&mut bytes)?;
            if n == 0 {
                return Ok(());
            }
            out.write_all(text::decode(&bytes[..n], label)?.as_bytes())?;
        }
    }
    let enc = encoding_rs::Encoding::for_label(label.as_bytes())
        .ok_or_else(|| text::TextError::UnknownEncoding(label.into()))?;
    let mut decoder = enc.new_decoder();
    let mut buf = String::with_capacity(65536);
    loop {
        let n = input.read(&mut bytes)?;
        let mut block = &bytes[..n];
        loop {
            buf.clear();
            let (state, used, _) = decoder.decode_to_string(block, &mut buf, n == 0);
            out.write_all(buf.as_bytes())?;
            block = &block[used..];
            if state == encoding_rs::CoderResult::InputEmpty {
                break;
            }
        }
        if n == 0 {
            return Ok(());
        }
    }
}

/// Aplica las mismas opciones de salida al convertir una ruta o exportar una hoja.
pub fn write_output(
    out: &mut dyn Write,
    opts: &Options,
    generate: impl FnOnce(&mut dyn Write) -> Result<()>,
) -> Result<()> {
    if is_utf8(&opts.to_encoding) && opts.eol.is_none() {
        return generate(out);
    }
    let mut file = tempfile::spooled_tempfile(8 << 20);
    generate(&mut file)?;
    file.rewind()?;
    let mut bytes = [0; 65536];
    let mut pending = 0;
    loop {
        let n = file.read(&mut bytes[pending..])?;
        let len = pending + n;
        let mut chunk = match std::str::from_utf8(&bytes[..len]) {
            Ok(s) => s,
            Err(e) if e.error_len().is_none() && n != 0 => {
                std::str::from_utf8(&bytes[..e.valid_up_to()]).expect("prefijo UTF-8")
            }
            Err(_) => {
                return Err(Error::Invalid(
                    "el resultado no es texto UTF-8 válido".into(),
                ))
            }
        };
        if opts.eol.is_some() && n != 0 {
            chunk = chunk.strip_suffix('\r').unwrap_or(chunk);
        }
        let normalized;
        let s = if let Some(eol) = opts.eol {
            normalized = text::convert_line_endings(chunk, eol);
            &normalized
        } else {
            chunk
        };
        out.write_all(&text::encode(s, &opts.to_encoding)?)?;
        if n == 0 {
            return Ok(());
        }
        let used = chunk.len();
        bytes.copy_within(used..len, 0);
        pending = len - used;
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recodificacion_con_caracteres_y_crlf_entre_bloques() {
        let s = format!("{}\r\n{}ñ€", "x".repeat(65535), "a".repeat(65534));
        let opts = Options {
            to_encoding: "utf-16le".into(),
            eol: Some(text::LineEnding::Lf),
            ..Default::default()
        };
        let mut out = Vec::new();
        write_output(&mut out, &opts, |w| Ok(w.write_all(s.as_bytes())?)).unwrap();
        let mut back = Vec::new();
        decode_input(
            &mut BufReader::with_capacity(3, &out[..]),
            &mut back,
            "utf-16le",
        )
        .unwrap();
        assert_eq!(String::from_utf8(back).unwrap(), s.replace("\r\n", "\n"));
    }
}
