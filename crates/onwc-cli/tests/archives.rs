//! Pruebas de la CLI de archivos comprimidos: ejecutan el binario `onwc` de verdad.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn onwc() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_onwc"));
    // Nada de lo que se prueba debe poder quedarse esperando una respuesta en una terminal.
    c.stdin(std::process::Stdio::null());
    c
}

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("onwc-cliarch-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn project(d: &Path) -> PathBuf {
    let p = d.join("proyecto");
    fs::create_dir_all(p.join("sub")).unwrap();
    fs::create_dir_all(p.join("node_modules")).unwrap();
    fs::write(p.join("a.txt"), "hola\n").unwrap();
    fs::write(
        p.join("sub/b.bin"),
        (0..100_000u32).map(|i| (i % 211) as u8).collect::<Vec<_>>(),
    )
    .unwrap();
    fs::write(p.join("node_modules/m.js"), "x").unwrap();
    p
}

#[test]
fn empaquetar_listar_probar_y_extraer_en_cada_formato() {
    let d = tmpdir("ciclo");
    let p = project(&d);
    for ext in [
        "zip", "7z", "tar", "tar.gz", "tgz", "tar.bz2", "tar.xz", "tar.zst",
    ] {
        let a = d.join(format!("c.{ext}"));
        let o = onwc()
            .args(["pack", "-q", "-x", "node_modules", "-o"])
            .arg(&a)
            .arg(&p)
            .output()
            .unwrap();
        assert!(o.status.success(), "{ext}: {}", err(&o));
        let o = onwc().args(["list", "--json"]).arg(&a).output().unwrap();
        assert!(o.status.success(), "{ext}: {}", err(&o));
        let lines: Vec<serde_json::Value> = String::from_utf8_lossy(&o.stdout)
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let paths: Vec<&str> = lines.iter().map(|l| l["path"].as_str().unwrap()).collect();
        assert!(
            paths.contains(&"proyecto/sub/b.bin")
                && !paths.iter().any(|p| p.contains("node_modules")),
            "{ext}: {paths:?}"
        );
        let o = onwc().arg("test").arg(&a).output().unwrap();
        assert!(
            o.status.success() && String::from_utf8_lossy(&o.stdout).contains("correcto"),
            "{ext}: {}",
            err(&o)
        );
        let out = d.join(format!("ex-{ext}"));
        let o = onwc()
            .args(["unpack", "-q", "-o"])
            .arg(&out)
            .arg(&a)
            .output()
            .unwrap();
        assert!(o.status.success(), "{ext}: {}", err(&o));
        assert_eq!(
            fs::read(out.join("proyecto/a.txt")).unwrap(),
            b"hola\n",
            "{ext}"
        );
        assert!(
            fs::read(out.join("proyecto/sub/b.bin")).unwrap()
                == fs::read(p.join("sub/b.bin")).unwrap(),
            "{ext}"
        );
        assert!(!out.join("proyecto/node_modules").exists(), "{ext}");
    }
}

#[test]
fn no_sobrescribe_sin_force_y_los_codigos_de_salida_son_honestos() {
    let d = tmpdir("force");
    let p = project(&d);
    let a = d.join("c.zip");
    assert!(onwc()
        .args(["pack", "-q", "-o"])
        .arg(&a)
        .arg(&p)
        .status()
        .unwrap()
        .success());
    let o = onwc()
        .args(["pack", "-q", "-o"])
        .arg(&a)
        .arg(&p)
        .output()
        .unwrap();
    assert!(
        !o.status.success() && err(&o).contains("--force"),
        "{}",
        err(&o)
    );
    assert!(onwc()
        .args(["pack", "-q", "--force", "-o"])
        .arg(&a)
        .arg(&p)
        .status()
        .unwrap()
        .success());
    let out = d.join("out");
    assert!(onwc()
        .args(["unpack", "-q", "-o"])
        .arg(&out)
        .arg(&a)
        .status()
        .unwrap()
        .success());
    let o = onwc()
        .args(["unpack", "-q", "-o"])
        .arg(&out)
        .arg(&a)
        .output()
        .unwrap();
    assert!(
        !o.status.success() && err(&o).contains("ya existe"),
        "{}",
        err(&o)
    );
    assert!(onwc()
        .args(["unpack", "-q", "--force", "-o"])
        .arg(&out)
        .arg(&a)
        .status()
        .unwrap()
        .success());
    // Sin temporales sobrantes.
    let sobras: Vec<_> = fs::read_dir(&d)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("onwc-"))
        .collect();
    assert!(sobras.is_empty(), "{sobras:?}");
}

