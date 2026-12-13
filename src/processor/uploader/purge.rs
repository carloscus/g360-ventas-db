use crate::config::{get_supabase_service_key, get_supabase_url, SUPABASE_TABLE};
use anyhow::Result;
use std::time::Duration;
use tracing::{info, warn};

use super::*;

/// Borra todas las filas de un mes (`mes_ref=eq.MES`) en batches por `id`.
/// Un DELETE del mes completo puede exceder el `statement_timeout` de PostgREST
/// (ERROR 57014) cuando el mes tiene decenas de miles de filas o hay bloat; borrar
/// por lotes de ids mantiene cada statement corto y predecible. Devuelve filas borradas.
/// BATCH=2000: el DELETE por PK sigue siendo sub-segundo; reduce a la mitad los
/// round-trips frente a 500 (ver pg_stat_statements: 1729 DELETEs de retencion).
pub async fn delete_month_batched(
    client: &reqwest::Client,
    base_url: &str,
    key: &str,
    mes: &str,
) -> Result<usize> {
    const BATCH: usize = 2000;
    let auth = format!("Bearer {}", key);
    let mut deleted = 0usize;
    let mut iter = 0usize;
    loop {
        iter += 1;
        if iter > 10_000 {
            return Err(anyhow::anyhow!(
                "Supabase DELETE ids {}: demasiadas iteraciones (posible bloqueo de borrado)",
                mes
            ));
        }
        let mes_filter = format!("eq.{}", mes);
        let limit_s = BATCH.to_string();

        // 1) Leer hasta BATCH ids del mes (seek por idx_venta_mes)
        let mut ids: Vec<String> = Vec::new();
        let mut last_err: Option<String> = None;
        for attempt in 1..=3 {
            match client
                .get(base_url)
                .header("apikey", key)
                .header("Authorization", &auth)
                .query(&[
                    ("mes_ref", mes_filter.as_str()),
                    ("select", "id"),
                    ("order", "id"),
                    ("limit", limit_s.as_str()),
                ])
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => {
                    let rows: serde_json::Value = r.json().await.unwrap_or(serde_json::json!([]));
                    ids = rows
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.get("id").map(|v| v.to_string()))
                                .collect()
                        })
                        .unwrap_or_default();
                    last_err = None;
                    break;
                }
                Ok(r) => {
                    let st = r.status();
                    if st.is_client_error() {
                        return Err(anyhow::anyhow!("Supabase GET ids {}: {}", mes, st));
                    }
                    last_err = Some(format!("{}", st));
                }
                Err(e) => last_err = Some(format!("red: {e}")),
            }
            if attempt < 3 {
                tokio::time::sleep(Duration::from_secs(2 * attempt as u64)).await;
            }
        }
        if let Some(e) = last_err {
            return Err(anyhow::anyhow!(
                "Supabase GET ids {} tras 3 intentos: {}",
                mes,
                e
            ));
        }
        if ids.is_empty() {
            break;
        }

        // 2) DELETE por `id=in.(...)`
        let id_filter = format!("in.({})", ids.join(","));
        let mut last_err: Option<String> = None;
        let mut ok = false;
        for attempt in 1..=3 {
            match client
                .delete(base_url)
                .header("apikey", key)
                .header("Authorization", &auth)
                .header("Prefer", "return=minimal")
                .query(&[("id", id_filter.as_str())])
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => {
                    ok = true;
                    last_err = None;
                    break;
                }
                Ok(r) => {
                    let st = r.status();
                    if st.is_client_error() {
                        return Err(anyhow::anyhow!("Supabase DELETE ids {}: {}", mes, st));
                    }
                    last_err = Some(format!("{}", st));
                }
                Err(e) => last_err = Some(format!("red: {e}")),
            }
            if attempt < 3 {
                tokio::time::sleep(Duration::from_secs(2 * attempt as u64)).await;
            }
        }
        if !ok {
            return Err(anyhow::anyhow!(
                "Supabase DELETE ids {} tras 3 intentos: {}",
                mes,
                last_err.unwrap_or_default()
            ));
        }
        deleted += ids.len();
        // NOTA: NO cortar cuando ids.len() < BATCH. Supabase PostgREST tiene
        // max-rows=1000 por defecto: aunque pidamos limit=BATCH el servidor
        // devuelve ≤1000, y 1000 < BATCH haría creer que el mes está vacío
        // dejando filas viejas (bug: purga parcial -> duplicados ~2x).
        // El unico criterio de "mes vacio" es que el GET devuelva 0 ids
        // (manejado arriba con ids.is_empty()). El guard de iteraciones
        // protege contra un DELETE que no borra nada.
    }
    Ok(deleted)
}

