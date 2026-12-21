use super::*;

/// WAV PCM de 16 bits con una onda determinista.
fn make_wav(rate: u32, channels: u16, bits: u16, frames: usize) -> (Vec<u8>, Vec<i32>) {
    let mut samples = Vec::new();
    for i in 0..frames {
        for c in 0..channels as usize {
            let t = i as f64 / f64::from(rate);
            let v = (t * 440.0 * (c as f64 + 1.0) * std::f64::consts::TAU).sin() * 0.7;
            let max = f64::from((1u32 << (bits - 1)) - 1);
            samples.push((v * max).round() as i32);
        }
    }
    let bytes = (bits / 8) as usize;
    let data_len = samples.len() * bytes;
    let mut w = Vec::new();
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data_len as u32).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&channels.to_le_bytes());
    w.extend_from_slice(&rate.to_le_bytes());
    w.extend_from_slice(&(rate * u32::from(channels) * bytes as u32).to_le_bytes());
    w.extend_from_slice(&(channels * bytes as u16).to_le_bytes());
    w.extend_from_slice(&bits.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&(data_len as u32).to_le_bytes());
    for s in &samples {
        w.extend_from_slice(&s.to_le_bytes()[..bytes]);
    }
    (w, samples)
}

fn convert(from: Format, to: Format, data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    AudioConv { from, to }.convert(&mut &data[..], &mut out, &Options::default())?;
    Ok(out)
}

/// Decodifica con el propio decodificador y devuelve (info, muestras a los bits indicados).
fn read_back(data: &[u8], ext: &str) -> (Info, Vec<i32>) {
    let d = decode(Shared::new(data.to_vec()), ext, true).unwrap();
    let info = d.info;
    let mut v = Vec::new();
    d.for_each(info.bits, |c| {
        v.extend_from_slice(c);
        Ok(())
    })
    .unwrap();
    (info, v)
}

#[test]
fn wav_a_flac_a_aiff_a_wav_sin_perdida() {
    for (rate, ch, bits) in [
        (44100, 2u16, 16u16),
        (48000, 1, 16),
        (96000, 2, 24),
        (8000, 1, 16),
    ] {
        let (wav, samples) = make_wav(rate, ch, bits, 10_000 + 7);
        let flac = convert(Format::Wav, Format::Flac, &wav).unwrap();
        assert!(flac.starts_with(b"fLaC"));
        assert!(
            flac.len() < wav.len(),
            "FLAC debe comprimir una onda simple"
        );
        let aiff = convert(Format::Flac, Format::Aiff, &flac).unwrap();
        assert!(aiff.starts_with(b"FORM") && &aiff[8..12] == b"AIFF");
        let wav2 = convert(Format::Aiff, Format::Wav, &aiff).unwrap();
        let (info, back) = read_back(&wav2, "wav");
        assert_eq!(
            (info.rate, info.channels, info.bits),
            (rate, ch, u32::from(bits)),
            "{rate} {ch} {bits}"
        );
        assert_eq!(back, samples, "{rate} Hz, {ch} canales, {bits} bits");
        if bits == 16 {
            assert_eq!(
                wav2, wav,
                "la cadena completa debe devolver los mismos bytes"
            );
        }
    }
}

#[test]
fn cabeceras_wav_y_aiff_coherentes() {
    let (wav, _) = make_wav(44100, 1, 16, 5); // datos de 10 bytes (par)
    let aiff = convert(Format::Wav, Format::Aiff, &wav).unwrap();
    let form_len = u32::from_be_bytes(aiff[4..8].try_into().unwrap()) as usize;
    assert_eq!(form_len + 8, aiff.len());
    assert_eq!(&aiff[28..38], &[0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0]);
    // 24 bits mono con número impar de fotogramas → relleno y tamaños correctos.
    let (wav24, s) = make_wav(44100, 1, 24, 3);
    let aiff24 = convert(Format::Wav, Format::Aiff, &wav24).unwrap();
    assert_eq!(
        u32::from_be_bytes(aiff24[4..8].try_into().unwrap()) as usize + 8,
        aiff24.len()
    );
    let (_, back) = read_back(&aiff24, "aiff");
    assert_eq!(back, s);
    // WAV con más de 2 canales usa la cabecera extensible.
    let (wav6, s6) = make_wav(48000, 6, 16, 100);
    let flac6 = convert(Format::Wav, Format::Flac, &wav6).unwrap();
    let w6 = convert(Format::Flac, Format::Wav, &flac6).unwrap();
    assert_eq!(u16::from_le_bytes(w6[20..22].try_into().unwrap()), 0xFFFE);
    assert_eq!(read_back(&w6, "wav").1, s6);
}

#[test]
fn errores_normales() {
    assert!(convert(Format::Wav, Format::Flac, b"no es audio").is_err());
    assert!(convert(Format::Mp3, Format::Wav, &[0u8; 100]).is_err());
    assert!(convert(Format::Wav, Format::Flac, b"").is_err());
    let (wav, _) = make_wav(44100, 2, 16, 1000);
    for cut in [5, 44, 100, wav.len() - 3] {
        let _ = convert(Format::Wav, Format::Aiff, &wav[..cut]); // sin pánico
    }
    // Más de 8 canales no cabe en FLAC.
    let (wav10, _) = make_wav(8000, 10, 16, 50);
    let e = convert(Format::Wav, Format::Flac, &wav10).unwrap_err();
    assert!(
        e.to_string().contains("8 canales") || e.to_string().contains("no válido"),
        "{e}"
    );
}

#[test]
fn escala_y_saturacion() {
    assert_eq!(scale(i32::MAX, 16), 32767);
    assert_eq!(scale(i32::MIN, 16), -32768);
    assert_eq!(scale(0x12348000, 16), 0x1235);
    assert_eq!(scale(-5, 32), -5);
}
