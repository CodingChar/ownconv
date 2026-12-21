//! Publicación en el mismo volumen. TempPath elimina el temporal también al fallar el cierre.
use onwc_core::{Error, Result};
use std::{
    fs::{self, File},
    io,
    path::Path,
};
use tempfile::{NamedTempFile, TempPath};

pub(crate) fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

pub(crate) fn different(input: &Path, dest: &Path) -> Result<()> {
    if input == dest || (dest.try_exists()? && fs::canonicalize(dest)? == fs::canonicalize(input)?)
    {
        return Err(Error::Invalid(format!(
            "{}: la salida coincide con la entrada",
            dest.display()
        )));
    }
    Ok(())
}

pub(crate) fn stage(dest: &Path, force: bool) -> Result<(File, TempPath)> {
    match fs::symlink_metadata(dest) {
        Ok(_) if !force => return Err(Error::Exists(dest.to_owned())),
        Ok(m) if m.is_dir() => {
            return Err(Error::Invalid(format!(
                "{}: es una carpeta",
                dest.display()
            )))
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    fs::create_dir_all(parent(dest))?;
    Ok(NamedTempFile::new_in(parent(dest))?.into_parts())
}

pub(crate) fn publish(tmp: TempPath, dest: &Path, force: bool) -> Result<()> {
    let result = if force {
        tmp.persist(dest)
    } else {
        tmp.persist_noclobber(dest)
    };
    result.map_err(|e| {
        if e.error.kind() == io::ErrorKind::AlreadyExists {
            Error::Exists(dest.to_owned())
        } else {
            Error::Io(e.error)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dos_temporales_no_comparten_datos_ni_pisan_el_primero() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("out");
        let (_, a) = stage(&out, false).unwrap();
        let (_, b) = stage(&out, false).unwrap();
        fs::write(&a, "primero").unwrap();
        fs::write(&b, "segundo").unwrap();
        publish(a, &out, false).unwrap();
        assert!(publish(b, &out, false).is_err());
        assert_eq!(fs::read_to_string(out).unwrap(), "primero");
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }
}
