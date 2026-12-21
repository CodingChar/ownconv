#![allow(dead_code)]
//! Ayudas compartidas por las pruebas de contenedores.
use onwc_core::archive::{
    ArchiveKind, ArchiveOptions, ArchiveRegistry, Compression, EntryKind, EntryMeta, Input, Output,
};
use std::{
    fs::{self, File},
    io::Cursor,
    path::{Path, PathBuf},
};

pub fn registry() -> ArchiveRegistry {
    let mut r = ArchiveRegistry::new();
    onwc_codecs_archive::register_all(&mut r);
    r
}

/// Carpeta temporal propia de una prueba, que se borra al terminar.
pub struct Tmp(pub PathBuf);

impl Tmp {
    pub fn new(name: &str) -> Self {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("onwc-arch-{name}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        Tmp(d)
    }
    pub fn join(&self, p: &str) -> PathBuf {
        self.0.join(p)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Datos pseudoaleatorios deterministas con partes repetitivas.
pub fn sample(n: usize, seed: u32) -> Vec<u8> {
    let mut x = seed | 1;
    (0..n)
        .map(|i| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            if (i / 40_000) % 2 == 0 {
                (i % 253) as u8
            } else {
                x as u8
            }
        })
        .collect()
}

pub type Entry = (EntryMeta, Vec<u8>);

/// El árbol de prueba: carpeta, archivos de varios tipos, nombres Unicode y un enlace.
pub fn tree() -> Vec<Entry> {
    let file = |p: &str, d: Vec<u8>, mode: u32| {
        let mut m = EntryMeta::file(p, d.len() as u64);
        m.mode = Some(mode);
        m.mtime = Some(1_000_000_000);
        (m, d)
    };
    let mut dir = EntryMeta::dir("d/");
    dir.mode = Some(0o755);
    dir.mtime = Some(1_000_000_000);
    let mut link = EntryMeta::symlink("d/enlace", "a.txt");
    link.mode = Some(0o777);
    link.mtime = Some(1_000_000_000);
    vec![
        (dir, vec![]),
        file("d/a.txt", b"hola mundo\n".to_vec(), 0o640),
        file("vacio.txt", vec![], 0o644),
        file(
            "ñandú/日本語 con espacios.txt",
            "unicode ✓".as_bytes().to_vec(),
            0o644,
        ),
        file("script.sh", b"#!/bin/sh\necho hi\n".to_vec(), 0o755),
        file("grande.bin", sample(3_000_000, 7), 0o644),
        (link, vec![]),
        file(
            &format!(
                "{}/{}.txt",
                "profundo/".repeat(12).trim_end_matches('/'),
                "n".repeat(100)
            ),
            b"largo".to_vec(),
            0o644,
        ),
    ]
}

pub fn write_archive(
    reg: &ArchiveRegistry,
    kind: ArchiveKind,
    path: &Path,
    entries: &[Entry],
    opts: &ArchiveOptions,
) {
    let c = reg.container(kind).unwrap();
    let f = File::create(path).unwrap();
    let out = if c.caps().write_needs_seek {
        Output::Seekable(Box::new(f))
    } else {
        Output::Stream(Box::new(std::io::BufWriter::new(f)))
    };
    let mut w = c.create(out, opts).unwrap();
    for (m, d) in entries {
        w.add(m, &mut Cursor::new(d)).unwrap();
    }
    w.finish().unwrap();
}

pub fn read_archive(
    reg: &ArchiveRegistry,
    kind: ArchiveKind,
    path: &Path,
    opts: &ArchiveOptions,
) -> onwc_core::Result<Vec<Entry>> {
    let c = reg.container(kind).unwrap();
    let f = File::open(path)?;
    let src = if c.caps().read_needs_seek {
        Input::Seekable(Box::new(f))
    } else {
        Input::Stream(Box::new(std::io::BufReader::new(f)))
    };
    let mut r = c.open(src, opts)?;
    let mut v = Vec::new();
    r.visit(&mut |m, d| {
        let mut buf = Vec::new();
        d.read_to_end(&mut buf)?;
        v.push((m.clone(), buf));
        Ok(())
    })?;
    Ok(v)
}

pub fn kinds_equal(a: EntryKind, b: EntryKind) -> bool {
    a == b
}

/// Busca un programa en el PATH.
pub fn tool(name: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) { &["", ".exe"] } else { &[""] };
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths).find_map(|d| {
            exts.iter()
                .map(|e| d.join(format!("{name}{e}")))
                .find(|p| p.is_file())
        })
    })
}

/// Devuelve la ruta del programa o, si falta, salta la prueba. Con `ONWC_REQUIRE_TOOLS=1`
/// (el CI de Ubuntu) la falta es un error: una prueba saltada no cuenta como aprobada.
#[macro_export]
macro_rules! need {
    ($name:expr) => {
        match $crate::support::tool($name) {
            Some(p) => p,
            None => {
                if std::env::var_os("ONWC_REQUIRE_TOOLS").is_some_and(|v| !v.is_empty()) {
                    panic!(
                        "falta el programa «{}» y ONWC_REQUIRE_TOOLS está activo",
                        $name
                    );
                }
                eprintln!("(prueba saltada: no hay «{}»)", $name);
                return;
            }
        }
    };
}

pub fn compression_of(c: Compression) -> &'static str {
    c.extension()
}
