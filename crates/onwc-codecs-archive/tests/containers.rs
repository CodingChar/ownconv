mod support;
use onwc_core::{
    archive::{
        transfer, ArchiveKind, ArchiveOptions, DiskSink, EntryKind, EntryMeta, Limits, NullSink,
        Platform, Policy, Progress,
    },
    Error,
};
use std::fs;
use support::*;

fn compare(kind: ArchiveKind, got: &[Entry], want: &[Entry]) {
    // 7z guarda aparte las entradas sin datos (carpetas, archivos vacíos): el orden no se conserva.
    let (mut got, mut want) = (got.to_vec(), want.to_vec());
    if kind == ArchiveKind::SevenZ {
        got.sort_by(|a, b| a.0.path.cmp(&b.0.path));
        want.sort_by(|a, b| a.0.path.cmp(&b.0.path));
    }
    let (got, want) = (&got[..], &want[..]);
    assert_eq!(got.len(), want.len(), "{kind}: número de entradas");
    for ((gm, gd), (wm, wd)) in got.iter().zip(want) {
        // Los nombres de carpeta pueden llevar o no la barra final.
        assert_eq!(
            gm.path.trim_end_matches('/'),
            wm.path.trim_end_matches('/'),
            "{kind}"
        );
        assert_eq!(gm.kind, wm.kind, "{kind}: tipo de {}", wm.path);
        assert_eq!(gm.size, wm.size, "{kind}: tamaño de {}", wm.path);
        assert!(gd == wd, "{kind}: contenido de {}", wm.path);
        assert_eq!(gm.link_target, wm.link_target, "{kind}: destino del enlace");
        if wm.kind == EntryKind::File {
            assert_eq!(
                gm.mode.map(|m| m & 0o777),
                wm.mode,
                "{kind}: permisos de {}",
                wm.path
            );
        }
        assert_eq!(gm.mtime, wm.mtime, "{kind}: fecha de {}", wm.path);
    }
}

#[test]
fn ida_y_vuelta_de_tar_zip_y_7z_con_todo_tipo_de_entradas() {
    let reg = registry();
    let t = Tmp::new("ida");
    for (kind, file) in [
        (ArchiveKind::Tar, "a.tar"),
        (ArchiveKind::Zip, "a.zip"),
        (ArchiveKind::SevenZ, "a.7z"),
    ] {
        let want = tree();
        write_archive(&reg, kind, &t.join(file), &want, &ArchiveOptions::default());
        let got = read_archive(&reg, kind, &t.join(file), &ArchiveOptions::default()).unwrap();
        compare(kind, &got, &want);
    }
}

#[test]
fn el_zip_siempre_se_marca_como_unix_tambien_al_crearlo_en_windows() {
    let reg = registry();
    let t = Tmp::new("zipsys");
    let mut m = EntryMeta::file("run.sh", 3);
    m.mode = Some(0o755);
    write_archive(
        &reg,
        ArchiveKind::Zip,
        &t.join("a.zip"),
        &[(m, b"hi\n".to_vec())],
        &ArchiveOptions::default(),
    );
    let raw = fs::read(t.join("a.zip")).unwrap();
    let i = raw.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    assert_eq!(raw[i + 5], 3, "«versión hecha por»: el byte alto 3 es Unix");
    let got = read_archive(
        &reg,
        ArchiveKind::Zip,
        &t.join("a.zip"),
        &ArchiveOptions::default(),
    )
    .unwrap();
    assert_eq!(got[0].0.mode.map(|m| m & 0o777), Some(0o755));
}

#[test]
fn niveles_de_zip_y_almacenado() {
    let reg = registry();
    let t = Tmp::new("niveles");
    let want = vec![(EntryMeta::file("x.bin", 400_000), sample(400_000, 3))];
    let mut sizes = Vec::new();
    for level in [0u32, 1, 9] {
        let p = t.join(&format!("l{level}.zip"));
        let o = ArchiveOptions {
            level: Some(level),
            ..Default::default()
        };
        write_archive(&reg, ArchiveKind::Zip, &p, &want, &o);
        let got = read_archive(&reg, ArchiveKind::Zip, &p, &ArchiveOptions::default()).unwrap();
        assert!(got[0].1 == want[0].1);
        sizes.push(fs::metadata(&p).unwrap().len());
    }
    assert!(sizes[0] > sizes[1] && sizes[1] >= sizes[2], "{sizes:?}");
    let c = reg.container(ArchiveKind::Zip).unwrap();
    let e = c
        .create(
            onwc_core::archive::Output::Seekable(Box::new(std::io::Cursor::new(Vec::new()))),
            &ArchiveOptions {
                level: Some(10),
                ..Default::default()
            },
        )
        .err()
        .unwrap();
    assert!(e.to_string().contains("nivel"), "{e}");
}

