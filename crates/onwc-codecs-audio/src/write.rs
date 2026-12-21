//! Escritores WAV, AIFF y FLAC.
use crate::{Decoded, Info, MAX_FLAC_SAMPLES};
use flacenc::error::Verify;
use onwc_core::{Error, Result};
use std::io::Write;

fn too_big() -> Error {
    Error::Invalid("el audio es demasiado largo para este formato (más de 4 GiB)".into())
}

/// Entrega a `out` exactamente `total` fotogramas: recorta lo que sobre y rellena con silencio lo que falte.
fn stream(d: Decoded, info: Info, total: u64, big_endian: bool, out: &mut dyn Write) -> Result<()> {
    let bytes = (info.bits / 8) as usize;
    let mut remaining = total * u64::from(info.channels);
    let mut buf: Vec<u8> = Vec::with_capacity(64 * 1024);
    let enc = |v: i32, buf: &mut Vec<u8>| {
        let b = v.to_le_bytes();
        if big_endian {
            for i in (0..bytes).rev() {
                buf.push(b[i]);
            }
        } else {
            buf.extend_from_slice(&b[..bytes]);
        }
    };
    d.for_each(info.bits, |chunk| {
        buf.clear();
        let take = (chunk.len() as u64).min(remaining) as usize;
        for &v in &chunk[..take] {
            enc(v, &mut buf);
        }
        remaining -= take as u64;
        out.write_all(&buf)?;
        Ok(())
    })?;
    // Menos muestras de las declaradas: silencio hasta completar.
    let zeros = vec![0u8; 4096];
    let mut pad = remaining * bytes as u64;
    while pad > 0 {
        let n = pad.min(zeros.len() as u64) as usize;
        out.write_all(&zeros[..n])?;
        pad -= n as u64;
    }
    Ok(())
}

pub fn wav(d: Decoded, info: Info, out: &mut dyn Write) -> Result<()> {
    let frames = info.declared_frames.unwrap_or(0);
    let bps = u64::from(info.bits / 8);
    let block = u64::from(info.channels) * bps;
    let data_len = frames * block;
    let extensible = info.channels > 2 || info.bits > 16;
    let fmt_len: u64 = if extensible { 40 } else { 16 };
    let riff_len = 4 + (8 + fmt_len) + (8 + data_len) + (data_len & 1);
    if riff_len > u64::from(u32::MAX) {
        return Err(too_big());
    }
    out.write_all(b"RIFF")?;
    out.write_all(&(riff_len as u32).to_le_bytes())?;
    out.write_all(b"WAVEfmt ")?;
    out.write_all(&(fmt_len as u32).to_le_bytes())?;
    out.write_all(&(if extensible { 0xFFFEu16 } else { 1 }).to_le_bytes())?;
    out.write_all(&info.channels.to_le_bytes())?;
    out.write_all(&info.rate.to_le_bytes())?;
    out.write_all(
        &(u64::from(info.rate) * block)
            .min(u64::from(u32::MAX))
            .to_le_bytes()[..4],
    )?;
    out.write_all(&(block as u16).to_le_bytes())?;
    out.write_all(&(info.bits as u16).to_le_bytes())?;
    if extensible {
        let mask: u32 = if info.channels <= 18 {
            ((1u64 << info.channels) - 1) as u32
        } else {
            0
        };
        out.write_all(&22u16.to_le_bytes())?;
        out.write_all(&(info.bits as u16).to_le_bytes())?;
        out.write_all(&mask.to_le_bytes())?;
        // GUID de PCM: 00000001-0000-0010-8000-00AA00389B71
        out.write_all(&[
            1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71,
        ])?;
    }
    out.write_all(b"data")?;
    out.write_all(&(data_len as u32).to_le_bytes())?;
    stream(d, info, frames, false, out)?;
    if data_len & 1 == 1 {
        out.write_all(&[0])?;
    }
    Ok(())
}

