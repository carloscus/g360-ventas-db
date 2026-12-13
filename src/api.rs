// Logica de la API read-only (axum + SQLite read-only).
// Separada del bin para que tests de integración importen las funciones puras.

use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    middleware,
    response::{IntoResponse, Json},
    routing::get,
    Router,
};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tower_http::catch_panic::CatchPanicLayer;

use crate::config::db_path;
use crate::db::schema::{CONTRACTO_VERSION, DIM_SCHEMA_VERSION, NORMALIZACION_VERSION};
use tracing_subscriber::{prelude::__tracing_subscriber_SubscriberExt, util::SubscriberInitExt};

/// Respuesta de salud (pública, sin auth).
#[derive(Serialize)]
pub struct HealthResponse {
    pub status: String,
    pub modo: String,
    pub contracto_version: i64,
    pub dim_schema_version: i64,
    pub normalizacion_version: i64,
    pub filas_ventas: i64,
    pub max_capturado_en: Option<String>,
    pub ultimo_sync_supabase: Option<String>,
}

/// Respuesta paginada de ventas.
#[derive(Serialize)]
pub struct VentasResponse {
    pub items: Vec<VentaRow>,
    pub total: i64,
    pub page: u64,
    pub limit: u64,
    pub next_cursor: Option<i64>,
}

/// Filtros de GET /api/ventas.
#[derive(Debug, Deserialize, Default, Clone)]
pub struct VentasFilter {
    pub mes_desde: Option<String>,
    pub mes_hasta: Option<String>,
    pub vendedor: Option<String>,
    pub cliente: Option<String>,
    pub linea: Option<String>,
    pub articulo: Option<String>,
    pub sucursal: Option<String>,
    pub departamento: Option<String>,
    pub q: Option<String>,
    pub page: Option<u64>,
    pub limit: Option<u64>,
    pub cursor: Option<i64>,
    pub snapshot_max_id: Option<i64>,
}

/// DTO de una fila de ventas (sin capturado_en).
#[derive(Debug, Serialize, Clone, sqlx::FromRow)]
pub struct VentaRow {
    pub id: i64,
    pub folio_unico: String,
    pub tpo_doc: String,
    pub serie_doc: String,
    pub nro_doc: String,
    pub fecha_orig: String,
    pub mes_ref: String,
    pub id_cliente: String,
    pub nom_cliente: String,
    pub doc_cliente: String,
    pub id_vendedor: String,
    pub nom_vendedor: String,
    pub id_articulo: String,
    pub original_sku: String,
    pub nom_articulo: String,
    pub id_linea: String,
    pub nom_linea: String,
    pub cantidad: f64,
    pub soles: f64,
    pub dolares: Option<f64>,
    pub precio_unitario: Option<f64>,
    pub moneda: String,
    pub tipo_operacion: String,
    pub cod_sucursal: Option<String>,
    pub nom_sucursal: Option<String>,
    pub departamento: Option<String>,
    pub estado_linea: Option<String>,
    pub file_source: String,
}

/// Error de la API.
#[derive(Debug)]
pub enum ApiError {
    Auth(StatusCode, String),
    NotFound(String),
    Unprocessable(String),
    Internal(String),
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApiError::Auth(s, m) => write!(f, "Auth({s}): {m}"),
            ApiError::NotFound(m) => write!(f, "NotFound: {m}"),
            ApiError::Unprocessable(m) => write!(f, "Unprocessable: {m}"),
            ApiError::Internal(m) => write!(f, "Internal: {m}"),
        }
    }
}

impl Error for ApiError {}

impl IntoResponse for ApiError {
    fn into_response(self) -> axum::response::Response {
        let (status, msg) = match self {
            ApiError::Auth(s, m) => (s, m),
            ApiError::NotFound(m) => (StatusCode::NOT_FOUND, m),
            ApiError::Unprocessable(m) => (StatusCode::UNPROCESSABLE_ENTITY, m),
            ApiError::Internal(m) => (StatusCode::INTERNAL_SERVER_ERROR, m),
        };
        let body = serde_json::json!({ "error": msg });
        (status, axum::response::Json(body)).into_response()
    }
}

/// Hash SHA-256 del token esperado (G360_API_TOKEN). Fallo cerrado si falta o es invalido.
pub fn expected_token_hash() -> Result<Vec<u8>, ApiError> {
    let tok = std::env::var("G360_API_TOKEN")
        .map_err(|_| ApiError::Internal("G360_API_TOKEN no definida".into()))?;
    if tok.len() < 32 {
        return Err(ApiError::Internal(
            "G360_API_TOKEN debe tener al menos 32 caracteres (>=256 bits de entropia)".into(),
        ));
    }
    Ok(sha2::Sha256::digest(tok.as_bytes()).to_vec())
}

