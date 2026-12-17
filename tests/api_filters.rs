// Tests puros del API read-only (sin HTTP).
// Cubre: build_where, filter_binds, clamp_limit,
// integración SQL con pool in-memory, pool read-only y lookup por folio_unico.
use g360_db_ventas::api::{build_where, clamp_limit, filter_binds, VentasFilter};
use g360_db_ventas::db::schema::{CREATE_INDEXES_SQL, CREATE_TABLE_SQL};

/// Pool in-memory con esquema e índices creados.
async fn pool() -> sqlx::SqlitePool {
    let p = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("pool in-memory");
    sqlx::query(CREATE_TABLE_SQL)
        .execute(&p)
        .await
        .expect("CREATE TABLE");
    for idx in CREATE_INDEXES_SQL {
        sqlx::query(idx).execute(&p).await.expect("CREATE INDEX");
    }
    p
}

/// Inserta una fila de ventas mínima para tests de API.
async fn insert_venta(p: &sqlx::SqlitePool, folio: &str, id_linea: &str, mes_ref: &str) {
    sqlx::query(
        "INSERT INTO ventas (
            id_articulo, original_sku, nom_articulo, id_linea, nom_linea,
            id_cliente, nom_cliente, doc_cliente, id_vendedor, nom_vendedor,
            tpo_doc, serie_doc, nro_doc, fecha_orig, mes_ref, moneda,
            cantidad, soles, precio_unitario, tipo_operacion,
            cod_sucursal, nom_sucursal, departamento, estado_linea,
            file_source, folio_unico, capturado_en, anho, mes
        ) VALUES (
            'ART-001', 'SKU-001', 'Articulo 1', ?, 'Linea 1',
            'CLI-001', 'Cliente 1', '12345678', 'VEN-001', 'Vendedor 1',
            'F01', '001', '0001', '2026-11-15', ?, 'Soles',
            1.0, 10.0, 10.0, 'venta',
            'S01', 'Sucursal 1', 'Lima', 'activa',
            'test', ?, '', 2026, 11
        )",
    )
    .bind(id_linea)
    .bind(mes_ref)
    .bind(folio)
    .execute(p)
    .await
    .expect("insert venta");
}

#[test]
fn build_where_sin_filtros_devuelve_vacio() {
    let f = VentasFilter::default();
    let (where_sql, nbinds) = build_where(&f).expect("sin filtros");
    assert_eq!(where_sql, "", "sin filtros => WHERE vacio");
    assert_eq!(nbinds, 0);
}

#[test]
fn build_where_mes_desde_solo() {
    let f = VentasFilter {
        mes_desde: Some("2026-11".into()),
        ..VentasFilter::default()
    };
    let (where_sql, nbinds) = build_where(&f).expect("mes_desde");
    assert_eq!(where_sql, "WHERE mes_ref >= ?");
    assert_eq!(nbinds, 1);
}

#[test]
fn build_where_mes_hasta_solo() {
    let f = VentasFilter {
        mes_hasta: Some("2026-11".into()),
        ..VentasFilter::default()
    };
    let (where_sql, nbinds) = build_where(&f).expect("mes_hasta");
    assert_eq!(where_sql, "WHERE mes_ref <= ?");
    assert_eq!(nbinds, 1);
}

#[test]
fn build_where_vendedor_solo() {
    let f = VentasFilter {
        vendedor: Some("VEN-001".into()),
        ..VentasFilter::default()
    };
    let (where_sql, nbinds) = build_where(&f).expect("vendedor");
    assert_eq!(where_sql, "WHERE (id_vendedor = ? OR nom_vendedor LIKE ?)");
    assert_eq!(nbinds, 2);
}

#[test]
fn build_where_cliente_solo() {
    let f = VentasFilter {
        cliente: Some("CLI-001".into()),
        ..VentasFilter::default()
    };
    let (where_sql, nbinds) = build_where(&f).expect("cliente");
    assert_eq!(where_sql, "WHERE (id_cliente = ? OR nom_cliente LIKE ?)");
    assert_eq!(nbinds, 2);
}

#[test]
fn build_where_linea_solo() {
    let f = VentasFilter {
        linea: Some("01".into()),
        ..VentasFilter::default()
    };
    let (where_sql, nbinds) = build_where(&f).expect("linea");
    assert_eq!(where_sql, "WHERE id_linea = ?");
    assert_eq!(nbinds, 1);
}

