//! Interoperabilidad con los programas de referencia del sistema (gzip, bzip2, xz, zstd, tar,
//! zip/unzip y 7z). Si falta uno, la prueba se salta, salvo con `ONWC_REQUIRE_TOOLS=1`.
mod support;
use onwc_core::archive::{ArchiveKind, ArchiveOptions, Compression, EntryKind, Output};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
    process::Command,
};
use support::*;

fn run(cmd: &mut Command) -> Vec<u8> {
    let o = cmd.output().expect("no se pudo ejecutar el programa");
    assert!(
        o.status.success(),
        "{cmd:?} falló: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    o.stdout
}

fn ours_compress(c: Compression, data: &[u8], level: Option<u32>, threads: usize) -> Vec<u8> {
    let reg = registry();
    let t = Tmp::new(&format!("oc-{}-{threads}", c.extension()));
    let out = fs::File::create(t.join("o")).unwrap();
    let mut w = reg
        .layer(c)
        .unwrap()
        .writer(Box::new(out), level, threads)
        .unwrap();
    w.write_all(data).unwrap();
    w.finish().unwrap();
    fs::read(t.join("o")).unwrap()
}

fn ours_decompress(c: Compression, data: &[u8]) -> Vec<u8> {
    let reg = registry();
    let mut r = reg.layer(c).unwrap().reader(Box::new(data)).unwrap();
    let mut v = Vec::new();
    r.read_to_end(&mut v).unwrap();
    v
}

#[test]
fn las_capas_se_leen_con_los_programas_de_referencia_y_al_reves() {
    let data = sample(4_500_000, 11); // más de un trozo de zstd (4 MiB)
    for (c, prog, args) in [
        (Compression::Gz, "gzip", &["-dc"][..]),
        (Compression::Bz2, "bzip2", &["-dc"]),
        (Compression::Xz, "xz", &["-dc"]),
        (Compression::Zst, "zstd", &["-dc", "-q"]),
    ] {
        let exe = need!(prog);
        let t = Tmp::new(&format!("cap-{prog}"));
        // Nuestra salida → el programa de referencia.
        let ours = ours_compress(c, &data, None, 1);
        fs::write(t.join("n"), &ours).unwrap();
        let got = run(Command::new(&exe).args(args).arg(t.join("n")));
        assert!(got == data, "{prog}: no lee lo que escribimos");
        // El programa de referencia → nuestra lectura.
        fs::write(t.join("d"), &data).unwrap();
        let theirs = run(Command::new(&exe).arg("-c").arg(t.join("d")));
        assert!(
            ours_decompress(c, &theirs) == data,
            "{prog}: no leemos lo suyo"
        );
    }
}

#[test]
fn xz_y_gzip_en_varios_hilos_y_niveles_se_leen_con_xz() {
    let xz = need!("xz");
    let data = sample(3_000_000, 5);
    let t = Tmp::new("xzmt");
    for (level, threads) in [(0, 1), (6, 1), (3, 4)] {
        fs::write(
            t.join("n.xz"),
            ours_compress(Compression::Xz, &data, Some(level), threads),
        )
        .unwrap();
        run(Command::new(&xz).arg("-t").arg(t.join("n.xz")));
        assert!(
            run(Command::new(&xz).arg("-dc").arg(t.join("n.xz"))) == data,
            "nivel {level} hilos {threads}"
        );
    }
}

#[test]
fn tar_nuestro_lo_extrae_gnu_tar_y_el_suyo_lo_leemos() {
    let tar = need!("tar");
    let reg = registry();
    let t = Tmp::new("tar");
    let want = tree();
    write_archive(
        &reg,
        ArchiveKind::Tar,
        &t.join("n.tar"),
        &want,
        &ArchiveOptions::default(),
    );
    run(Command::new(&tar).arg("-tf").arg(t.join("n.tar")));
    fs::create_dir_all(t.join("x")).unwrap();
    run(Command::new(&tar)
        .arg("-xf")
        .arg(t.join("n.tar"))
        .arg("-C")
        .arg(t.join("x")));
    for (m, d) in &want {
        // El `tar.exe` de Windows (bsdtar) usa la página de códigos del sistema y estropea los
        // nombres no ASCII. Nuestro manejo de Unicode se comprueba en las pruebas de ida y vuelta.
        if cfg!(windows) && !m.path.is_ascii() {
            continue;
        }
        let p = t.join("x").join(m.path.trim_end_matches('/'));
        match m.kind {
            EntryKind::File => {
                let got = fs::read(&p).unwrap_or_else(|e| {
                    panic!("{} ({} caracteres): {e}", p.display(), p.as_os_str().len())
                });
                assert!(got == *d, "{}", m.path)
            }
            EntryKind::Dir => assert!(p.is_dir(), "{}", m.path),
            EntryKind::Symlink => {
                assert_eq!(
                    fs::read_link(&p).unwrap().to_str(),
                    m.link_target.as_deref()
                )
            }
            _ => {}
        }
    }
    // GNU tar → nuestra lectura, con nombres largos y Unicode.
    let src = t.join("src");
    // En Windows solo ASCII, por la misma razón que arriba.
    let dir = if cfg!(windows) { "n/jp" } else { "ñ/日本" };
    fs::create_dir_all(src.join(dir)).unwrap();
    let long = "l".repeat(120);
    fs::write(src.join(format!("{dir}/{long}.txt")), b"largo").unwrap();
    fs::write(src.join("a b.txt"), b"espacio").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("a b.txt", src.join("enlace")).unwrap();
    run(Command::new(&tar)
        .arg("-cf")
        .arg(t.join("g.tar"))
        .arg("-C")
        .arg(&src)
        .arg("."));
    let got = read_archive(
        &reg,
        ArchiveKind::Tar,
        &t.join("g.tar"),
        &ArchiveOptions::default(),
    )
    .unwrap();
    let names: Vec<_> = got
        .iter()
        .map(|(m, _)| m.path.trim_start_matches("./").to_string())
        .collect();
    assert!(names.contains(&format!("{dir}/{long}.txt")), "{names:?}");
    let spaced = got
        .iter()
        .find(|(m, _)| m.path.ends_with("a b.txt"))
        .unwrap();
    assert_eq!(spaced.1, b"espacio");
}

#[test]
fn tar_gz_y_tar_xz_nuestros_los_extrae_tar() {
    let tar = need!("tar");
    let reg = registry();
    let t = Tmp::new("targz");
    let want: Vec<Entry> = tree()
        .into_iter()
        .filter(|(m, _)| m.size < 100_000)
        .collect();
    write_archive(
        &reg,
        ArchiveKind::Tar,
        &t.join("n.tar"),
        &want,
        &ArchiveOptions::default(),
    );
    let raw = fs::read(t.join("n.tar")).unwrap();
    for (c, flag, ext) in [
        (Compression::Gz, "-z", "tar.gz"),
        (Compression::Xz, "-J", "tar.xz"),
        (Compression::Bz2, "-j", "tar.bz2"),
    ] {
        let f = t.join(&format!("n.{ext}"));
        fs::write(&f, ours_compress(c, &raw, None, 1)).unwrap();
        let out = t.join(&format!("x-{ext}"));
        fs::create_dir_all(&out).unwrap();
        run(Command::new(&tar)
            .arg("-x")
            .arg(flag)
            .arg("-f")
            .arg(&f)
            .arg("-C")
            .arg(&out));
        assert_eq!(
            fs::read(out.join("d/a.txt")).unwrap(),
            b"hola mundo\n",
            "{ext}"
        );
    }
}

fn dirs_equal(dir: &Path, want: &[Entry]) {
    for (m, d) in want.iter().filter(|(m, _)| m.kind == EntryKind::File) {
        assert!(fs::read(dir.join(&m.path)).unwrap() == *d, "{}", m.path);
    }
}

#[test]
fn zip_nuestro_lo_prueba_y_extrae_unzip_y_el_suyo_lo_leemos() {
    let unzip = need!("unzip");
    let zip = need!("zip");
    let reg = registry();
    let t = Tmp::new("zip");
    let want = tree();
    write_archive(
        &reg,
        ArchiveKind::Zip,
        &t.join("n.zip"),
        &want,
        &ArchiveOptions::default(),
    );
    run(Command::new(&unzip).arg("-tq").arg(t.join("n.zip")));
    fs::create_dir_all(t.join("x")).unwrap();
    run(Command::new(&unzip)
        .arg("-q")
        .arg(t.join("n.zip"))
        .arg("-d")
        .arg(t.join("x")));
    dirs_equal(&t.join("x"), &want);
    // zip → nosotros.
    let src = t.join("src");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::write(src.join("sub/a.txt"), b"contenido a").unwrap();
    fs::write(src.join("b.bin"), sample(200_000, 2)).unwrap();
    run(Command::new(&zip)
        .current_dir(&src)
        .args(["-qr", "../z.zip", "."]));
    let got = read_archive(
        &reg,
        ArchiveKind::Zip,
        &t.join("z.zip"),
        &ArchiveOptions::default(),
    )
    .unwrap();
    let find = |n: &str| {
        got.iter()
            .find(|(m, _)| m.path.trim_start_matches("./") == n)
            .unwrap()
    };
    assert_eq!(find("sub/a.txt").1, b"contenido a");
    assert!(find("b.bin").1 == sample(200_000, 2));
}

#[test]
fn zip_con_contrasena_aes_se_intercambia_con_7z() {
    let sz = need!("7z");
    let reg = registry();
    let t = Tmp::new("zipaes");
    let want = vec![(
        onwc_core::archive::EntryMeta::file("s.txt", 5),
        b"hola\n".to_vec(),
    )];
    let o = ArchiveOptions {
        password: Some("p4ss".into()),
        ..Default::default()
    };
    write_archive(&reg, ArchiveKind::Zip, &t.join("n.zip"), &want, &o);
    fs::create_dir_all(t.join("x")).unwrap();
    run(Command::new(&sz)
        .arg("x")
        .arg("-y")
        .arg("-pp4ss")
        .arg(format!("-o{}", t.join("x").display()))
        .arg(t.join("n.zip")));
    assert_eq!(fs::read(t.join("x/s.txt")).unwrap(), b"hola\n");
    // 7z → nosotros.
    fs::write(t.join("in.txt"), b"desde 7z").unwrap();
    run(Command::new(&sz).current_dir(&t.0).args([
        "a",
        "-tzip",
        "-ppw2",
        "-mem=AES256",
        "-y",
        "z7.zip",
        "in.txt",
    ]));
    let o = ArchiveOptions {
        password: Some("pw2".into()),
        ..Default::default()
    };
    let got = read_archive(&reg, ArchiveKind::Zip, &t.join("z7.zip"), &o).unwrap();
    assert_eq!(got[0].1, b"desde 7z");
}

#[test]
fn zip_en_salida_sin_busqueda_da_un_error_claro() {
    let reg = registry();
    let e = reg
        .container(ArchiveKind::Zip)
        .unwrap()
        .create(
            Output::Stream(Box::new(Vec::new())),
            &ArchiveOptions::default(),
        )
        .err()
        .unwrap();
    assert!(e.to_string().contains("archivo de salida"), "{e}");
}

#[test]
fn sevenz_nuestro_lo_prueba_y_extrae_7z_y_el_suyo_lo_leemos() {
    let sz = need!("7z");
    let reg = registry();
    let t = Tmp::new("7z");
    let want = tree();
    for (name, level, threads) in [("a", None, 1), ("mt", Some(5), 3), ("copia", Some(0), 1)] {
        let o = ArchiveOptions {
            level,
            threads,
            ..Default::default()
        };
        let p = t.join(&format!("{name}.7z"));
        write_archive(&reg, ArchiveKind::SevenZ, &p, &want, &o);
        run(Command::new(&sz).arg("t").arg(&p));
        let x = t.join(&format!("x-{name}"));
        fs::create_dir_all(&x).unwrap();
        run(Command::new(&sz)
            .arg("x")
            .arg("-y")
            .arg(format!("-o{}", x.display()))
            .arg(&p));
        dirs_equal(&x, &want);
    }
    // Con contraseña (y nombres cifrados): 7z la acepta y lee lo mismo.
    let o = ArchiveOptions {
        password: Some("p4ss_ñ".into()),
        ..Default::default()
    };
    write_archive(&reg, ArchiveKind::SevenZ, &t.join("c.7z"), &want, &o);
    run(Command::new(&sz)
        .arg("t")
        .arg("-pp4ss_ñ")
        .arg(t.join("c.7z")));
    let out = Command::new(&sz)
        .arg("t")
        .arg("-pmala")
        .arg(t.join("c.7z"))
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "7z no debe abrirlo con otra contraseña"
    );

    // 7z → nosotros, con cada método y sólido o no.
    let src = t.join("src");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::write(src.join("sub/a.txt"), b"contenido a").unwrap();
    fs::write(src.join("vacio"), b"").unwrap();
    fs::write(src.join("b.bin"), sample(300_000, 2)).unwrap();
    fs::write(src.join("t.txt"), "texto repetido ".repeat(5000)).unwrap();
    for (i, args) in [
        vec!["-m0=lzma2", "-ms=on"],
        vec!["-m0=lzma2", "-ms=off"],
        vec!["-m0=lzma"],
        vec!["-m0=ppmd"],
        vec!["-m0=bzip2"],
        vec!["-m0=copy"],
        vec!["-mf=BCJ", "-m1=lzma2"],
        vec!["-mhe=on", "-pw9", "-m0=lzma2"],
    ]
    .iter()
    .enumerate()
    {
        let p = t.join(&format!("s{i}.7z"));
        run(Command::new(&sz)
            .current_dir(&src)
            .args(["a", "-y", "-bso0", "-bsp0"])
            .args(args)
            .arg(&p)
            .arg("."));
        let o = ArchiveOptions {
            password: args
                .iter()
                .any(|a| a.starts_with("-p"))
                .then(|| "w9".to_string()),
            ..Default::default()
        };
        let o = if o.password.is_some() {
            ArchiveOptions {
                password: Some("w9".into()),
                ..o
            }
        } else {
            o
        };
        let got = read_archive(&reg, ArchiveKind::SevenZ, &p, &o)
            .unwrap_or_else(|e| panic!("{args:?}: {e}"));
        let find = |n: &str| {
            got.iter()
                .find(|(m, _)| m.path.trim_start_matches("./").trim_end_matches('/') == n)
                .unwrap_or_else(|| panic!("{args:?}: falta {n}"))
        };
        assert_eq!(find("sub/a.txt").1, b"contenido a", "{args:?}");
        assert!(find("b.bin").1 == sample(300_000, 2), "{args:?}");
        assert_eq!(find("t.txt").1.len(), 75_000, "{args:?}");
        assert_eq!(find("vacio").0.size, 0);
        assert_eq!(find("sub").0.kind, onwc_core::archive::EntryKind::Dir);
    }
}
