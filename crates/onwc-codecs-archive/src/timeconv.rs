//! Conversión entre segundos Unix y fecha civil (UTC), sin dependencias.

/// Segundos Unix → (año, mes, día, hora, minuto, segundo).
pub fn unix_to_civil(secs: i64) -> (i64, u8, u8, u8, u8, u8) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Algoritmo de Howard Hinnant (days_from_civil inverso).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (
        y,
        m,
        d,
        (rem / 3600) as u8,
        (rem % 3600 / 60) as u8,
        (rem % 60) as u8,
    )
}

/// Fecha civil (UTC) → segundos Unix.
pub fn civil_to_unix(y: i64, m: u8, d: u8, hh: u8, mm: u8, ss: u8) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 {
        i64::from(m) - 3
    } else {
        i64::from(m) + 9
    };
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400 + i64::from(hh) * 3600 + i64::from(mm) * 60 + i64::from(ss)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ida_y_vuelta_y_fechas_conocidas() {
        assert_eq!(unix_to_civil(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(unix_to_civil(1_000_000_000), (2001, 9, 9, 1, 46, 40));
        assert_eq!(unix_to_civil(951_782_400), (2000, 2, 29, 0, 0, 0)); // bisiesto
        assert_eq!(civil_to_unix(2001, 9, 9, 1, 46, 40), 1_000_000_000);
        for t in [
            -86_400 * 365,
            0,
            86_399,
            315_532_800,
            1_700_000_000,
            4_102_444_800,
        ] {
            let (y, m, d, hh, mm, ss) = unix_to_civil(t);
            assert_eq!(civil_to_unix(y, m, d, hh, mm, ss), t, "{t}");
        }
    }
}