/// Número entero → coma flotante IEEE de 80 bits (como exige AIFF para la frecuencia).
fn extended80(v: u32) -> [u8; 10] {
    if v == 0 {
        return [0; 10];
    }
    let e = 31 - v.leading_zeros();
    let mant = u64::from(v) << (63 - e);
    let exp = (16383 + e) as u16;
    let mut b = [0u8; 10];
    b[..2].copy_from_slice(&exp.to_be_bytes());
    b[2..].copy_from_slice(&mant.to_be_bytes());
    b
}

pub fn aiff(d: Decoded, info: Info, out: &mut dyn Write) -> Result<()> {
    let frames = info.declared_frames.unwrap_or(0);
    let block = u64::from(info.channels) * u64::from(info.bits / 8);
    let data_len = frames * block;
    let pad = data_len & 1;
    let form_len = 4 + (8 + 18) + (8 + 8 + data_len) + pad;
    if form_len > u64::from(u32::MAX) || frames > u64::from(u32::MAX) {
        return Err(too_big());
    }
    out.write_all(b"FORM")?;
    out.write_all(&(form_len as u32).to_be_bytes())?;
    out.write_all(b"AIFFCOMM")?;
    out.write_all(&18u32.to_be_bytes())?;
    out.write_all(&info.channels.to_be_bytes())?;
    out.write_all(&(frames as u32).to_be_bytes())?;
    out.write_all(&(info.bits as u16).to_be_bytes())?;
    out.write_all(&extended80(info.rate))?;
    out.write_all(b"SSND")?;
    out.write_all(&((8 + data_len) as u32).to_be_bytes())?;
    out.write_all(&[0; 8])?;
    stream(d, info, frames, true, out)?;
    if pad == 1 {
        out.write_all(&[0])?;
    }
    Ok(())
}

pub fn flac(d: Decoded, info: Info, out: &mut dyn Write) -> Result<()> {
    let mut samples: Vec<i32> = Vec::new();
    d.for_each(info.bits, |chunk| {
        if samples.len() + chunk.len() > MAX_FLAC_SAMPLES {
            return Err(Error::Invalid(
                "el audio es demasiado largo para convertirlo a FLAC con la memoria disponible"
                    .into(),
            ));
        }
        samples.extend_from_slice(chunk);
        Ok(())
    })?;
    if samples.is_empty() {
        return Err(Error::Invalid("el audio no tiene muestras".into()));
    }
    let cfg = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|e| Error::Invalid(format!("FLAC: {e:?}")))?;
    let src = flacenc::source::MemSource::from_samples(
        &samples,
        info.channels as usize,
        info.bits as usize,
        info.rate as usize,
    );
    let stream = flacenc::encode_with_fixed_block_size(&cfg, src, cfg.block_size)
        .map_err(|e| Error::Invalid(format!("FLAC: {e:?}")))?;
    drop(samples);
    let mut sink = flacenc::bitsink::ByteSink::new();
    flacenc::component::BitRepr::write(&stream, &mut sink)
        .map_err(|e| Error::Invalid(format!("FLAC: {e:?}")))?;
    let mut bytes = sink.as_slice().to_vec();
    // La especificación pide que el mínimo de STREAMINFO excluya el último bloque (más corto);
    // flacenc lo incluye y algunos lectores estrictos, como symphonia, rechazan el archivo.
    // Con bloque fijo el mínimo es, por tanto, igual al máximo.
    if bytes.len() > 12 && &bytes[..4] == b"fLaC" && bytes[4] & 0x7f == 0 {
        let (hi, lo) = (bytes[10], bytes[11]);
        bytes[8] = hi;
        bytes[9] = lo;
    }
    out.write_all(&bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frecuencia_extendida() {
        // 44100 Hz según la especificación: 400E AC44 0000 0000 0000
        assert_eq!(
            extended80(44100),
            [0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            extended80(48000),
            [0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]
        );
    }
}
