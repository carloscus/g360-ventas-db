// Tests P0 de capturado_en: la estampa de lote UTC (A1/A2) que habilita el
// filtro incremental `capturado_en > last_sync`. Cubren:
//   1. persistencia: insert_ventas estampa TODO el lote y la re-captura
//      reemplaza la estampa (nunca queda fila vacia)
//   2. gate: insertion sin estampa se rechaza; gate_capturado_en backfilla
//   3. backfill + migracion idempotente: solo filas legadas, a lo sumo una
//      vez por DB (g360_meta); las ya estampadas NUNCA se tocan (A3)
//   4. epoch: ts_to_epoch_ms parsea ISO ms del pipeline y PostgREST
//   5. comparacion epoch: month_needs_purge decide por EPOCH, no por string
//   6. write-back last_sync: MAX(capturado_en) es el cursor y solo avanza
//   7. purge+upload: sin estampa el upload falla cerrado (sin HTTP)
//   8. indice: idx_venta_capturado_en existe y aparece en los planes
//   9. verificacion: verify_deploy detecta deploy completo/incompleto
//      (listas alineadas con el schema real: dims de CREATE_DIM_TABLES_SQL)
//  10. C1: map_venta_row sobre una fila real de 53 columnas (SELECT del
//      uploader completo: 7 columnas raw-only + capturado_en al final)
// Todas las estampas son valores fijos: los tests no dependen de now().
use chrono::NaiveDate;
use g360_db_ventas::db::schema::{
    CREATE_AUDIT_TABLES_SQL, CREATE_DIM_TABLES_SQL, CREATE_INDEXES_SQL, CREATE_TABLE_SQL,
};
use g360_db_ventas::db::writer::{
    backfill_capturado_en, gate_capturado_en, insert_ventas, verify_deploy, ModoInsert,
    CAPTURADO_EN_BACKFILL,
};
use g360_db_ventas::processor::uploader::{
    map_venta_row, month_needs_purge, should_advance_last_sync, ts_to_epoch_ms, upload_to_supabase,
    ProgressCb, VENTA_SELECT_COLS,
};
use g360_db_ventas::Venta;
use sqlx::Row;

/// Estampas de lote fijas (A2: ISO ms estricto `YYYY-MM-DDTHH:MM:SS.mmmZ`).
const T1: &str = "2026-11-15T00:00:00.000Z";
const T2: &str = "2026-11-16T00:00:00.000Z";
const T3: &str = "2026-11-17T00:00:00.000Z";

fn venta(folio: &str, dia: &str, mes_ref: &str) -> Venta {
    Venta {
        id_articulo: "SKU-A".into(),
        original_sku: "SKU-A".into(),
        nom_articulo: "Art".into(),
        id_linea: "01".into(),
        nom_linea: "Linea".into(),
        id_grupo: "".into(),
        nom_grupo: "".into(),
        id_tipo: "".into(),
        nom_tipo: "".into(),
        id_familia: "".into(),
        nom_familia: "".into(),
        id_cliente: "1".into(),
        doc_cliente: "".into(),
        nom_cliente: "Cli".into(),
        tpo_doc: "F01".into(),
        serie_doc: "201".into(),
        nro_doc: folio.into(),
        referencia: "".into(),
        moneda: "Soles".into(),
        cantidad: 1.0,
        cantidad_fae: 1.0,
        soles: 10.0,
        dolares: 0.0,
        precio_unitario: 10.0,
        anho: 2026,
        mes: 11,
        fecha_orig: NaiveDate::from_ymd_opt(2026, 11, dia.parse().unwrap()).unwrap(),
        fecha_ref: None,
        fecha_venc: None,
        cod_sucursal: "".into(),
        nom_sucursal: "".into(),
        departamento: "".into(),
        provincia: "".into(),
        distrito: "".into(),
        id_vendedor: "".into(),
        nom_vendedor: "".into(),
        id_pedido: "".into(),
        ord_compra: "".into(),
        file_source: "test".into(),
        mes_ref: mes_ref.into(),
        tipo_operacion: "venta".into(),
        factura_ref_serie: "".into(),
        factura_ref_nro: "".into(),
        folio_unico: folio.into(),
        id_ubigeo: "".into(),
        canal_distribucion: "".into(),
        nom_condicion_pago: "".into(),
        estado_linea: "".into(),
        division: "".into(),
        fec_cargo: "".into(),
        id_guia: "".into(),
    }
}