/// Como `delete_month_batched` pero solo borra los días `>= fecha_floor` (YYYY-MM-DD)
/// dentro del mes. Sirve al sync incremental por día: evita borrar/re-subir el mes
/// completo cuando solo cambió un día (menos bloat). Devuelve filas borradas.
pub async fn delete_days_in_month_batched(
    client: &reqwest::Client,
    base_url: &str,
    key: &str,
    mes: &str,
    fecha_floor: &str,
) -> Result<usize> {
    const BATCH: usize = 2000;
    let auth = format!("Bearer {}", key);
    let mut deleted = 0usize;
    let mut iter = 0usize;
    loop {
        iter += 1;
        if iter > 10_000 {
            return Err(anyhow::anyhow!(
                "Supabase DELETE días {} >= {}: demasiadas iteraciones",
                mes,
                fecha_floor
            ));
        }
        let mes_filter = format!("eq.{}", mes);
        let floor_filter = format!("gte.{}", fecha_floor);
        let limit_s = BATCH.to_string();

        let mut ids: Vec<String> = Vec::new();
        let mut last_err: Option<String> = None;
        for attempt in 1..=3 {
            match client
                .get(base_url)
                .header("apikey", key)
                .header("Authorization", &auth)
                .query(&[
                    ("mes_ref", mes_filter.as_str()),
                    ("fecha_orig", floor_filter.as_str()),
                    ("select", "id"),
                    ("order", "id"),
                    ("limit", limit_s.as_str()),
                ])
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => {
                    let rows: serde_json::Value = r.json().await.unwrap_or(serde_json::json!([]));
                    ids = rows
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.get("id").map(|v| v.to_string()))
                                .collect()
                        })
                        .unwrap_or_default();
                    last_err = None;
                    break;
                }
                Ok(r) => {
                    let st = r.status();
                    if st.is_client_error() {
                        return Err(anyhow::anyhow!(
                            "Supabase GET ids {} {}: {}",
                            mes,
                            fecha_floor,
                            st
                        ));
                    }
                    last_err = Some(format!("{}", st));
                }
                Err(e) => last_err = Some(format!("red: {e}")),
            }
            if attempt < 3 {
                tokio::time::sleep(Duration::from_secs(2 * attempt as u64)).await;
            }
        }
        if let Some(e) = last_err {
            return Err(anyhow::anyhow!(
                "Supabase GET ids {} {} tras 3 intentos: {}",
                mes,
                fecha_floor,
                e
            ));
        }
        if ids.is_empty() {
            break;
        }

        let id_filter = format!("in.({})", ids.join(","));
        let mut last_err: Option<String> = None;
        let mut ok = false;
        for attempt in 1..=3 {
            match client
                .delete(base_url)
                .header("apikey", key)
                .header("Authorization", &auth)
                .header("Prefer", "return=minimal")
                .query(&[("id", id_filter.as_str())])
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => {
                    ok = true;
                    last_err = None;
                    break;
                }
                Ok(r) => {
                    let st = r.status();
                    if st.is_client_error() {
                        return Err(anyhow::anyhow!(
                            "Supabase DELETE ids {} {}: {}",
                            mes,
                            fecha_floor,
                            st
                        ));
                    }
                    last_err = Some(format!("{}", st));
                }
                Err(e) => last_err = Some(format!("red: {e}")),
            }
            if attempt < 3 {
                tokio::time::sleep(Duration::from_secs(2 * attempt as u64)).await;
            }
        }
        if !ok {
            return Err(anyhow::anyhow!(
                "Supabase DELETE ids {} {} tras 3 intentos: {}",
                mes,
                fecha_floor,
                last_err.unwrap_or_default()
            ));
        }
        deleted += ids.len();
        // Mismo fix que delete_month_batched: no cortar con partial batch
        // (PostgREST max-rows=1000 < BATCH haria cortar prematuramente).
        // Criterio unico de fin: GET devolvio 0 ids (arriba).
    }
    Ok(deleted)
}

