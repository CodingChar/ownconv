//! Contenedor 7z: LZMA2 (con varios hilos), PPMd y bzip2 al leer, cifrado AES-256 con SHA-256.
//!
//! Al crear se escribe un bloque por archivo (no sólido): así se puede empaquetar en flujo sin
//! retener nada en memoria, a costa de comprimir algo peor muchos archivos pequeños.
use onwc_core::{
    archive::{
        ArchiveKind, ArchiveOptions, ArchiveReader, ArchiveWriter, Caps, Container, EntryKind,
        EntryMeta, Input, Output, ReadSeek, WriteSeek,
    },
    Error, Result,
};
use sevenz_rust2::{
    encoder_options::{AesEncoderOptions, Lzma2Options},
    ArchiveEntry, ArchiveReader as SzReader, ArchiveWriter as SzWriter, EncoderConfiguration,
    EncoderMethod, Error as SzError, NtTime, Password,
};
use std::io::{self, Read, Write};

pub struct SevenZ;

/// Memoria máxima (KiB) que se concede a un diccionario al descomprimir: 1 GiB.
const MEMORY_LIMIT_KB: usize = 1 << 20;
/// Segundos entre 1601-01-01 (época de NT) y 1970-01-01.
const NT_TO_UNIX_SECS: i64 = 11_644_473_600;
const TICKS_PER_SEC: i64 = 10_000_000;

const ATTR_DIRECTORY: u32 = 0x10;
const ATTR_ARCHIVE: u32 = 0x20;
/// 7-Zip guarda `st_mode` de Unix en los 16 bits altos si este bit está puesto.
const ATTR_UNIX_EXTENSION: u32 = 0x8000;
const S_IFMT: u32 = 0o170_000;
const S_IFLNK: u32 = 0o120_000;

fn map_sz(e: SzError) -> Error {
    match e {
        SzError::PasswordRequired => {
            Error::Password("el archivo está cifrado: indique la contraseña".into())
        }
        SzError::MaybeBadPassword(_) => Error::Password("la contraseña es incorrecta".into()),
        SzError::Io(e, _) | SzError::FileOpen(e, _) => Error::Io(e),
        SzError::MaxMemLimited { .. } => Error::Invalid(
            "el archivo 7z pide más memoria de la permitida (1 GiB) para descomprimirse".into(),
        ),
        SzError::UnsupportedCompressionMethod(m) => Error::Invalid(format!(
            "7z: el método de compresión «{m}» no está soportado (admitidos: LZMA, LZMA2, PPMd, bzip2, copia)"
        )),
        e => Error::Invalid(format!("7z no válido: {e}")),
    }
}

fn nt_to_unix(t: NtTime) -> i64 {
    (u64::from(t) / TICKS_PER_SEC as u64) as i64 - NT_TO_UNIX_SECS
}

fn unix_to_nt(secs: i64) -> NtTime {
    let ticks = secs.saturating_add(NT_TO_UNIX_SECS).max(0) as u64;
    NtTime::new(ticks.saturating_mul(TICKS_PER_SEC as u64))
}

struct SevenReader<'a> {
    sz: SzReader<Box<dyn ReadSeek + 'a>>,
}

impl ArchiveReader for SevenReader<'_> {
    fn visit(&mut self, f: &mut dyn FnMut(&EntryMeta, &mut dyn Read) -> Result<()>) -> Result<()> {
        // Los errores de la política (límites, cancelación, rutas) pasan por aquí tal cual en vez
        // de convertirse en texto dentro de un error de la biblioteca.
        let mut ours: Option<Error> = None;
        let res = self.sz.for_each_entries(|entry, data| {
            if entry.is_anti_item() {
                return Ok(true);
            }
            let attrs = entry.windows_attributes();
            let unix_mode = (attrs & ATTR_UNIX_EXTENSION != 0).then_some(attrs >> 16);
            let mut meta = EntryMeta {
                path: entry.name().to_string(),
                kind: EntryKind::File,
                size: entry.size(),
                mode: unix_mode.map(|m| m & 0o7777),
                mtime: entry
                    .has_last_modified_date
                    .then(|| nt_to_unix(entry.last_modified_date())),
                link_target: None,
            };
            let is_link = unix_mode.is_some_and(|m| m & S_IFMT == S_IFLNK);
            let outcome = if entry.is_directory() {
                meta.kind = EntryKind::Dir;
                meta.size = 0;
                f(&meta, data)
            } else if is_link {
                let mut target = String::new();
                match data.take(4096).read_to_string(&mut target) {
                    Ok(_) => {
                        meta.kind = EntryKind::Symlink;
                        meta.size = 0;
                        meta.link_target = Some(target);
                        f(&meta, &mut io::empty())
                    }
                    Err(e) => Err(Error::Io(e)),
                }
            } else {
                f(&meta, data)
            };
            match outcome {
                Ok(()) => Ok(true),
                Err(e) => {
                    ours = Some(e);
                    Err(SzError::Other("interrumpido".into()))
                }
            }
        });
        if let Some(e) = ours {
            return Err(e);
        }
        res.map_err(map_sz)
    }
}