pub fn admin_token_hash_opt() -> Option<Vec<u8>> {
    std::env::var("G360_API_ADMIN_TOKEN")
        .ok()
        .filter(|t| !t.is_empty() && t.len() >= 32)
        .map(|t| sha2::Sha256::digest(t.as_bytes()).to_vec())
}

/// Comparacion constant-time de hashes SHA-256 (evita timing attacks).
pub fn token_matches(provided: &str, expected_hash: &[u8]) -> bool {
    let provided_hash = sha2::Sha256::digest(provided.as_bytes());
    subtle::ConstantTimeEq::ct_eq(provided_hash.as_slice(), expected_hash).into()
}

/// Extrae el token de Authorization: Bearer <token> o X-API-Key: <token>.
pub fn auth_from_headers(headers: &HeaderMap) -> Option<String> {
    if let Some(v) = headers.get(header::AUTHORIZATION) {
        if let Ok(s) = v.to_str() {
            if let Some(tok) = s.strip_prefix("Bearer ") {
                return Some(tok.trim().to_string());
            }
        }
    }
    if let Some(v) = headers.get(header::HeaderName::from_static("x-api-key")) {
        if let Ok(s) = v.to_str() {
            return Some(s.trim().to_string());
        }
    }
    None
}

/// Middleware de auth: exige Bearer válido o X-API-Key en rutas protegidas.
/// /api/health queda fuera (se excluye en el router). Devuelve 401 con
/// {"error":...} como el resto de ApiError, sin cambiar el formato existente.
pub async fn auth_middleware(
    State(state): State<AppState>,
    headers: HeaderMap,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<axum::response::Response, ApiError> {
    let token = match auth_from_headers(&headers) {
        Some(t) => t,
        None => return Err(ApiError::Auth(StatusCode::UNAUTHORIZED, "token ausente".into())),
    };
    let valido = token_matches(&token, &state.api_token_hash)
        || state
            .admin_token_hash
            .as_ref()
            .is_some_and(|h| token_matches(&token, h));
    if !valido {
        return Err(ApiError::Auth(
            StatusCode::UNAUTHORIZED,
            "token invalido".into(),
        ));
    }
    Ok(next.run(req).await)
}

/// Valida formato estricto YYYY-MM.
pub fn valid_mes(s: &str) -> bool {
    if s.len() != 7 || !s.as_bytes()[4].eq(&b'-') {
        return false;
    }
    let (a, m) = match s.split_once('-') {
        Some((a, m)) => (a, m),
        None => return false,
    };
    if a.len() != 4 || m.len() != 2 {
        return false;
    }
    let Ok(anho) = a.parse::<i32>() else {
        return false;
    };
    let Ok(mes) = m.parse::<u32>() else {
        return false;
    };
    (1..=12).contains(&mes) && chrono::NaiveDate::from_ymd_opt(anho, mes, 1).is_some()
}

/// Construye WHERE + numero de binds para los filtros de ventas (puro, testeable).
pub fn build_where(f: &VentasFilter) -> Result<(String, usize), ApiError> {
    if let Some(m) = &f.mes_desde {
        if !valid_mes(m) {
            return Err(ApiError::Unprocessable(format!(
                "mes_desde invalido: {m} (esperado YYYY-MM)"
            )));
        }
    }
    if let Some(m) = &f.mes_hasta {
        if !valid_mes(m) {
            return Err(ApiError::Unprocessable(format!(
                "mes_hasta invalido: {m} (esperado YYYY-MM)"
            )));
        }
    }
    if let Some(q) = &f.q {
        let q = q.trim();
        if !q.is_empty() && (q.contains('%') || q.contains('_')) {
            return Err(ApiError::Unprocessable(
                "q no admite comodines; use prefijo de texto".into(),
            ));
        }
    }

    let mut parts: Vec<String> = Vec::new();
    let mut nbinds: usize = 0;

    if let Some(max_id) = f.snapshot_max_id {
        parts.push(format!("id <= {max_id}"));
    }

    if let Some(_m) = &f.mes_desde {
        parts.push("mes_ref >= ?".into());
        nbinds += 1;
    }
    if let Some(_m) = &f.mes_hasta {
        parts.push("mes_ref <= ?".into());
        nbinds += 1;
    }

    if let Some(v) = &f.vendedor {
        if !v.is_empty() {
            parts.push("(id_vendedor = ? OR nom_vendedor LIKE ?)".into());
            nbinds += 2;
        }
    }
    if let Some(c) = &f.cliente {
        if !c.is_empty() {
            parts.push("(id_cliente = ? OR nom_cliente LIKE ?)".into());
            nbinds += 2;
        }
    }
    if let Some(l) = &f.linea {
        if !l.is_empty() {
            let l = l.trim().to_uppercase();
            if l.len() != 2 {
                return Err(ApiError::Unprocessable(
                    "linea debe tener exactamente 2 caracteres".into(),
                ));
            }
            parts.push("id_linea = ?".into());
            nbinds += 1;
        }
    }
    if let Some(a) = &f.articulo {
        if !a.is_empty() {
            parts.push("(id_articulo = ? OR original_sku = ?)".into());
            nbinds += 2;
        }
    }
    if let Some(s) = &f.sucursal {
        if !s.is_empty() {
            parts.push("(cod_sucursal = ? OR nom_sucursal LIKE ?)".into());
            nbinds += 2;
        }
    }
    if let Some(d) = &f.departamento {
        if !d.is_empty() {
            parts.push("UPPER(departamento) = UPPER(?)".into());
            nbinds += 1;
        }
    }
    if let Some(q) = &f.q {
        let q = q.trim();
        if !q.is_empty() {
            parts.push(
                "(
                    id_cliente IN (SELECT id_cliente FROM dim_cliente WHERE nom_cliente LIKE ? ESCAPE '\\')
                    OR id_vendedor IN (SELECT id_vendedor FROM dim_vendedor WHERE nom_vendedor LIKE ? ESCAPE '\\')
                    OR id_articulo IN (SELECT id_articulo FROM dim_articulo WHERE nom_articulo LIKE ? ESCAPE '\\')
                )"
                .into(),
            );
            nbinds += 3;
        }
    }

    let where_sql = if parts.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", parts.join(" AND "))
    };
    Ok((where_sql, nbinds))
}