async fn pool() -> sqlx::SqlitePool {
    let p = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("pool");
    sqlx::query(CREATE_TABLE_SQL).execute(&p).await.unwrap();
    for idx in CREATE_INDEXES_SQL {
        sqlx::query(idx).execute(&p).await.unwrap();
    }
    p
}

/// BD legada: filas sin estampa (default '' o NULL) + g360_meta para el gate
/// de migracion idempotente.
async fn legacy_pool() -> sqlx::SqlitePool {
    let p = pool().await;
    sqlx::query(CREATE_AUDIT_TABLES_SQL)
        .execute(&p)
        .await
        .unwrap();
    for dia in ["01", "02"] {
        sqlx::query(
            "INSERT INTO ventas (id_articulo, id_linea, id_cliente, tpo_doc, cantidad, soles, \
             anho, mes, fecha_orig, mes_ref, id_vendedor) \
             VALUES ('A', '01', 'C', 'F01', 1, 10.0, 2026, 11, ?, '2026-11', '')",
        )
        .bind(format!("2026-11-{dia}"))
        .execute(&p)
        .await
        .unwrap();
    }
    // Una legada con NULL y otra con '' (ambas formas posibles en BDs viejas)
    sqlx::query("UPDATE ventas SET capturado_en = NULL WHERE fecha_orig = '2026-11-02'")
        .execute(&p)
        .await
        .unwrap();
    p
}

async fn count(p: &sqlx::SqlitePool, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(p).await.unwrap()
}

// ─── 1. Persistencia ─────────────────────────────────────────────────────────

#[tokio::test]
async fn insert_persiste_estampa_por_lote() {
    let p = pool().await;
    let lote1 = vec![
        venta("F/201-1", "16", "2026-11"),
        venta("F/201-2", "16", "2026-11"),
    ];
    insert_ventas(&p, &lote1, ModoInsert::Dia, false, T1)
        .await
        .unwrap();
    let lote2 = vec![venta("F/202-1", "17", "2026-11")];
    insert_ventas(&p, &lote2, ModoInsert::Dia, false, T2)
        .await
        .unwrap();

    // A1: un solo valor por lote; la estampa identifica la captura, no la fila.
    let (filas, distintos): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COUNT(DISTINCT capturado_en) FROM ventas WHERE fecha_orig = '2026-11-16'",
    )
    .fetch_one(&p)
    .await
    .unwrap();
    assert_eq!(
        (filas, distintos),
        (2, 1),
        "todo el lote comparte una estampa"
    );
    let st: String =
        sqlx::query_scalar("SELECT capturado_en FROM ventas WHERE fecha_orig = '2026-11-16'")
            .fetch_one(&p)
            .await
            .unwrap();
    assert_eq!(st, T1);

    // Nunca queda fila sin estampa.
    assert_eq!(
        count(
            &p,
            "SELECT COUNT(*) FROM ventas WHERE capturado_en IS NULL OR capturado_en = ''"
        )
        .await,
        0
    );

    // Re-captura del dia 16: la estampa vieja desaparece, el dia 17 queda intacto.
    let recaptura = vec![venta("F/201-1", "16", "2026-11")];
    insert_ventas(&p, &recaptura, ModoInsert::Dia, false, T3)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT capturado_en FROM ventas WHERE fecha_orig = '2026-11-16'"
        )
        .fetch_one(&p)
        .await
        .unwrap(),
        T3
    );
    assert_eq!(
        count(
            &p,
            &format!("SELECT COUNT(*) FROM ventas WHERE capturado_en = '{T1}'")
        )
        .await,
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT capturado_en FROM ventas WHERE fecha_orig = '2026-11-17'"
        )
        .fetch_one(&p)
        .await
        .unwrap(),
        T2
    );
}

