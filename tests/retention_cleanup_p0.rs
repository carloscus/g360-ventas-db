// Tests puros de SPEC v10 Subtarea 2a: cleanup honesto de retención Supabase.
// Sin HTTP, sin pool. Solo funciones puras de purge.rs.
use chrono::TimeZone;
use g360_db_ventas::processor::uploader::{
    classify_min_mes, classify_old_rows, cleanup_decision, months_below_cutoff, months_in_window,
    retention_cutoff_mes, CleanupDecision, MinMesProbe, OldRowsProbe, RetentionCleanupOutcome,
};

#[test]
fn classify_old_rows_200_array_vacio_es_sin_viejos() {
    assert_eq!(
        classify_old_rows(Some(200), true, 0),
        OldRowsProbe::SinViejos
    );
}

#[test]
fn classify_old_rows_200_array_no_vacio_es_hay_viejos() {
    assert_eq!(
        classify_old_rows(Some(200), true, 3),
        OldRowsProbe::HayViejos
    );
}

#[test]
fn classify_old_rows_500_body_no_array_es_probe_fallido() {
    assert_eq!(
        classify_old_rows(Some(500), false, 0),
        OldRowsProbe::ProbeFallido
    );
}

#[test]
fn classify_old_rows_500_body_array_vacio_es_probe_fallido() {
    assert_eq!(
        classify_old_rows(Some(500), true, 0),
        OldRowsProbe::ProbeFallido
    );
}

#[test]
fn classify_old_rows_red_none_es_probe_fallido() {
    assert_eq!(
        classify_old_rows(None, false, 0),
        OldRowsProbe::ProbeFallido
    );
}

#[test]
fn classify_old_rows_200_body_no_parseable_es_probe_fallido() {
    // 2xx pero body no parseable como array => ProbeFallido (no se afirma SinViejos)
    assert_eq!(
        classify_old_rows(Some(200), false, 0),
        OldRowsProbe::ProbeFallido
    );
}

#[test]
fn classify_min_mes_200_valor_yyyy_mm_es_mes() {
    assert_eq!(
        classify_min_mes(Some(200), true, Some("2026-05")),
        MinMesProbe::Mes("2026-05".to_string())
    );
}

#[test]
fn classify_min_mes_200_sin_valor_es_vacio() {
    assert_eq!(classify_min_mes(Some(200), true, None), MinMesProbe::Vacio);
}

#[test]
fn classify_min_mes_200_valor_formato_invalido_es_indeterminado() {
    assert_eq!(
        classify_min_mes(Some(200), true, Some("2026-13")),
        MinMesProbe::Indeterminado
    );
    assert_eq!(
        classify_min_mes(Some(200), true, Some("2026-1")),
        MinMesProbe::Indeterminado
    );
    assert_eq!(
        classify_min_mes(Some(200), true, Some("")),
        MinMesProbe::Indeterminado
    );
}

#[test]
fn classify_min_mes_no_2xx_es_indeterminado() {
    assert_eq!(
        classify_min_mes(Some(500), true, Some("2026-05")),
        MinMesProbe::Indeterminado
    );
    assert_eq!(
        classify_min_mes(None, false, Some("2026-05")),
        MinMesProbe::Indeterminado
    );
}

#[test]
fn cleanup_decision_sin_viejos_es_nada() {
    assert_eq!(
        cleanup_decision(&OldRowsProbe::SinViejos, &MinMesProbe::Vacio),
        CleanupDecision::Nada
    );
    assert_eq!(
        cleanup_decision(
            &OldRowsProbe::SinViejos,
            &MinMesProbe::Mes("2026-01".into())
        ),
        CleanupDecision::Nada
    );
}

#[test]
fn cleanup_decision_hay_viejos_min_mes_proceder() {
    assert_eq!(
        cleanup_decision(
            &OldRowsProbe::HayViejos,
            &MinMesProbe::Mes("2026-03".into())
        ),
        CleanupDecision::Proceder("2026-03".to_string())
    );
}

#[test]
fn cleanup_decision_hay_viejos_min_vacio_es_degradado() {
    assert_eq!(
        cleanup_decision(&OldRowsProbe::HayViejos, &MinMesProbe::Vacio),
        CleanupDecision::Degradado
    );
}