/// Construye los valores de bind para los filtros (en el orden de build_where).
pub fn filter_binds(f: &VentasFilter) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    if let Some(m) = &f.mes_desde {
        v.push(m.clone());
    }
    if let Some(m) = &f.mes_hasta {
        v.push(m.clone());
    }
    if let Some(vd) = &f.vendedor {
        if !vd.is_empty() {
            v.push(vd.clone());
            v.push(format!("%{vd}%"));
        }
    }
    if let Some(c) = &f.cliente {
        if !c.is_empty() {
            v.push(c.clone());
            v.push(format!("%{c}%"));
        }
    }
    if let Some(l) = &f.linea {
        if !l.is_empty() {
            v.push(l.trim().to_uppercase());
        }
    }
    if let Some(a) = &f.articulo {
        if !a.is_empty() {
            v.push(a.clone());
            v.push(a.clone());
        }
    }
    if let Some(s) = &f.sucursal {
        if !s.is_empty() {
            v.push(s.clone());
            v.push(format!("%{s}%"));
        }
    }
    if let Some(d) = &f.departamento {
        if !d.is_empty() {
            v.push(d.clone());
        }
    }
    if let Some(q) = &f.q {
        let q = q.trim();
        if !q.is_empty() {
            let like = format!("{q}%");
            v.push(like.clone());
            v.push(like.clone());
            v.push(like);
        }
    }
    v
}

/// Clamp de limit: default 100, max 500.
pub fn clamp_limit(limit: Option<u64>, default_limit: u64, max_limit: u64) -> u64 {
    let l = limit.unwrap_or(default_limit);
    l.min(max_limit).max(1)
}

/// Estado compartido de la API (read-only).
#[derive(Clone)]
pub struct AppState {
    pub pool: sqlx::SqlitePool,
    pub api_token_hash: Vec<u8>,
    pub admin_token_hash: Option<Vec<u8>>,
    pub default_limit: u64,
    pub max_limit: u64,
    pub rate_limiter: Arc<RateLimiter>,
    /// Cache TTL para COUNT(*) de ventas (60s). Evita full scan en cada /api/health.
    pub count_cache: Arc<Mutex<Option<(i64, Option<String>, Instant)>>>,
}

/// Rate limiter simple por IP (ventana de 1 minuto, contador por IP).
#[derive(Default)]
pub struct RateLimiter {
    max_per_min: u64,
    buckets: Mutex<HashMap<String, (u64, u64)>>,
}