/// Resultado de una corrida de limpieza de retención Supabase.
///
/// `deleted` cuenta ids enviados a DELETE (remanente A3: sin verificación
/// post-purga). Nunca se inventa éxito con 0: `Ok(outcome)` con
/// `complete()==false` declara degradación visible.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RetentionCleanupOutcome {
    pub deleted: usize,
    pub probe_failed: bool,
    pub months_failed: usize,
    pub months_scanned: usize,
    pub cutoff_mes: String,
}

impl RetentionCleanupOutcome {
    pub fn is_degraded(&self) -> bool {
        self.probe_failed || self.months_failed > 0
    }
    pub fn complete(&self) -> bool {
        !self.is_degraded()
    }
}

/// Sonda de existencia de filas fuera de ventana (3 estados).
///
/// Regla: éxito 2xx + body parseado como array son necesarios para afirmar
/// `SinViejos`; éxito sin body legible => `ProbeFallido` (no se puede afirmar
/// nada sin verificar).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OldRowsProbe {
    SinViejos,
    HayViejos,
    ProbeFallido,
}

/// Sonda del mes mínimo fuera de ventana (3 estados).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MinMesProbe {
    Mes(String),
    Vacio,
    Indeterminado,
}

/// Decisión pura de limpieza (sin I/O).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupDecision {
    Nada,
    Degradado,
    Err(String),
    Proceder(String), // min_mes
}

/// Clasifica el probe de existencia (pura; la que testea el bug original).
///
/// Éxito 2xx + body parseable como array son necesarios para afirmar SinViejos;
/// éxito sin body legible => ProbeFallido (no se puede afirmar SinViejos sin
/// verificar el rango).
pub fn classify_old_rows(status: Option<u16>, body_parse_ok: bool, rows: usize) -> OldRowsProbe {
    match status {
        Some(s) if (200..300).contains(&s) && body_parse_ok => {
            if rows > 0 {
                OldRowsProbe::HayViejos
            } else {
                OldRowsProbe::SinViejos
            }
        }
        Some(_) => OldRowsProbe::ProbeFallido,
        None => OldRowsProbe::ProbeFallido,
    }
}

/// Wrapper async de `probe_old_rows`: hace GET (Range 0-0,
/// mes_ref=lt.<cutoff_mes>, select=id) y delega TODA la decisión a
/// `classify_old_rows`.
pub async fn probe_old_rows(
    client: &reqwest::Client,
    base_url: &str,
    key: &str,
    cutoff_mes: &str,
) -> OldRowsProbe {
    let auth = format!("Bearer {}", key);
    let resp = match client
        .get(base_url)
        .header("apikey", key)
        .header("Authorization", &auth)
        .header("Range", "0-0")
        .query(&[
            ("mes_ref", format!("lt.{}", cutoff_mes).as_str()),
            ("select", "id"),
        ])
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => return OldRowsProbe::ProbeFallido,
    };
    let status = resp.status().as_u16();
    let body: serde_json::Value = match resp.json::<serde_json::Value>().await {
        Ok(v) => v,
        Err(_) => return OldRowsProbe::ProbeFallido,
    };
    let body_parse_ok = body.is_array();
    let rows = body.as_array().map(|a| a.len()).unwrap_or(0);
    classify_old_rows(Some(status), body_parse_ok, rows)
}

/// Valida formato estricto YYYY-MM (zero-pad, mes 01..=12).
pub fn validate_mes_ref(s: &str) -> bool {
    if s.len() != 7 {
        return false;
    }
    if !s.as_bytes()[4].eq(&b'-') {
        return false;
    }
    let (anho, mes) = match s.split_once('-') {
        Some((a, m)) => (a, m),
        None => return false,
    };
    if anho.len() != 4 || mes.len() != 2 {
        return false;
    }
    let Ok(a) = anho.parse::<i32>() else {
        return false;
    };
    let Ok(m) = mes.parse::<u32>() else {
        return false;
    };
    (1..=12).contains(&m) && chrono::NaiveDate::from_ymd_opt(a, m, 1).is_some()
}

/// Clasifica el probe del mes mínimo (pura).
///
/// Vacio = 2xx, body ok, sin filas. Valor presente pero no parseable YYYY-MM
/// (NULL, "", 2026-13, 2026-1) => Indeterminado. No-2xx => Indeterminado.
/// Documentar: orden lexicográfico = cronológico solo para YYYY-MM zero-pad;
/// validar formato antes de confiar.
pub fn classify_min_mes(
    status: Option<u16>,
    body_parse_ok: bool,
    value: Option<&str>,
) -> MinMesProbe {
    match status {
        Some(s) if (200..300).contains(&s) && body_parse_ok => match value {
            Some(v) if validate_mes_ref(v) => MinMesProbe::Mes(v.to_string()),
            Some(_) => MinMesProbe::Indeterminado,
            None => MinMesProbe::Vacio,
        },
        Some(_) => MinMesProbe::Indeterminado,
        None => MinMesProbe::Indeterminado,
    }
}

