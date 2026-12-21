use super::*;
use image::{Rgba, RgbaImage};

fn sample(w: u32, h: u32, alpha: u8) -> RgbaImage {
    RgbaImage::from_fn(w, h, |x, y| {
        Rgba([
            (x * 255 / w.max(1)) as u8,
            (y * 255 / h.max(1)) as u8,
            128,
            alpha,
        ])
    })
}

fn png_of(img: &RgbaImage) -> Vec<u8> {
    let mut v = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(img.clone())
        .write_to(&mut v, ImageFormat::Png)
        .unwrap();
    v.into_inner()
}

fn convert(from: Format, to: Format, data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    if to == Format::Pdf {
        ImgToPdf { from }.convert(&mut &data[..], &mut out, &Options::default())?;
    } else {
        ImgToImg { from, to }.convert(&mut &data[..], &mut out, &Options::default())?;
    }
    Ok(out)
}

#[test]
fn png_ida_y_vuelta_sin_perdida_por_formatos_sin_perdida() {
    let src = sample(40, 30, 255);
    let png = png_of(&src);
    for mid in [Format::Bmp, Format::Tiff, Format::Webp] {
        let a = convert(Format::Png, mid, &png).unwrap();
        let b = convert(mid, Format::Png, &a).unwrap();
        let back = decode(&b, Format::Png).unwrap().to_rgba8();
        assert_eq!(back.dimensions(), (40, 30), "{mid}");
        assert_eq!(
            back.into_raw(),
            src.clone().into_raw(),
            "{mid} debe conservar los píxeles"
        );
    }
}

#[test]
fn jpeg_gif_y_transparencia() {
    let src = sample(64, 48, 128); // semitransparente
    let png = png_of(&src);
    let jpg = convert(Format::Png, Format::Jpeg, &png).unwrap();
    assert_eq!(&jpg[..2], &[0xFF, 0xD8]);
    let back = decode(&jpg, Format::Jpeg).unwrap().to_rgba8();
    assert_eq!(back.dimensions(), (64, 48));
    // Compuesto sobre blanco: más claro que el original.
    let p = back.get_pixel(0, 0);
    assert!(
        p[0] > 100,
        "debe ser más claro por la composición con blanco: {p:?}"
    );
    let gif = convert(Format::Png, Format::Gif, &png).unwrap();
    assert!(gif.starts_with(b"GIF8"));
    assert_eq!(decode(&gif, Format::Gif).unwrap().width(), 64);
    // Y de vuelta a PNG.
    assert!(convert(Format::Gif, Format::Png, &gif)
        .unwrap()
        .starts_with(b"\x89PNG"));
}

#[test]
fn pdf_con_jpeg_incrustado_y_con_png_transparente() {
    let png = png_of(&sample(80, 60, 200));
    let jpg = convert(Format::Png, Format::Jpeg, &png).unwrap();
    let pdf_j = convert(Format::Jpeg, Format::Pdf, &jpg).unwrap();
    assert!(pdf_j.starts_with(b"%PDF-1.4") && pdf_j.windows(9).any(|w| w == b"DCTDecode"));
    assert!(
        pdf_j.windows(jpg.len()).any(|w| w == &jpg[..]),
        "el JPEG va sin recomprimir"
    );
    assert!(
        pdf_j.windows(20).any(|w| w == b"/MediaBox [0 0 60.00"),
        "80 px a 96 ppp = 60 pt"
    );
    let pdf_p = convert(Format::Png, Format::Pdf, &png).unwrap();
    assert!(
        pdf_p.windows(5).any(|w| w == b"SMask") && pdf_p.windows(11).any(|w| w == b"FlateDecode")
    );
    assert!(pdf_p.ends_with(b"%%EOF\n"));
    // xref coherente: cada desplazamiento apunta a «N 0 obj».
    let text = &pdf_p[..];
    let sx = text.windows(9).rposition(|w| w == b"startxref").unwrap();
    let xref_pos: usize = String::from_utf8_lossy(&text[sx + 10..])
        .lines()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(&text[xref_pos..xref_pos + 4], b"xref");
    for (n, line) in String::from_utf8_lossy(&text[xref_pos..])
        .lines()
        .skip(3)
        .take(6)
        .enumerate()
    {
        let off: usize = line[..10].parse().unwrap();
        assert!(
            text[off..].starts_with(format!("{} 0 obj", n + 1).as_bytes()),
            "objeto {}",
            n + 1
        );
    }
}