impl RateLimiter {
    pub fn new(max_per_min: u64) -> Self {
        Self {
            max_per_min,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    pub fn allow(&self, ip: &str) -> bool {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let ventana = now / 60;
        let mut b = self.buckets.lock().unwrap();
        let entry = b.entry(ip.to_string()).or_insert((0, 0));
        if entry.0 != ventana {
            *entry = (ventana, 0);
        }
        entry.1 += 1;
        entry.1 <= self.max_per_min
    }
}

/// Middleware de axum: rate limit por IP (429 si se excede).
/// ConnectInfo se provee al servir con into_make_service_with_connect_info, por lo que
/// la extracción de la IP nunca falla y no hay panic (defensa en profundidad).
pub async fn rate_limit_middleware(
    State(state): State<AppState>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<axum::response::Response, StatusCode> {
    let ip = addr.ip().to_string();
    if !state.rate_limiter.allow(&ip) {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    Ok(next.run(req).await)
}

/// Ejecuta una consulta read-only con binds posicionales (sqlx usa ?).
async fn query_ventas(
    pool: &sqlx::SqlitePool,
    where_sql: &str,
    order: &str,
    limit: i64,
    offset: Option<i64>,
    extra_binds: &[String],
) -> Result<Vec<VentaRow>, ApiError> {
    let sql = if offset.is_some() {
        format!(
            "SELECT id, folio_unico, tpo_doc, serie_doc, nro_doc, fecha_orig, mes_ref, \
                 id_cliente, nom_cliente, doc_cliente, id_vendedor, nom_vendedor, id_articulo, \
                 original_sku, nom_articulo, id_linea, nom_linea, cantidad, soles, dolares, \
                 precio_unitario, moneda, tipo_operacion, cod_sucursal, nom_sucursal, \
                 departamento, estado_linea, file_source FROM ventas {} {} LIMIT ? OFFSET ?",
            where_sql, order
        )
    } else {
        format!(
            "SELECT id, folio_unico, tpo_doc, serie_doc, nro_doc, fecha_orig, mes_ref, \
                 id_cliente, nom_cliente, doc_cliente, id_vendedor, nom_vendedor, id_articulo, \
                 original_sku, nom_articulo, id_linea, nom_linea, cantidad, soles, dolares, \
                 precio_unitario, moneda, tipo_operacion, cod_sucursal, nom_sucursal, \
                 departamento, estado_linea, file_source FROM ventas {} {} LIMIT ?",
            where_sql, order
        )
    };
    let mut q = sqlx::query_as::<_, VentaRow>(&sql);
    for b in extra_binds {
        q = q.bind(b);
    }
    q = q.bind(limit);
    if let Some(off) = offset {
        q = q.bind(off);
    }
    let rows = q
        .fetch_all(pool)
        .await
        .map_err(|e| ApiError::Internal(format!("query ventas: {e}")))?;
    Ok(rows)
}

/// Cuenta ventas aplicando los binds del WHERE (evita dejar `?` literal en SQL).
async fn count_ventas(pool: &sqlx::SqlitePool, where_sql: &str, binds: &[String]) -> Result<i64, ApiError> {
    let sql = format!("SELECT COUNT(*) FROM ventas {where_sql}");
    let mut q = sqlx::query_scalar::<_, i64>(&sql);
    for b in binds {
        q = q.bind(b);
    }
    let n: i64 = q
        .fetch_one(pool)
        .await
        .map_err(|e| ApiError::Internal(format!("count ventas: {e}")))?;
    Ok(n)
}

/// GET /api/health — público.
pub async fn health(State(state): State<AppState>) -> Result<Json<HealthResponse>, ApiError> {
    // Cache TTL 60s para evitar full scan de 2.8M filas en cada /api/health.
    // Incluye COUNT(*) y MAX(capturado_en) en el mismo cache.
    let (filas, max_cap): (i64, Option<String>) = {
        let cached_val = {
            let guard = state.count_cache.lock().unwrap();
            guard.as_ref().and_then(|(n, m, ts)| {
                if ts.elapsed().as_secs() < 60 { Some((*n, m.clone())) } else { None }
            })
        };
        match cached_val {
            Some((n, m)) => (n, m),
            None => {
                let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ventas")
                    .fetch_one(&state.pool)
                    .await
                    .map_err(|e| ApiError::Internal(format!("count ventas: {e}")))?;
                let m: Option<String> = sqlx::query_scalar("SELECT MAX(capturado_en) FROM ventas")
                    .fetch_optional(&state.pool)
                    .await
                    .map_err(|e| ApiError::Internal(format!("max capturado_en: {e}")))?
                    .filter(|s: &String| !s.is_empty());
                *state.count_cache.lock().unwrap() = Some((n, m.clone(), Instant::now()));
                (n, m)
            }
        }
    };

    let ultimo_sync: Option<String> = std::env::var("G360_LAST_SYNC")
        .ok()
        .filter(|s| !s.is_empty());

    Ok(Json(HealthResponse {
        status: "ok".into(),
        modo: "read-only".into(),
        contracto_version: CONTRACTO_VERSION,
        dim_schema_version: DIM_SCHEMA_VERSION,
        normalizacion_version: NORMALIZACION_VERSION,
        filas_ventas: filas,
        max_capturado_en: max_cap,
        ultimo_sync_supabase: ultimo_sync,
    }))
}

/// GET /api/ventas.
pub async fn ventas_list(
    Query(f): Query<VentasFilter>,
    State(state): State<AppState>,
) -> Result<Json<VentasResponse>, ApiError> {
    let (where_sql, _nbinds) = build_where(&f)?;
    let binds = filter_binds(&f);
    let total = count_ventas(&state.pool, &where_sql, &binds).await?;

    let limit = clamp_limit(f.limit, state.default_limit, state.max_limit) as i64;

    let (items, next_cursor) = if let Some(cursor) = f.cursor {
        let mut where_cursor = where_sql.clone();
        if where_cursor.is_empty() {
            where_cursor = format!("WHERE id > {cursor}");
        } else {
            where_cursor.push_str(&format!(" AND id > {cursor}"));
        }
        let mut rows = query_ventas(
            &state.pool,
            &where_cursor,
            "ORDER BY id",
            limit + 1,
            None,
            &binds,
        )
        .await?;
        let next = if rows.len() as i64 > limit {
            rows.pop();
            rows.last().map(|r| r.id)
        } else {
            None
        };
        (rows, next)
    } else {
        let page = f.page.unwrap_or(1).max(1);
        let offset = (((page - 1)) * (limit as u64)) as i64;
        let rows = query_ventas(
            &state.pool,
            &where_sql,
            "ORDER BY id",
            limit,
            Some(offset),
            &binds,
        )
        .await?;
        (rows, None)
    };

    Ok(Json(VentasResponse {
        items,
        total,
        page: f.page.unwrap_or(1).max(1),
        limit: limit as u64,
        next_cursor,
    }))
}

/// GET /api/ventas/{id} — por id (rowid).
pub async fn ventas_by_id(
    Path(id): Path<i64>,
    State(state): State<AppState>,
) -> Result<Json<VentaRow>, ApiError> {
    let row = sqlx::query_as::<_, VentaRow>(
        "SELECT id, folio_unico, tpo_doc, serie_doc, nro_doc, fecha_orig, mes_ref, \
         id_cliente, nom_cliente, doc_cliente, id_vendedor, nom_vendedor, id_articulo, \
         original_sku, nom_articulo, id_linea, nom_linea, cantidad, soles, dolares, \
         precio_unitario, moneda, tipo_operacion, cod_sucursal, nom_sucursal, \
         departamento, estado_linea, file_source FROM ventas WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::Internal(format!("venta por id: {e}")))?
    .ok_or_else(|| ApiError::NotFound(format!("venta {id} no encontrada")))?;
    Ok(Json(row))
}

/// GET /api/documento/{folio_unico} — header + lineas desde ventas.
pub async fn documento_by_folio(
    Path(folio): Path<String>,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let header: Option<VentaRow> = sqlx::query_as::<_, VentaRow>(
        "SELECT id, folio_unico, tpo_doc, serie_doc, nro_doc, fecha_orig, mes_ref, \
         id_cliente, nom_cliente, doc_cliente, id_vendedor, nom_vendedor, id_articulo, \
         original_sku, nom_articulo, id_linea, nom_linea, cantidad, soles, dolares, \
         precio_unitario, moneda, tipo_operacion, cod_sucursal, nom_sucursal, \
         departamento, estado_linea, file_source FROM ventas WHERE folio_unico = ? ORDER BY id LIMIT 1",
    )
    .bind(&folio)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::Internal(format!("documento header: {e}")))?;

    let header = match header {
        Some(h) => h,
        None => return Err(ApiError::NotFound(format!("folio {folio} no encontrado"))),
    };

    let lineas: Vec<VentaRow> = sqlx::query_as::<_, VentaRow>(
        "SELECT id, folio_unico, tpo_doc, serie_doc, nro_doc, fecha_orig, mes_ref, \
         id_cliente, nom_cliente, doc_cliente, id_vendedor, nom_vendedor, id_articulo, \
         original_sku, nom_articulo, id_linea, nom_linea, cantidad, soles, dolares, \
         precio_unitario, moneda, tipo_operacion, cod_sucursal, nom_sucursal, \
         departamento, estado_linea, file_source FROM ventas WHERE folio_unico = ? ORDER BY id",
    )
    .bind(&folio)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::Internal(format!("documento lineas: {e}")))?;

    Ok(Json(serde_json::json!({
        "folio_unico": header.folio_unico,
        "tpo_doc": header.tpo_doc,
        "serie_doc": header.serie_doc,
        "nro_doc": header.nro_doc,
        "fecha_orig": header.fecha_orig,
        "mes_ref": header.mes_ref,
        "id_cliente": header.id_cliente,
        "nom_cliente": header.nom_cliente,
        "doc_cliente": header.doc_cliente,
        "id_vendedor": header.id_vendedor,
        "nom_vendedor": header.nom_vendedor,
        "moneda": header.moneda,
        "cantidad": header.cantidad,
        "soles": header.soles,
        "dolares": header.dolares,
        "tipo_operacion": header.tipo_operacion,
        "cod_sucursal": header.cod_sucursal,
        "nom_sucursal": header.nom_sucursal,
        "departamento": header.departamento,
        "n_lineas": lineas.len(),
        "lineas": lineas,
    })))
}

/// GET /api/clientes/{id_cliente}/ventas — atajo combinando filtros.
pub async fn clientes_ventas(
    Path(id_cliente): Path<String>,
    Query(f): Query<VentasFilter>,
    State(state): State<AppState>,
) -> Result<Json<VentasResponse>, ApiError> {
    // Forzar filtro por id_cliente exacto (reconstruir binds con cliente=1 bind).
    let mut f2 = f.clone();
    f2.cliente = Some(id_cliente.clone());
    let (mut where_sql, _) = build_where(&f2)?;
    // Reemplazar la condicion de cliente (id_cliente = ? OR nom_cliente LIKE ?)
    // por solo id_cliente = ?.
    if let Some(idx) = where_sql.find("(id_cliente = ? OR nom_cliente LIKE ?)") {
        where_sql.replace_range(
            idx..idx + "(id_cliente = ? OR nom_cliente LIKE ?)".len(),
            "(id_cliente = ?)",
        );
    }

    // Reconstruir binds: cliente usa 1 bind (id_cliente) no 2.
    let mut binds2: Vec<String> = Vec::new();
    if let Some(m) = &f.mes_desde {
        binds2.push(m.clone());
    }
    if let Some(m) = &f.mes_hasta {
        binds2.push(m.clone());
    }
    if let Some(vd) = &f.vendedor {
        if !vd.is_empty() {
            binds2.push(vd.clone());
            binds2.push(format!("%{vd}%"));
        }
    }
    if let Some(l) = &f.linea {
        if !l.is_empty() {
            binds2.push(l.trim().to_uppercase());
        }
    }
    if let Some(a) = &f.articulo {
        if !a.is_empty() {
            binds2.push(a.clone());
            binds2.push(a.clone());
        }
    }
    if let Some(s) = &f.sucursal {
        if !s.is_empty() {
            binds2.push(s.clone());
            binds2.push(format!("%{s}%"));
        }
    }
    if let Some(d) = &f.departamento {
        if !d.is_empty() {
            binds2.push(d.clone());
        }
    }
    if let Some(q) = &f.q {
        let q = q.trim();
        if !q.is_empty() {
            let like = format!("{q}%");
            binds2.push(like.clone());
            binds2.push(like.clone());
            binds2.push(like);
        }
    }
    binds2.push(id_cliente);

    let total = count_ventas(&state.pool, &where_sql, &binds2).await?;
    let limit = clamp_limit(f.limit, state.default_limit, state.max_limit) as i64;

    let (items, next_cursor) = if let Some(cursor) = f.cursor {
        let mut where_cursor = where_sql.clone();
        if where_cursor.is_empty() {
            where_cursor = format!("WHERE id > {cursor}");
        } else {
            where_cursor.push_str(&format!(" AND id > {cursor}"));
        }
        let mut rows = query_ventas(
            &state.pool,
            &where_cursor,
            "ORDER BY id",
            limit + 1,
            None,
            &binds2,
        )
        .await?;
        let next = if rows.len() as i64 > limit {
            rows.pop();
            rows.last().map(|r| r.id)
        } else {
            None
        };
        (rows, next)
    } else {
        let page = f.page.unwrap_or(1).max(1);
        let offset = (((page - 1)) * (limit as u64)) as i64;
        let rows = query_ventas(
            &state.pool,
            &where_sql,
            "ORDER BY id",
            limit,
            Some(offset),
            &binds2,
        )
        .await?;
        (rows, None)
    };

    Ok(Json(VentasResponse {
        items,
        total,
        page: f.page.unwrap_or(1).max(1),
        limit: limit as u64,
        next_cursor,
    }))
}

/// GET /api/analisis/comparativo — lee vw_comparativo_linea.
#[derive(Deserialize, Default)]
pub struct ComparativoQuery {
    pub mes: Option<String>,
    pub linea: Option<String>,
}

pub async fn analisis_comparativo(
    Query(q): Query<ComparativoQuery>,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mes = q
        .mes
        .ok_or_else(|| ApiError::Unprocessable("mes es requerido (YYYY-MM)".into()))?;
    if !valid_mes(&mes) {
        return Err(ApiError::Unprocessable(format!("mes invalido: {mes}")));
    }
    let where_sql = match &q.linea {
        Some(l) if !l.is_empty() => {
            let l = l.trim().to_uppercase();
            if l.len() != 2 {
                return Err(ApiError::Unprocessable(
                    "linea debe tener 2 caracteres".into(),
                ));
            }
            format!("WHERE mes_ref = '{mes}' AND id_linea = '{l}'")
        }
        _ => format!("WHERE mes_ref = '{mes}'"),
    };
    let rows: Vec<serde_json::Value> = sqlx::query_scalar(&format!(
        "SELECT json_object(
            'id_linea', id_linea, 'mes_ref', mes_ref,
            'cantidad', cantidad, 'soles', soles,
            'devuelto', devuelto, 'soles_netos', soles_netos,
            'cantidad_anio_ant', cantidad_anio_ant, 'soles_anio_ant', soles_anio_ant,
            'var_soles_pct', var_soles_pct, 'var_cantidad_pct', var_cantidad_pct
        ) FROM vw_comparativo_linea {where_sql} ORDER BY id_linea, mes_ref"
    ))
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::Internal(format!("comparativo: {e}")))?
    .into_iter()
    .filter_map(|s: String| serde_json::from_str(&s).ok())
    .collect();
    Ok(Json(
        serde_json::json!({ "mes": mes, "linea": q.linea, "rows": rows }),
    ))
}

/// GET /api/analisis/historial/{id_articulo} — lee vw_historial_articulo.
pub async fn analisis_historial(
    Path(id_articulo): Path<String>,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let rows: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT json_object(
            'id_articulo', id_articulo, 'original_sku', original_sku,
            'nom_articulo', nom_articulo, 'id_linea', id_linea, 'nom_linea', nom_linea,
            'mes_ref', mes_ref, 'vendido', vendido, 'devuelto', devuelto,
            'cantidad_neta', cantidad_neta, 'soles_vendidos', soles_vendidos,
            'soles_netos', soles_netos, 'p_u_venta', p_u_venta, 'p_u_neto', p_u_neto,
            'n_lineas', n_lineas, 'n_clientes', n_clientes,
            'p_u_venta_anterior', p_u_venta_anterior, 'p_u_neto_anterior', p_u_neto_anterior,
            'nom_articulo_anterior', nom_articulo_anterior, 'id_linea_anterior', id_linea_anterior,
            'mes_anterior', mes_anterior, 'cambio_nombre', cambio_nombre,
            'cambio_linea', cambio_linea, 'variacion_precio_pct', variacion_precio_pct
        ) FROM vw_historial_articulo WHERE id_articulo = ? ORDER BY mes_ref",
    )
    .bind(&id_articulo)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::Internal(format!("historial: {e}")))?
    .into_iter()
    .filter_map(|s: String| serde_json::from_str(&s).ok())
    .collect();
    Ok(Json(serde_json::json!({
        "id_articulo": id_articulo,
        "rows": rows,
    })))
}