/// Wrapper async de `probe_min_mes`: GET mes_ref=lt.<cutoff_mes>,
/// select=mes_ref, order=mes_ref.asc, limit=1. Delega toda la decisión a
/// `classify_min_mes`.
pub async fn probe_min_mes(
    client: &reqwest::Client,
    base_url: &str,
    key: &str,
    cutoff_mes: &str,
) -> MinMesProbe {
    let auth = format!("Bearer {}", key);
    let resp = match client
        .get(base_url)
        .header("apikey", key)
        .header("Authorization", &auth)
        .header("Range", "0-0")
        .query(&[
            ("mes_ref", format!("lt.{}", cutoff_mes).as_str()),
            ("select", "mes_ref"),
            ("order", "mes_ref.asc"),
            ("limit", "1"),
        ])
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => return MinMesProbe::Indeterminado,
    };
    let status = resp.status().as_u16();
    let (body_parse_ok, value) = match resp.json::<serde_json::Value>().await {
        Ok(v) => {
            let arr_ok = v.is_array();
            let val = v
                .as_array()
                .and_then(|a| a.first())
                .and_then(|r| r.get("mes_ref"))
                .and_then(|c| c.as_str())
                .map(String::from);
            (arr_ok, val)
        }
        Err(_) => (false, None),
    };
    classify_min_mes(Some(status), body_parse_ok, value.as_deref())
}

/// Decisión pura de limpieza: combina probe de existencia y probe de min_mes.
pub fn cleanup_decision(any_old: &OldRowsProbe, min: &MinMesProbe) -> CleanupDecision {
    match (any_old, min) {
        (OldRowsProbe::SinViejos, _) => CleanupDecision::Nada,
        (OldRowsProbe::ProbeFallido, _) => CleanupDecision::Degradado,
        (OldRowsProbe::HayViejos, MinMesProbe::Indeterminado) => CleanupDecision::Err(
            "hay filas fuera de ventana pero no se pudo determinar el mes mínimo".into(),
        ),
        (OldRowsProbe::HayViejos, MinMesProbe::Vacio) => CleanupDecision::Degradado, // AD-9
        (OldRowsProbe::HayViejos, MinMesProbe::Mes(m)) => CleanupDecision::Proceder(m.clone()),
    }
}

/// Umbral de retención: `mes_ref < cutoff_mes` está fuera de ventana.
/// `None` si `retention_days == 0` (retención ilimitada); si no `Some(YYYY-MM)`
/// del mes `now - days`. Un solo `now` por corrida.
pub fn retention_cutoff_mes(
    now: chrono::DateTime<chrono::Utc>,
    retention_days: u32,
) -> Option<String> {
    if retention_days == 0 {
        return None;
    }
    Some(
        (now - chrono::Duration::days(retention_days as i64))
            .format("%Y-%m")
            .to_string(),
    )
}

/// Meses `[min .. cutoff)` (incluye min, excluye cutoff). Error si formato
/// inválido. No solapa con la ventana: el mes cutoff se conserva.
pub fn months_below_cutoff(min: &str, cutoff: &str) -> Result<Vec<String>> {
    if !validate_mes_ref(min) || !validate_mes_ref(cutoff) {
        return Err(anyhow::anyhow!(
            "mes_invalido: min={min} cutoff={cutoff} (se espera YYYY-MM)"
        ));
    }
    let start = chrono::NaiveDate::parse_from_str(&format!("{}-01", min), "%Y-%m-%d").unwrap();
    let end = chrono::NaiveDate::parse_from_str(&format!("{}-01", cutoff), "%Y-%m-%d").unwrap();
    if start >= end {
        return Ok(Vec::new());
    }
    let mut meses = Vec::new();
    let mut cur = start;
    while cur < end {
        meses.push(cur.format("%Y-%m").to_string());
        cur = cur
            .checked_add_months(chrono::Months::new(1))
            .ok_or_else(|| anyhow::anyhow!("overflow de meses"))?;
    }
    Ok(meses)
}

