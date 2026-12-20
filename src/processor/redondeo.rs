// Redondeo canonico del proyecto (ver projects/CONTRATO.md §Redondeo).
//
// Semantica: ROUND_HALF_UP "away from zero" sobre Decimal(str(x)),
// escalas 5 (precio unitario) y 4/2 (otros montos). Se implementa como
// REDONDEAR_SOLES = 2 y REDONDEAR_PRECIO = 5.
//
// Diseño: string-based, SIN i128, SIN multiplicar por potencias de 10 y
// SIN panic para NINGUN f64 (incluyendo NaN, +/-inf, subnormales y f64::MAX).
//
// Invariantes (documentadas por la rama que las usa):
//   * f64 Display en Rust nunca usa notacion 'e' (verificado:
//     1e21 -> 22 digitos, f64::MAX -> 309 chars, 5e-324 -> 326 chars).
//     => No existe rama de exponente.
//   * split_once('.') siempre da int_part con >= 1 digito (abs() de cualquier
//     f64 finito muestra al menos un digito antes del punto).
//     => pd = int_part.len() >= 1 SIEMPRE.
//   * k = pd + decimales >= 1 SIEMPRE (pd >= 1, decimales >= 0).
//     => No existen ramas K==0 / K<0.
//   * |digits| >= pd y, cuando hay corte, digits.len() > k.
//   * Tras el prefijo p (len k >= 1 + decimales) no hace falta la rama corta
//     P.len() <= decimales.

/// Escala canonica para montos en soles/dolares (2 decimales).
pub const REDONDEAR_SOLES: i32 = 2;

/// Escala canonica para precio unitario (5 decimales).
pub const REDONDEAR_PRECIO: i32 = 5;

/// Redondea `valor` a `decimales` lugares con ROUND_HALF_UP away from zero
/// sobre la representacion decimal string del valor (Decimal(str(x))).
///
/// Devuelve Ok(valor) tal cual para NaN y +/-inf (preserva signo de inf).
/// Devuelve Err si `decimales` esta fuera de 0..=20 o si la reconstruccion
/// no es parseable como f64 (nunca panic).
pub fn redondear(valor: f64, decimales: i32) -> Result<f64, String> {
    if decimales < 0 || decimales > 20 {
        return Err(format!("decimales fuera de 0..=20: {decimales}"));
    }

    if valor.is_nan() || valor.is_infinite() {
        return Ok(valor);
    }

    let negativo = valor.is_sign_negative();
    let s = valor.abs().to_string();

    // f64 Display nunca usa notacion 'e': int_part tiene >= 1 digito.
    let (int_part, frac_part) = s.split_once('.').unwrap_or((s.as_str(), ""));
    let mut digits: String = int_part.to_string();
    digits.push_str(frac_part);
    let pd = int_part.len() as i32; // >= 1 SIEMPRE
    let k = pd + decimales; // >= 1 SIEMPRE (pd >= 1, decimales >= 0)

    let p: String = if k >= digits.len() as i32 {
        // No hay digito de corte: rellenar con ceros a la derecha, sin incremento.
        let pad = (k - digits.len() as i32) as usize;
        format!("{digits}{}", "0".repeat(pad))
    } else {
        let p = digits[..k as usize].to_string();
        if digits.as_bytes()[k as usize] >= b'5' {
            incrementar_digits(&p)
        } else {
            p
        }
    };

    let txt = reconstruir(&p, decimales);

    let signed = if negativo { format!("-{txt}") } else { txt };
    signed
        .parse::<f64>()
        .map_err(|e| format!("no se pudo reconstruir f64 desde '{signed}': {e}"))
}

/// Incrementa en 1 la cadena de digitos decimal con acarreo.
/// "999" -> "1000", "0" -> "1", "129" -> "130". Nunca vacia.
fn incrementar_digits(digits: &str) -> String {
    let mut out: Vec<char> = digits.chars().collect();
    let mut i = out.len();
    let mut carry = true;
    while carry && i > 0 {
        i -= 1;
        match out[i] {
            '9' => out[i] = '0',
            c => {
                out[i] = char::from_digit(c.to_digit(10).unwrap_or(0) + 1, 10).unwrap_or(c);
                carry = false;
            }
        }
    }
    if carry {
        out.insert(0, '1');
    }
    out.into_iter().collect()
}