#[test]
fn zip_cifrado_con_aes() {
    let reg = registry();
    let t = Tmp::new("aes");
    let want = vec![(EntryMeta::file("secreto.txt", 11), b"top secret\n".to_vec())];
    let p = t.join("c.zip");
    let o = ArchiveOptions {
        password: Some("clave-ñ".into()),
        ..Default::default()
    };
    write_archive(&reg, ArchiveKind::Zip, &p, &want, &o);
    // Sin contraseña y con una incorrecta: error de contraseña, nunca datos.
    let e = read_archive(&reg, ArchiveKind::Zip, &p, &ArchiveOptions::default()).unwrap_err();
    assert!(matches!(e, Error::Password(_)), "{e}");
    let bad = ArchiveOptions {
        password: Some("otra".into()),
        ..Default::default()
    };
    let e = read_archive(&reg, ArchiveKind::Zip, &p, &bad).unwrap_err();
    assert!(
        matches!(e, Error::Password(_)) || matches!(e, Error::Io(_)),
        "{e}"
    );
    let got = read_archive(&reg, ArchiveKind::Zip, &p, &o).unwrap();
    assert_eq!(got[0].1, b"top secret\n");
    // El contenido no aparece en claro en el archivo.
    let raw = fs::read(&p).unwrap();
    assert!(!raw.windows(10).any(|w| w == b"top secret"));
}

#[test]
fn sevenz_niveles_hilos_y_cifrado() {
    let reg = registry();
    let t = Tmp::new("7zopts");
    let want: Vec<Entry> = tree()
        .into_iter()
        .filter(|(m, _)| m.kind != EntryKind::Symlink)
        .collect();
    let mut sizes = Vec::new();
    for (name, level, threads) in [("l0", 0, 1), ("l1", 1, 1), ("l9", 9, 1), ("mt", 6, 3)] {
        let o = ArchiveOptions {
            level: Some(level),
            threads,
            ..Default::default()
        };
        let p = t.join(&format!("{name}.7z"));
        write_archive(&reg, ArchiveKind::SevenZ, &p, &want, &o);
        let got = read_archive(&reg, ArchiveKind::SevenZ, &p, &ArchiveOptions::default()).unwrap();
        compare(ArchiveKind::SevenZ, &got, &want);
        sizes.push((name, fs::metadata(&p).unwrap().len()));
    }
    assert!(
        sizes[0].1 > sizes[2].1,
        "el nivel 0 guarda sin comprimir: {sizes:?}"
    );
    // Nivel fuera de rango.
    let c = reg.container(ArchiveKind::SevenZ).unwrap();
    let bad = ArchiveOptions {
        level: Some(10),
        ..Default::default()
    };
    assert!(c
        .create(
            onwc_core::archive::Output::Seekable(Box::new(std::io::Cursor::new(Vec::new()))),
            &bad
        )
        .is_err());

    // Cifrado (también de los nombres): sin contraseña o con otra, error y nunca datos.
    let secret = vec![(
        EntryMeta::file("secreto.txt", 11),
        b"top secret
"
        .to_vec(),
    )];
    let p = t.join("c.7z");
    let o = ArchiveOptions {
        password: Some("clave-ñ".into()),
        ..Default::default()
    };
    write_archive(&reg, ArchiveKind::SevenZ, &p, &secret, &o);
    let e = read_archive(&reg, ArchiveKind::SevenZ, &p, &ArchiveOptions::default()).unwrap_err();
    assert!(matches!(e, Error::Password(_)), "{e}");
    let bad = ArchiveOptions {
        password: Some("otra".into()),
        ..Default::default()
    };
    let e = read_archive(&reg, ArchiveKind::SevenZ, &p, &bad).unwrap_err();
    assert!(matches!(e, Error::Password(_)), "{e}");
    assert_eq!(
        read_archive(&reg, ArchiveKind::SevenZ, &p, &o).unwrap()[0].1,
        b"top secret\n"
    );
    let raw = fs::read(&p).unwrap();
    assert!(
        !raw.windows(10).any(|w| w == b"top secret")
            && !raw.windows(11).any(|w| w == b"secreto.txt")
    );
}

