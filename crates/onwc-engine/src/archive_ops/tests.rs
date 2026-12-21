use super::*;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Tmp(PathBuf);
impl Tmp {
    fn new(name: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("onwc-ops-{name}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        Tmp(d)
    }
    fn p(&self, s: &str) -> PathBuf {
        self.0.join(s)
    }
    /// Todo lo que cuelga de la carpeta, ordenado (para detectar temporales sobrantes).
    fn names(&self, sub: &str) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(self.p(sub))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn st() -> ArchiveSettings {
    ArchiveSettings::default()
}

/// Árbol de prueba: subcarpetas, Unicode, un ejecutable, un archivo vacío y un enlace.
fn make_tree(root: &Path) {
    fs::create_dir_all(root.join("sub/hondo")).unwrap();
    fs::create_dir_all(root.join("vacia")).unwrap();
    fs::write(root.join("a.txt"), b"hola\n").unwrap();
    fs::write(root.join("sub/ñandú ✓.txt"), "unicode".as_bytes()).unwrap();
    fs::write(
        root.join("sub/hondo/datos.bin"),
        (0..200_000u32).map(|i| (i * 7) as u8).collect::<Vec<_>>(),
    )
    .unwrap();
    fs::write(root.join("vacio"), b"").unwrap();
    fs::write(root.join("run.sh"), b"#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(root.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("a.txt", root.join("enlace")).unwrap();
    }
}

fn same_tree(a: &Path, b: &Path) {
    let mut names: Vec<_> = fs::read_dir(a)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    names.sort();
    let mut other: Vec<_> = fs::read_dir(b)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    other.sort();
    assert_eq!(names, other, "{} vs {}", a.display(), b.display());
    for n in names {
        let (pa, pb) = (a.join(&n), b.join(&n));
        let (ma, mb) = (
            fs::symlink_metadata(&pa).unwrap(),
            fs::symlink_metadata(&pb).unwrap(),
        );
        assert_eq!(
            ma.file_type().is_symlink(),
            mb.file_type().is_symlink(),
            "{}",
            pa.display()
        );
        if ma.file_type().is_symlink() {
            assert_eq!(fs::read_link(&pa).unwrap(), fs::read_link(&pb).unwrap());
        } else if ma.is_dir() {
            same_tree(&pa, &pb);
        } else {
            assert!(
                fs::read(&pa).unwrap() == fs::read(&pb).unwrap(),
                "{}",
                pa.display()
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    ma.permissions().mode() & 0o111,
                    mb.permissions().mode() & 0o111,
                    "{}",
                    pa.display()
                );
            }
        }
    }
}

#[test]
fn ida_y_vuelta_por_todos_los_formatos() {
    let reg = archive_registry();
    for ext in [
        "zip", "7z", "tar", "tar.gz", "tgz", "tar.bz2", "tar.xz", "tar.zst",
    ] {
        let t = Tmp::new(ext);
        make_tree(&t.p("proyecto"));
        let out = t.p(&format!("copia.{ext}"));
        let o = pack(&reg, &[t.p("proyecto")], &out, &[], false, &st()).unwrap();
        assert!(o.files >= 5, "{ext}: {o:?}");
        // Se reconoce por contenido aunque se le cambie el nombre.
        let renamed = t.p("sin-extension.bin");
        fs::copy(&out, &renamed).unwrap();
        let spec = detect_archive(&reg, &renamed).unwrap();
        let with_layer = !matches!(ext, "zip" | "7z" | "tar");
        assert_eq!(
            (spec.container.is_some(), spec.layer.is_some()),
            (true, with_layer),
            "{ext}"
        );
        let listed = list(&reg, &out, &st()).unwrap();
        assert!(
            listed.iter().any(|l| l.path == "proyecto/sub/ñandú ✓.txt"),
            "{ext}: {listed:?}"
        );
        assert!(listed.iter().all(|l| l.unsafe_reason.is_none()), "{ext}");
        let rep = test_archive(&reg, &out, &st()).unwrap();
        assert!(rep.files >= 5 && rep.bytes > 200_000, "{ext}: {rep:?}");
        let ex = extract(&reg, &out, Some(&t.p("fuera")), false, &st()).unwrap();
        assert!(ex.files >= 5);
        same_tree(&t.p("proyecto"), &t.p("fuera/proyecto"));
        // Sin temporales sobrantes.
        assert!(
            t.names(".").iter().all(|n| !n.contains("onwc-")),
            "{ext}: {:?}",
            t.names(".")
        );
    }
}

#[test]
fn capas_sueltas_comprimen_un_archivo() {
    let reg = archive_registry();
    for ext in ["gz", "bz2", "xz", "zst"] {
        let t = Tmp::new(ext);
        let data = (0..300_000u32).map(|i| (i % 97) as u8).collect::<Vec<_>>();
        fs::write(t.p("notas.csv"), &data).unwrap();
        let z = t.p(&format!("notas.csv.{ext}"));
        pack(&reg, &[t.p("notas.csv")], &z, &[], false, &st()).unwrap();
        assert!(
            fs::metadata(&z).unwrap().len() < 100_000,
            "{ext} debe comprimir"
        );
        assert_eq!(list(&reg, &z, &st()).unwrap()[0].path, "notas.csv");
        assert_eq!(
            test_archive(&reg, &z, &st()).unwrap().bytes,
            data.len() as u64
        );
        fs::remove_file(t.p("notas.csv")).unwrap();
        let o = extract(&reg, &z, None, false, &st()).unwrap();
        assert_eq!(o.dest, t.p("notas.csv"));
        assert!(fs::read(&o.dest).unwrap() == data, "{ext}");
        // Un segundo intento no pisa lo que hay.
        assert!(matches!(
            extract(&reg, &z, None, false, &st()),
            Err(Error::Exists(_))
        ));
    }
    // Varios archivos o una carpeta con una sola capa: error claro.
    let t = Tmp::new("capa-error");
    fs::write(t.p("a"), b"1").unwrap();
    fs::write(t.p("b"), b"2").unwrap();
    let e = pack(&reg, &[t.p("a"), t.p("b")], &t.p("x.gz"), &[], false, &st()).unwrap_err();
    assert!(e.to_string().contains("solo admite un archivo"), "{e}");
    assert!(!t.p("x.gz").exists());
}

#[test]
fn no_se_pisa_nada_sin_force_y_con_force_se_fusiona() {
    let reg = archive_registry();
    let t = Tmp::new("force");
    fs::create_dir_all(t.p("src")).unwrap();
    fs::write(t.p("src/a.txt"), b"nuevo").unwrap();
    let out = t.p("a.zip");
    pack(&reg, &[t.p("src")], &out, &[], false, &st()).unwrap();
    assert!(matches!(
        pack(&reg, &[t.p("src")], &out, &[], false, &st()),
        Err(Error::Exists(_))
    ));
    pack(&reg, &[t.p("src")], &out, &[], true, &st()).unwrap();
    // Extraer sobre una carpeta que ya existe.
    fs::create_dir_all(t.p("dest/src")).unwrap();
    fs::write(t.p("dest/src/a.txt"), b"viejo").unwrap();
    fs::write(t.p("dest/src/otro.txt"), b"se conserva").unwrap();
    assert!(matches!(
        extract(&reg, &out, Some(&t.p("dest")), false, &st()),
        Err(Error::Exists(_))
    ));
    assert_eq!(
        fs::read(t.p("dest/src/a.txt")).unwrap(),
        b"viejo",
        "sin --force no se toca"
    );
    let o = extract(&reg, &out, Some(&t.p("dest")), true, &st()).unwrap();
    assert_eq!(o.files, 1, "no incluye los archivos previos del destino");
    assert_eq!(fs::read(t.p("dest/src/a.txt")).unwrap(), b"nuevo");
    assert_eq!(fs::read(t.p("dest/src/otro.txt")).unwrap(), b"se conserva");
    assert!(t.names("dest").iter().all(|n| !n.contains("onwc-")));
}

#[test]
fn exclusiones_y_el_archivo_de_salida_no_se_incluye_a_si_mismo() {
    let reg = archive_registry();
    let t = Tmp::new("excl");
    fs::create_dir_all(t.p("p/node_modules/x")).unwrap();
    fs::write(t.p("p/node_modules/x/i.js"), b"1").unwrap();
    fs::write(t.p("p/a.txt"), b"a").unwrap();
    fs::write(t.p("p/debug.log"), b"l").unwrap();
    pack(
        &reg,
        &[t.p("p")],
        &t.p("p/salida.zip"),
        &["node_modules".into(), "*.log".into()],
        false,
        &st(),
    )
    .unwrap();
    let names: Vec<String> = list(&reg, &t.p("p/salida.zip"), &st())
        .unwrap()
        .into_iter()
        .map(|l| l.path)
        .collect();
    assert_eq!(names, ["p/", "p/a.txt"]);
    assert!(
        glob_match("*.tar.*", "a.tar.gz") && glob_match("a?c", "abc") && !glob_match("a?c", "ac")
    );
    assert!(glob_match("src/*", "src/main.rs") && !glob_match("*.log", "a.logx"));
}

#[test]
fn convertir_entre_contenedores_conserva_el_arbol() {
    let reg = archive_registry();
    let t = Tmp::new("repack");
    make_tree(&t.p("proyecto"));
    pack(
        &reg,
        &[t.p("proyecto")],
        &t.p("a.tar.gz"),
        &[],
        false,
        &st(),
    )
    .unwrap();
    repack(&reg, &t.p("a.tar.gz"), &t.p("b.zip"), false, &st()).unwrap();
    repack(&reg, &t.p("b.zip"), &t.p("c.tar.xz"), false, &st()).unwrap();
    extract(&reg, &t.p("c.tar.xz"), Some(&t.p("fin")), false, &st()).unwrap();
    same_tree(&t.p("proyecto"), &t.p("fin/proyecto"));
    assert!(matches!(
        repack(&reg, &t.p("a.tar.gz"), &t.p("b.zip"), false, &st()),
        Err(Error::Exists(_))
    ));
}

fn raw_tar(entries: &[(&str, u8, &str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, ty, link, data) in entries {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_entry_type(tar::EntryType::new(*ty));
        let b = h.as_mut_bytes();
        b[..name.len()].copy_from_slice(name.as_bytes());
        b[157..157 + link.len()].copy_from_slice(link.as_bytes());
        h.set_cksum();
        out.extend_from_slice(h.as_bytes());
        out.extend_from_slice(data);
        out.resize(out.len().div_ceil(512) * 512, 0);
    }
    out.extend_from_slice(&[0u8; 1024]);
    out
}

#[test]
fn un_archivo_hostil_no_deja_rastro_ni_al_extraer_ni_al_convertir() {
    let reg = archive_registry();
    let t = Tmp::new("hostil");
    fs::write(
        t.p("mal.tar"),
        raw_tar(&[
            ("ok.txt", b'0', "", b"bien"),
            ("../../escape.txt", b'0', "", b"mal"),
        ]),
    )
    .unwrap();
    let e = extract(&reg, &t.p("mal.tar"), Some(&t.p("out")), false, &st()).unwrap_err();
    assert!(matches!(e, Error::Unsafe { .. }), "{e}");
    assert_eq!(
        t.names("."),
        ["mal.tar"],
        "no queda ni destino ni temporales"
    );
    let e = repack(&reg, &t.p("mal.tar"), &t.p("sal.zip"), false, &st()).unwrap_err();
    assert!(matches!(e, Error::Unsafe { .. }), "{e}");
    assert_eq!(t.names("."), ["mal.tar"]);
    // El listado lo señala sin extraer.
    let l = list(&reg, &t.p("mal.tar"), &st()).unwrap();
    assert!(
        l[0].unsafe_reason.is_none() && l[1].unsafe_reason.as_deref().unwrap().contains("«..»")
    );
}

#[test]
fn limites_y_cancelacion_dejan_todo_limpio() {
    let reg = archive_registry();
    let t = Tmp::new("limites");
    fs::create_dir_all(t.p("p")).unwrap();
    fs::write(t.p("p/grande"), vec![0u8; 3_000_000]).unwrap();
    pack(&reg, &[t.p("p")], &t.p("a.tar.gz"), &[], false, &st()).unwrap();
    // Tope de bytes.
    let small = ArchiveSettings {
        limits: Limits {
            max_total_bytes: 1_000_000,
            ..Limits::default()
        },
        ..ArchiveSettings::default()
    };
    let e = extract(&reg, &t.p("a.tar.gz"), Some(&t.p("o1")), false, &small).unwrap_err();
    assert!(matches!(e, Error::Unsafe { .. }), "{e}");
    // Razón de compresión sospechosa (3 MB de ceros en unos pocos KB).
    let ratio = ArchiveSettings {
        limits: Limits {
            max_ratio: 50,
            ratio_floor: 1000,
            ..Limits::default()
        },
        ..ArchiveSettings::default()
    };
    let e = extract(&reg, &t.p("a.tar.gz"), Some(&t.p("o2")), false, &ratio).unwrap_err();
    assert!(e.to_string().contains("bomba"), "{e}");
    // Cancelación antes de empezar y al comprimir.
    let cancel = ArchiveSettings::default();
    cancel.progress.cancel.store(true, Ordering::Relaxed);
    assert!(matches!(
        extract(&reg, &t.p("a.tar.gz"), Some(&t.p("o3")), false, &cancel),
        Err(Error::Cancelled)
    ));
    assert!(matches!(
        pack(&reg, &[t.p("p")], &t.p("b.zip"), &[], false, &cancel),
        Err(Error::Cancelled)
    ));
    assert!(matches!(
        test_archive(&reg, &t.p("a.tar.gz"), &cancel),
        Err(Error::Cancelled)
    ));
    assert_eq!(t.names("."), ["a.tar.gz", "p"]);
}

#[test]
fn un_documento_de_oficina_no_se_trata_como_zip() {
    let reg = archive_registry();
    let t = Tmp::new("office");
    fs::write(t.p("a.md"), "# Título\n\ntexto\n").unwrap();
    let r = crate::registry();
    crate::convert_file(
        &r,
        &crate::Request {
            input: t.p("a.md"),
            from: None,
            to: onwc_core::Format::Docx,
            output: None,
            opts: onwc_core::Options::default(),
            overwrite: false,
        },
    )
    .unwrap();
    assert!(t.p("a.docx").exists());
    assert!(
        detect_archive(&reg, &t.p("a.docx")).is_none(),
        "un DOCX no es un contenedor"
    );
    pack(&reg, &[t.p("a.md")], &t.p("b.zip"), &[], false, &st()).unwrap();
    assert!(detect_archive(&reg, &t.p("b.zip")).is_some());
}

#[test]
fn rar_da_un_mensaje_claro_y_lo_desconocido_tambien() {
    let reg = archive_registry();
    let t = Tmp::new("rar");
    fs::write(t.p("a.rar"), b"Rar!\x1a\x07\x01\x00resto").unwrap();
    let e = extract(&reg, &t.p("a.rar"), None, false, &st())
        .unwrap_err()
        .to_string();
    assert!(e.contains("RAR") && e.contains("7-Zip"), "{e}");
    fs::write(t.p("x.dat"), b"nada de nada").unwrap();
    let e = extract(&reg, &t.p("x.dat"), None, false, &st())
        .unwrap_err()
        .to_string();
    assert!(e.contains("no es un archivo comprimido"), "{e}");
    let e = pack(&reg, &[t.p("x.dat")], &t.p("y.rar"), &[], false, &st())
        .unwrap_err()
        .to_string();
    assert!(e.contains("RAR"), "{e}");
}

#[test]
fn pack_nunca_reemplaza_una_entrada_explicita() {
    let t = Tmp::new("entrada");
    for name in ["a.zip", "a.gz"] {
        let input = t.p(name);
        fs::write(&input, b"original").unwrap();
        assert!(pack(
            &archive_registry(),
            std::slice::from_ref(&input),
            &t.p(&format!("./{name}")),
            &[],
            true,
            &st()
        )
        .is_err());
        assert_eq!(fs::read(input).unwrap(), b"original");
    }
}

#[test]
fn un_tar_con_trailer_truncado_no_se_publica() {
    let reg = archive_registry();
    let t = Tmp::new("trailer");
    fs::write(t.p("doc"), "hola").unwrap();
    for ext in ["gz", "xz", "bz2", "zst"] {
        let path = t.p(&format!("a.tar.{ext}"));
        pack(&reg, &[t.p("doc")], &path, &[], false, &st()).unwrap();
        test_archive(&reg, &path, &st()).unwrap();
        let f = fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(f.metadata().unwrap().len() - 4).unwrap();
        drop(f);
        assert!(test_archive(&reg, &path, &st()).is_err(), "{ext}");
        assert!(extract(&reg, &path, Some(&t.p("out")), false, &st()).is_err());
        assert!(repack(&reg, &path, &t.p("out.zip"), false, &st()).is_err());
        assert!(!t.p("out").exists() && !t.p("out.zip").exists());
    }
}

#[test]
fn fusion_revierte_cambios_si_falla_un_movimiento_posterior() {
    let t = Tmp::new("rollback");
    fs::create_dir(t.p("dest")).unwrap();
    fs::write(t.p("dest/a"), "original").unwrap();
    fs::write(t.p("a"), "nuevo").unwrap();
    let plan = vec![
        Move {
            from: t.p("a"),
            to: t.p("dest/a"),
            replace: true,
        },
        Move {
            from: t.p("falta"),
            to: t.p("dest/b"),
            replace: false,
        },
    ];
    assert!(apply_merge(plan, &t.p("dest"), &Progress::default()).is_err());
    assert_eq!(fs::read(t.p("dest/a")).unwrap(), b"original");
    assert_eq!(t.names("dest"), ["a"]);
}