struct SevenOut<'a> {
    sz: SzWriter<Box<dyn WriteSeek + 'a>>,
}

fn attributes(meta: &EntryMeta) -> u32 {
    let dos = if meta.kind == EntryKind::Dir {
        ATTR_DIRECTORY
    } else {
        ATTR_ARCHIVE
    };
    let mode = match meta.kind {
        EntryKind::Symlink => S_IFLNK | 0o777,
        EntryKind::Dir => 0o040_000 | meta.mode.unwrap_or(0o755) & 0o777,
        _ => 0o100_000 | meta.mode.unwrap_or(0o644) & 0o777,
    };
    dos | ATTR_UNIX_EXTENSION | (mode << 16)
}

impl ArchiveWriter for SevenOut<'_> {
    fn add(&mut self, meta: &EntryMeta, data: &mut dyn Read) -> Result<()> {
        let name = meta.path.trim_end_matches('/');
        let mut entry = match meta.kind {
            EntryKind::Dir => ArchiveEntry::new_directory(name),
            EntryKind::File | EntryKind::Symlink => ArchiveEntry::new_file(name),
            EntryKind::Hardlink => {
                return Err(Error::Invalid(format!(
                    "«{}»: 7z no admite enlaces duros",
                    meta.path
                )))
            }
            EntryKind::Other => return Ok(()),
        };
        if let Some(t) = meta.mtime {
            entry.has_last_modified_date = true;
            entry.last_modified_date = unix_to_nt(t);
        }
        entry.has_windows_attributes = true;
        entry.windows_attributes = attributes(meta);
        match meta.kind {
            EntryKind::File => {
                let written = self
                    .sz
                    .push_archive_entry(entry, Some(data.take(meta.size)))
                    .map_err(map_sz)?
                    .size;
                if written != meta.size {
                    return Err(Error::Invalid(format!(
                        "«{}»: el archivo cambió mientras se leía (esperaba {} bytes y hay {written})",
                        meta.path, meta.size
                    )));
                }
            }
            EntryKind::Symlink => {
                let target = meta.link_target.as_deref().unwrap_or("").as_bytes();
                self.sz
                    .push_archive_entry(entry, Some(target))
                    .map_err(map_sz)?;
            }
            _ => {
                self.sz
                    .push_archive_entry::<&[u8]>(entry, None)
                    .map_err(map_sz)?;
            }
        }
        Ok(())
    }

    fn finish(self: Box<Self>) -> Result<()> {
        let mut inner = self.sz.finish().map_err(Error::Io)?;
        inner.flush()?;
        Ok(())
    }
}

fn methods(opts: &ArchiveOptions) -> Vec<EncoderConfiguration> {
    let level = opts.level.unwrap_or(6);
    let mut m: Vec<EncoderConfiguration> = Vec::new();
    // El cifrado va primero: el flujo comprimido es lo que se cifra.
    if let Some(p) = opts.password.as_deref().filter(|p| !p.is_empty()) {
        m.push(AesEncoderOptions::new(Password::new(p)).into());
    }
    if level == 0 {
        m.push(EncoderMethod::COPY.into());
    } else if opts.threads > 1 {
        // Trozos independientes de 4 diccionarios (mínimo 1 MiB): reparten el trabajo entre hilos.
        let dict = 1u64 << (16 + level.min(9) * 2).min(26);
        m.push(
            Lzma2Options::from_level_mt(level, opts.threads as u32, (dict * 4).max(1 << 20)).into(),
        );
    } else {
        m.push(Lzma2Options::from_level(level).into());
    }
    m
}

impl Container for SevenZ {
    fn kind(&self) -> ArchiveKind {
        ArchiveKind::SevenZ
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
                "7z guarda su índice al final: hace falta un archivo, no una tubería".into(),
            ));
        };
        let password = opts
            .password
            .as_deref()
            .map_or_else(Password::empty, Password::new);
        let sz = SzReader::new_with_memory_limit(r, password, MEMORY_LIMIT_KB).map_err(map_sz)?;
        Ok(Box::new(SevenReader { sz }))
    }
    fn create<'a>(
        &self,
        dst: Output<'a>,
        opts: &ArchiveOptions,
    ) -> Result<Box<dyn ArchiveWriter + 'a>> {
        let Output::Seekable(w) = dst else {
            return Err(Error::Invalid(
                "7z necesita un archivo de salida con búsqueda, no una tubería".into(),
            ));
        };
        if let Some(l) = opts.level.filter(|l| *l > 9) {
            return Err(Error::Invalid(format!(
                "nivel {l} no válido para 7z: use de 0 a 9"
            )));
        }
        let mut sz = SzWriter::new(w).map_err(map_sz)?;
        sz.set_content_methods(methods(opts));
        Ok(Box::new(SevenOut { sz }))
    }
}