#[tokio::test]
async fn insert_sin_estampa_es_rechazado() {
    let p = pool().await;
    let lote = vec![venta("F/201-1", "16", "2026-11")];
    let e = insert_ventas(&p, &lote, ModoInsert::Dia, false, "")
        .await
        .unwrap_err();
    assert!(
        e.to_string().contains("capturado_en"),
        "el error debe explicar la causa: {e}"
    );
    assert_eq!(
        count(&p, "SELECT COUNT(*) FROM ventas").await,
        0,
        "nada se escribio"
    );
}

// ─── 2/3. Gate + backfill + migracion idempotente ───────────────────────────

#[tokio::test]
async fn backfill_estampa_solo_legadas_y_no_toca_estampadas() {
    let p = legacy_pool().await;
    // Fila nueva con estampa propia (A3: el backfill nunca la toca).
    insert_ventas(
        &p,
        &[venta("F/201-1", "16", "2026-11")],
        ModoInsert::Dia,
        false,
        T1,
    )
    .await
    .unwrap();

    let n = backfill_capturado_en(&p).await.unwrap();
    assert_eq!(n, 2, "solo las dos filas legadas (vacío y NULL)");
    assert_eq!(
        count(
            &p,
            &format!("SELECT COUNT(*) FROM ventas WHERE capturado_en = '{CAPTURADO_EN_BACKFILL}'")
        )
        .await,
        2,
        "las legadas quedan en baseline epoch-0 (invisibles al incremental)"
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT capturado_en FROM ventas WHERE fecha_orig = '2026-11-16'"
        )
        .fetch_one(&p)
        .await
        .unwrap(),
        T1,
        "fila ya estampada: la migracion no la modifica"
    );
    // Gate de idempotencia en g360_meta (init_pool solo reintenta si no esta).
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT value FROM g360_meta WHERE key = 'capturado_en_backfill'"
        )
        .fetch_one(&p)
        .await
        .unwrap(),
        "1"
    );
}

#[tokio::test]
async fn backfill_idempotente_segunda_vez_no_op() {
    let p = legacy_pool().await;
    assert_eq!(backfill_capturado_en(&p).await.unwrap(), 2);
    assert_eq!(
        backfill_capturado_en(&p).await.unwrap(),
        0,
        "segunda vez: nada que estampar"
    );
    // Las estampas del primer backfill siguen intactas.
    assert_eq!(
        count(
            &p,
            &format!("SELECT COUNT(*) FROM ventas WHERE capturado_en = '{CAPTURADO_EN_BACKFILL}'")
        )
        .await,
        2
    );
}

#[tokio::test]
async fn gate_backfilla_y_luego_hace_no_op() {
    let p = legacy_pool().await;
    assert_eq!(
        gate_capturado_en(&p).await.unwrap(),
        2,
        "primer gate: backfilla las legadas"
    );
    assert_eq!(
        gate_capturado_en(&p).await.unwrap(),
        0,
        "segundo gate: todo estampado"
    );

    let p_vac = pool().await;
    assert_eq!(
        gate_capturado_en(&p_vac).await.unwrap(),
        0,
        "BD sin filas: gate trivial"
    );
}

// ─── 4. Epoch (parseo) ───────────────────────────────────────────────────────

