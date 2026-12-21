use onwc_core::{Format, Options};
use onwc_engine::{convert_file, detect, registry, sniff, Request};
use std::{fs, path::PathBuf};

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("onwc-sniff-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn make(d: &std::path::Path, src: &str, content: &str, to: Format) -> PathBuf {
    let reg = registry();
    fs::write(d.join(src), content).unwrap();
    let o = convert_file(
        &reg,
        &Request {
            input: d.join(src),
            from: None,
            to,
            output: None,
            opts: Options::default(),
            overwrite: true,
        },
    )
    .unwrap();
    o.output
}

#[test]
fn detecta_por_contenido_aunque_la_extension_mienta() {
    let d = tmp("contenido");
    let cases = [
        ("a.md", "# Hola\n\ntexto\n", Format::Docx),
        ("b.md", "# Hola\n\ntexto\n", Format::Odt),
        ("c.md", "# Hola\n\ntexto\n", Format::Pdf),
        ("d.md", "# Hola\n\ntexto\n", Format::Rtf),
        ("e.csv", "a,b\n1,2\n", Format::Xlsx),
        ("f.csv", "a,b\n1,2\n", Format::Ods),
    ];
    for (src, content, to) in cases {
        let out = make(&d, src, content, to);
        let sin_ext = d.join(format!("sin-extension-{}", to.name()));
        fs::copy(&out, &sin_ext).unwrap();
        assert_eq!(detect(&sin_ext), Some(to), "{to}");
        // Extensión equivocada: gana el contenido.
        let mentira = d.join(format!("mentira-{}.txt", to.name()));
        fs::copy(&out, &mentira).unwrap();
        assert_eq!(detect(&mentira), Some(to), "{to} con extensión .txt");
    }
    // Un DOC antiguo real (fixture de LibreOffice) y un DOCX con extensión .doc.
    let doc = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../onwc-codecs-office/tests/fixtures/muestra.doc"
    );
    assert_eq!(detect(std::path::Path::new(doc)), Some(Format::Doc));
    let docx = make(&d, "g.md", "# x\n", Format::Docx);
    fs::copy(&docx, d.join("falso.doc")).unwrap();
    assert_eq!(detect(&d.join("falso.doc")), Some(Format::Docx));
    // Texto: manda la extensión; sin extensión y sin firma, nada.
    fs::write(d.join("n.txt"), "hola").unwrap();
    fs::write(d.join("raro"), "hola").unwrap();
    assert_eq!(detect(&d.join("n.txt")), Some(Format::Txt));
    assert_eq!(detect(&d.join("raro")), None);
    assert_eq!(detect(&d.join("no-existe.pdf")), Some(Format::Pdf));
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn convierte_un_archivo_con_extension_equivocada() {
    let d = tmp("convertir");
    let docx = make(&d, "h.md", "# Título\n\nHola mundo\n", Format::Docx);
    let falso = d.join("informe.doc");
    fs::copy(&docx, &falso).unwrap();
    let o = convert_file(
        &registry(),
        &Request {
            input: falso,
            from: None,
            to: Format::Txt,
            output: None,
            opts: Options::default(),
            overwrite: true,
        },
    )
    .unwrap();
    let t = fs::read_to_string(o.output).unwrap();
    assert!(t.contains("Título") && t.contains("Hola mundo"), "{t}");
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn firmas_de_imagen_sin_extension_y_con_extension_erronea() {
    let d = tempfile::tempdir().unwrap();
    for (f, bytes) in [
        (Format::Png, b"\x89PNG\r\n\x1a\n".as_slice()),
        (Format::Jpeg, b"\xff\xd8\xff"),
        (Format::Gif, b"GIF89a"),
        (
            Format::Bmp,
            b"BM\x3a\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0\x01\0\0\0".as_slice(),
        ),
        (Format::Tiff, b"II*\0"),
        (Format::Webp, b"RIFF1234WEBP"),
    ] {
        for name in ["imagen", "falso.txt"] {
            let path = d.path().join(name);
            fs::write(&path, bytes).unwrap();
            assert_eq!(detect(&path), Some(f));
        }
    }
}

#[test]
fn un_texto_que_empieza_por_bm_no_es_un_bmp() {
    let d = tempfile::tempdir().unwrap();
    for (name, bytes) in [
        ("notas.txt", b"BMI de la semana: 22\n".as_slice()),
        ("corto.txt", b"BM"),
        ("bmw.md", b"BMW 320d, revisi\xc3\xb3n pendiente\n"),
        ("tabla.csv", b"BM,fecha\n1,2\n"),
    ] {
        let path = d.path().join(name);
        fs::write(&path, bytes).unwrap();
        assert_eq!(sniff(&path), None, "{name}");
        assert_eq!(detect(&path), Format::from_path(&path), "{name}");
    }
}