#[test]
fn build_where_articulo_solo() {
    let f = VentasFilter {
        articulo: Some("ART-001".into()),
        ..VentasFilter::default()
    };
    let (where_sql, nbinds) = build_where(&f).expect("articulo");
    assert_eq!(where_sql, "WHERE (id_articulo = ? OR original_sku = ?)");
    assert_eq!(nbinds, 2);
}

#[test]
fn build_where_sucursal_solo() {
    let f = VentasFilter {
        sucursal: Some("S01".into()),
        ..VentasFilter::default()
    };
    let (where_sql, nbinds) = build_where(&f).expect("sucursal");
    assert_eq!(where_sql, "WHERE (cod_sucursal = ? OR nom_sucursal LIKE ?)");
    assert_eq!(nbinds, 2);
}

#[test]
fn build_where_departamento_solo() {
    let f = VentasFilter {
        departamento: Some("Lima".into()),
        ..VentasFilter::default()
    };
    let (where_sql, nbinds) = build_where(&f).expect("departamento");
    assert_eq!(where_sql, "WHERE UPPER(departamento) = UPPER(?)");
    assert_eq!(nbinds, 1);
}

#[test]
fn build_where_combinacion_3_filtros() {
    let f = VentasFilter {
        mes_desde: Some("2026-11".into()),
        linea: Some("01".into()),
        departamento: Some("Lima".into()),
        ..VentasFilter::default()
    };
    let (where_sql, nbinds) = build_where(&f).expect("combinacion");
    assert!(where_sql.starts_with("WHERE "));
    assert!(where_sql.contains(" AND "));
    assert_eq!(where_sql.matches("AND").count(), 2, "3 filtros => 2 AND");
    assert_eq!(nbinds, 3, "mes_desde + linea + departamento = 3 binds");
}

#[test]
fn build_where_linea_trim_y_uppercase() {
    let f = VentasFilter {
        linea: Some(" 0a ".into()),
        ..VentasFilter::default()
    };
    let (_where_sql, nbinds) = build_where(&f).expect("linea trim/upper");
    // linea se normaliza a "0A" (2 chars) -> 1 bind
    assert_eq!(nbinds, 1);
    // Verificar que filter_binds envia el valor normalizado
    let binds = filter_binds(&f);
    assert_eq!(binds, vec!["0A"], "linea normalizada a mayusculas y trim");
}

#[test]
fn build_where_mes_invalido_devuelve_error() {
    let f = VentasFilter {
        mes_desde: Some("no-es-una-fecha".into()),
        ..VentasFilter::default()
    };
    let err = build_where(&f).unwrap_err();
    matches!(err, g360_db_ventas::api::ApiError::Unprocessable(_));
}

#[test]
fn build_where_mes_hasta_invalido_devuelve_error() {
    let f = VentasFilter {
        mes_hasta: Some("2026-13".into()),
        ..VentasFilter::default()
    };
    assert!(build_where(&f).is_err());
}

#[test]
fn clamp_limit_default_100() {
    assert_eq!(clamp_limit(None, 100, 500), 100);
}

#[test]
fn clamp_limit_max_500() {
    assert_eq!(clamp_limit(Some(1000), 100, 500), 500);
}

#[test]
fn clamp_limit_min_1() {
    assert_eq!(clamp_limit(Some(0), 100, 500), 1);
}

#[test]
fn clamp_limit_valor_dentro_de_rango() {
    assert_eq!(clamp_limit(Some(250), 100, 500), 250);
}