#[test]
fn cleanup_decision_hay_viejos_min_indeterminado_es_err() {
    assert_eq!(
        cleanup_decision(&OldRowsProbe::HayViejos, &MinMesProbe::Indeterminado),
        CleanupDecision::Err(
            "hay filas fuera de ventana pero no se pudo determinar el mes mínimo".into()
        )
    );
}

#[test]
fn cleanup_decision_probe_fallido_nunca_err() {
    // ProbeFallido => siempre Degradado, nunca Err (ni con min Mes/Vacio/Indeterminado)
    assert_eq!(
        cleanup_decision(&OldRowsProbe::ProbeFallido, &MinMesProbe::Indeterminado),
        CleanupDecision::Degradado
    );
    assert_eq!(
        cleanup_decision(
            &OldRowsProbe::ProbeFallido,
            &MinMesProbe::Mes("2026-01".into())
        ),
        CleanupDecision::Degradado
    );
    assert_eq!(
        cleanup_decision(&OldRowsProbe::ProbeFallido, &MinMesProbe::Vacio),
        CleanupDecision::Degradado
    );
}

#[test]
fn retention_cutoff_mes_cero_dias_none_y_alinea_por_mes() {
    use chrono::Utc;
    let now = Utc
        .ymd_opt(2026, 11, 15)
        .unwrap()
        .and_hms_opt(12, 0, 0)
        .unwrap();
    // 0 dias => retencion ilimitada => None
    assert_eq!(retention_cutoff_mes(now, 0), None);
    // Alinea por mes: 2026-11-15 - 30 dias = 2026-10-16 => "2026-10"
    assert_eq!(retention_cutoff_mes(now, 30), Some("2026-10".to_string()));
    // 60 dias => 2026-09-16 => "2026-09"
    assert_eq!(retention_cutoff_mes(now, 60), Some("2026-09".to_string()));
}

#[test]
fn months_below_cutoff_incluye_min_excluye_cutoff() {
    let meses = months_below_cutoff("2026-01", "2026-04").unwrap();
    assert_eq!(meses, vec!["2026-01", "2026-02", "2026-03"]);
    // min == cutoff => vacio (half-open, excluye cutoff)
    let vacio = months_below_cutoff("2026-04", "2026-04").unwrap();
    assert!(vacio.is_empty());
    // formato invalido => error
    assert!(months_below_cutoff("2026-13", "2026-04").is_err());
    assert!(months_below_cutoff("2026-01", "2026-4").is_err());
}

#[test]
fn corte_mes_se_conserva_y_no_solapa_con_ventana() {
    // [cutoff .. current] inclusive ambos (ventana in-window): incluye cutoff y current.
    let ventana = months_in_window("2026-04", "2026-07").unwrap();
    assert_eq!(
        ventana,
        vec!["2026-04", "2026-05", "2026-06", "2026-07"],
        "months_in_window incluye cutoff y current (ambos inclusive)"
    );
    // months_below_cutoff excluye cutoff: no hay solapamiento con la ventana in-window.
    let debajo = months_below_cutoff("2026-01", "2026-04").unwrap();
    assert!(
        !debajo.contains(&"2026-04".to_string()),
        "cutoff se excluye de abajo"
    );
    assert!(
        ventana.iter().all(|m| !debajo.contains(m)),
        "no solapamiento entre [min..cutoff) y [cutoff..current]"
    );
    // Semántica: el mes cutoff se conserva (no purga desde abajo).
    let encima = months_below_cutoff("2026-02", "2026-04").unwrap();
    assert_eq!(encima, vec!["2026-02", "2026-03"]);
}

#[test]
fn outcome_complete_es_complemento_de_is_degraded() {
    let completa = RetentionCleanupOutcome {
        deleted: 10,
        probe_failed: false,
        months_failed: 0,
        months_scanned: 3,
        cutoff_mes: "2026-04".to_string(),
    };
    assert!(completa.complete());
    assert!(!completa.is_degraded());

    let degradada_probe = RetentionCleanupOutcome {
        deleted: 0,
        probe_failed: true,
        months_failed: 0,
        months_scanned: 0,
        cutoff_mes: "2026-04".to_string(),
    };
    assert!(!degradada_probe.complete());
    assert!(degradada_probe.is_degraded());

    let degradada_mes = RetentionCleanupOutcome {
        deleted: 5,
        probe_failed: false,
        months_failed: 2,
        months_scanned: 4,
        cutoff_mes: "2026-04".to_string(),
    };
    assert!(!degradada_mes.complete());
    assert!(degradada_mes.is_degraded());
}