#[test]
fn zip_con_contrasena_desde_archivo() {
    let d = tmpdir("clave");
    let p = project(&d);
    fs::write(d.join("clave.txt"), "s3creta\n").unwrap();
    for ext in ["zip", "7z"] {
        let a = d.join(format!("c.{ext}"));
        let o = onwc()
            .args(["pack", "-q", "--password-file"])
            .arg(d.join("clave.txt"))
            .arg("-o")
            .arg(&a)
            .arg(&p)
            .output()
            .unwrap();
        assert!(o.status.success(), "{ext}: {}", err(&o));
        let o = onwc()
            .args(["unpack", "-q", "-o"])
            .arg(d.join(format!("sin-{ext}")))
            .arg(&a)
            .output()
            .unwrap();
        assert!(
            !o.status.success() && err(&o).contains("contraseña"),
            "{ext}: {}",
            err(&o)
        );
        assert!(!d.join(format!("sin-{ext}")).exists());
        let o = onwc()
            .args(["unpack", "-q", "--password-file"])
            .arg(d.join("clave.txt"))
            .arg("-o")
            .arg(d.join(format!("con-{ext}")))
            .arg(&a)
            .output()
            .unwrap();
        assert!(o.status.success(), "{ext}: {}", err(&o));
        assert_eq!(
            fs::read(d.join(format!("con-{ext}/proyecto/a.txt"))).unwrap(),
            b"hola\n"
        );
    }
    let a = d.join("c.zip");
    // Sin contraseña no extrae nada.
    let o = onwc()
        .args(["unpack", "-q", "-o"])
        .arg(d.join("x1"))
        .arg(&a)
        .output()
        .unwrap();
    assert!(
        !o.status.success() && err(&o).contains("contraseña"),
        "{}",
        err(&o)
    );
    assert!(!d.join("x1").exists());
    let o = onwc()
        .args(["unpack", "-q", "--password-file"])
        .arg(d.join("clave.txt"))
        .arg("-o")
        .arg(d.join("x2"))
        .arg(&a)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(fs::read(d.join("x2/proyecto/a.txt")).unwrap(), b"hola\n");
    // Contraseñas solo en ZIP, y nunca como argumento.
    let o = onwc()
        .args(["pack", "-q", "--password-file"])
        .arg(d.join("clave.txt"))
        .arg("-o")
        .arg(d.join("t.tar.gz"))
        .arg(&p)
        .output()
        .unwrap();
    assert!(!o.status.success() && err(&o).contains(".zip") && err(&o).contains(".7z"));
    let o = onwc()
        .args(["pack", "--password=abc", "-o", "x.zip", "a"])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(
        !o.status.success(),
        "una contraseña como argumento debe rechazarse"
    );
}