#[tokio::test]
async fn next_cursor_con_limit_mas_1_devuelve_some() {
    let p = pool().await;
    insert_venta(&p, "F01/001/1001", "01", "2026-11").await;
    insert_venta(&p, "F01/001/1002", "01", "2026-11").await;
    insert_venta(&p, "F01/001/1003", "01", "2026-11").await;

    let f = VentasFilter {
        limit: Some(2),
        ..VentasFilter::default()
    };
    let (where_sql, _nbinds) = build_where(&f).unwrap();
    let binds = filter_binds(&f);
    let limit = clamp_limit(f.limit, 100, 500) as i64;

    // Simula la logica de next_cursor: pedir limit+1 filas
    let sql = format!(
        "SELECT id FROM ventas {} ORDER BY id LIMIT {}",
        where_sql,
        limit + 1
    );
    let mut q = sqlx::query_as::<_, (i64,)>(&sql);
    for b in &binds {
        q = q.bind(b);
    }
    let mut rows: Vec<(i64,)> = q.fetch_all(&p).await.expect("query");

    assert_eq!(rows.len(), 3, "limit+1 filas disponibles");
    let next = if rows.len() as i64 > limit {
        let _ = rows.pop();
        rows.last().map(|r| r.0)
    } else {
        None
    };
    assert_eq!(
        next,
        Some(2),
        "next_cursor = id de la ultima fila conservada"
    );
}

#[tokio::test]
async fn next_cursor_sin_filas_extra_devuelve_none() {
    let p = pool().await;
    insert_venta(&p, "F01/001/2001", "01", "2026-11").await;

    let f = VentasFilter {
        limit: Some(10),
        ..VentasFilter::default()
    };
    let (where_sql, _nbinds) = build_where(&f).unwrap();
    let binds = filter_binds(&f);
    let limit = clamp_limit(f.limit, 100, 500) as i64;

    let sql = format!(
        "SELECT id FROM ventas {} ORDER BY id LIMIT {}",
        where_sql,
        limit + 1
    );
    let mut q = sqlx::query_as::<_, (i64,)>(&sql);
    for b in &binds {
        q = q.bind(b);
    }
    let mut rows: Vec<(i64,)> = q.fetch_all(&p).await.expect("query");

    assert!(rows.len() <= limit as usize, "no sobran filas");
    let next = if rows.len() as i64 > limit {
        let _ = rows.pop();
        rows.last().map(|r| r.0)
    } else {
        None
    };
    assert_eq!(next, None, "sin filas extra => None");
}

#[tokio::test]
async fn integracion_sql_select_construido() {
    let p = pool().await;
    insert_venta(&p, "F01/001/3001", "01", "2026-11").await;
    insert_venta(&p, "F01/001/3002", "02", "2026-11").await;
    insert_venta(&p, "F01/001/3003", "01", "2026-10").await;

    let f = VentasFilter {
        linea: Some("01".into()),
        mes_desde: Some("2026-11".into()),
        ..VentasFilter::default()
    };
    let (where_sql, _nbinds) = build_where(&f).unwrap();
    let binds = filter_binds(&f);

    let sql = format!(
        "SELECT id, folio_unico FROM ventas {} ORDER BY id",
        where_sql
    );
    let mut q = sqlx::query_as::<_, (i64, String)>(&sql);
    for b in &binds {
        q = q.bind(b);
    }
    let rows: Vec<(i64, String)> = q.fetch_all(&p).await.expect("select construido");

    assert_eq!(rows.len(), 1, "solo linea 01 y mes >= 2026-11");
    assert!(rows.iter().all(|(_, f)| f.starts_with("F01/001/300")));
}

