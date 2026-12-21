use onwc_core::{pipeline, Format::*, Options, Registry};
use std::io::Cursor;

fn reg() -> Registry {
    let mut r = Registry::new();
    onwc_codecs_text::register_all(&mut r);
    onwc_codecs_office::register_all(&mut r);
    r
}

fn convert(
    r: &Registry,
    from: onwc_core::Format,
    to: onwc_core::Format,
    input: &[u8],
    o: &Options,
) -> Vec<u8> {
    let route = r
        .route(from, to)
        .unwrap_or_else(|e| panic!("{from} → {to}: {e}"));
    let mut out = Vec::new();
    pipeline::run(&route, &mut Cursor::new(input), &mut out, o)
        .unwrap_or_else(|e| panic!("{from} → {to}: {e}"));
    out
}

const MD: &str = "# Título\n\nHola **mundo** con [enlace](http://x.org).\n\n- a\n- b\n\n| x | y |\n| --- | --- |\n| 1 | 2 |\n";

#[test]
fn todos_los_documentos_se_convierten_entre_si() {
    let r = reg();
    let docs = [Txt, Markdown, Html, Rtf, Docx, Odt];
    let o = Options::default();
    for &a in &docs {
        let src = convert(&r, Markdown, a, MD.as_bytes(), &o);
        for &b in &docs {
            let out = convert(&r, a, b, &src, &o);
            if !b.is_text() {
                assert!(out.starts_with(b"PK"), "{a} → {b}");
            }
            // Lo escrito se puede volver a leer y conserva el título.
            let back = String::from_utf8(convert(&r, b, Markdown, &out, &o)).unwrap();
            assert!(back.contains("Título"), "{a} → {b}: {back}");
        }
    }
}

#[test]
fn hojas_de_calculo_ida_y_vuelta() {
    let r = reg();
    let o = Options::default();
    let csv = "id,nombre,precio\n007,\"Ana, ñ\",12.5\n8,Luis,3\n";
    for mid in [Xlsx, Ods] {
        let book = convert(&r, Csv, mid, csv.as_bytes(), &o);
        assert_eq!(
            convert(&r, mid, Csv, &book, &o),
            csv.as_bytes(),
            "CSV → {mid} → CSV"
        );
        let tsv = convert(&r, mid, Tsv, &book, &o);
        assert_eq!(
            tsv,
            "id\tnombre\tprecio\n007\tAna, ñ\t12.5\n8\tLuis\t3\n".as_bytes()
        );
    }
    // Entre libros y a HTML
    let x = convert(&r, Csv, Xlsx, csv.as_bytes(), &o);
    let ods = convert(&r, Xlsx, Ods, &x, &o);
    assert_eq!(convert(&r, Ods, Csv, &ods, &o), csv.as_bytes());
    let html = String::from_utf8(convert(&r, Xlsx, Html, &x, &o)).unwrap();
    assert!(html.contains("<td>Ana, ñ</td>") && html.contains("<h2>Hoja1</h2>"));
}

#[test]
fn eleccion_de_hoja_y_errores() {
    let r = reg();
    let o = Options {
        sheet: Some("Otra".into()),
        ..Options::default()
    };
    let book = convert(&r, Csv, Xlsx, b"a\n1\n", &Options::default());
    let route = r.route(Xlsx, Csv).unwrap();
    let e = pipeline::run(&route, &mut Cursor::new(&book), &mut Vec::new(), &o).unwrap_err();
    assert!(e.to_string().contains("Hoja1"), "{e}");
    let e = pipeline::run(
        &route,
        &mut Cursor::new(b"no es xlsx".as_slice()),
        &mut Vec::new(),
        &Options::default(),
    );
    assert!(e.is_err());
}

#[test]
fn codificacion_en_binarios_y_texto() {
    let r = reg();
    // DOCX → TXT admite codificación de salida; TXT → DOCX no admite codificar la salida.
    let docx = convert(&r, Markdown, Docx, "ñ €".as_bytes(), &Options::default());
    let o = Options {
        to_encoding: "windows-1252".into(),
        ..Options::default()
    };
    assert_eq!(convert(&r, Docx, Txt, &docx, &o), b"\xf1 \x80\n");
    let route = r.route(Txt, Docx).unwrap();
    assert!(pipeline::run(
        &route,
        &mut Cursor::new(b"x".as_slice()),
        &mut Vec::new(),
        &o
    )
    .is_err());
}