/// Reconstruye el string decimal con punto en la posicion de `decimales`.
/// Asume `p.len() >= 1 + decimales` (invariante del redondeo).
fn reconstruir(p: &str, decimales: i32) -> String {
    if decimales == 0 {
        return p.to_string();
    }
    let n = p.len() - decimales as usize;
    format!("{}.{}", &p[..n], &p[n..])
}

#[cfg(test)]
mod tests {
    use super::*;

    // Vectores golden: projects/CONTRATO.md §Redondeo
    const GOLDEN: &[(f64, i32, f64)] = &[
        (0.005, 2, 0.01),
        (-0.005, 2, -0.01),
        (2.5, 0, 3.0),
        (-2.5, 0, -3.0),
        (3.5, 0, 4.0),
        (2.675, 2, 2.68),
        (1.005, 2, 1.01),
        (0.125, 2, 0.13),
        (1.004999, 2, 1.0),
        (0.999, 2, 1.0),
        (1.234565, 5, 1.23457),
        (1.234564, 5, 1.23456),
    ];

    #[test]
    fn golden_vectores_redondeo() {
        for (valor, decimales, esperado) in GOLDEN {
            let r = redondear(*valor, *decimales)
                .unwrap_or_else(|e| panic!("redondear({valor}, {decimales}) fallo: {e}"));
            assert_eq!(r, *esperado, "redondear({valor}, {decimales})");
        }
    }

    #[test]
    fn nan_infinito_pasan_tal_cual() {
        let r = redondear(f64::NAN, 2).unwrap();
        assert!(r.is_nan());

        let r = redondear(f64::INFINITY, 2).unwrap();
        assert!(r.is_infinite() && r.is_sign_positive());

        let r = redondear(f64::NEG_INFINITY, 2).unwrap();
        assert!(r.is_infinite() && r.is_sign_negative());
    }

    #[test]
    fn cero_signo_preservado() {
        // -0.0 redondeado a 2 -> -0.0 (signo negativo, valor == 0.0)
        let r = redondear(-0.0, 2).unwrap();
        assert!(r.is_sign_negative());
        assert_eq!(r, 0.0);

        // -0.004 a 2 -> -0.00 (se acerca a cero, se conserva signo negativo)
        let r = redondear(-0.004, 2).unwrap();
        assert!(r.is_sign_negative());
        assert_eq!(r, 0.0);

        // 0.0 a 2 -> 0.0 (sin signo negativo)
        let r = redondear(0.0, 2).unwrap();
        assert!(!r.is_sign_negative());
        assert_eq!(r, 0.0);
    }

    #[test]
    fn valores_grandes_y_subnormales() {
        // 1e21 no usa notacion 'e' en Display: 22 digitos enteros.
        let r = redondear(1e21, 2).unwrap();
        assert_eq!(r, 1e21);

        // f64::MAX a 0 y a 20 -> f64::MAX (sin overflow, sin panic)
        let r = redondear(f64::MAX, 0).unwrap();
        assert_eq!(r, f64::MAX);
        let r = redondear(f64::MAX, 20).unwrap();
        assert_eq!(r, f64::MAX);

        // 5e-324 (subnormal minimo) a 0 y a 20 -> 0.0
        let r = redondear(5e-324, 0).unwrap();
        assert_eq!(r, 0.0);
        let r = redondear(5e-324, 20).unwrap();
        assert_eq!(r, 0.0);
    }

    #[test]
    fn acarreo_nueve_nueve() {
        // 9.995 a 2 -> 10.0 (acarreo "99" -> "100")
        let r = redondear(9.995, 2).unwrap();
        assert_eq!(r, 10.0);

        // -9.995 a 2 -> -10.0
        let r = redondear(-9.995, 2).unwrap();
        assert_eq!(r, -10.0);

        // 2.0 a 5 -> 2.0 (sin cambio)
        let r = redondear(2.0, 5).unwrap();
        assert_eq!(r, 2.0);
    }

    #[test]
    fn decimales_fuera_de_rango_devuelven_error_con_valor() {
        let r = redondear(1.0, -1);
        assert!(r.is_err());
        assert!(r.unwrap_err().contains("-1"));

        let r = redondear(1.0, 21);
        assert!(r.is_err());
        assert!(r.unwrap_err().contains("21"));
    }
}
