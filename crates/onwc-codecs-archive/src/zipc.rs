//! Contenedor ZIP: deflate, bzip2 y cifrado AES-256 (ZipCrypto solo se lee, nunca se escribe).
use crate::timeconv::{civil_to_unix, unix_to_civil};
use onwc_core::{
    archive::{
        ArchiveKind, ArchiveOptions, ArchiveReader, ArchiveWriter, Caps, Container, EntryKind,
        EntryMeta, Input, Output, ReadSeek, WriteSeek,
    },
    Error, Result,
};
use std::io::{self, Read, Write};
use zip::{
    result::ZipError, write::SimpleFileOptions, AesMode, CompressionMethod, DateTime, System,
    ZipArchive, ZipWriter,
};

pub struct Zip;

fn map_zip(e: ZipError) -> Error {
    match e {
        ZipError::InvalidPassword => Error::Password("la contraseña es incorrecta".into()),
        ZipError::UnsupportedArchive(m) if m == ZipError::PASSWORD_REQUIRED => {
            Error::Password("el archivo está cifrado: indique la contraseña".into())
        }
        ZipError::Io(e) => Error::Io(e),
        e => Error::Invalid(format!("ZIP no válido: {e}")),
    }
}

fn dos_to_unix(t: DateTime) -> i64 {
    civil_to_unix(
        i64::from(t.year()),
        t.month(),
        t.day(),
        t.hour(),
        t.minute(),
        t.second(),
    )
}

/// Las fechas de ZIP van de 1980 a 2107: fuera de ese rango se ajustan.
fn unix_to_dos(secs: i64) -> DateTime {
    let (y, m, d, hh, mm, ss) = unix_to_civil(secs.clamp(315_532_800, 4_354_819_198));
    DateTime::from_date_and_time(y as u16, m, d, hh, mm, ss).unwrap_or_default()
}

struct ZipReader<'a> {
    zip: ZipArchive<Box<dyn ReadSeek + 'a>>,
    password: Option<Vec<u8>>,
}

impl ArchiveReader for ZipReader<'_> {
    fn visit(&mut self, f: &mut dyn FnMut(&EntryMeta, &mut dyn Read) -> Result<()>) -> Result<()> {
        for i in 0..self.zip.len() {
            let mut file = match &self.password {
                Some(p) => self.zip.by_index_decrypt(i, p),
                None => self.zip.by_index(i),
            }
            .map_err(map_zip)?;
            let mut meta = EntryMeta {
                // UTF-8, o CP437 si el nombre no lleva la marca; si no se puede decodificar, a trozos.
                path: file.name().map_or_else(
                    |_| String::from_utf8_lossy(file.name_raw()).into_owned(),
                    |n| n.into_owned(),
                ),
                kind: EntryKind::File,
                size: file.size(),
                mode: file.unix_mode(),
                mtime: file.last_modified().map(dos_to_unix),
                link_target: None,
            };
            if file.is_dir() {
                meta.kind = EntryKind::Dir;
                meta.size = 0;
            } else if file.is_symlink() {
                let mut target = String::new();
                (&mut file).take(4096).read_to_string(&mut target)?;
                meta.kind = EntryKind::Symlink;
                meta.size = 0;
                meta.link_target = Some(target);
            }
            f(&meta, &mut file)?;
        }
        Ok(())
    }
}

struct ZipOut<'a> {
    zip: ZipWriter<Box<dyn WriteSeek + 'a>>,
    level: Option<i64>,
    stored: bool,
    password: Option<String>,
}

impl ArchiveWriter for ZipOut<'_> {
    fn add(&mut self, meta: &EntryMeta, data: &mut dyn Read) -> Result<()> {
        let method = if self.stored {
            CompressionMethod::Stored
        } else {
            CompressionMethod::Deflated
        };
        let mut o = SimpleFileOptions::default()
            .compression_method(method)
            .compression_level(self.level)
            // Sin esto, creado en Windows el ZIP se marca como DOS y pierde permisos Unix y enlaces.
            .system(System::Unix)
            .last_modified_time(unix_to_dos(meta.mtime.unwrap_or(315_532_800)))
            .large_file(meta.size >= u64::from(u32::MAX));
        if let Some(m) = meta.mode {
            o = o.unix_permissions(m & 0o777);
        }
        let bad = |e: ZipError| map_zip(e);
        match meta.kind {
            EntryKind::File => {
                let o = match &self.password {
                    Some(p) => o.with_aes_encryption(AesMode::Aes256, p),
                    None => o,
                };
                self.zip.start_file(&meta.path, o).map_err(bad)?;
                let n = io::copy(&mut data.take(meta.size), &mut self.zip)?;
                if n != meta.size {
                    return Err(Error::Invalid(format!(
                        "«{}»: el archivo cambió mientras se leía (esperaba {} bytes y hay {n})",
                        meta.path, meta.size
                    )));
                }
            }
            EntryKind::Dir => self.zip.add_directory(&meta.path, o).map_err(bad)?,
            EntryKind::Symlink => self
                .zip
                .add_symlink(&meta.path, meta.link_target.as_deref().unwrap_or(""), o)
                .map_err(bad)?,
            EntryKind::Hardlink => {
                return Err(Error::Invalid(format!(
                    "«{}»: ZIP no admite enlaces duros",
                    meta.path
                )))
            }
            EntryKind::Other => {}
        }
        Ok(())
    }

    fn finish(self: Box<Self>) -> Result<()> {
        let mut inner = self.zip.finish().map_err(map_zip)?;
        inner.flush()?;
        Ok(())
    }
}

impl Container for Zip {
    fn kind(&self) -> ArchiveKind {
        ArchiveKind::Zip
    }
    fn caps(&self) -> Caps {
        Caps {
            read: true,
            write: true,
            read_needs_seek: true,
            write_needs_seek: true,
            password: true,
            levels: Some((0, 9, 6)),
        }
    }
    fn open<'a>(
        &self,
        src: Input<'a>,
        opts: &ArchiveOptions,
    ) -> Result<Box<dyn ArchiveReader + 'a>> {
        let Input::Seekable(r) = src else {
            return Err(Error::Invalid(
                "ZIP guarda su índice al final: hace falta un archivo, no una tubería".into(),
            ));
        };
        Ok(Box::new(ZipReader {
            zip: ZipArchive::new(r).map_err(map_zip)?,
            password: opts.password.as_ref().map(|p| p.as_bytes().to_vec()),
        }))
    }
    fn create<'a>(
        &self,
        dst: Output<'a>,
        opts: &ArchiveOptions,
    ) -> Result<Box<dyn ArchiveWriter + 'a>> {
        let Output::Seekable(w) = dst else {
            return Err(Error::Invalid(
                "ZIP necesita un archivo de salida con búsqueda, no una tubería".into(),
            ));
        };
        if let Some(l) = opts.level.filter(|l| *l > 9) {
            return Err(Error::Invalid(format!(
                "nivel {l} no válido para ZIP: use de 0 a 9"
            )));
        }
        Ok(Box::new(ZipOut {
            zip: ZipWriter::new(w),
            level: opts.level.filter(|l| *l > 0).map(i64::from),
            stored: opts.level == Some(0),
            password: opts.password.clone().filter(|p| !p.is_empty()),
        }))
    }
}