/// GET /api/retornos/saldo — saldo vendido−devuelto por cliente+SKU.
#[derive(Deserialize, Default)]
pub struct SaldoQuery {
    pub id_cliente: Option<String>,
    pub id_articulo: Option<String>,
}

pub async fn retornos_saldo(
    Query(q): Query<SaldoQuery>,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let id_cliente = q
        .id_cliente
        .ok_or_else(|| ApiError::Unprocessable("id_cliente es requerido".into()))?;
    let id_articulo = q
        .id_articulo
        .ok_or_else(|| ApiError::Unprocessable("id_articulo es requerido".into()))?;

    let row: Option<(String, String, String, String, f64, f64, Option<String>, Option<String>, String)> =
        sqlx::query_as(
            "SELECT id_cliente, nom_cliente, id_articulo, nom_articulo,
                   ROUND(SUM(CASE WHEN tipo_operacion = 'venta' THEN cantidad ELSE 0 END), 4) AS vendido,
                   ROUND(SUM(CASE WHEN tipo_operacion = 'devolucion' THEN ABS(cantidad) ELSE 0 END), 4) AS devuelto,
                   MIN(fecha_orig), MAX(fecha_orig), MAX(moneda)
             FROM ventas
             WHERE id_cliente = ? AND id_articulo = ?
             GROUP BY id_cliente, nom_cliente, id_articulo, nom_articulo",
        )
        .bind(&id_cliente)
        .bind(&id_articulo)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| ApiError::Internal(format!("saldo: {e}")))?;

    match row {
        Some((cli, nom_cli, art, nom_art, vendido, devuelto, min_fecha, max_fecha, moneda)) => {
            let saldo = vendido - devuelto;
            Ok(Json(serde_json::json!({
                "id_cliente": cli,
                "nom_cliente": nom_cli,
                "id_articulo": art,
                "nom_articulo": nom_art,
                "total_vendido": vendido,
                "total_devuelto": devuelto,
                "saldo_disponible": saldo,
                "moneda": moneda,
                "primera_venta": min_fecha,
                "ultima_venta": max_fecha,
            })))
        }
        None => Err(ApiError::NotFound(format!(
            "sin ventas para cliente {id_cliente} + SKU {id_articulo}"
        ))),
    }
}