/// Meses `[cutoff .. current]` (inclusive ambos). Usado por la ventana
/// full-sync (fail-fast se mantiene en `purge_supabase_in_window`).
pub fn months_in_window(cutoff: &str, current: &str) -> Result<Vec<String>> {
    if !validate_mes_ref(cutoff) || !validate_mes_ref(current) {
        return Err(anyhow::anyhow!(
            "mes_invalido: cutoff={cutoff} current={current} (se espera YYYY-MM)"
        ));
    }
    let start = chrono::NaiveDate::parse_from_str(&format!("{}-01", cutoff), "%Y-%m-%d").unwrap();
    let end = chrono::NaiveDate::parse_from_str(&format!("{}-01", current), "%Y-%m-%d").unwrap();
    let mut meses = Vec::new();
    let mut cur = start;
    while cur <= end {
        meses.push(cur.format("%Y-%m").to_string());
        cur = cur
            .checked_add_months(chrono::Months::new(1))
            .ok_or_else(|| anyhow::anyhow!("overflow de meses"))?;
    }
    Ok(meses)
}

/// Purga la ventana de retención en Supabase (full sync), MES POR MES.
/// Rango: [cutoff_mes ..= current_mes] (inclusive ambos). Fail-fast se
/// mantiene (un mes que falla aborta). Un solo `now` por corrida.
///
/// **Fail-closed:** si las credenciales de Supabase son placeholder
/// (`TU_SUPABASE` / `TU_ANON`), devuelve `Err` en lugar de `Ok(0)`, para no
/// ocultar una falta de configuración como si se hubiera purgado exitosamente.
pub async fn purge_supabase_in_window(
    now: chrono::DateTime<chrono::Utc>,
    retention_days: u32,
) -> Result<usize> {
    let Some(cutoff_mes) = retention_cutoff_mes(now, retention_days) else {
        return Ok(0); // retención ilimitada (caso legítimo)
    };
    let url = get_supabase_url();
    let key = get_supabase_service_key()?;
    if url.contains("TU_SUPABASE") {
        return Err(anyhow::anyhow!(
            "Supabase no configurado (credenciales placeholder)"
        ));
    }
    let current = now.format("%Y-%m").to_string();

    let meses = months_in_window(&cutoff_mes, &current)?;

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .connect_timeout(Duration::from_secs(15))
        .build()?;
    let base_url = format!("{}/rest/v1/{}", url, SUPABASE_TABLE);
    let mut purged = 0usize;

    for mes in &meses {
        match delete_month_batched(&client, &base_url, &key, mes).await {
            Ok(n) => {
                purged += n;
                info!("Purge {}: {} filas (acumulado {})", mes, n, purged);
            }
            Err(e) => {
                return Err(anyhow::anyhow!("Full sync: fallo purge de ventana: {}", e));
            }
        }
    }

    Ok(purged)
}

