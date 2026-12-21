//! Ningún archivo, por dañado que esté, debe provocar un pánico: solo errores normales.
//! Se prueba cada ruta directa entre cualquier pareja de formatos, sin la red de seguridad
//! (`catch_unwind`) de `pipeline::run`.
use onwc_core::{Format, Options};
use onwc_engine::registry;

/// Bytes pseudoaleatorios deterministas.
fn noise(seed: u64, n: usize) -> Vec<u8> {
    let mut x = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

fn samples(from: Format) -> Vec<Vec<u8>> {
    let mut v: Vec<Vec<u8>> = vec![
        Vec::new(),
        b"\0".to_vec(),
        noise(1, 7),
        noise(2, 600),
        noise(3, 5000),
        b"{[<(\"'".repeat(300),
        b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\ntrailer\n<</Root 1 0 R>>\n%%EOF".to_vec(),
        b"PK\x03\x04".iter().copied().chain(noise(4, 300)).collect(),
        b"<html><table><tr><td>".repeat(500),
        b"{\\rtf1{\\b {\\i ".repeat(500),
        b"1\n00:00:01,000 --> 00:00:02,000\nhola\n\n".to_vec(),
        b"RIFF\xff\xff\xff\xffWAVEfmt \x10\0\0\0\x01\0\x02\0\x44\xac\0\0\x10\xb1\x02\0\x04\0\x10\0data\xff\xff\xff\xff".to_vec(),
        b"fLaC\x80\0\0\x22".iter().copied().chain(noise(5, 100)).collect(),
        b"a,b\n\"1,2\n\"\"\n".repeat(100),
        "ñ€\u{1F600}\u{0}\u{FEFF}".repeat(50).into_bytes(),
    ];
    // Un documento válido (texto) truncado en varios puntos.
    let md = b"# Titulo\n\n- a\n- b\n\n| x | y |\n| - | - |\n| 1 | 2 |\n";
    if from.is_text() {
        for cut in [1, 5, md.len() / 2, md.len() - 1] {
            v.push(md[..cut].to_vec());
        }
    }
    v
}

#[test]
fn ninguna_ruta_directa_entra_en_panico_con_entradas_malas() {
    let reg = registry();
    let opts = Options::default();
    let mut rutas = 0;
    for &from in Format::ALL {
        let inputs = samples(from);
        for &to in Format::ALL {
            if from == to {
                continue;
            }
            let Ok(route) = reg.route(from, to) else {
                continue;
            };
            rutas += 1;
            for (i, data) in inputs.iter().enumerate() {
                let mut out = Vec::new();
                let r = route.run(&mut &data[..], &mut out, &opts);
                // Solo se exige que no haya pánico; el resultado puede ser Ok o error.
                let _ = (r, i);
            }
        }
    }
    assert!(rutas > 150, "se esperaban muchas rutas, hubo {rutas}");
}