/// Verifica que existen las tablas/vistas esenciales (fail claro si faltan).
async fn verificar_estructura(pool: &sqlx::SqlitePool) -> Result<(), ApiError> {
    for tabla in [
        "ventas",
        "g360_meta",
        "vw_comparativo_linea",
        "vw_historial_articulo",
    ] {
        let n: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = '{tabla}'"
        ))
        .fetch_one(pool)
        .await
        .map_err(|e| ApiError::Internal(format!("verificar {tabla}: {e}")))?;
        if n == 0 {
            return Err(ApiError::Internal(format!(
                "objeto de BD faltante: {tabla} (init_pool de la app debe haberlo creado)"
            )));
        }
    }
    Ok(())
}

/// Construye el router de axum con las rutas de la API.
pub fn router(state: AppState) -> Router {
    // Publico (sin auth)
    let publico = Router::new().route("/api/health", get(health));

    // Autenticados (Bearer o X-API-Key)
    let protegidas = Router::new()
        .route("/api/ventas", get(ventas_list))
        .route("/api/ventas/{id}", get(ventas_by_id))
        .route("/api/documento/{folio_unico}", get(documento_by_folio))
        .route("/api/clientes/{id_cliente}/ventas", get(clientes_ventas))
        .route("/api/analisis/comparativo", get(analisis_comparativo))
        .route(
            "/api/analisis/historial/{id_articulo}",
            get(analisis_historial),
        )
        .route("/api/retornos/saldo", get(retornos_saldo))
        .route_layer(middleware::from_fn_with_state(state.clone(), auth_middleware));

    publico
        .merge(protegidas)
        .layer(CatchPanicLayer::new())
        .with_state(state)
}

