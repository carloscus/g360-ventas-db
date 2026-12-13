# API Read-Only local - g360-ventas-db

Servidor HTTP (axum) que expone la BD SQLite local (`historial.db`) en modo **solo lectura**.
Pensado para clientes sustentor en LAN que necesitan consultar datos sin abrir SQLite directo.

Base URL: `http://<host>:<puerto>` (default `http://127.0.0.1:8080`)
Auth: Header `Authorization: Bearer <token>` o `X-API-Key: <token>`
Modo: read-only (no acepta escrituras; INSERT/UPDATE/DELETE devuelven error)

## Inicio rapido

```bash
# 1. Configurar .env (o variables de entorno)
G360_API_TOKEN=tu_token_de_256_bits
G360_API_BIND=0.0.0.0          # 0.0.0.0 para LAN, 127.0.0.1 solo local
G360_API_PORT=8080
G360_API_CORS_ORIGINS=         # vacio = CORS deshabilitado

# 2. Ejecutar
cargo run --bin api
# o en release: ./api.exe
```

## Health (sin auth)

```bash
curl http://localhost:8080/api/health
```

Response 200:
```json
{
  "status": "ok",
  "modo": "read-only",
  "contracto_version": 4,
  "dim_schema_version": 3,
  "normalizacion_version": 2,
  "filas_ventas": 2834124,
  "max_capturado_en": "2026-12-09T14:30:00.000Z",
  "ultimo_sync_supabase": "2026-12-08T10:00:00.000Z"
}
```

## Ventas (lista filtrada)

```bash
curl "http://localhost:8080/api/ventas?mes_desde=2026-01&mes_hasta=2026-02&vendedor=178&linea=01&limit=50" \
  -H "Authorization: Bearer <TOKEN>"
```

### Filtros (todos combinables con AND)

| Param | Tipo | Descripcion |
|-------|------|-------------|
| `mes_desde` | YYYY-MM | mes_ref >= valor |
| `mes_hasta` | YYYY-MM | mes_ref <= valor |
| `vendedor` | texto | id_vendedor = valor OR nom_vendedor LIKE %valor% |
| `cliente` | texto | id_cliente = valor OR nom_cliente LIKE %valor% |
| `linea` | 2 chars | id_linea = valor (uppercase) |
| `articulo` | texto | id_articulo = valor OR original_sku = valor |
| `sucursal` | texto | cod_sucursal = valor OR nom_sucursal LIKE %valor% |
| `departamento` | texto | UPPER(departamento) = UPPER(valor) |
| `q` | texto | busqueda en dim_cliente/dim_vendedor/dim_articulo (prefijo) |
| `snapshot_max_id` | int | techo de id para paginacion estable |

### Paginacion

```bash
# Offset (default)
?limit=100&page=2

# Keyset (cursor)
?limit=100&cursor=12345
```

Response:
```json
{
  "items": [ { "id": 1, "folio_unico": "F01/001/3001", "tpo_doc": "Factura", ... } ],
  "total": 541327,
  "page": 1,
  "limit": 100
}
```

Con cursor:
```json
{
  "items": [ ... ],
  "next_cursor": 12445
}
```

### Venta por ID

```bash
curl "http://localhost:8080/api/ventas/12345" \
  -H "Authorization: Bearer <TOKEN>"
```

### Documento por folio

```bash
curl "http://localhost:8080/api/documento/F01/001/3001" \
  -H "Authorization: Bearer <TOKEN>"
```

Response:
```json
{
  "folio_unico": "F01/001/3001",
  "tpo_doc": "Factura",
  "serie_doc": "F01",
  "nro_doc": "001",
  "fecha_orig": "2026-01-15",
  "id_cliente": "00068414",
  "nom_cliente": "PRIMAVERA DISTRIBUIDORES S.A.C.",
  "id_vendedor": "178",
  "nom_vendedor": "JUAN PEREZ",
  "moneda": "Soles",
  "n_lineas": 3,
  "total_cantidad": 150.0,
  "total_soles": 1250.50,
  "lineas": [ { "id": 1, "id_articulo": "02211", "cantidad": 50, "soles": 416.83, ... } ]
}
```

### Ventas por cliente

```bash
curl "http://localhost:8080/api/clientes/00068414/ventas?mes_desde=2026-01&limit=50" \
  -H "Authorization: Bearer <TOKEN>"
```

### Analisis comparativo

```bash
curl "http://localhost:8080/api/analisis/comparativo?mes=2026-01&linea=01" \
  -H "Authorization: Bearer <TOKEN>"
```

### Historial de articulo

```bash
curl "http://localhost:8080/api/analisis/historial/02211" \
  -H "Authorization: Bearer <TOKEN>"
```

### Saldo de retornos

```bash
curl "http://localhost:8080/api/retornos/saldo?id_cliente=00068414&id_articulo=02211" \
  -H "Authorization: Bearer <TOKEN>"
```

## DTO VentaRow (campos de cada fila)

id, folio_unico, tpo_doc, serie_doc, nro_doc, fecha_orig, mes_ref, id_cliente, nom_cliente, doc_cliente, id_vendedor, nom_vendedor, id_articulo, original_sku, nom_articulo, id_linea, nom_linea, cantidad, soles, dolares, precio_unitario, moneda, tipo_operacion, cod_sucursal, nom_sucursal, departamento, estado_linea, file_source

Nota: `capturado_en` no se expone por fila; solo en `/api/health` como `max_capturado_en`.

## Errores

| Codigo | Significado |
|--------|-------------|
| 401 | Token ausente o invalido |
| 404 | Recurso no encontrado (venta/documento) |
| 422 | Parametro invalido (mes, linea, comodin en q) |
| 429 | Rate limit excedido (60 req/min por IP) |
| 500 | Error interno (handler panic capturado) |

## Notas

- Read-only: el API nunca escribe en la BD. INSERT/UPDATE/DELETE devuelven error.
- SQLite en WAL mode: multiples lectores simultaneos sin bloqueo.
- `G360_API_BIND=0.0.0.0` para exponer en LAN (default 127.0.0.1 solo local).
- Paginacion estable: usar `snapshot_max_id` para evitar duplicados/saltos bajo inserciones concurrentes.
- Deduplicacion en consumidor: por 4-tupla (folio_unico + id_articulo + cantidad + soles).