#[test]
fn ts_to_epoch_ms_parsea_pipeline_postgrest_y_rechaza_legacy() {
    // Baseline del backfill: epoch-0 absoluto (A2).
    assert_eq!(ts_to_epoch_ms(CAPTURADO_EN_BACKFILL), Some(0));
    // Formato estricto del pipeline (ISO ms Z).
    assert_eq!(
        ts_to_epoch_ms("2020-01-01T00:00:00.000Z"),
        Some(1_577_836_800_000)
    );
    assert_eq!(
        ts_to_epoch_ms("2020-01-01T00:00:00.500Z"),
        Some(1_577_836_800_500),
        "fraccion de segundo"
    );
    // PostgREST: RFC3339 con offset. 01:00 +01:00 == 00:00 UTC: Mismo epoch.
    assert_eq!(
        ts_to_epoch_ms("2020-01-01T01:00:00+01:00"),
        Some(1_577_836_800_000)
    );
    // Formatos no reconocibles -> None: el llamante decide (self-heal).
    assert_eq!(ts_to_epoch_ms(""), None);
    assert_eq!(
        ts_to_epoch_ms("2020-01-01 00:00:00"),
        None,
        "espacio (datetime now legacy)"
    );
    assert_eq!(ts_to_epoch_ms("estampa vieja"), None);
}

// ─── 5. Comparacion por EPOCH (decisión de purge) ───────────────────────────

#[test]
fn month_needs_purge_compara_por_epoch_no_por_string() {
    // La trampa: por orden LEXICOGRAPHICO supabase parece mas nuevo
    // ('23:00+01:00' > '22:30Z'), pero por EPOCH local (22:30Z) es mas
    // nuevo que supabase (22:00Z): el mes debe purgarse y re-subirse.
    let supa = "2026-01-02T23:00:00+01:00"; // = 22:00Z
    let local = "2026-01-02T22:30:00.000Z";
    assert!(supa > local, "premise del test: el string ordena al reves");
    assert!(
        month_needs_purge(Some(local), Some(supa)),
        "por epoch local (22:30Z) > supabase (22:00Z) -> purgar"
    );

    // Supabase mas nuevo por epoch -> no purgar.
    assert!(!month_needs_purge(
        Some("2026-01-02T21:00:00.000Z"),
        Some("2026-01-02T22:00:00+00:00")
    ));
    // Igual por epoch -> no purgar (estricto).
    assert!(!month_needs_purge(
        Some("2026-01-02T22:00:00.000Z"),
        Some("2026-01-02T22:00:00+00:00")
    ));
    // Mes ausente en Supabase -> re-subir.
    assert!(month_needs_purge(Some("2026-01-02T22:00:00.000Z"), None));
    // Estampa local no parseable -> self-heal (purgar + re-subir).
    assert!(month_needs_purge(
        Some("estampa vieja"),
        Some("2026-01-02T22:00:00.000Z")
    ));
    // Estampa Supabase no parseable -> self-heal.
    assert!(month_needs_purge(
        Some("2026-01-02T22:00:00.000Z"),
        Some("estampa vieja")
    ));
    // Ninguno tiene valor -> re-subir.
    assert!(month_needs_purge(None, None));
}

// ─── 6. Write-back last_sync ────────────────────────────────────────────────

#[test]
fn should_advance_last_sync_solo_hacia_adelante_por_epoch() {
    // Sin cursor: el primer upload lo crea.
    assert!(should_advance_last_sync(None, T1));
    // Cursor legacy en segundos (default now() de Supabase, sin fraccion):
    // la estampa sub-segundo correspondiente lo supera -> avanza.
    assert!(should_advance_last_sync(
        Some("2026-01-01T00:00:00+00:00"),
        "2026-01-01T00:00:00.500Z"
    ));
    // Igual -> no avanza.
    assert!(!should_advance_last_sync(Some(T1), T1));
    // Nunca hacia atras.
    assert!(!should_advance_last_sync(Some(T3), T1));
    // Cursor no parseable: nunca se escribe a config.
    assert!(!should_advance_last_sync(None, "estampa vieja"));
}

