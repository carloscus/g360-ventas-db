use crate::models::Venta;

mod info;
mod purge;
mod reconcile;
mod sync;

pub use info::*;
pub use purge::*;
pub use reconcile::*;
pub use sync::*;

/// Columnas de `ventas` en el orden EXACTO que espera `map_venta_row`:
/// 53 columnas (`id` + 52 campos de `Venta` + `capturado_en` al FINAL).
/// Debe mantenerse sincronizada posición a posición con los `row.get(N)` de
/// `map_venta_row`: cualquier desalineo desplaza silenciosamente el valor de
/// las columnas raw-only (pos 45..51) y deja `capturado_en` (pos 52) fuera de
/// rango -> `""` -> el upload falla cerrado.
pub const VENTA_SELECT_COLS: &str =
    "id, id_articulo,original_sku,nom_articulo,id_linea,nom_linea,id_grupo,nom_grupo,\
id_tipo,nom_tipo,id_familia,nom_familia,\
id_cliente,doc_cliente,nom_cliente,tpo_doc,serie_doc,nro_doc,referencia,\
moneda,cantidad,cantidad_fae,soles,dolares,precio_unitario,anho,mes,fecha_orig,\
fecha_ref,fecha_venc,cod_sucursal,nom_sucursal,\
departamento,provincia,distrito,id_vendedor,\
nom_vendedor,id_pedido,ord_compra,file_source,mes_ref,\
tipo_operacion,factura_ref_serie,factura_ref_nro,folio_unico,\
id_ubigeo,canal_distribucion,nom_condicion_pago,estado_linea,division,fec_cargo,id_guia,\
capturado_en";

/// Mapea una fila de `ventas` (SELECT con el orden de columnas de `VENTA_SELECT_COLS`)
/// a `(id, Venta, capturado_en)`. La estampa viaja aparte del modelo (es metadata
/// de lote, no campo de `Venta`): el payload de upload la inyecta explícitamente
/// en Supabase para que no se aplique su `default now()`.
pub fn map_venta_row(row: sqlx::sqlite::SqliteRow) -> (i64, Venta, String) {
    use sqlx::Row;
    let v = Venta {
        id_articulo: row.get(1),
        original_sku: row.get(2),
        nom_articulo: row.get(3),
        id_linea: row.get(4),
        nom_linea: row.get(5),
        id_grupo: row.get(6),
        nom_grupo: row.get(7),
        id_tipo: row.get(8),
        nom_tipo: row.get(9),
        id_familia: row.get(10),
        nom_familia: row.get(11),
        id_cliente: row.get(12),
        doc_cliente: row.get(13),
        nom_cliente: row.get(14),
        tpo_doc: row.get(15),
        serie_doc: row.get(16),
        nro_doc: row.get(17),
        referencia: row.get(18),
        moneda: row.get(19),
        cantidad: row.get(20),
        cantidad_fae: row.try_get(21).unwrap_or_default(),
        soles: row.get(22),
        dolares: row.get(23),
        precio_unitario: row.get(24),
        anho: row.get(25),
        mes: row.get(26),
        fecha_orig: row.get(27),
        fecha_ref: row.try_get(28).unwrap_or(None),
        fecha_venc: row.try_get(29).unwrap_or(None),
        cod_sucursal: row.get(30),
        nom_sucursal: row.get(31),
        departamento: row.get(32),
        provincia: row.get(33),
        distrito: row.get(34),
        id_vendedor: row.get(35),
        nom_vendedor: row.get(36),
        id_pedido: row.get(37),
        ord_compra: row.try_get(38).unwrap_or_default(),
        file_source: row.get(39),
        mes_ref: row.get(40),
        tipo_operacion: row.try_get(41).unwrap_or_default(),
        factura_ref_serie: row.try_get(42).unwrap_or_default(),
        factura_ref_nro: row.try_get(43).unwrap_or_default(),
        folio_unico: row.try_get(44).unwrap_or_default(),
        id_ubigeo: row.try_get(45).unwrap_or_default(),
        canal_distribucion: row.try_get(46).unwrap_or_default(),
        nom_condicion_pago: row.try_get(47).unwrap_or_default(),
        estado_linea: row.try_get(48).unwrap_or_default(),
        division: row.try_get(49).unwrap_or_default(),
        fec_cargo: row.try_get(50).unwrap_or_default(),
        id_guia: row.try_get(51).unwrap_or_default(),
    };
    (row.get(0), v, row.try_get(52).unwrap_or_default())
}

/// Parsea una estampa `capturado_en` a epoch ms para comparar por el instante
/// real y NUNCA por orden lexicográfico (ISO ms local `Z` vs `timestamptz`
/// con offset de PostgREST rompen el orden por string). `None` si el formato
/// no es reconocible: el llamante decide (reconcile trata como "purgar +
/// re-subir": self-healing de estampas viejas `default now()`).
pub fn ts_to_epoch_ms(s: &str) -> Option<i64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    // Estampa del pipeline (A2) o baseline 1970: `YYYY-MM-DDTHH:MM:SS.mmmZ`.
    if let Ok(dt) = chrono::DateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S%.3fZ") {
        return Some(dt.timestamp_millis());
    }
    // PostgREST: RFC3339 con offset (`+00:00`), con o sin fracción.
    chrono::DateTime::parse_from_rfc3339(t)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

/// Decisión pura del month-aware sync ("purge + re-subida"): true si el
/// `MAX(capturado_en)` local del mes es estrictamente más nuevo que el de
/// Supabase, o si Supabase no tiene valor parseable (mes ausente -> re-subir;
/// formato no reconocido -> self-heal). Comparación por EPOCH, no strings.
pub fn month_needs_purge(local_max: Option<&str>, supa_max: Option<&str>) -> bool {
    match (
        local_max.and_then(ts_to_epoch_ms),
        supa_max.and_then(ts_to_epoch_ms),
    ) {
        (Some(l), Some(s)) => l > s,
        _ => true,
    }
}

/// ¿Debe avanzar el cursor incremental (`last_supabase_sync`) a `new_cursor`?
/// Solo estrictamente hacia adelante, comparando por EPOCH (un cursor legacy
/// de segundos no bloquea la estampa sub-segundo correspondiente; y nunca se
/// escribe valor no parseable a config).
pub fn should_advance_last_sync(prev: Option<&str>, new_cursor: &str) -> bool {
    let new_ms = match ts_to_epoch_ms(new_cursor) {
        Some(ms) => ms,
        None => return false,
    };
    match prev.and_then(ts_to_epoch_ms) {
        Some(p) => new_ms > p,
        None => true,
    }
}
