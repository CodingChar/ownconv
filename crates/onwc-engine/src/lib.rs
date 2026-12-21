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
        return Err(Error::Invalid(format!("{}: ya existe", dest.display())));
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
    let from = req
        .from
        .or_else(|| Format::from_path(&req.input))
        .ok_or_else(|| {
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
    let warnings = route
        .warnings()
        .into_iter()
        .map(|(a, b, m)| format!("{a} → {b}: {m}"))
        .collect();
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
        assert!(convert_file(&reg, &req).is_err()); // ya existe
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