#[tokio::test]
async fn cursor_writeback_max_capturado_en() {
    let p = pool().await;
    insert_ventas(
        &p,
        &[venta("F/201-1", "16", "2026-11")],
        ModoInsert::Dia,
        false,
        T1,
    )
    .await
    .unwrap();
    insert_ventas(
        &p,
        &[venta("F/202-1", "17", "2026-11")],
        ModoInsert::Dia,
        false,
        T2,
    )
    .await
    .unwrap();

    // El cursor que upload_all escribe en config: MAX(capturado_en).
    let cursor: Option<String> = sqlx::query_scalar("SELECT MAX(capturado_en) FROM ventas")
        .fetch_one(&p)
        .await
        .unwrap();
    assert_eq!(
        cursor.as_deref(),
        Some(T2),
        "el cursor avanza a la estampa mas reciente"
    );

    // Post write-back: el incremental siguiente no ve nada nuevo.
    assert_eq!(
        count(
            &p,
            &format!("SELECT COUNT(*) FROM ventas WHERE capturado_en > '{T2}'")
        )
        .await,
        0
    );
    // Con el cursor ANTERIOR (T1) solo era visible el lote mas nuevo.
    assert_eq!(
        count(
            &p,
            &format!("SELECT COUNT(*) FROM ventas WHERE capturado_en > '{T1}'")
        )
        .await,
        1
    );
}

// ─── 7. Purge + upload (fail-closed) ────────────────────────────────────────

#[tokio::test]
async fn upload_con_filas_sin_estampa_falla_cerrado() {
    let lote = vec![(venta("F/201-1", "16", "2026-11"), String::new())];
    let no_cb: ProgressCb = None;
    let e = upload_to_supabase(&lote, &no_cb).await.unwrap_err();
    let msg = e.to_string();
    // Dos caminos fail-closed, ninguno emite HTTP: sin credenciales (defaults)
    // o el gate explicito de estampa vacia. Un lote sin estampa nunca se sube.
    assert!(
        msg.contains("sin estampa capturado_en")
            || msg.contains("Supabase credentials not configured"),
        "error inesperado: {msg}"
    );
}

// ─── 8. Indice ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn indice_capturado_en_existe_y_aparece_en_planes() {
    let p = pool().await;
    assert_eq!(
        count(
            &p,
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_venta_capturado_en'"
        )
        .await,
        1
    );
    // El cursor incremental y la frescura del snapshot (MAX) resuelven por indice.
    let planes = [
        "EXPLAIN QUERY PLAN SELECT COUNT(*) FROM ventas WHERE capturado_en > '2026-01-01T00:00:00.000Z'",
        "EXPLAIN QUERY PLAN SELECT MAX(capturado_en) FROM ventas",
    ];
    for q in planes {
        let detail: Vec<String> = sqlx::query(q)
            .fetch_all(&p)
            .await
            .unwrap()
            .iter()
            .map(|r| r.get::<String, _>("detail"))
            .collect();
        assert!(
            detail.iter().any(|d| d.contains("idx_venta_capturado_en")),
            "el plan {q} debe usar idx_venta_capturado_en: {detail:?}"
        );
    }
}

// ─── 9. Verificacion del deploy ─────────────────────────────────────────────

#[tokio::test]
async fn verify_deploy_detecta_estado_completo() {
    // Schema real de un deploy completo (lo que init_pool() crea):
    // tablas de auditoria + dims del schema real (W3: antes el test
    // fabricaba `dim_ruc`, que no existe en CREATE_DIM_TABLES_SQL).
    let p = pool().await;
    sqlx::query(CREATE_AUDIT_TABLES_SQL)
        .execute(&p)
        .await
        .unwrap();
    sqlx::query(CREATE_DIM_TABLES_SQL)
        .execute(&p)
        .await
        .unwrap();

    // BD vacia: informational (no es error, pero se reporta).
    let info = verify_deploy(&p).await.unwrap();
    assert!(
        info.iter().any(|i| i.contains("BD vacía")),
        "BD vacia debe reportarse: {info:?}"
    );

    // Con filas y tablas criticas: OK.
    insert_ventas(
        &p,
        &[venta("F/201-1", "16", "2026-11")],
        ModoInsert::Dia,
        false,
        T1,
    )
    .await
    .unwrap();
    let ok = verify_deploy(&p).await.unwrap();
    assert_eq!(ok, vec!["✅ Deploy verificado correctamente".to_string()]);

    // Deploy incompleto (solo ventas + indices, sin dims/audit): se detecta.
    let p_incompleto = pool().await;
    let bad = verify_deploy(&p_incompleto).await.unwrap();
    assert!(
        bad.iter().any(|i| i.contains("audit_log")),
        "tabla critica faltante debe reportarse: {bad:?}"
    );
    // La lista de criticas refleja el schema real: ninguna BD sana puede
    // reportarse incompleta por una tabla que el schema no crea (dim_ruc).
    assert!(
        !bad.iter().any(|i| i.contains("dim_ruc")),
        "verify_deploy no puede exigir dim_ruc (no esta en el schema local): {bad:?}"
    );
}

