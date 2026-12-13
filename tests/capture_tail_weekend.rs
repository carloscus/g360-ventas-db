// Tests puros de g360_db_ventas::capture::tail_non_working_days (Subtarea 2c).
// Sin HTTP, sin pool. Solo función pura.
use chrono::NaiveDate;
use g360_db_ventas::capture::tail_non_working_days;

fn ymd(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).expect("fecha valida")
}

#[test]
fn tail_non_working_days_vacio_es_falso() {
    let fin = ymd(2026, 11, 30);
    assert!(!tail_non_working_days(&[], fin));
}

#[test]
fn tail_non_working_days_ultimo_no_es_fin_de_mes_es_falso() {
    // Ultimo faltante es 28 (sabado) pero el mes termina el 30 (lunes)
    let faltantes = vec![ymd(2026, 11, 28), ymd(2026, 11, 29)];
    let fin = ymd(2026, 11, 30);
    assert!(!tail_non_working_days(&faltantes, fin));
}

#[test]
fn tail_non_working_days_incluye_laborable_es_falso() {
    // Bloque al final pero incluye un viernes (laborable)
    let faltantes = vec![ymd(2026, 11, 27), ymd(2026, 11, 28), ymd(2026, 11, 29)];
    let fin = ymd(2026, 11, 29); // domingo
    assert!(!tail_non_working_days(&faltantes, fin));
}

#[test]
fn tail_non_working_days_hueco_en_medio_es_falso() {
    // Faltan 28 (sab), 29 (dom) y 30 (lun) pero el 30 es laborable y fin de mes
    // ademas falta solo fin de semana pero con hueco: 28 y 30 (30 es fin de mes pero lunes)
    let faltantes = vec![ymd(2026, 11, 28), ymd(2026, 11, 30)];
    let fin = ymd(2026, 11, 30);
    assert!(!tail_non_working_days(&faltantes, fin));
}

#[test]
fn tail_non_working_days_sabado_domingo_final_es_cierto() {
    // Nov 2026: 28 sab, 29 dom, 30 lun. Faltan solo 28 y 29, fin de mes es 30 (lun) => NO cumple (ultimo != fin)
    // Para que cumpla, el mes debe terminar en domingo. Dic 2026: 26 sab, 27 dom, fin 31 jue -> no.
    // Usamos un mes que termine en domingo: feb 2026 termina el 28 (sab). Faltan 27 (vie) no.
    // May 2026: termina 31 (dom). Faltan 30 (sab) y 31 (dom) => cumple.
    let faltantes = vec![ymd(2026, 5, 30), ymd(2026, 5, 31)];
    let fin = ymd(2026, 5, 31);
    assert!(tail_non_working_days(&faltantes, fin));
}

#[test]
fn tail_non_working_days_unico_domingo_final_es_cierto() {
    // Oct 2026: termina 31 (sab). Faltan 30 (vie) no.
    // Sep 2026: termina 30 (mie).
    // Ago 2026: termina 31 (lun).
    // Jul 2026: termina 31 (vie).
    // Jun 2026: termina 30 (mar).
    // Mar 2026: termina 31 (mar).
    // Ene 2026: termina 31 (jue).
    // Dic 2026: termina 31 (jue).
    // Nov 2025: termina 30 (dom). Faltan solo 30 (dom) => cumple.
    let faltantes = vec![ymd(2025, 11, 30)];
    let fin = ymd(2025, 11, 30);
    assert!(tail_non_working_days(&faltantes, fin));
}

#[test]
fn tail_non_working_days_faltantes_no_contiguos_es_falso() {
    // Faltan 29 (dom) y 31 (dom) con 30 entre medio presente => no contiguos
    let faltantes = vec![ymd(2026, 5, 29), ymd(2026, 5, 31)];
    let fin = ymd(2026, 5, 31);
    assert!(!tail_non_working_days(&faltantes, fin));
}