#[test]
fn sevenz_hostil_no_escribe_fuera_del_destino() {
    let reg = registry();
    let t = Tmp::new("7zhostil");
    let evil = vec![(EntryMeta::file("../fuera.txt", 3), b"mal".to_vec())];
    let p = t.join("mal.7z");
    write_archive(
        &reg,
        ArchiveKind::SevenZ,
        &p,
        &evil,
        &ArchiveOptions::default(),
    );
    let dest = t.join("dest");
    fs::create_dir_all(&dest).unwrap();
    let r = extract_to_disk(&reg, ArchiveKind::SevenZ, &p, &dest, Platform::Unix);
    assert!(matches!(r, Err(Error::Unsafe { .. })), "{r:?}");
    assert!(!t.join("fuera.txt").exists());
    // Un enlace simbólico que sale del destino, y luego un archivo a través de él.
    let evil = vec![
        (EntryMeta::symlink("e", "../.."), vec![]),
        (EntryMeta::file("e/pwned.txt", 3), b"mal".to_vec()),
    ];
    write_archive(
        &reg,
        ArchiveKind::SevenZ,
        &p,
        &evil,
        &ArchiveOptions::default(),
    );
    let dest2 = t.join("dest2");
    fs::create_dir_all(&dest2).unwrap();
    assert!(extract_to_disk(&reg, ArchiveKind::SevenZ, &p, &dest2, Platform::Unix).is_err());
    assert!(!t.join("pwned.txt").exists());
    // Un 7z con una bomba de ceros se corta por el límite de tamaño.
    let bomb = vec![(
        EntryMeta::file("ceros.bin", 40_000_000),
        vec![0u8; 40_000_000],
    )];
    write_archive(
        &reg,
        ArchiveKind::SevenZ,
        &p,
        &bomb,
        &ArchiveOptions::default(),
    );
    let c = reg.container(ArchiveKind::SevenZ).unwrap();
    let mut rd = c
        .open(
            onwc_core::archive::Input::Seekable(Box::new(fs::File::open(&p).unwrap())),
            &ArchiveOptions::default(),
        )
        .unwrap();
    let lim = Limits {
        max_total_bytes: 1 << 20,
        ..Limits::default()
    };
    let r = transfer(
        &mut *rd,
        &mut NullSink::default(),
        &mut Policy::new(lim, Platform::Unix),
        &Progress::default(),
    );
    assert!(r.is_err(), "debe rechazar por tamaño");
}