#[tokio::test]
async fn pool_read_only_rechaza_insert() {
    use std::env::temp_dir;
    use std::fs::File;

    let path = temp_dir().join(format!("g360_api_test_{}.db", std::process::id()));
    let _f = File::create(&path).expect("crear archivo temporal");

    // Crear esquema en el archivo (modo read-write)
    {
        let p = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect(format!("sqlite:{}", path.display()).as_str())
            .await
            .expect("pool rw");
        sqlx::query(CREATE_TABLE_SQL)
            .execute(&p)
            .await
            .expect("CREATE TABLE");
        for idx in CREATE_INDEXES_SQL {
            sqlx::query(idx).execute(&p).await.expect("CREATE INDEX");
        }
        insert_venta(&p, "F01/001/4001", "01", "2026-11").await;
    }

    // Abrir read-only e intentar INSERT: debe fallar
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&path)
        .read_only(true)
        .create_if_missing(false);
    let p_ro = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .expect("pool read-only");

    let res = sqlx::query("INSERT INTO ventas (id_linea, mes_ref, folio_unico) VALUES ('01', '2026-11', 'F01/001/9999')")
        .execute(&p_ro)
        .await;
    assert!(res.is_err(), "INSERT en pool read-only debe fallar");

    // Pero SELECT sí funciona
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ventas")
        .fetch_one(&p_ro)
        .await
        .expect("SELECT read-only");
    assert_eq!(count, 1, "leo la fila insertada antes");

    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn folio_lookup_devuelve_header_y_lineas() {
    let p = pool().await;
    insert_venta(&p, "F01/001/5001", "01", "2026-11").await;
    insert_venta(&p, "F01/001/5001", "02", "2026-11").await;
    insert_venta(&p, "F01/001/5002", "01", "2026-11").await;

    // Lookup por folio_unico: header (primera fila) + todas las lineas de ese folio
    let filas: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT id, folio_unico, id_linea FROM ventas WHERE folio_unico = ? ORDER BY id",
    )
    .bind("F01/001/5001")
    .fetch_all(&p)
    .await
    .expect("query folio");

    assert_eq!(filas.len(), 2, "folio 5001 tiene 2 lineas");
    assert!(filas.iter().all(|(_, folio, _)| folio == "F01/001/5001"));
    assert_eq!(filas[0].2, "01");
    assert_eq!(filas[1].2, "02");

    // Un folio inexistente devuelve cero filas
    let vacio: Vec<(i64,)> = sqlx::query_as("SELECT id FROM ventas WHERE folio_unico = ?")
        .bind("F01/999/9999")
        .fetch_all(&p)
        .await
        .expect("query folio inexistente");
    assert!(vacio.is_empty(), "folio inexistente => sin filas");
}

#[test]
fn build_where_fecha_desde_y_hasta_condiciones_orden() {
    let f = VentasFilter {
        fecha_desde: Some("2026-10-17".into()),
        fecha_hasta: Some("2026-10-17".into()),
        ..VentasFilter::default()
    };
    let (where_sql, nbinds) = build_where(&f).expect("fechas");
    assert_eq!(where_sql, "WHERE fecha_orig >= ? AND fecha_orig <= ?");
    assert_eq!(nbinds, 2);
    let binds = filter_binds(&f);
    assert_eq!(binds, vec!["2026-10-17", "2026-10-17"]);
}

#[test]
fn build_where_fecha_invalida_devuelve_error() {
    let f = VentasFilter {
        fecha_desde: Some("2026-13-40".into()),
        ..VentasFilter::default()
    };
    let err = build_where(&f).unwrap_err();
    matches!(err, g360_db_ventas::api::ApiError::Unprocessable(_));
}

#[test]
fn build_where_mes_y_fecha_and() {
    let f = VentasFilter {
        mes_desde: Some("2026-10".into()),
        fecha_desde: Some("2026-10-17".into()),
        ..VentasFilter::default()
    };
    let (where_sql, nbinds) = build_where(&f).expect("mes+fecha");
    assert_eq!(where_sql.matches("AND").count(), 1, "mes + fecha => 1 AND");
    assert_eq!(nbinds, 2, "mes_desde + fecha_desde => 2 binds");
}

#[test]
fn build_where_incluir_nc_false_predicado_sin_bind() {
    let mut f = VentasFilter::default();
    f.incluir_nc = Some(false);
    let (where_sql, nbinds) = build_where(&f).expect("incluir_nc false");
    assert!(where_sql.contains("(tpo_doc LIKE 'F%' OR tpo_doc LIKE 'B%')"));
    assert_eq!(nbinds, 0, "predicado por documento no agrega bind");

    f.incluir_nc = Some(true);
    let (w2, _) = build_where(&f).expect("incluir_nc true");
    assert!(!w2.contains("LIKE 'F%'"), "incluir_nc true no restringe");

    f.incluir_nc = None;
    let (w3, _) = build_where(&f).expect("incluir_nc none");
    assert!(!w3.contains("LIKE 'F%'"), "incluir_nc ausente no restringe");
}

#[test]
fn build_where_referencia_condicion_bind() {
    let f = VentasFilter {
        referencia: Some("REF-123".into()),
        ..VentasFilter::default()
    };
    let (where_sql, nbinds) = build_where(&f).expect("referencia");
    assert_eq!(where_sql, "WHERE referencia = ?");
    assert_eq!(nbinds, 1);
    let binds = filter_binds(&f);
    assert_eq!(binds, vec!["REF-123"]);
}