/// Elimina de Supabase los registros fuera de la ventana de retención.
///
/// Rango: [min_mes .. cutoff_mes) (half-open; excluye cutoff_mes). El mes
/// cutoff_mes completo se conserva (in-window incluye cutoff_mes).
///
/// Devuelve `Result<RetentionCleanupOutcome>` (breaking):
/// - `Err` = no se pudo cumplir el contrato (fail-closed: HayViejos +
///   min Indeterminado).
/// - `Ok` con `complete()==false` = se hizo lo que se pudo y se declara
///   degradación (probe falló, AD-9, o algún mes falló al DELETE).
/// - `Ok` completo = nada fuera de ventana (deleted=0) o todo limpiado.
///
/// Best-effort honesto: DELETE por mes individual sigue best-effort (mes
/// falla => months_failed++, NUNCA Err). Caída de red transitoria =>
/// Ok(degradado), jamás Err (no hard-fail de sync_incremental/reconcile).
pub async fn cleanup_supabase_retention(
    now: chrono::DateTime<chrono::Utc>,
    retention_days: u32,
    progress_cb: &ProgressCb,
) -> Result<RetentionCleanupOutcome> {
    if retention_days == 0 {
        return Ok(RetentionCleanupOutcome {
            deleted: 0,
            probe_failed: false,
            months_failed: 0,
            months_scanned: 0,
            cutoff_mes: String::new(),
        });
    }

    let url = get_supabase_url();
    let key = get_supabase_service_key()?;
    if url.contains("TU_SUPABASE") {
        return Err(anyhow::anyhow!(
            "Supabase no configurado (credenciales placeholder)"
        ));
    }

    let cutoff_mes = match retention_cutoff_mes(now, retention_days) {
        Some(c) => c,
        None => unreachable!("retention_days > 0 => Some"),
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .connect_timeout(Duration::from_secs(15))
        .build()?;
    let base_url = format!("{}/rest/v1/{}", url, SUPABASE_TABLE);

    // 1) Sonda de existencia fuera de ventana.
    let any_old = probe_old_rows(&client, &base_url, &key, &cutoff_mes).await;

    // 2) Sonda del mes mínimo (solo si hay algo viejo).
    let min = match any_old {
        OldRowsProbe::HayViejos => probe_min_mes(&client, &base_url, &key, &cutoff_mes).await,
        _ => MinMesProbe::Vacio,
    };

    // 3) Decisión pura.
    let decision = cleanup_decision(&any_old, &min);
    match decision {
        CleanupDecision::Nada => {
            info!(
                "Supabase retention: nada fuera de ventana (< {})",
                cutoff_mes
            );
            Ok(RetentionCleanupOutcome {
                deleted: 0,
                probe_failed: false,
                months_failed: 0,
                months_scanned: 0,
                cutoff_mes,
            })
        }
        CleanupDecision::Degradado => {
            warn!(
                "Supabase retention: limpieza degradada (no se pudo verificar el rango; \
                 cutoff={})",
                cutoff_mes
            );
            Ok(RetentionCleanupOutcome {
                deleted: 0,
                probe_failed: true,
                months_failed: 0,
                months_scanned: 0,
                cutoff_mes,
            })
        }
        CleanupDecision::Err(e) => {
            Err(anyhow::anyhow!(e))
        }
        CleanupDecision::Proceder(min_mes) => {
            let (deleted, months_failed, months_scanned) = delete_months_below_cutoff(
                &client,
                &base_url,
                &key,
                progress_cb,
                &min_mes,
                &cutoff_mes,
            )
            .await?;
            Ok(RetentionCleanupOutcome {
                deleted,
                probe_failed: false,
                months_failed,
                months_scanned,
                cutoff_mes,
            })
        }
    }
}

/// Ejecuta el borrado best-effort mes por mes en el rango `[min_mes .. cutoff_mes)`
/// (half-open: incluye `min_mes`, excluye `cutoff_mes`). Cada mes que falla al DELETE
/// se cuenta en `months_failed` y NUNCA provoca `Err` (best-effort honesto).
/// Devuelve `(deleted, months_failed, months_scanned)`.
async fn delete_months_below_cutoff(
    client: &reqwest::Client,
    base_url: &str,
    key: &str,
    progress_cb: &ProgressCb,
    min_mes: &str,
    cutoff_mes: &str,
) -> Result<(usize, usize, usize)> {
    info!(
        "Supabase retention: hay registros fuera de ventana (min={}, cutoff={}), \
         eliminando por mes...",
        min_mes, cutoff_mes
    );
    if let Some(cb) = progress_cb {
        cb(
            0,
            0,
            0.95,
            "Limpiando registros antiguos (fuera de ventana)...",
        );
    }

    let meses = match months_below_cutoff(min_mes, cutoff_mes) {
        Ok(m) => m,
        Err(e) => {
            return Err(anyhow::anyhow!(
                "Supabase retention: rangos inválidos: {}",
                e
            ));
        }
    };
    let months_scanned = meses.len();
    let mut deleted = 0usize;
    let mut months_failed = 0usize;

    for (mi, mes) in meses.iter().enumerate() {
        match delete_month_batched(client, base_url, key, mes).await {
            Ok(n) => {
                deleted += n;
                if let Some(cb) = progress_cb {
                    let frac = (mi + 1) as f64 / meses.len().max(1) as f64;
                    cb(
                        0,
                        0,
                        (0.95 + frac * 0.05) as f32,
                        &format!("Retencion: mes {} limpiado ({} acumulados)", mes, deleted),
                    );
                }
            }
            Err(e) => {
                months_failed += 1;
                warn!("Supabase retention delete fallo ({}): {}", mes, e);
            }
        }
    }

    if months_failed == 0 {
        info!(
            "Supabase retention: {} registros eliminados (todos los {} meses OK)",
            deleted, months_scanned
        );
    } else {
        warn!(
            "Supabase retention: {} registros eliminados, {} meses fallidos de {}",
            deleted, months_failed, months_scanned
        );
    }
    Ok((deleted, months_failed, months_scanned))
}
