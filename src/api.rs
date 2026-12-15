// Logica de la API read-only (axum + SQLite read-only).
// Separada del bin para que tests de integración importen las funciones puras.

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    middleware,
    response::{IntoResponse, Json},
    routing::get,
    Router,
};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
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
    /// Filtro por fecha de origen YYYY-MM-DD (calendario real).
    pub fecha_desde: Option<String>,
    pub fecha_hasta: Option<String>,
    /// Referencia exacta del documento (usa idx_venta_ref).
    pub referencia: Option<String>,
    /// Cuando false, excluye documentos NC/NDB (tpo_doc que no empiezan con F o B).
    pub incluir_nc: Option<bool>,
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
    /// Referencia del documento (nullable en schema).
    pub referencia: Option<String>,
    /// Cantidad FAE (nullable en schema).
    pub cantidad_fae: Option<f64>,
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
    NotFound(String),
    Unprocessable(String),
    Internal(String),
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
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
            ApiError::NotFound(m) => (StatusCode::NOT_FOUND, m),
            ApiError::Unprocessable(m) => (StatusCode::UNPROCESSABLE_ENTITY, m),
            ApiError::Internal(m) => (StatusCode::INTERNAL_SERVER_ERROR, m),
        };
        let body = serde_json::json!({ "error": msg });
        (status, axum::response::Json(body)).into_response()
    }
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

    // Validación de fechas YYYY-MM-DD (calendario real). SIN validacion de futuras.
    if let Some(f_) = &f.fecha_desde {
        if NaiveDate::parse_from_str(f_, "%Y-%m-%d").is_err() {
            return Err(ApiError::Unprocessable(format!(
                "fecha_desde invalida: {f_} (esperado YYYY-MM-DD)"
            )));
        }
    }
    if let Some(f_) = &f.fecha_hasta {
        if NaiveDate::parse_from_str(f_, "%Y-%m-%d").is_err() {
            return Err(ApiError::Unprocessable(format!(
                "fecha_hasta invalida: {f_} (esperado YYYY-MM-DD)"
            )));
        }
    }

    // Condiciones de fecha por fecha_orig (texto ISO, orden lexicografico valido).
    if let Some(fd) = &f.fecha_desde {
        if !fd.is_empty() {
            parts.push("fecha_orig >= ?".into());
            nbinds += 1;
        }
    }
    if let Some(fh) = &f.fecha_hasta {
        if !fh.is_empty() {
            parts.push("fecha_orig <= ?".into());
            nbinds += 1;
        }
    }

    // Referencia exacta del documento.
    if let Some(r) = &f.referencia {
        if !r.is_empty() {
            parts.push("referencia = ?".into());
            nbinds += 1;
        }
    }

    // incluir_nc == false => solo documentos tipo factura/boleta (predicado por documento, ERP-style).
    if matches!(f.incluir_nc, Some(false)) {
        parts.push("(tpo_doc LIKE 'F%' OR tpo_doc LIKE 'B%')".into());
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
    // Orden debe coincidir con las condiciones agregadas en build_where.
    if let Some(fd) = &f.fecha_desde {
        if !fd.is_empty() {
            v.push(fd.clone());
        }
    }
    if let Some(fh) = &f.fecha_hasta {
        if !fh.is_empty() {
            v.push(fh.clone());
        }
    }
    if let Some(r) = &f.referencia {
        if !r.is_empty() {
            v.push(r.clone());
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
    pub default_limit: u64,
    pub max_limit: u64,
    pub rate_limiter: Arc<RateLimiter>,
    /// Cache TTL para COUNT(*) de ventas (60s). Evita full scan en cada /api/health.
    pub count_cache: Arc<Mutex<Option<(i64, Option<String>, Instant)>>>,
    /// SHA-256 (hex) del token configurado en G360_API_TOKEN. Si es None, auth desactivada.
    pub expected_token_hash: Option<String>,
}

/// Calcula SHA-256 (hex lowercase) de un token para comparar constantes con el hash configurado.
fn token_hash(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect()
}

/// Extrae el token crudo de Authorization: Bearer <token> o X-API-Key: <token>.
fn extraer_token(headers: &HeaderMap) -> Option<String> {
    if let Some(auth) = headers.get(axum::http::header::AUTHORIZATION) {
        if let Ok(s) = auth.to_str() {
            if let Some(resto) = s.strip_prefix("Bearer ") {
                if !resto.is_empty() {
                    return Some(resto.to_string());
                }
            }
        }
    }
    if let Some(key) = headers.get(axum::http::header::HeaderName::from_static("x-api-key")) {
        if let Ok(s) = key.to_str() {
            if !s.is_empty() {
                return Some(s.to_string());
            }
        }
    }
    None
}

/// Respuesta de error de auth (401).
fn auth_error(mensaje: &'static str) -> axum::response::Response {
    let body = serde_json::json!({ "error": mensaje });
    (StatusCode::UNAUTHORIZED, axum::response::Json(body)).into_response()
}

/// Middleware de autenticación. Fail-closed: sin credencial o token invalido => 401 con JSON.
/// No protege /api/health (se aplica solo a rutas protegidas desde router()).
pub async fn auth_middleware(
    State(state): State<AppState>,
    headers: HeaderMap,
    req: axum::extract::Request,
    next: middleware::Next,
) -> axum::response::Response {
    let Some(hash) = &state.expected_token_hash else {
        // Auth desactivada (no hay G360_API_TOKEN configurado): pasar sin validar.
        return next.run(req).await;
    };

    let Some(token) = extraer_token(&headers) else {
        return auth_error("token ausente");
    };

    if token_hash(&token) != *hash {
        return auth_error("token invalido");
    }

    next.run(req).await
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
                 departamento, estado_linea, file_source, referencia, cantidad_fae FROM ventas {} {} LIMIT ? OFFSET ?",
            where_sql, order
        )
    } else {
        format!(
            "SELECT id, folio_unico, tpo_doc, serie_doc, nro_doc, fecha_orig, mes_ref, \
                 id_cliente, nom_cliente, doc_cliente, id_vendedor, nom_vendedor, id_articulo, \
                 original_sku, nom_articulo, id_linea, nom_linea, cantidad, soles, dolares, \
                 precio_unitario, moneda, tipo_operacion, cod_sucursal, nom_sucursal, \
                 departamento, estado_linea, file_source, referencia, cantidad_fae FROM ventas {} {} LIMIT ?",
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
         departamento, estado_linea, file_source, referencia, cantidad_fae FROM ventas WHERE id = ?",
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
         departamento, estado_linea, file_source, referencia, cantidad_fae FROM ventas WHERE folio_unico = ? ORDER BY id LIMIT 1",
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
         departamento, estado_linea, file_source, referencia, cantidad_fae FROM ventas WHERE folio_unico = ? ORDER BY id",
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

    // Reconstruir binds en el MISMO orden de las condiciones de build_where
    // (despues del replace_range de cliente): mes, mes, vendedor(2), id_cliente(1),
    // linea, articulo(2), sucursal(2), departamento, q(3), fecha_desde, fecha_hasta, referencia.
    // id_cliente va en posicion 5 (despues de vendedor), NO al final, para que coincida
    // con el ? de (id_cliente = ?) en where_sql.
    let mut binds2: Vec<String> = Vec::new();
    if let Some(m) = &f.mes_desde { binds2.push(m.clone()); }
    if let Some(m) = &f.mes_hasta { binds2.push(m.clone()); }
    if let Some(vd) = &f.vendedor {
        if !vd.is_empty() {
            binds2.push(vd.clone());
            binds2.push(format!("%{vd}%"));
        }
    }
    binds2.push(id_cliente.clone());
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
    if let Some(fd) = &f.fecha_desde {
        if !fd.is_empty() {
            binds2.push(fd.clone());
        }
    }
    if let Some(fh) = &f.fecha_hasta {
        if !fh.is_empty() {
            binds2.push(fh.clone());
        }
    }
    if let Some(r) = &f.referencia {
        if !r.is_empty() {
            binds2.push(r.clone());
        }
    }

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

/// GET /api/ventas/agregado — agregado de ventas por grupo (dentro del grupo protegido por auth).
#[derive(Deserialize, Default)]
pub struct AgregadoQuery {
    pub grupo: Option<String>,
    pub mes_desde: Option<String>,
    pub mes_hasta: Option<String>,
    pub fecha_desde: Option<String>,
    pub fecha_hasta: Option<String>,
    pub referencia: Option<String>,
    pub incluir_nc: Option<bool>,
    pub vendedor: Option<String>,
    pub cliente: Option<String>,
    pub linea: Option<String>,
    pub articulo: Option<String>,
    pub sucursal: Option<String>,
    pub departamento: Option<String>,
    pub q: Option<String>,
    pub page: Option<u64>,
    pub limit: Option<u64>,
}

const GRUPOS_VALIDOS: &[&str] = &["dia", "mes", "linea", "articulo", "cliente", "vendedor", "sucursal"];

/// Componentes agregados (paridad ERP). Las filas de ajuste con soles=0 quedan fuera de
/// todos los componentes (venta/devolucion/ajuste_nc/cargo_ndb) pero cuentan en neto y en
/// cant_fisica_neta solo si no son ajuste.
const COMPONENTES_SQL: &str = "
    SUM(CASE WHEN tipo_operacion = 'venta' THEN 1 ELSE 0 END) AS venta_filas,
    SUM(CASE WHEN tipo_operacion = 'venta' THEN soles ELSE 0 END) AS venta_soles,
    SUM(CASE WHEN tipo_operacion = 'venta' THEN COALESCE(dolares,0) ELSE 0 END) AS venta_dolares,
    SUM(CASE WHEN tipo_operacion = 'devolucion' THEN 1 ELSE 0 END) AS devolucion_filas,
    SUM(CASE WHEN tipo_operacion = 'devolucion' THEN soles ELSE 0 END) AS devolucion_soles,
    SUM(CASE WHEN tipo_operacion = 'devolucion' THEN COALESCE(dolares,0) ELSE 0 END) AS devolucion_dolares,
    SUM(CASE WHEN tipo_operacion IN ('ajuste_valor','nota_debito') AND soles < 0 THEN 1 ELSE 0 END) AS ajuste_nc_filas,
    SUM(CASE WHEN tipo_operacion IN ('ajuste_valor','nota_debito') AND soles < 0 THEN soles ELSE 0 END) AS ajuste_nc_soles,
    SUM(CASE WHEN tipo_operacion IN ('ajuste_valor','nota_debito') AND soles < 0 THEN COALESCE(dolares,0) ELSE 0 END) AS ajuste_nc_dolares,
    SUM(CASE WHEN tipo_operacion IN ('ajuste_valor','nota_debito') AND soles > 0 THEN 1 ELSE 0 END) AS cargo_ndb_filas,
    SUM(CASE WHEN tipo_operacion IN ('ajuste_valor','nota_debito') AND soles > 0 THEN soles ELSE 0 END) AS cargo_ndb_soles,
    SUM(CASE WHEN tipo_operacion IN ('ajuste_valor','nota_debito') AND soles > 0 THEN COALESCE(dolares,0) ELSE 0 END) AS cargo_ndb_dolares,
    SUM(soles) AS neto_soles,
    SUM(COALESCE(dolares,0)) AS neto_dolares,
    SUM(CASE WHEN tipo_operacion IN ('ajuste_valor','nota_debito') THEN 0 ELSE cantidad END) AS cant_fisica_neta,
    SUM(CASE WHEN tipo_operacion IN ('ajuste_valor','nota_debito') THEN ABS(COALESCE(cantidad_fae,0)) ELSE 0 END) AS cant_fae_ajustes,
    COUNT(DISTINCT tpo_doc||serie_doc||nro_doc) AS n_docs
";

/// Devuelve (clave_expr, group_by, nom_select, nom_pairs) para el agregado por grupo.
/// nom_select se inserta tras `clave` en el SELECT (ej. ", MAX(nom_linea) AS nom_linea").
/// nom_pairs son pares "'clave_json', columna" para json_object. Campos nom no aplicables = NULL.
fn agregado_clave_y_groupby(grupo: &str) -> Option<(String, String, String, Vec<String>)> {
    // (clave_expr, group_by, nom_linea, nom_articulo, original_sku, nom_cliente, nom_vendedor, cod_sucursal, nom_sucursal)
    let campos = match grupo {
        "dia" => (
            "substr(fecha_orig,1,10)",
            "substr(fecha_orig,1,10)",
            "NULL", "NULL", "NULL", "NULL", "NULL", "NULL", "NULL",
        ),
        "mes" => (
            "mes_ref",
            "mes_ref",
            "NULL", "NULL", "NULL", "NULL", "NULL", "NULL", "NULL",
        ),
        "linea" => (
            "id_linea",
            "id_linea",
            "MAX(nom_linea)", "NULL", "NULL", "NULL", "NULL", "NULL", "NULL",
        ),
        "articulo" => (
            "id_articulo",
            "id_articulo",
            "NULL", "MAX(nom_articulo)", "MAX(original_sku)", "NULL", "NULL", "NULL", "NULL",
        ),
        "cliente" => (
            "id_cliente",
            "id_cliente",
            "NULL", "NULL", "NULL", "MAX(nom_cliente)", "NULL", "NULL", "NULL",
        ),
        "vendedor" => (
            "id_vendedor",
            "id_vendedor",
            "NULL", "NULL", "NULL", "NULL", "MAX(nom_vendedor)", "NULL", "NULL",
        ),
        "sucursal" => (
            "cod_sucursal",
            "cod_sucursal, nom_sucursal",
            "NULL", "NULL", "NULL", "NULL", "NULL", "cod_sucursal", "nom_sucursal",
        ),
        _ => return None,
    };
    let (clave_expr, group_by, nl, na, sku, nc, nv, cs, ns) = campos;
    let nom_select = format!(
        ", {} AS nom_linea, {} AS nom_articulo, {} AS original_sku, {} AS nom_cliente, {} AS nom_vendedor, {} AS cod_sucursal, {} AS nom_sucursal",
        nl, na, sku, nc, nv, cs, ns
    );
    let nom_pairs = vec![
        format!("'nom_linea', nom_linea"),
        format!("'nom_articulo', nom_articulo"),
        format!("'original_sku', original_sku"),
        format!("'nom_cliente', nom_cliente"),
        format!("'nom_vendedor', nom_vendedor"),
        format!("'cod_sucursal', cod_sucursal"),
        format!("'nom_sucursal', nom_sucursal"),
    ];
    Some((clave_expr.to_string(), group_by.to_string(), nom_select, nom_pairs))
}

/// Nombres de filtros presentes (para filtros_aplicados de la respuesta).
fn filtros_presentes(f: &VentasFilter) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    macro_rules! push_opt {
        ($cond:expr, $nombre:expr) => {
            if $cond {
                out.push($nombre.to_string());
            }
        };
    }
    push_opt!(f.mes_desde.is_some(), "mes_desde");
    push_opt!(f.mes_hasta.is_some(), "mes_hasta");
    push_opt!(f.fecha_desde.as_ref().map(|s| !s.is_empty()).unwrap_or(false), "fecha_desde");
    push_opt!(f.fecha_hasta.as_ref().map(|s| !s.is_empty()).unwrap_or(false), "fecha_hasta");
    push_opt!(f.referencia.as_ref().map(|s| !s.is_empty()).unwrap_or(false), "referencia");
    push_opt!(f.incluir_nc.is_some(), "incluir_nc");
    push_opt!(f.vendedor.as_ref().map(|s| !s.is_empty()).unwrap_or(false), "vendedor");
    push_opt!(f.cliente.as_ref().map(|s| !s.is_empty()).unwrap_or(false), "cliente");
    push_opt!(f.linea.as_ref().map(|s| !s.is_empty()).unwrap_or(false), "linea");
    push_opt!(f.articulo.as_ref().map(|s| !s.is_empty()).unwrap_or(false), "articulo");
    push_opt!(f.sucursal.as_ref().map(|s| !s.is_empty()).unwrap_or(false), "sucursal");
    push_opt!(f.departamento.as_ref().map(|s| !s.is_empty()).unwrap_or(false), "departamento");
    push_opt!(f.q.as_ref().map(|s| !s.is_empty()).unwrap_or(false), "q");
    out
}

pub async fn analisis_agregado(
    Query(q): Query<AgregadoQuery>,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let grupo = q
        .grupo
        .as_deref()
        .ok_or_else(|| ApiError::Unprocessable("grupo es requerido".into()))?;
    if !GRUPOS_VALIDOS.contains(&grupo) {
        return Err(ApiError::Unprocessable(format!("grupo invalido: {grupo}")));
    }

    let f = VentasFilter {
        mes_desde: q.mes_desde.clone(),
        mes_hasta: q.mes_hasta.clone(),
        fecha_desde: q.fecha_desde.clone(),
        fecha_hasta: q.fecha_hasta.clone(),
        referencia: q.referencia.clone(),
        incluir_nc: q.incluir_nc,
        vendedor: q.vendedor.clone(),
        cliente: q.cliente.clone(),
        linea: q.linea.clone(),
        articulo: q.articulo.clone(),
        sucursal: q.sucursal.clone(),
        departamento: q.departamento.clone(),
        q: q.q.clone(),
        page: q.page,
        limit: q.limit,
        cursor: None,
        snapshot_max_id: None,
    };
    let (where_sql, _nb) = build_where(&f)?;
    let binds = filter_binds(&f);

    let (clave_expr, group_by, _, nom_pairs) = agregado_clave_y_groupby(grupo)
        .ok_or_else(|| ApiError::Unprocessable(format!("grupo invalido: {grupo}")))?;

    // Totales: misma agregacion sin GROUP BY (debe cuadrar con la suma de grupos).
    let totales_sql = format!(
        "SELECT json_object(
            'venta_filas', venta_filas, 'venta_soles', venta_soles, 'venta_dolares', venta_dolares,
            'devolucion_filas', devolucion_filas, 'devolucion_soles', devolucion_soles, 'devolucion_dolares', devolucion_dolares,
            'ajuste_nc_filas', ajuste_nc_filas, 'ajuste_nc_soles', ajuste_nc_soles, 'ajuste_nc_dolares', ajuste_nc_dolares,
            'cargo_ndb_filas', cargo_ndb_filas, 'cargo_ndb_soles', cargo_ndb_soles, 'cargo_ndb_dolares', cargo_ndb_dolares,
            'neto_soles', neto_soles, 'neto_dolares', neto_dolares,
            'cant_fisica_neta', cant_fisica_neta, 'cant_fae_ajustes', cant_fae_ajustes, 'n_docs', n_docs
        ) FROM (SELECT {COMPONENTES_SQL} FROM ventas {where_sql})"
    );
    let mut q_tot = sqlx::query_scalar::<_, String>(&totales_sql);
    for b in &binds {
        q_tot = q_tot.bind(b);
    }
    let totales_json: Option<String> = q_tot
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| ApiError::Internal(format!("agregado totales: {e}")))?;
    let totales: serde_json::Value = totales_json
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .unwrap_or(serde_json::json!({}));

    // Items: agregado por grupo con paginacion en memoria sobre todos los grupos del filtro.
    let nom_select = if nom_pairs.is_empty() {
        String::new()
    } else {
        format!(", {}", nom_pairs.join(", "))
    };
    let nom_pairs_sql = if nom_pairs.is_empty() {
        String::new()
    } else {
        format!(", {}", nom_pairs.join(", "))
    };
    let items_sql = format!(
        "SELECT json_object(
            'clave', clave{nom_pairs_sql},
            'venta_filas', venta_filas, 'venta_soles', venta_soles, 'venta_dolares', venta_dolares,
            'devolucion_filas', devolucion_filas, 'devolucion_soles', devolucion_soles, 'devolucion_dolares', devolucion_dolares,
            'ajuste_nc_filas', ajuste_nc_filas, 'ajuste_nc_soles', ajuste_nc_soles, 'ajuste_nc_dolares', ajuste_nc_dolares,
            'cargo_ndb_filas', cargo_ndb_filas, 'cargo_ndb_soles', cargo_ndb_soles, 'cargo_ndb_dolares', cargo_ndb_dolares,
            'neto_soles', neto_soles, 'neto_dolares', neto_dolares,
            'cant_fisica_neta', cant_fisica_neta, 'cant_fae_ajustes', cant_fae_ajustes, 'n_docs', n_docs
        ) FROM (
            SELECT {clave_expr} AS clave{nom_select}, {COMPONENTES_SQL}
            FROM ventas {where_sql}
            GROUP BY {group_by}
            ORDER BY neto_soles DESC, clave ASC
        )"
    );
    let mut q_items = sqlx::query_scalar::<_, String>(&items_sql);
    for b in &binds {
        q_items = q_items.bind(b);
    }
    let filas: Vec<String> = q_items
        .fetch_all(&state.pool)
        .await
        .map_err(|e| ApiError::Internal(format!("agregado items: {e}")))?;
    let items: Vec<serde_json::Value> = filas
        .into_iter()
        .filter_map(|s| serde_json::from_str(&s).ok())
        .collect();

    // Paginacion en memoria sobre los grupos del filtro.
    let total = items.len() as u64;
    let page = f.page.unwrap_or(1).max(1);
    let limit = clamp_limit(f.limit, 50, 200) as usize;
    let offset = ((page - 1) * limit as u64) as usize;
    let page_items: Vec<serde_json::Value> = items.into_iter().skip(offset).take(limit).collect();

    let filtros_aplicados = filtros_presentes(&f);

    Ok(Json(serde_json::json!({
        "grupo": grupo,
        "fecha_desde": q.fecha_desde,
        "fecha_hasta": q.fecha_hasta,
        "filtros_aplicados": filtros_aplicados,
        "totales": totales,
        "items": page_items,
        "page": page,
        "limit": page_items.len() as u64,
        "total": total,
    })))
}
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
/// /api/health es público; el resto requiere auth (Bearer o X-API-Key, fail-closed).
pub fn router(state: AppState) -> Router {
    // Publico (sin auth)
    let publico = Router::new().route("/api/health", get(health));

    // Protegidas por auth (Bearer o X-API-Key). /api/health no está acá.
    let protegidas = Router::new()
        .route("/api/ventas", get(ventas_list))
        .route("/api/ventas/agregado", get(analisis_agregado))
        .route("/api/ventas/{id}", get(ventas_by_id))
        .route("/api/documento/{folio_unico}", get(documento_by_folio))
        .route("/api/clientes/{id_cliente}/ventas", get(clientes_ventas))
        .route("/api/analisis/comparativo", get(analisis_comparativo))
        .route(
            "/api/analisis/historial/{id_articulo}",
            get(analisis_historial),
        )
        .route("/api/retornos/saldo", get(retornos_saldo))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ));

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

    // Token de auth (Bearer o X-API-Key). Si G360_API_TOKEN está definido, se
    // aplica auth fail-closed a las rutas protegidas; /api/health sigue siendo público.
    let expected_token_hash = std::env::var("G360_API_TOKEN")
        .ok()
        .filter(|s| !s.is_empty())
        .map(|t| token_hash(&t));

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
        default_limit,
        max_limit,
        rate_limiter: rate_limiter.clone(),
        count_cache: count_cache.clone(),
        expected_token_hash,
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
        "Escuchando en http://{addr} (modo read-only, red local confiable, sin auth)"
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
