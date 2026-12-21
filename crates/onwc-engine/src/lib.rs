//! Motor compartido por la consola, la interfaz gráfica y el menú contextual.
pub mod shell;

use onwc_core::{pipeline, Error, Format, Options, Registry, Result, Route};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
};

/// Registro con todas las conversiones disponibles.
pub fn registry() -> Registry {
    let mut r = Registry::new();
    onwc_codecs_text::register_all(&mut r);
    onwc_codecs_office::register_all(&mut r);
    onwc_codecs_pdf::register_all(&mut r);
    onwc_codecs_subs::register_all(&mut r);
    onwc_codecs_audio::register_all(&mut r);
    onwc_codecs_image::register_all(&mut r);
    r
}

/// Formatos a los que se puede convertir `from`, en el orden en que se ofrecen.
/// Se excluyen los extractores (que no encadenan) cuando el origen no es su formato propio,
/// y el propio formato salvo que sea de texto (sirve para cambiar la codificación).
pub fn targets(reg: &Registry, from: Format) -> Vec<Format> {
    Format::ALL
        .iter()
        .copied()
        .filter(|&to| (to != from || from.is_text()) && reg.route(from, to).is_ok())
        .collect()
}

/// Detecta el formato por el contenido: firmas de bytes y estructura interna de los contenedores.
/// Devuelve `None` si no reconoce una firma (los formatos de texto se deciden por extensión).
pub fn sniff(path: &Path) -> Option<Format> {
    use std::io::Read;
    let mut f = File::open(path).ok()?;
    let mut head = [0u8; 16];
    let n = f.read(&mut head).ok()?;
    let h = &head[..n];
    let by_ext = Format::from_path(path);
    let found = match h {
        [b'%', b'P', b'D', b'F', ..] => Some(Format::Pdf),
        [b'P', b'K', 3, 4, ..] | [b'P', b'K', 5, 6, ..] => {
            onwc_codecs_office::sniff::zip_format(&f)
        }
        [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1, ..] => {
            onwc_codecs_office::sniff::ole_format(&f)
        }
        [b'{', b'\\', b'r', b't', b'f', ..] => Some(Format::Rtf),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E', ..] => Some(Format::Wav),
        [b'F', b'O', b'R', b'M', _, _, _, _, b'A', b'I', b'F', ..] => Some(Format::Aiff),
        [b'f', b'L', b'a', b'C', ..] => Some(Format::Flac),
        [b'O', b'g', b'g', b'S', ..] => Some(Format::Ogg),
        [_, _, _, _, b'f', b't', b'y', b'p', brand @ ..] => match brand.get(..4) {
            Some(b"qt  ") => Some(Format::Mov),
            Some(b"M4A " | b"M4B ") => Some(Format::Aac),
            _ => Some(Format::Mp4),
        },
        [0x1A, 0x45, 0xDF, 0xA3, ..] => {
            // EBML: Matroska o WebM según el tipo de documento declarado al principio.
            let mut buf = vec![0u8; 64];
            let _ = std::io::Seek::rewind(&mut f);
            let n = f.read(&mut buf).unwrap_or(0);
            if buf[..n].windows(4).any(|w| w == b"webm") {
                Some(Format::Webm)
            } else {
                Some(Format::Mkv)
            }
        }
        [b'I', b'D', b'3', ..] | [0xFF, 0xFB | 0xF3 | 0xF2, ..] => Some(Format::Mp3),
        [0xFF, 0xF1 | 0xF9, ..] => Some(Format::Aac),
        _ => None,
    };
    // Un resultado ambiguo (p. ej. M4A frente a MP4 con audio) se resuelve a favor de la extensión.
    match (found, by_ext) {
        (Some(Format::Mp4), Some(e @ (Format::Aac | Format::Mov | Format::Mkv))) => Some(e),
        (Some(Format::Aac), Some(e @ Format::Mp4)) => Some(e),
        (f, _) => f,
    }
}

/// Formato de un archivo: por contenido si se reconoce, si no por extensión.
pub fn detect(path: &Path) -> Option<Format> {
    sniff(path).or_else(|| Format::from_path(path))
}

/// Archivo de salida por defecto: junto al original, con la extensión del destino.
/// Si coincidiera con la entrada (mismo formato), se añade «-convertido».
pub fn default_output(input: &Path, to: Format) -> PathBuf {
    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("salida");
    let ext = to.extensions()[0];
    let same = Format::from_path(input) == Some(to);
    let name = if same {
        format!("{stem}-convertido.{ext}")
    } else {
        format!("{stem}.{ext}")
    };
    input.with_file_name(name)
}

