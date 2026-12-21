//! Contenedor TAR (con extensiones GNU y PAX), en flujo: no necesita buscar en el archivo.
use onwc_core::{
    archive::{
        ArchiveKind, ArchiveOptions, ArchiveReader, ArchiveWriter, Caps, Container, EntryKind,
        EntryMeta, Input, Output,
    },
    Error, Result,
};
use std::io::{self, Read, Write};

pub struct Tar;

struct TarReader<'a>(Box<dyn Read + 'a>);

impl ArchiveReader for TarReader<'_> {
    // TAR termina al primer bloque nulo. Solo al llegar a EOF el descompresor
    // valida su tráiler. Limitamos el relleno aparte del contenido extraído.
    fn finish_read(&mut self, progress: &onwc_core::archive::Progress) -> Result<()> {
        let mut buf = [0; 8192];
        let mut padding = 0;
        loop {
            if progress.cancelled() {
                return Err(Error::Cancelled);
            }
            let n = self.0.read(&mut buf)?;
            if n == 0 {
                return Ok(());
            }
            padding += n;
            if padding > 16 * 1024 * 1024 || buf[..n].iter().any(|&b| b != 0) {
                return Err(Error::Invalid(
                    "relleno final de TAR inválido o excesivo".into(),
                ));
            }
        }
    }

    fn visit(&mut self, f: &mut dyn FnMut(&EntryMeta, &mut dyn Read) -> Result<()>) -> Result<()> {
        let mut archive = tar::Archive::new(&mut self.0);
        for entry in archive.entries()? {
            let mut e = entry?;
            let h = e.header();
            let kind = match h.entry_type() {
                tar::EntryType::Regular | tar::EntryType::Continuous => EntryKind::File,
                tar::EntryType::Directory => EntryKind::Dir,
                tar::EntryType::Symlink => EntryKind::Symlink,
                tar::EntryType::Link => EntryKind::Hardlink,
                _ => EntryKind::Other,
            };
            let link = e
                .link_name_bytes()
                .map(|b| String::from_utf8_lossy(&b).into_owned());
            let meta = EntryMeta {
                path: String::from_utf8_lossy(&e.path_bytes()).into_owned(),
                kind,
                size: if kind == EntryKind::File { e.size() } else { 0 },
                mode: e.header().mode().ok(),
                mtime: e.header().mtime().ok().and_then(|t| i64::try_from(t).ok()),
                link_target: link,
            };
            f(&meta, &mut e)?;
        }
        Ok(())
    }
}

struct TarWriter<'a> {
    b: tar::Builder<Box<dyn Write + 'a>>,
}

impl ArchiveWriter for TarWriter<'_> {
    fn add(&mut self, meta: &EntryMeta, data: &mut dyn Read) -> Result<()> {
        let mut h = tar::Header::new_gnu();
        let default_mode = if meta.kind == EntryKind::File {
            0o644
        } else {
            0o755
        };
        h.set_mode(meta.mode.map_or(default_mode, |m| m & 0o777));
        h.set_uid(0);
        h.set_gid(0);
        h.set_mtime(meta.mtime.and_then(|t| u64::try_from(t).ok()).unwrap_or(0));
        let bad = |e: io::Error| Error::Invalid(format!("«{}»: {e}", meta.path));
        match meta.kind {
            EntryKind::File => {
                h.set_size(meta.size);
                h.set_entry_type(tar::EntryType::Regular);
                let mut counted = Counted {
                    inner: data.take(meta.size),
                    n: 0,
                };
                self.b
                    .append_data(&mut h, &meta.path, &mut counted)
                    .map_err(bad)?;
                if counted.n != meta.size {
                    return Err(Error::Invalid(format!(
                        "«{}»: el archivo cambió mientras se leía (esperaba {} bytes y hay {})",
                        meta.path, meta.size, counted.n
                    )));
                }
            }
            EntryKind::Dir => {
                h.set_size(0);
                h.set_entry_type(tar::EntryType::Directory);
                let name = format!("{}/", meta.path.trim_end_matches('/'));
                self.b.append_data(&mut h, name, io::empty()).map_err(bad)?;
            }
            EntryKind::Symlink | EntryKind::Hardlink => {
                h.set_size(0);
                h.set_entry_type(if meta.kind == EntryKind::Symlink {
                    tar::EntryType::Symlink
                } else {
                    tar::EntryType::Link
                });
                let target = meta.link_target.as_deref().unwrap_or("");
                self.b
                    .append_link(&mut h, &meta.path, target)
                    .map_err(bad)?;
            }
            EntryKind::Other => {}
        }
        Ok(())
    }

    fn finish(self: Box<Self>) -> Result<()> {
        let mut inner = self.b.into_inner()?;
        inner.flush()?;
        Ok(())
    }
}

/// Cuenta los bytes que de verdad se leen.
struct Counted<R> {
    inner: R,
    n: u64,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.n += n as u64;
        Ok(n)
    }
}

impl Container for Tar {
    fn kind(&self) -> ArchiveKind {
        ArchiveKind::Tar
    }
    fn caps(&self) -> Caps {
        Caps {
            read: true,
            write: true,
            read_needs_seek: false,
            write_needs_seek: false,
            password: false,
            levels: None,
        }
    }
    fn open<'a>(&self, src: Input<'a>, _: &ArchiveOptions) -> Result<Box<dyn ArchiveReader + 'a>> {
        let r: Box<dyn Read + 'a> = match src {
            Input::Stream(r) => r,
            Input::Seekable(r) => r,
        };
        Ok(Box::new(TarReader(r)))
    }
    fn create<'a>(
        &self,
        dst: Output<'a>,
        _: &ArchiveOptions,
    ) -> Result<Box<dyn ArchiveWriter + 'a>> {
        let w: Box<dyn Write + 'a> = match dst {
            Output::Stream(w) => w,
            Output::Seekable(w) => w,
        };
        Ok(Box::new(TarWriter {
            b: tar::Builder::new(w),
        }))
    }
}