#[test]
fn imagenes_malas_y_gigantes_dan_error() {
    assert!(convert(Format::Png, Format::Jpeg, b"no es png").is_err());
    assert!(convert(Format::Jpeg, Format::Pdf, &[0xFF, 0xD8, 0xFF, 0xC0, 0, 5]).is_err());
    let png = png_of(&sample(10, 10, 255));
    for cut in [8, 30, png.len() - 4] {
        let _ = convert(Format::Png, Format::Bmp, &png[..cut]);
    }
    // Un PNG que declara dimensiones enormes se rechaza sin reservar memoria.
    let mut huge = png.clone();
    huge[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
    huge[20..24].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(convert(Format::Png, Format::Bmp, &huge).is_err());
}

#[test]
fn jpeg_info_lee_dimensiones() {
    let png = png_of(&sample(33, 21, 255));
    let jpg = convert(Format::Png, Format::Jpeg, &png).unwrap();
    assert_eq!(pdf::jpeg_info(&jpg), Some((33, 21, 3)));
    assert_eq!(pdf::jpeg_info(b"no jpeg"), None);
}

fn convert_with(from: Format, to: Format, data: &[u8], opts: &Options) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    ImgToImg { from, to }.convert(&mut &data[..], &mut out, opts)?;
    Ok(out)
}

#[test]
fn la_calidad_jpeg_se_respeta() {
    let png = png_of(&sample(96, 96, 255));
    let mut low = Options::default();
    low.set(OPT_JPEG_QUALITY.key, "10");
    let mut high = Options::default();
    high.set(OPT_JPEG_QUALITY.key, "98");
    let a = convert_with(Format::Png, Format::Jpeg, &png, &low).unwrap();
    let b = convert_with(Format::Png, Format::Jpeg, &png, &high).unwrap();
    assert!(a.len() < b.len(), "{} !< {}", a.len(), b.len());
}

#[test]
fn el_lado_maximo_reduce_sin_agrandar() {
    let png = png_of(&sample(200, 100, 255));
    let mut o = Options::default();
    o.set(OPT_MAX_SIDE.key, "50");
    let out = convert_with(Format::Png, Format::Bmp, &png, &o).unwrap();
    assert_eq!(
        decode(&out, Format::Bmp).unwrap().to_rgba8().dimensions(),
        (50, 25)
    );
    o.set(OPT_MAX_SIDE.key, "500"); // mayor que la imagen: no la agranda
    let out = convert_with(Format::Png, Format::Bmp, &png, &o).unwrap();
    assert_eq!(
        decode(&out, Format::Bmp).unwrap().to_rgba8().dimensions(),
        (200, 100)
    );
}

#[test]
fn las_opciones_se_declaran_por_destino() {
    let mut r = Registry::new();
    register_all(&mut r);
    let jpeg: Vec<_> = r
        .options_for_target(Format::Jpeg)
        .iter()
        .map(|s| s.key)
        .collect();
    assert_eq!(jpeg, ["image.max_side", "image.jpeg_quality"]);
    let png: Vec<_> = r
        .options_for_target(Format::Png)
        .iter()
        .map(|s| s.key)
        .collect();
    assert_eq!(png, ["image.max_side"]);
    // La calidad no se ofrece para un destino que no la usa, y se avisa si se fija igual.
    let route = r.route(Format::Png, Format::Bmp).unwrap();
    let mut o = Options::default();
    o.set(OPT_JPEG_QUALITY.key, "50");
    assert_eq!(route.inapplicable_options(&o).len(), 1);
    // Un valor fuera de rango es un error claro, no se corrige en silencio.
    let route = r.route(Format::Png, Format::Jpeg).unwrap();
    o.set(OPT_JPEG_QUALITY.key, "500");
    let e = route.validate_options(&o).unwrap_err().to_string();
    assert!(
        e.contains("image.jpeg_quality") && e.contains("rango"),
        "{e}"
    );
}

#[test]
fn el_sniff_reconoce_bmp_reales_y_rechaza_textos_con_bm() {
    let png = png_of(&sample(7, 5, 255));
    let bmp = convert(Format::Png, Format::Bmp, &png).unwrap();
    assert_eq!(sniff(&bmp[..32.min(bmp.len())]), Some(Format::Bmp));
    for ok in [&png[..], &convert(Format::Png, Format::Tiff, &png).unwrap()] {
        assert!(sniff(&ok[..16]).is_some());
    }
    for texto in [
        b"BMI de la semana: 22\n".as_slice(),
        b"BM",
        b"BM,fecha,valor\n1,2,3\n",
        b"BMW 320d, revision pendiente",
    ] {
        assert_eq!(sniff(texto), None, "{:?}", String::from_utf8_lossy(texto));
    }
}