/// Escribe en un temporal de la misma carpeta y renombra al terminar; nunca deja medio archivo.
pub fn write_atomic(
    route: &Route<'_>,
    reader: &mut dyn BufRead,
    dest: &Path,
    same_as: Option<&Path>,
    opts: &Options,
    overwrite: bool,
) -> Result<()> {
    if let Some(src) = same_as {
        if dest.exists() && fs::canonicalize(dest).ok() == fs::canonicalize(src).ok() {
            return Err(Error::Invalid(format!(
                "{}: la salida coincide con la entrada",
                dest.display()
            )));
        }
    }
    if dest.exists() && !overwrite {
        return Err(Error::Exists(dest.to_path_buf()));
    }
    if let Some(dir) = dest.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let tmp = dest.with_file_name(format!(
        ".{}.onwc-tmp",
        dest.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("salida")
    ));
    let result = (|| -> Result<()> {
        let mut out = BufWriter::with_capacity(64 * 1024, File::create(&tmp)?);
        pipeline::run(route, reader, &mut out, opts)?;
        out.flush()?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            fs::rename(&tmp, dest)?;
            Ok(())
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

pub struct Request {
    pub input: PathBuf,
    pub from: Option<Format>,
    pub to: Format,
    /// Archivo de salida; por defecto, `default_output`.
    pub output: Option<PathBuf>,
    pub opts: Options,
    pub overwrite: bool,
}

#[derive(Debug)]
pub struct Outcome {
    pub output: PathBuf,
    /// Avisos de pérdida de cada paso de la ruta.
    pub warnings: Vec<String>,
}

/// Convierte un archivo del disco.
pub fn convert_file(reg: &Registry, req: &Request) -> Result<Outcome> {
    let from = req.from.or_else(|| detect(&req.input)).ok_or_else(|| {
        Error::Invalid(format!(
            "{}: formato de origen desconocido",
            req.input.display()
        ))
    })?;
    let route = reg.route(from, req.to)?;
    let dest = req
        .output
        .clone()
        .unwrap_or_else(|| default_output(&req.input, req.to));
    let mut reader: Box<dyn BufRead> =
        Box::new(BufReader::with_capacity(64 * 1024, File::open(&req.input)?));
    write_atomic(
        &route,
        &mut *reader,
        &dest,
        Some(&req.input),
        &req.opts,
        req.overwrite,
    )?;
    let mut warnings: Vec<String> = route
        .warnings()
        .into_iter()
        .map(|(a, b, m)| format!("{a} → {b}: {m}"))
        .collect();
    warnings.extend(route.inapplicable_options(&req.opts));
    Ok(Outcome {
        output: dest,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn objetivos_y_salida_por_defecto() {
        let r = registry();
        let t = targets(&r, Format::Docx);
        assert!(t.contains(&Format::Pdf) && t.contains(&Format::Txt) && t.contains(&Format::Odt));
        assert!(!t.contains(&Format::Docx) && !t.contains(&Format::Csv));
        // Los extractores solo se ofrecen desde su formato propio.
        assert!(targets(&r, Format::Pdf).contains(&Format::Csv));
        assert!(!targets(&r, Format::Txt).contains(&Format::Csv));
        // Sin rutas absurdas: una imagen no se «lee» como PDF con texto, y el audio solo va a audio.
        let png = targets(&r, Format::Png);
        assert!(png.contains(&Format::Pdf) && png.contains(&Format::Webp));
        assert!(
            !png.contains(&Format::Txt) && !png.contains(&Format::Docx),
            "{png:?}"
        );
        assert_eq!(
            targets(&r, Format::Mp3),
            [Format::Wav, Format::Flac, Format::Aiff]
        );
        assert!(!targets(&r, Format::Docx).contains(&Format::Xlsx));
        // Texto sobre texto: sirve para cambiar codificación.
        assert!(targets(&r, Format::Txt).contains(&Format::Txt));
        assert_eq!(
            default_output(Path::new("/a/b.docx"), Format::Pdf),
            Path::new("/a/b.pdf")
        );
        assert_eq!(
            default_output(Path::new("/a/b.txt"), Format::Txt),
            Path::new("/a/b-convertido.txt")
        );
    }

    #[test]
    fn convierte_un_archivo_y_protege_el_original() {
        let d = std::env::temp_dir().join(format!("onwc-engine-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("a.csv"), "x,y\n1,2\n").unwrap();
        let reg = registry();
        let req = Request {
            input: d.join("a.csv"),
            from: None,
            to: Format::Tsv,
            output: None,
            opts: Options::default(),
            overwrite: false,
        };
        let o = convert_file(&reg, &req).unwrap();
        assert_eq!(fs::read_to_string(&o.output).unwrap(), "x\ty\n1\t2\n");
        assert!(matches!(convert_file(&reg, &req), Err(Error::Exists(_)))); // ya existe
        let same = Request {
            to: Format::Csv,
            output: Some(d.join("a.csv")),
            overwrite: true,
            ..req
        };
        assert!(convert_file(&reg, &same)
            .unwrap_err()
            .to_string()
            .contains("coincide"));
        fs::remove_dir_all(d).unwrap();
    }
}