// ─── 10. C1: map_venta_row sobre una fila REAL de 53 columnas ──────────────
// Reproduce el SELECT exacto del uploader (VENTA_SELECT_COLS + keyset por id)
// y comprueba que las 53 columnas caen en la posicion correcta: las 7
// raw-only (pos 45..51) y capturado_en (pos 52, la ultima). Antes del fix C1
// el SELECT traia solo 46 columnas: las raw-only salian vacias y la estampa
// se leia fuera de rango -> "" -> el upload fallaba cerrado.

#[tokio::test]
async fn map_venta_row_fila_real_53_columnas() {
    let p = pool().await;
    let mut v = venta("F/201-1", "16", "2026-11");
    // Distincion por posicion: cada columna con un valor unico para detectar
    // cualquier desplazamiento del mapeo.
    v.ord_compra = "OC-7".into();
    v.folio_unico = "F/201-1".into();
    v.id_ubigeo = "101".into();
    v.canal_distribucion = "CANA-1".into();
    v.nom_condicion_pago = "CONT-30".into();
    v.estado_linea = "OK".into();
    v.division = "DIV-A".into();
    v.fec_cargo = "2026-11-17".into();
    v.id_guia = "GR-9".into();
    insert_ventas(&p, &[v], ModoInsert::Dia, false, T1)
        .await
        .unwrap();

    // Mismo SELECT que corren upload_all/sync_month_days/reconcile_month.
    let rows: Vec<(i64, Venta, String)> = sqlx::query(&format!(
        "SELECT {} FROM ventas WHERE id > ? ORDER BY id LIMIT ?",
        VENTA_SELECT_COLS
    ))
    .bind(0i64)
    .bind(500i64)
    .map(map_venta_row)
    .fetch_all(&p)
    .await
    .expect("SELECT de 53 columnas debe resolver (las columnas existen en ventas)");

    assert_eq!(rows.len(), 1, "la fila insertada debe llegar completa");
    let (_id, got, st) = &rows[0];

    // Estampa: llega en la posicion 52 (la ultima), no vacia.
    assert_eq!(
        st.as_str(),
        T1,
        "capturado_en debe leerse del SELECT completo"
    );
    // Columnas mapeadas por try_get (pos 21, 38, 41..51): ninguna cae vacia
    // por desplazamiento.
    assert_eq!(got.ord_compra, "OC-7", "pos 38");
    assert_eq!(got.folio_unico, "F/201-1", "pos 44");
    assert_eq!(got.id_ubigeo, "101", "pos 45");
    assert_eq!(got.canal_distribucion, "CANA-1", "pos 46");
    assert_eq!(got.nom_condicion_pago, "CONT-30", "pos 47");
    assert_eq!(got.estado_linea, "OK", "pos 48");
    assert_eq!(got.division, "DIV-A", "pos 49");
    assert_eq!(got.fec_cargo, "2026-11-17", "pos 50");
    assert_eq!(got.id_guia, "GR-9", "pos 51");
    // Invariantes del upload: con la estampa presente el gate de
    // upload_to_supabase no dispara (la comprobacion explicita vive en el
    // test de fail-closed; aqui solo aseguramos el valor no vacio).
    assert!(
        !st.is_empty(),
        "la estampa nunca debe llegar vacia al uploader"
    );
}