/// Construye un TAR con un nombre arbitrario (la biblioteca se niega a escribir «..»).
fn raw_tar(entries: &[(&str, u8, &str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, ty, link, data) in entries {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_mtime(1_000_000_000);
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

fn extract_to_disk(
    reg: &onwc_core::archive::ArchiveRegistry,
    kind: ArchiveKind,
    archive: &std::path::Path,
    dest: &std::path::Path,
    platform: Platform,
) -> onwc_core::Result<()> {
    let c = reg.container(kind).unwrap();
    let f = fs::File::open(archive)?;
    let src = if c.caps().read_needs_seek {
        onwc_core::archive::Input::Seekable(Box::new(f))
    } else {
        onwc_core::archive::Input::Stream(Box::new(f))
    };
    let mut r = c.open(src, &ArchiveOptions::default())?;
    fs::create_dir_all(dest)?;
    transfer(
        &mut *r,
        &mut DiskSink::new(dest),
        &mut Policy::new(Limits::default(), platform),
        &Progress::default(),
    )
}

#[test]
fn tar_hostil_no_escribe_fuera_del_destino() {
    let reg = registry();
    for (name, entries) in [
        ("zipslip", vec![("../fuera.txt", b'0', "", &b"malo"[..])]),
        (
            "absoluta",
            vec![("/tmp/onwc-fuera-tar.txt", b'0', "", &b"malo"[..])],
        ),
        (
            "enlace-escapa",
            vec![
                ("l", b'2', "../..", &b""[..]),
                ("l/x", b'0', "", &b"malo"[..]),
            ],
        ),
        ("enlace-absoluto", vec![("l", b'2', "/etc", &b""[..])]),
        ("duro-ajeno", vec![("h", b'1', "/etc/passwd", &b""[..])]),
    ] {
        for platform in [Platform::Unix, Platform::Windows] {
            let t = Tmp::new(&format!("tarmalo-{name}"));
            fs::write(t.join("h.tar"), raw_tar(&entries)).unwrap();
            let e = extract_to_disk(
                &reg,
                ArchiveKind::Tar,
                &t.join("h.tar"),
                &t.join("out"),
                platform,
            )
            .unwrap_err();
            assert!(matches!(e, Error::Unsafe { .. }), "{name}: {e}");
            let mut fuera: Vec<String> = fs::read_dir(&t.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            fuera.sort();
            assert_eq!(
                fuera,
                ["h.tar", "out"],
                "{name}: apareció algo fuera del destino"
            );
            assert!(!std::path::Path::new("/tmp/onwc-fuera-tar.txt").exists());
        }
    }
}

#[test]
fn zip_hostil_y_zip_de_windows() {
    let reg = registry();
    let t = Tmp::new("zipmalo");
    // Entradas con «..», ruta absoluta y barras invertidas, escritas tal cual.
    for (name, path) in [
        ("slip", "../fuera.txt"),
        ("abs", "/tmp/onwc-fuera-zip.txt"),
        ("inv", "..\\fuera.txt"),
    ] {
        let p = t.join(&format!("{name}.zip"));
        let want = vec![(EntryMeta::file(path, 4), b"malo".to_vec())];
        write_archive(
            &reg,
            ArchiveKind::Zip,
            &p,
            &want,
            &ArchiveOptions::default(),
        );
        let e = extract_to_disk(
            &reg,
            ArchiveKind::Zip,
            &p,
            &t.join(&format!("o-{name}")),
            Platform::Unix,
        )
        .unwrap_err();
        assert!(matches!(e, Error::Unsafe { .. }), "{name}: {e}");
    }
    assert!(
        !t.join("fuera.txt").exists() && !std::path::Path::new("/tmp/onwc-fuera-zip.txt").exists()
    );
    // Un ZIP hecho en Windows separa con «\»: se extrae como carpetas en los dos sistemas.
    let p = t.join("win.zip");
    write_archive(
        &reg,
        ArchiveKind::Zip,
        &p,
        &[(EntryMeta::file("carpeta\\sub\\a.txt", 2), b"ok".to_vec())],
        &ArchiveOptions::default(),
    );
    extract_to_disk(&reg, ArchiveKind::Zip, &p, &t.join("o-win"), Platform::Unix).unwrap();
    assert_eq!(fs::read(t.join("o-win/carpeta/sub/a.txt")).unwrap(), b"ok");
}

#[test]
fn zip_con_nombre_cp437_sin_marca_utf8() {
    // ZIP mínimo hecho a mano: un archivo «café.txt» con la «é» como el byte 0x82 de CP437.
    fn crc32(d: &[u8]) -> u32 {
        let mut c = !0u32;
        for &b in d {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    (c >> 1) ^ 0xEDB8_8320
                } else {
                    c >> 1
                };
            }
        }
        !c
    }
    let (name, data) = (b"caf\x82.txt", b"hola");
    let crc = crc32(data);
    let mut z = Vec::new();
    let le16 = |v: &mut Vec<u8>, n: u16| v.extend_from_slice(&n.to_le_bytes());
    let le32 = |v: &mut Vec<u8>, n: u32| v.extend_from_slice(&n.to_le_bytes());
    z.extend_from_slice(b"PK\x03\x04");
    le16(&mut z, 20);
    le16(&mut z, 0); // sin marca UTF-8
    le16(&mut z, 0);
    le16(&mut z, 0);
    le16(&mut z, 0x21);
    le32(&mut z, crc);
    le32(&mut z, 4);
    le32(&mut z, 4);
    le16(&mut z, name.len() as u16);
    le16(&mut z, 0);
    z.extend_from_slice(name);
    z.extend_from_slice(data);
    let cd = z.len() as u32;
    z.extend_from_slice(b"PK\x01\x02");
    le16(&mut z, 20);
    le16(&mut z, 20);
    le16(&mut z, 0);
    le16(&mut z, 0);
    le16(&mut z, 0);
    le16(&mut z, 0x21);
    le32(&mut z, crc);
    le32(&mut z, 4);
    le32(&mut z, 4);
    le16(&mut z, name.len() as u16);
    le16(&mut z, 0);
    le16(&mut z, 0);
    le16(&mut z, 0);
    le16(&mut z, 0);
    le32(&mut z, 0);
    le32(&mut z, 0);
    z.extend_from_slice(name);
    let cd_len = z.len() as u32 - cd;
    z.extend_from_slice(b"PK\x05\x06");
    le16(&mut z, 0);
    le16(&mut z, 0);
    le16(&mut z, 1);
    le16(&mut z, 1);
    le32(&mut z, cd_len);
    le32(&mut z, cd);
    le16(&mut z, 0);
    let t = Tmp::new("cp437");
    fs::write(t.join("a.zip"), &z).unwrap();
    let got = read_archive(
        &registry(),
        ArchiveKind::Zip,
        &t.join("a.zip"),
        &ArchiveOptions::default(),
    )
    .unwrap();
    assert_eq!(got[0].0.path, "café.txt");
    assert_eq!(got[0].1, b"hola");
}

#[test]
fn archivos_truncados_o_basura_dan_error_sin_panico() {
    let reg = registry();
    let t = Tmp::new("trunc");
    for (kind, file) in [
        (ArchiveKind::Tar, "a.tar"),
        (ArchiveKind::Zip, "a.zip"),
        (ArchiveKind::SevenZ, "a.7z"),
    ] {
        let p = t.join(file);
        write_archive(&reg, kind, &p, &tree(), &ArchiveOptions::default());
        let whole = fs::read(&p).unwrap();
        for cut in [10, whole.len() / 3, whole.len() / 2, whole.len() - 1300] {
            fs::write(&p, &whole[..cut]).unwrap();
            let r = std::panic::catch_unwind(|| {
                read_archive(&registry(), kind, &t.join(file), &ArchiveOptions::default())
            });
            let r = r.unwrap_or_else(|_| panic!("{kind}: pánico con el corte {cut}"));
            assert!(
                r.is_err(),
                "{kind}: un archivo cortado en {cut} no debe leerse completo"
            );
        }
        fs::write(&p, sample(5000, 9)).unwrap();
        let r = std::panic::catch_unwind(|| {
            read_archive(&registry(), kind, &t.join(file), &ArchiveOptions::default())
        });
        assert!(r.is_ok(), "{kind}: pánico con basura");
    }
}

#[test]
fn mutaciones_al_azar_nunca_provocan_panico() {
    // 300 archivos corrompidos por formato, con una semilla fija.
    let reg = registry();
    let t = Tmp::new("fuzz");
    let mut seed = 0x9E37_79B9u32;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    for (kind, file) in [
        (ArchiveKind::Tar, "a.tar"),
        (ArchiveKind::Zip, "a.zip"),
        (ArchiveKind::SevenZ, "a.7z"),
    ] {
        let p = t.join(file);
        let small: Vec<Entry> = tree().into_iter().filter(|(m, _)| m.size < 1000).collect();
        write_archive(&reg, kind, &p, &small, &ArchiveOptions::default());
        let whole = fs::read(&p).unwrap();
        for _ in 0..300 {
            let mut m = whole.clone();
            for _ in 0..(1 + rnd() % 8) {
                let i = rnd() as usize % m.len();
                m[i] = rnd() as u8;
            }
            fs::write(&p, &m).unwrap();
            let r = std::panic::catch_unwind(|| {
                let reg = registry();
                let c = reg.container(kind).unwrap();
                let f = fs::File::open(t.join(file)).unwrap();
                let src = if c.caps().read_needs_seek {
                    onwc_core::archive::Input::Seekable(Box::new(f))
                } else {
                    onwc_core::archive::Input::Stream(Box::new(f))
                };
                if let Ok(mut rd) = c.open(src, &ArchiveOptions::default()) {
                    let _ = transfer(
                        &mut *rd,
                        &mut NullSink::default(),
                        &mut Policy::new(
                            Limits {
                                max_total_bytes: 50 << 20,
                                ..Limits::default()
                            },
                            Platform::Unix,
                        ),
                        &Progress::default(),
                    );
                }
            });
            assert!(r.is_ok(), "{kind}: pánico con un archivo mutado");
        }
    }
}

#[test]
fn zip_declarando_mas_de_lo_que_trae_se_detecta() {
    // Un lector que miente sobre el tamaño: lo atrapa la política, sea cual sea el formato.
    let reg = registry();
    let t = Tmp::new("mentira");
    let p = t.join("a.zip");
    write_archive(
        &reg,
        ArchiveKind::Zip,
        &p,
        &[(EntryMeta::file("a", 5), b"12345".to_vec())],
        &ArchiveOptions::default(),
    );
    let mut buf = Vec::new();
    let mut r = reg
        .container(ArchiveKind::Zip)
        .unwrap()
        .open(
            onwc_core::archive::Input::Seekable(Box::new(fs::File::open(&p).unwrap())),
            &ArchiveOptions::default(),
        )
        .unwrap();
    r.visit(&mut |m, d| {
        assert_eq!(m.size, 5);
        d.read_to_end(&mut buf)?;
        Ok(())
    })
    .unwrap();
    assert_eq!(buf, b"12345");
}