#[test]
fn la_contrasena_se_lee_de_la_entrada_estandar_si_no_hay_terminal() {
    use std::{io::Write, process::Stdio};
    let d = tmpdir("stdin");
    let p = project(&d);
    let a = d.join("c.7z");
    let mut child = onwc()
        .args(["pack", "-q", "--password", "-o"])
        .arg(&a)
        .arg(&p)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"desde-tuberia\n")
        .unwrap();
    let o = child.wait_with_output().unwrap();
    assert!(o.status.success(), "{}", err(&o));
    fs::write(d.join("k"), "desde-tuberia").unwrap();
    let o = onwc()
        .args(["unpack", "-q", "--password-file"])
        .arg(d.join("k"))
        .arg("-o")
        .arg(d.join("x"))
        .arg(&a)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(fs::read(d.join("x/proyecto/a.txt")).unwrap(), b"hola\n");
    // Sin la contraseña no se abre: el contenido no quedó en claro.
    let o = onwc()
        .args(["test"])
        .arg(&a)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!o.status.success());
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
fn archivo_hostil_falla_sin_escribir_fuera_y_el_listado_lo_senala() {
    let d = tmpdir("hostil");
    fs::create_dir_all(d.join("work")).unwrap();
    fs::write(
        d.join("work/mal.tar"),
        raw_tar(&[("../fuera.txt", b'0', "", b"mal")]),
    )
    .unwrap();
    let o = onwc()
        .current_dir(d.join("work"))
        .args(["unpack", "mal.tar"])
        .output()
        .unwrap();
    assert!(!o.status.success());
    assert!(err(&o).contains("rechazada por seguridad"), "{}", err(&o));
    assert!(!d.join("fuera.txt").exists() && !d.join("work/fuera.txt").exists());
    let names: Vec<_> = fs::read_dir(d.join("work"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["mal.tar"], "no deja carpeta ni temporales");
    let o = onwc()
        .current_dir(d.join("work"))
        .args(["list", "mal.tar"])
        .output()
        .unwrap();
    assert!(
        !o.status.success(),
        "el listado devuelve error si hay entradas peligrosas"
    );
    assert!(String::from_utf8_lossy(&o.stdout).contains("RECHAZADA"));
}

#[test]
fn limites_de_tamano_y_formatos_no_disponibles() {
    let d = tmpdir("limites");
    fs::write(d.join("z"), vec![0u8; 2_000_000]).unwrap();
    assert!(onwc()
        .args(["pack", "-q", "-o"])
        .arg(d.join("z.tar.gz"))
        .arg(d.join("z"))
        .status()
        .unwrap()
        .success());
    let o = onwc()
        .args(["unpack", "-q", "--max-size", "1M", "-o"])
        .arg(d.join("o"))
        .arg(d.join("z.tar.gz"))
        .output()
        .unwrap();
    assert!(
        !o.status.success() && err(&o).contains("rechazada"),
        "{}",
        err(&o)
    );
    assert!(!d.join("o").exists());
    let o = onwc()
        .args(["unpack", "--max-size", "xyz"])
        .arg(d.join("z.tar.gz"))
        .output()
        .unwrap();
    assert!(err(&o).contains("tamaño no válido"), "{}", err(&o));
    fs::write(d.join("a.rar"), b"Rar!\x1a\x07\x01\x00relleno").unwrap();
    let o = onwc().arg("unpack").arg(d.join("a.rar")).output().unwrap();
    assert!(
        !o.status.success() && err(&o).contains("7-Zip"),
        "{}",
        err(&o)
    );
    let o = onwc()
        .args(["pack", "-q", "-l", "99", "-o"])
        .arg(d.join("n.zip"))
        .arg(d.join("z"))
        .output()
        .unwrap();
    assert!(err(&o).contains("nivel"), "{}", err(&o));
    assert!(!d.join("n.zip").exists());
}

#[test]
fn convert_con_capas_y_entre_contenedores() {
    let d = tmpdir("convert");
    let p = project(&d);
    fs::write(d.join("datos.csv"), "a,b\n1,2\n").unwrap();
    // CSV → JSON comprimido con xz, y vuelta: el contenido se lee a través de la capa.
    let o = onwc()
        .args(["convert", "-q", "--compress", "xz", "--to", "json"])
        .arg(d.join("datos.csv"))
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert!(d.join("datos.json.xz").exists());
    let o = onwc()
        .args(["convert", "-q", "--to", "tsv", "-o"])
        .arg(d.join("vuelta.tsv"))
        .arg(d.join("datos.json.xz"))
        .output()
        .unwrap();
    // JSON → TSV puede no tener ruta; lo que importa: la capa se atraviesa sin error de formato.
    assert!(
        o.status.success() || err(&o).contains("no hay una conversión"),
        "{}",
        err(&o)
    );
    // Contenedor → contenedor.
    assert!(onwc()
        .args(["pack", "-q", "-o"])
        .arg(d.join("a.tar.gz"))
        .arg(&p)
        .status()
        .unwrap()
        .success());
    let o = onwc()
        .args(["convert", "-q", "-o"])
        .arg(d.join("a.zip"))
        .arg(d.join("a.tar.gz"))
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert!(onwc()
        .args(["test"])
        .arg(d.join("a.zip"))
        .status()
        .unwrap()
        .success());
    // Sin destino explícito, un contenedor no se «convierte»: explica qué hacer.
    let o = onwc()
        .args(["convert", "--to", "pdf"])
        .arg(d.join("a.tar.gz"))
        .output()
        .unwrap();
    assert!(
        !o.status.success() && err(&o).contains("onwc unpack"),
        "{}",
        err(&o)
    );
}

#[test]
fn argumentos_de_archivo_invalidos_devuelven_dos() {
    for args in [
        vec!["test", "a.zip", "--max-size", "incorrecto"],
        vec!["unpack", "a.zip", "b.zip", "-o", "destino"],
        vec!["pack", "a.csv", "-o", "a.tar", "--password"],
    ] {
        let out = onwc().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{}", err(&out));
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn unpack_only_y_file_extraen_solo_lo_pedido() {
    let d = tmpdir("parcial");
    let p = project(&d);
    let a = d.join("p.7z");
    let o = onwc()
        .args(["pack", "-q", "-o"])
        .arg(&a)
        .arg(&p)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    // Una carpeta y un patrón.
    let o = onwc()
        .args([
            "unpack",
            "-q",
            "--only",
            "proyecto/sub",
            "--only",
            "*.js",
            "-o",
        ])
        .arg(d.join("x"))
        .arg(&a)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert!(d.join("x/proyecto/sub/b.bin").is_file());
    assert!(d.join("x/proyecto/node_modules/m.js").is_file());
    assert!(!d.join("x/proyecto/a.txt").exists());
    // Un archivo suelto: por defecto junto al comprimido, con su nombre.
    let o = onwc()
        .args(["unpack", "-q", "--file", "proyecto/a.txt"])
        .arg(&a)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(fs::read(d.join("a.txt")).unwrap(), b"hola\n");
    // Otra vez: ya existe y no se pisa sin --force (código 1, mensaje claro).
    let o = onwc()
        .args(["unpack", "-q", "--file", "proyecto/a.txt"])
        .arg(&a)
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    assert!(err(&o).contains("--force"), "{}", err(&o));
    // Lo que no existe se nombra en el error y no deja nada.
    let o = onwc()
        .args(["unpack", "-q", "--only", "no/esta", "-o"])
        .arg(d.join("y"))
        .arg(&a)
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(1));
    assert!(err(&o).contains("«no/esta»"), "{}", err(&o));
    assert!(!d.join("y").exists());
    // --file con un nombre que no es de archivo, y --only junto a --file, se rechazan.
    let o = onwc()
        .args(["unpack", "-q", "--file", "proyecto/.."])
        .arg(&a)
        .output()
        .unwrap();
    assert!(!o.status.success());
    let o = onwc()
        .args(["unpack", "--file", "a", "--only", "b"])
        .arg(&a)
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2), "{}", err(&o));
}

#[test]
fn pack_comprime_un_archivo_suelto_con_capa_o_contenedor() {
    let d = tmpdir("suelto");
    let f = d.join("informe.pdf");
    fs::write(&f, b"%PDF-1.4 prueba").unwrap();
    for out in ["informe.pdf.gz", "informe.zip"] {
        let o = onwc()
            .args(["pack", "-q", "-o"])
            .arg(d.join(out))
            .arg(&f)
            .output()
            .unwrap();
        assert!(o.status.success(), "{out}: {}", err(&o));
    }
    let o = onwc()
        .args(["unpack", "-q", "--file", "informe.pdf", "-o"])
        .arg(d.join("de-zip.pdf"))
        .arg(d.join("informe.zip"))
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(fs::read(d.join("de-zip.pdf")).unwrap(), b"%PDF-1.4 prueba");
}