/// Arranque del servidor read-only (llamado desde src/bin/api.rs).
pub async fn run() -> Result<(), Box<dyn std::error::Error>> {
    crate::config::load_dotenv();

    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer())
        .with(tracing_subscriber::EnvFilter::new(
            std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into()),
        ))
        .init();

    // Token obligatorio: fallo cerrado al arrancar si falta o es invalido.
    let api_token_hash = expected_token_hash()?;
    let admin_token_hash = admin_token_hash_opt();

    let db = db_path();
    tracing::info!("DB path: {}", db.display());

    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&db)
        .read_only(true)
        .create_if_missing(false)
        .pragma("query_only", "ON")
        .busy_timeout(std::time::Duration::from_secs(5));
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(6)
        .connect_with(opts)
        .await
        .map_err(|e| format!("conectar DB read-only: {e}"))?;

    // Verificar que existen ventas, g360_meta y vistas esenciales.
    verificar_estructura(&pool).await?;

    let bind = std::env::var("G360_API_BIND").unwrap_or_else(|_| "127.0.0.1".into());
    let port: u16 = std::env::var("G360_API_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8080);
    let default_limit: u64 = std::env::var("G360_API_DEFAULT_LIMIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100);
    let max_limit: u64 = std::env::var("G360_API_MAX_LIMIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(500);
    let rate_limit_per_min: u64 = std::env::var("G360_API_RATE_LIMIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(60);

    let rate_limiter = Arc::new(RateLimiter::new(rate_limit_per_min));
    let count_cache = Arc::new(Mutex::new(None));
    let state = AppState {
        pool,
        api_token_hash,
        admin_token_hash,
        default_limit,
        max_limit,
        rate_limiter: rate_limiter.clone(),
        count_cache: count_cache.clone(),
    };

    let state_clone = state.clone();
    let mut app = router(state)
        // Rate limit por IP (429 si se excede). ConnectInfo se provee al servir
        // con into_make_service_with_connect_info; nunca falta la IP.
        .route_layer(axum::middleware::from_fn_with_state(
            state_clone,
            rate_limit_middleware,
        ));

    // CORS opcional: solo si G360_API_CORS_ORIGINS tiene valores.
    let cors_origins: Vec<String> = std::env::var("G360_API_CORS_ORIGINS")
        .ok()
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.split(',')
                .map(|o| o.trim().to_string())
                .filter(|o| !o.is_empty())
                .collect()
        })
        .unwrap_or_default();

    if !cors_origins.is_empty() {
        tracing::info!("CORS habilitado para orígenes: {:?}", cors_origins);
        let allow_origins: Vec<axum::http::HeaderValue> = cors_origins
            .iter()
            .filter_map(|o| o.parse::<axum::http::HeaderValue>().ok())
            .collect();
        app = app.layer(
            tower_http::cors::CorsLayer::new()
                .allow_origin(allow_origins)
                .allow_methods([axum::http::Method::GET])
                .allow_headers([
                    axum::http::header::AUTHORIZATION,
                    axum::http::header::CONTENT_TYPE,
                ])
                .allow_credentials(false),
        );
    }

    let addr: SocketAddr = format!("{bind}:{port}")
        .parse()
        .map_err(|e| format!("direccion invalida {bind}:{port}: {e}"))?;
    tracing::info!(
        "Escuchando en http://{addr} (modo read-only, token requerido excepto /api/health)"
    );
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("bind {addr}: {e}"))?;
    // ConnectInfo es requerido por rate_limit_middleware; se provee al servir.
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .await
        .map_err(|e| format!("servidor: {e}"))?;
    Ok(())
}
