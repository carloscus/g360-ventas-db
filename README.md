# g360-ventas-db

> Solución de datos orientada al procesamiento y generación de una base de datos derivada a partir de información corporativa de ventas, aislada de la fuente original y enfocada en el área de Consumo Masivo. App de escritorio (Tauri) que captura, limpia y normaliza en SQLite local y sincroniza con **Supabase** para CRM. Forma parte del ecosistema G360.

[![Version](https://img.shields.io/badge/version-1.0.0-blue)](https://github.com)
[![Skill](https://img.shields.io/badge/skill-cipsa-green)](https://github.com/carloscus/g360-cli)
[![Rust](https://img.shields.io/badge/rust-1.75+-blue)](https://www.rust-lang.org/)
[![Tauri](https://img.shields.io/badge/Tauri-2.x-purple)](https://tauri.app/)

## ¿Cómo está organizado el proyecto?

```mermaid
flowchart TD
    INTRANET["intranet.cipsa.com.pe<br/>Estadistica11.aspx"]
    APP["g360-ventas-db (Tauri)"]

    subgraph PROCESO["Pipeline de captura"]
        CAP["descarga XLS<br/>(login automático)"]
        XLS2CSV["xls → csv<br/>(Python xlrd)"]
        PARSE["parse + limpiar<br/>(44 → 42 campos)"]
        DERIV["derivar campos<br/>(tipo_op, folio_unico)"]
        INSERT["insert SQLite<br/>(WAL + dedup)"]
    end

    subgraph ALMACEN["Almacenamiento"]
        SQLITE["SQLite local<br/>historial.db"]
        SUPABASE["Supabase<br/>tabla ventas"]
    end

    INTRANET -->|login + descarga| CAP
    CAP --> XLS2CSV --> PARSE --> DERIV --> INSERT --> SQLITE
    SQLITE -->|upload en batches| SUPABASE
```

## Tabla de Contenidos

- [Descripción](#descripción)
- [Objetivo](#objetivo)
- [Arquitectura](#arquitectura)
- [Contrato de datos](#contrato-de-datos)
- [Pipeline de captura](#pipeline-de-captura)
- [Esquema de datos](#esquema-de-datos)
- [Campos derivados](#campos-derivados)
- [Vistas para API de devoluciones](#vistas-para-api-de-devoluciones)
- [Vistas de análisis comparativo](#vistas-de-análisis-comparativo)
- [Guía rápida](#guía-rápida)
- [Interfaz de escritorio](#interfaz-de-escritorio)
- [Configuración](#configuración)
- [Retención de datos](#retención-de-datos)
- [API REST para downstream](#api-rest-para-downstream)
- [CLI](#cli)
- [Desarrollo](#desarrollo)
- [Protecciones](#protecciones)
- [Ecosistema G360](#ecosistema-g360)

---

## Descripción

Ventas DB genera una base derivada a partir de información corporativa de ventas, acotada al área de Consumo Masivo y aislada de la fuente original. Evita modificaciones sobre el origen, reduce el acoplamiento con otras áreas y facilita el tratamiento y análisis comercial en un ámbito controlado.

Opera bajo principio de mínimo privilegio: solo datos necesarios para el área, sin persistencia de credenciales en el repositorio y con control de acceso a nivel de tabla. Aplica buenas prácticas de estructuración y gestión, con enfoque en privacidad y tratamiento de información sensible. La app de escritorio descarga el reporte desde el intranet (Estadistica11.aspx), lo normaliza en SQLite local y lo sincroniza con Supabase para el CRM.

**Tipo**: Aplicación de escritorio (Tauri v2)  
**Runtime**: Rust 1.75+ / Tauri 2.x  
**Uso**: Equipo de Consumo Masivo, analistas y sistema CRM

---

## Objetivo

Construir una capa de datos derivada y aislada para el procesamiento y análisis de información de ventas de un área específica, utilizando como fuente información corporativa sin modificar el origen, facilitando un ámbito de trabajo desacoplado, gobernable y auditable.

---

## Arquitectura

```mermaid
sequenceDiagram
    participant UI as Frontend (index.html)
    participant APP as g360-ventas-db (Tauri)
    participant INTRA as intranet.cipsa.com.pe
    participant DB as SQLite local
    participant SUP as Supabase

    UI->>APP: ejecutar captura (rango de fechas)
    APP->>APP: adquirir lock exclusivo
    APP->>INTRA: login + descargar XLS por mes
    INTRA-->>APP: archivo XLS
    APP->>APP: convertir a CSV (Python xlrd)
    APP->>APP: parsear + limpiar + derivar campos
    APP->>DB: insertar registros (dedup)
    DB-->>APP: confirmación
    APP-->>UI: progreso + ETA

    UI->>APP: sync con Supabase
    APP->>DB: leer en batches de 500
    DB-->>APP: registros
    APP->>SUP: POST /rest/v1/ventas (upsert)
    SUP-->>APP: ok
    APP-->>UI: resumen
```

---

## Pipeline de captura

```
1. Preflight      → verifica credenciales intranet + Chrome instalado
2. Lock           → handle exclusivo (evita capturas simultáneas)
3. Descarga       → por mes: Estadistica11.aspx → XLS
4. Conversión     → XLS → CSV (Python xlrd)
5. Parsing        → CSV → struct Venta (42 campos)
6. Derivación     → tipo_operacion, factura_ref, folio_unico
7. Inserción      → SQLite (WAL, dedup por mes)
8. Upload         → SQLite → Supabase (batches de 500)
```

### Smart sync

| Condición | Modo | Detalle |
|-----------|------|---------|
| Hueco ≤ 7 días | **Diario** | descarga día por día |
| Hueco > 7 días | **Mensual** | descarga por mes (más rápido) |

---

## Esquema de datos

Tabla `ventas` (SQLite local + Supabase). **42 columnas** efectivas (+ `id` y `capturado_en`).

| Grupo | Campos |
|-------|--------|
| **Producto** | `id_articulo`, `original_sku`, `nom_articulo`, `id_linea`, `nom_linea`, `id_grupo`, `nom_grupo`, `id_tipo`, `nom_tipo`, `id_familia`, `nom_familia` |
| **Cliente** | `id_cliente`, `doc_cliente` (RUC), `nom_cliente` |
| **Documento** | `tpo_doc`, `serie_doc`, `nro_doc`, `referencia`, `folio_unico` |
| **Montos** | `moneda`, `cantidad`, `soles`, `dolares`, `precio_unitario` |
| **Fechas** | `anho`, `mes`, `fecha_orig`, `fecha_ref`, `fecha_venc` |
| **Ubicación** | `cod_sucursal`, `nom_sucursal`, `departamento`, `provincia`, `distrito` |
| **Vendedor** | `id_vendedor`, `nom_vendedor` |
| **Pedido** | `id_pedido` |
| **Metadata** | `file_source`, `mes_ref`, `tipo_operacion`, `factura_ref_serie`, `factura_ref_nro` |

---

## Campos derivados

Calculados por el parser al capturar, para facilitar el cruce en el CRM:

| Campo | Cálculo | Ejemplo |
|-------|---------|---------|
| `tipo_operacion` | según `tpo_doc` + signo de `cantidad` | `venta`, `devolucion`, `ajuste_valor`, `nota_debito` |
| `factura_ref_serie` | parseado de `referencia` | `201` |
| `factura_ref_nro` | parseado de `referencia` | `199685` |
| `folio_unico` | `tpo_doc/serie_doc/nro_doc` | `F01/201/47967` |

> La referencia `F01/201-199685` en una NCR permite cruzar la **devolución** con la **factura** original (`serie_doc=201`, `nro_doc=199685`).

---

## Vistas para API de devoluciones

Se crean en Supabase (migración `supabase/migrations/20250828000003_vw_retornos.sql`) y se sincronizan localmente a SQLite para offline.

| Vista | Qué contiene | Uso |
|-------|--------------|-----|
| `vw_dim_articulo` | SKU, nombre, línea, grupo (agregado por `id_articulo`) | Catálogo consultable |
| `vw_dim_cliente` | Cliente ID, RUC, razón social | Lookup de clientes |
| `vw_nc_totales` | Suma de `cantidad_fae` y `soles` de NCs que cubren ≥99% de la factura | Cálculo de precio neto |
| `vw_nc_parciales` | NCs que no llegan al 99% (informativas, no afectan precio) | Alertas de negocio |
| `vw_facturas_disponibles` | Cada factura con saldo disponible y precio para devolución | Motor LIFO |

**Reglas de negocio aplicadas:**

- NC total = suma de `abs(cantidad_fae)` ≥ 99% de `cantidad_vendida` → reduce el precio base
- NC parcial = <99% → solo informativa, no altera precio
- Precio para devolución = `precio_unitario - (total_monto / total_fae)` cuando hay NC total
- Periodo = alerta si la factura es mayor a 3 años (`FUERA_PERIOD`)
- Moneda = todos los valores en Soles

Índices creados: `idx_retorno_cliente_sku`, `idx_retorno_folio`, `idx_retorno_ref`.

## Vistas de análisis comparativo

Vistas materializadas (`mv_venta_linea_sku_mes`) y vistas SQL para análisis de ventas, histórico de artículos y radar de recompra.

| Vista | Qué contiene | Uso |
|-------|--------------|-----|
| `vw_comparativo_ventas` | Ventas por artículo/mes con variación interanual y mensual (%) | Comparar desempeño de SKU |
| `vw_comparativo_linea` | Ventas por línea/mes con variación interanual y mensual (%) | Comparar desempeño de línea |
| `vw_historial_venta_cliente` | Historial de ventas por cliente+SKU con precio anterior | Verificar precio histórico |
| `vw_historial_articulo` | Histórico de artículo: vendido, devuelto, precio, cambios de nombre/línea | Análisis de producto |
| `vw_radar_recompra` | Cadencia de recompra por cliente+SKU, días silencio, estado oportunidad | Radar de oportunidades |
| `mv_venta_linea_sku_mes` | Materialized view: venta por línea+SKU+mes (pre-calculada) | Agregación rápida |

### Ejemplo: comparativo de un SKU

```bash
curl "https://tqdmoytaucnfrpaklprc.supabase.co/rest/v1/vw_comparativo_ventas?select=*&id_articulo=eq.02211&order=mes_ref.desc&limit=12" \
  -H "apikey: {ANON_KEY}" \
  -H "Authorization: Bearer {ANON_KEY}"
```

### Ejemplo: radar de recompra

```bash
curl "https://tqdmoytaucnfrpaklprc.supabase.co/rest/v1/vw_radar_recompra?select=*&id_cliente=eq.00068414&order=dias_silencio.desc&limit=20" \
  -H "apikey: {ANON_KEY}" \
  -H "Authorization: Bearer {ANON_KEY}"
```

---

## Guía rápida

### 1. Configurar credenciales

```bash
cp .env.example .env
```

```bash
G360_INTRANET_USER=usuario_demo
G360_INTRANET_PASS=password_demo
```

### 2. Capturar ventas

1. Abre la app Tauri (`G360 DB Ventas.exe`).
2. En **🔄 Inicio rápido diario** presioná **Ejecutar**: descarga desde
   (última fecha − 1 día) hasta hoy y lo inserta en SQLite. No toca Supabase
   si el checkbox está desmarcado.
3. Para una ventana más amplia (p. ej. primer uso), usá la CLI
   (`importxls` / `recapture`) — ver [CLI](#cli).

### 3. Sincronizar con Supabase

- Marcá el checkbox **"Incluir actualización Supabase"** en Inicio rápido:
  al terminar la captura corre el sync incremental por día.
- Para correcciones históricas (meses ya subidos), la reconciliación mes por
  mes corre dentro de `sync_smart` (solo re-sube meses cuyo checksum cambió,
  sin duplicados).

### 4. Flujo completo

- **Ejecutar** con el checkbox marcado = captura + sync en un solo paso.
  No hay botón aparte de "flujo completo".

### 5. Automatización diaria (Task Scheduler)

La app soporta modo headless para el Programador de Tareas de Windows:

```powershell
$Action = New-ScheduledTaskAction -Execute "C:\...\g360-db-ventas-tauri.exe" -Argument "--task-scheduler"
$Trigger = New-ScheduledTaskTrigger -Daily -At "15:00"
Register-ScheduledTask -TaskName "G360 Ventas Sync" -Action $Action -Trigger $Trigger -Force
```

Con `--task-scheduler` la app ejecuta el pipeline completo (captura día anterior → parseo → upload con verificación → checksums) y cierra automáticamente.

---

## Interfaz de escritorio

La UI es minimalista: **3 tarjetas de estado + 1 acción principal + 3 módulos** (se expanden al clickear; volver a clickear los cierra).

### Tarjetas de estado (siempre visibles)
| Tarjeta | Datos |
|---------|-------|
| **📦 Principal** | registros BD, última fecha, estado (✅ OK / ⚠️) |
| **☁️ Supabase** | filas remotas, `% de 500 MB`, estado de conexión |
| **🗄 Cartucho** | filas del último cartucho, fecha, versión de contrato (⚠️ si desincronizado) |

### 🔄 Inicio rápido diario
- Captura desde **(última fecha − 1 día)** → hoy (cubre documentos posteados con retraso).
- **Checkbox "Incluir actualización Supabase"**: al marcar, el flujo termina con sync incremental; desmarcado = solo BD local. La preferencia persiste (localStorage).
- **⏹ Detener** aparece durante la captura para abortarla.

### Módulos
| Módulo | Contenido |
|--------|-----------|
| **📊 Reportes** | Generar XLSX consolidado (2 hojas: resumen mensual + totales), Monitor mensual (tabla + export XLSX), Exportar NC/NDB (CSV), Calidad de datos |
| **⚙️ Config Supabase** | URL, Service Role Key (se guarda si el campo tiene contenido), retención (días), recordatorio de backup (7/30/0), **allowlist como chips multiselección** (24 líneas + extra), **tarea programada** (hora + crear/eliminar, modo `--task-scheduler`) |
| **🗄 Cartucho / Backup** | Generar cartucho (.db + manifest), Backup BD, **🗜️ Comprimir ZIP** (para transporte), Estado backup, Abrir carpeta, Verificar contrato |

### Extras
- **Alerta de backup**: banner en la vista principal si el backup supera el recordatorio (default 7 días) con botón "Hacer backup".
- **Wizard de primer inicio**: si no hay `config.enc` (PC nueva), pide Supabase URL/keys + intranet y guarda encriptado con DPAPI.
- **Supabase %**: se lee de la vista `vw_ventas_storage`.

### Automatización diaria (Task Scheduler)
En **⚙️ Config → Actualización automática**: define la hora (default 14:00) y crea/elimina la tarea `G360-Actualizar-Ventas`, que corre el exe con `--task-scheduler` en modo silencioso:
captura (desde último día registrado − 1) → BD local → sync Supabase.
Si la PC estuvo apagada, la próxima ejecución **recupera los días faltantes**.

---

## Configuración

### Variables de entorno

| Variable | Descripción |
|----------|-------------|
| `G360_INTRANET_USER` | Usuario del intranet |
| `G360_INTRANET_PASS` | Clave del intranet |

### config.json (datos de la app)

Almacenado en `%APPDATA%\g360-db-ventas\data\config.json`:

```json
{
  "supabase": {
    "url": "https://tu-proyecto.supabase.co",
    "key": "eyJ...anon key (solo lectura)",
    "service_role_key": "eyJ...service role (solo backend Rust)"
  },
  "intranet": {
    "user": "usuario_demo",
    "pass": "password_demo"
  },
  "generado_por": "Juan Perez",
  "allowed_lines": ["01", "02", "09", "11", "14"],
  "auto_sync": true,
  "app_retention_years": 3,
  "supabase_retention_years": 0,
  "supabase_retention_days": 1095,
  "auto_daily_capture": false,
  "capture_times": ["12:00", "20:00"],
  "last_supabase_sync": "2026-09-16T21:46:44Z"
}
```

> **Retenciones separadas**: `app_retention_years` (3) define la ventana activa para apps derivadas; `supabase_retention_years` (4) agrega un año de buffer para NC/ND cross-month que referencian facturas antiguas. La BD local conserva el historial completo.

### Modelo de seguridad

| Key | Uso | Permisos en Supabase |
|-----|-----|----------------------|
| **Anon key** (`supabase.key`) | Frontend Tauri + apps downstream (nc-sustentor, etc.) | **SELECT only** (RLS: `anon` → solo lectura) |
| **Service role key** (`supabase.service_role_key`) | Backend Rust (uploader) exclusivamente | **INSERT/UPDATE/DELETE** (bypass RLS) |

> La service role key **nunca se expone al frontend** ni se almacena en el repositorio. Se configura desde el modal de configuración → campo "Service role key".  
> Si no hay service role key configurado, el uploader cae al anon key (legado — sin restricción RLS).

**Migración de seguridad** (`20250828000004_rls_readonly_anon.sql`): restringe el rol `anon` a `SELECT` únicamente. Ejecutar desde Supabase Dashboard → SQL Editor.

---

## Retención de datos

| Escenario | Comportamiento |
|-----------|----------------|
| **Local** | historial completo (sin límite de años) + export RAW del ERP (todas las líneas) |
| **Supabase** | **ventana ROTATIVA** de `supabase_retention_days` (1095 = 3 años): cada subida inserta lo nuevo y elimina los meses con `mes_ref < cutoff` — un mes entra, un mes sale. Tras bajar la retención, la reconciliación ejecuta la limpieza fuera de ventana y luego conviene compactar (`VACUUM (ANALYZE)`, y `VACUUM FULL` si el tamaño reportado no baja) |
| **Apps derivadas** | ventana activa de `app_retention_years` (3 años) |
| **Líneas no permitidas** | raw-first: viven SOLO en la BD local; se filtran al subir (`config::with_line_filter`: allowlist + regla NC/ND por factura referenciada) |

> RAW-FIRST: el parser ya no filtra por línea — la BD local guarda el export completo del ERP, así que cambiar el allowlist o reprocesar no requiere re-capturar desde la intranet. El filtro obligatorio vive en el WHERE del uploader (`supabase_line_filter_sql`, fail-closed): sube líneas permitidas y NC/ND cuya factura referenciada (F01) tenga línea permitida (lookup global, cubre cross-mes). `stats_cache` se calcula con el mismo filtro para mantener el dashboard coherente con Supabase.
>
> **Capacidad (plan gratuito 500 MB)**: costo real medido ≈ 670 bytes/fila con índices. Monitoreo: `select * from vw_ventas_storage;` en el SQL Editor. Regla: <85% tranquilo, 85-95% planificar recorte, >95% riesgo de pausa.
>
> **Disk IO Budget (crítico en free tier)**: el plan gratuito tiene un presupuesto de I/O de disco; si se agota, el throughput cae a **5 MB/s** y las queries revientan con `57014` (statement timeout). Los Full Sync (purga de toda la ventana + re-subida) y `VACUUM FULL` son los mayores consumidores. Recomendaciones: preferir el **sync incremental** (`sync_smart`) sobre el Full Sync; usar `VACUUM ANALYZE` (no `VACUUM FULL`) para mantenimiento; espaciar las limpiezas. El app ya hace el chequeo de cambios de forma **local-first** y el display usa `count=planned` para no gastar I/O remoto. El presupuesto se repone en el ciclo de facturación.
>
> **Purga por lotes**: `purge_supabase_in_window`, `resync_stale_months` y `cleanup_supabase_retention` borran por lotes de 2000 `id` (`id=in.(...)`) en lugar de un DELETE mensual, para no exceder el `statement_timeout` de PostgREST.
>
> Tras un Full Sync grande, el bloat se limpia solo con autovacuum; **NO** ejecutar `VACUUM FULL` (consume mucho I/O). Tras cualquier recreación de la tabla, re-aplicar RLS + índices con `supabase/RELOAD_CHECKLIST.sql`.

---

## Sincronización con Supabase

El local es la **fuente de verdad** y Supabase un **suscriptor opcional**. Hay **dos modos**, ninguno purga la ventana completa:

### Modo incremental por día (`sync_incremental`) — día a día
Usado por **Sync última fecha**, **Flujo completo** y el pipeline diario. En vez de tocar el mes entero, solo toca **los días en `[desde, hasta]`**:
- Purga en Supabase **solo los días capturados** (`mes_ref` + `fecha_orig >= desde`, por lotes de 500 `id`) y re-sube las filas locales de esos días.
- **Sin duplicados**: siempre purga esos días antes de re-subir.
- **Menos bloat**: un día (~cientos de filas) en vez de un mes (~miles) — evita que el uso vuelva a crecer por churn.
- Clampa `desde` al inicio de la ventana de retención y ejecuta `cleanup_supabase_retention` (fuera de ventana). Tras sincronizar, marca el mes como sincronizado en `sync_months`.

### Modo reconciliación por mes (`reconcile_supabase`) — correcciones
Usado por el botón **"🔄 Reconciliar"** (y full syncs). Compara **checksums por mes** de las filas elegibles y solo purga + re-sube los meses que cambiaron:
- Tabla local `sync_months(mes_ref, local_checksum, remote_checksum, estado, intentos, ultimo_error)`.
- **Resumible** + **circuit breaker** (corta tras 3 meses fallidos consecutivos).
- Ideal cuando un **re-parseo / cambio de allowlist** afecta meses enteros.

> **Evitar duplicados y re-ocupación**: ambos modos **purgan antes de subir** (no duplican) y el **tamaño queda acotado** por la ventana rotativa (`supabase_retention_days`). El modo por día minimiza el bloat diario; para el bloat residual, compactar de vez en cuando (`VACUUM (ANALYZE)`, y `VACUUM FULL` si el tamaño reportado no baja).

### Modo solo-local (`supabase_enabled`)

En Configuración → **Destino Supabase** hay un switch **"Supabase habilitado"**. Si se desactiva, la app es **100% local**: captura, parseo, dims y checksums en SQLite; ninguna operación toca Supabase.

### Flujo manual con Supabase opcional (`sync_smart`)

El flujo se lanza desde **🔄 Inicio rápido diario** (botón *Ejecutar*):

1. Captura desde (última fecha local − 1 día) hasta hoy.
2. Si el checkbox **"Incluir actualización Supabase"** está marcado → `sync_incremental` (por día) al terminar.
3. Desmarcado → solo captura local y termina.

La preferencia del checkbox persiste en `localStorage`. No hace full-scans
remotos: los checksums son locales y el display de Supabase usa `count=planned`
(estimador del planner).

> Antes este flujo corría automático al abrir; ahora es **manual a propósito**
> (control explícito del usuario + tarea programada `--task-scheduler` para la
> ejecución diaria).

---

## Base canónica para otras apps

`historial.db` es la **base canónica** de este proyecto. Otras apps consumen una
**instantánea** en vez del SQLite en caliente: **📦 Generar cartucho** (módulo
🗄 Cartucho / Backup) genera `base_canonica_<fecha>.db` (copia autocontenida vía `VACUUM INTO`)
+ `base_canonica_<fecha>.manifest.json` (versiones, cobertura y checksums mensuales).
La app consumidora importa el `.db` a su **propia copia**, valida contra el manifiesto
y trabaja aislada (tablas/vistas con prefijo propio). No hay sync bidireccional.

Protocolo completo, manifiesto, llaves de join y reglas: [`docs/base-canonica-consumo.md`](docs/base-canonica-consumo.md).

### Cartucho (seed para clientes offline)

El motor genera **cartuchos** (`.db` + `.manifest.json`) que se distribuyen a clientes
offline por USB o red compartida. Cada cartucho incluye:

- **SHA256** del archivo para verificación de integridad en transporte
- **`contracto_version`** / **`dim_schema_version`** / **`normalizacion_version`** — el consumidor bloquea si no coincide
- **`day_checksums`** y **`mes_checksums`** — baseline para detectar corrupción
- **`data_quality`** — estado de calidad (excellent / good / needs_review)
- **`attributes_applied`** — normalizaciones ejecutadas (id_pedido, mes_ref, fechas)

**Uso desde CLI:**

```powershell
# Generar cartucho inicial desde una BD existente
.\target\release\build_initial_cartucho.exe --db .\data\historial.db --output .\exports\base_canonica

# Verificar integridad de un cartucho
.\target\release\compare_checksums.exe --db .\exports\base_canonica.db --output check.json

# Comparar dos cartuchos (offline)
.\target\release\compare_checksums.exe --db cartucho1.db --output c1.json
.\target\release\compare_checksums.exe --db cartucho2.db --output c2.json
diff c1.json c2.json
```

**Flujo del cliente offline:**
1. Recibe `.db` + `.manifest.json` por USB/red
2. Copia a su directorio de datos
3. Verifica SHA256 (opcional)
4. Inicia app → `init_pool()` detecta versiones automáticamente
5. `check_contract_version()` bloquea si la versión no es compatible

> **Versión de contrato:** `CONTRACTO_VERSION = 4`. Si se bumpa, los consumidores
> existentes bloquean hasta actualizarse. El frontend muestra una alerta en la
> sección "DB Local" si detecta mismatch.

---

## Auditoría e integridad

La verificación de datos opera en dos niveles:

**En la UI** (módulo 📊 Reportes):

| Botón / Comando | Función |
|-----------------|---------|
| **🚦 Calidad de datos** (`get_data_quality`) | reporte por severidad: **críticos** (campos requeridos vacíos, fechas inválidas, `mes_ref` inconsistente), **warnings** (NC/NDB sin referencia, precio 0, ventas negativas, fechas futuras, huecos de meses) e **info** (NC/NDB huérfanas, duplicados legítimos) |
| **Monitor mensual** (`get_monthly_monitor`) | tabla mes/filas/unidades/total para comparar contra la intranet |

**Automático (sin botón)**: los checksums por mes se calculan **dentro de los
flujos de sync** (`sync_smart` y reconciliación), y el uploader bloquea la
subida si detecta duplicados, folio nulo o negativos. Los comandos manuales
`verify_integrity`, `calculate_checksums`, `upload_dry_run` y
`upload_all_with_verify` fueron eliminados en el refactor `7f16491` (sin UI;
ver `docs/REFACTOR_PLAN.md`).

**Tablas de auditoría** (SQLite local):

| Tabla | Contenido |
|-------|-----------|
| `sync_log` | cada sync: tipo, estado, filas solicitadas/subidas/limpiadas, duración, errores |
| `mes_checksums` | hash por mes con timestamp — baseline para detectar corrupción |
| `sync_months` | estado de reconciliación por mes (local vs remoto, intentos, último error) |
| `audit_log` | trazabilidad de operaciones DML |

**Seguros contra datos corruptos de la fuente (intranet)**:

| Seguro | Qué previene |
|--------|--------------|
| **Validación de headers** | si el export del intranet cambia de formato (falta `ID_ARTICULO`/`ID_CLIENTE`/`FECHA_ORIG`/`TPO_DOC`/`SERIE_DOC`/`NRO_DOC`) → **aborta** con mensaje accionable |
| **Fechas inválidas** | si alguna fila trae `fecha_orig` inválida → **no se reemplaza el mes** (aborta la carga) |
| **Guard de reemplazo** | si las filas nuevas de un mes son <50% de las existentes → **no se borra el mes** (posible descarga truncada) |
| **Insert vacío** | si el parseo de un mes/día da 0 filas → **no se borra nada** (no-op) |
| **Validación pre-upload** | el uploader bloquea el sync con duplicados/folio nulo/negativos |

---

## API REST para downstream

Las vistas SQL expuestas en Supabase están disponibles vía PostgREST para consumo por apps externas.

### Endpoints disponibles

| Método | Ruta PostgREST | Descripción |
|--------|----------------|-------------|
| GET | `/rest/v1/vw_dim_articulo?select=*&id_articulo=eq.{sku}` | Validar existencia de SKU |
| GET | `/rest/v1/vw_dim_cliente?select=*&id_cliente=eq.{id}` | Lookup de cliente |
| GET | `/rest/v1/vw_facturas_disponibles?id_cliente=eq.{id}&id_articulo=eq.{sku}&limit=50` | Facturas con saldo (LIFO) |
| GET | `/rest/v1/vw_nc_totales?serie_doc=eq.{serie}&nro_doc=eq.{nro}` | NC totales de una factura |
| GET | `/rest/v1/vw_nc_parciales?factura_ref_serie=eq.{serie}&factura_ref_nro=eq.{nro}` | NC parciales |
| GET | `/rest/v1/vw_comparativo_ventas?id_articulo=eq.{sku}&order=mes_ref.desc` | Variación interanual/mensual del SKU |
| GET | `/rest/v1/vw_comparativo_linea?id_linea=eq.{linea}&order=mes_ref.desc` | Variación de línea |
| GET | `/rest/v1/vw_historial_venta_cliente?id_cliente=eq.{id}&id_articulo=eq.{sku}` | Histórico de precio por cliente+SKU |
| GET | `/rest/v1/vw_historial_articulo?id_articulo=eq.{sku}&order=mes_ref.desc` | Histórico del artículo |
| GET | `/rest/v1/vw_radar_recompra?id_cliente=eq.{id}&order=dias_silencio.desc` | Radar de recompra |
| GET | `/rest/v1/mv_venta_linea_sku_mes?select=*&id_linea=eq.{linea}&order=mes_ref.desc` | Venta por línea+SKU+mes |

### Ejemplo: obtener facturas disponibles

```bash
curl "https://tqdmoytaucnfrpaklprc.supabase.co/rest/v1/vw_facturas_disponibles?select=*&id_cliente=eq.00068414&id_articulo=eq.02211&limit=50&order=fecha_orig.desc" \
  -H "apikey: {ANON_KEY}" \
  -H "Authorization: Bearer {ANON_KEY}"
```

### Ejemplo: historial de precios de un cliente+SKU

```bash
curl "https://tqdmoytaucnfrpaklprc.supabase.co/rest/v1/vw_historial_venta_cliente?select=*&id_cliente=eq.00068414&id_articulo=eq.02211&order=fecha_orig.desc&limit=20" \
  -H "apikey: {ANON_KEY}" \
  -H "Authorization: Bearer {ANON_KEY}"
```

### Auth

Todos los endpoints requieren headers:
```
apikey: {ANON_KEY}
Authorization: Bearer {ANON_KEY}
```

La clave anon está en `config.json` → `supabase.key` (o variables de entorno `SUPABASE_URL` / `SUPABASE_ANON_KEY`).

### Consumidores conocidos

- **g360-erp-nc-sustentor** — app Flet que consume SQLite local directamente (no usa Supabase)
- **g360-ventas-analisis** — consulta `vw_comparativo_ventas`, `vw_historial_venta_cliente` para dashboards comparativos
- **g360-ventas-radar** — consulta `vw_radar_recompra` para alertas de oportunidades
- Otros proyectos pueden consultar Supabase directamente por PostgREST o SQLite local

---

## CLI

Binarios en `dist/` (o `cargo run --bin <nombre>`):

```bash
upload.exe    <rango>            # reconciliación Supabase (mes por mes)
recapture.exe <desde> <hasta>    # re-captura un rango desde la intranet (pipeline completo)
reparse.exe                      # re-parsea los CSV de raw/ -> SQLite (sin intranet)
importxls.exe <YYYY-MM> <xls>    # importa un XLS mensual manual (reemplaza el mes)
query.exe                        # consulta la BD
query.exe                        # consulta la BD
api.exe                         # servidor HTTP read-only sobre SQLite (LAN)

### API read-only (LAN)

Servidor HTTP (axum) que expone datos de la BD local en modo solo lectura.
Clientes sustentor consultan por HTTP en vez de abrir SQLite directo.

```bash
# Desarrollo local (solo loopback)
cargo run --bin api

# Exponer en LAN (requiere G360_API_BIND=0.0.0.0)
G360_API_BIND=0.0.0.0 cargo run --bin api

# Variables opcionales (ver .env.example)
# G360_API_CORS_ORIGINS=http://localhost:3000  (vacío = deshabilitado)
```

Endpoints: GET /api/health, /api/ventas, /api/ventas/{id}, /api/documento/{folio},
/api/clientes/{id}/ventas, /api/analisis/comparativo, /api/analisis/historial/{sku}, /api/retornos/saldo.
Sin auth (red local confiable).

#### Auto-start con Task Scheduler (sin tray icon)

`api.exe` es un proceso de consola simple y estable: **sin ícono de bandeja, sin message loop, sin hilo separado**. Se inicia con `cargo run --bin api` o con el binario compilado y queda sirviendo hasta que se detiene (Ctrl+C o cierre de consola).

Para ejecutarlo de fondo en Windows sin tray icon, crear una tarea en el Programador de Tareas (Task Scheduler) que lance el binario directamente:

```powershell
# Ejecutar como administrador
$Action = New-ScheduledTaskAction -Execute "C:\...\target\release\api.exe"
$Trigger = New-ScheduledTaskTrigger -Daily -At "07:00" -RandomDelay 00:10:00
$Setting = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
Register-ScheduledTask -TaskName "G360 API" -Action $Action -Trigger $Trigger -Settings $Setting -Force
```

Variables de entorno recomendadas para la tarea (ver `.env.example`):
`G360_API_BIND=127.0.0.1`, `G360_API_PORT=8080`, `G360_DB_PATH` (ruta a `historial.db`; si no se define se usa el de `config.json`).

Al no haber tray icon ni ventana de UI, el proceso es estable y se detiene limpiamente al finalizar la tarea.

---

```

---

## Desarrollo

```bash
# 1. Frontend (OBLIGATORIO antes de tauri build: Tauri empaqueta frontend/dist)
cd frontend && npm run build && cd ..   # copia index.html -> dist/

# 2. Compilar binarios CLI
cargo build --release

# 3. Compilar la app Tauri (usa frontend/dist — no frontend/index.html directo)
cargo tauri build

# Modo desarrollo (sirve frontend/dist también)
cargo tauri dev

# Verificación completa (repo autosuficiente)
cargo check --all-targets && cargo test && node frontend/build.js --check
```

> ⚠️ Si editas `frontend/index.html` y no corres `npm run build`, el exe llevará
> el HTML viejo embebido (la macro `generate_context!` lee `dist/` al compilar).

### Estructura

```
src/
├── browser/captor.rs      # login + descarga XLS (headless Chrome)
├── processor/             # xls→csv, parsing, derivación, upload
├── db/                    # schema, writer, consultas, cartucho (zip/rotación)
├── alerts.rs              # alertas estructuradas (Critical/Warning/Info)
├── capture.rs             # pipeline principal + lock RAII + retry
├── config.rs              # .env, config.enc (DPAPI), allowlist
└── bin/                   # 13 bins CLI (upload, capture_daily, reparse...)
src-tauri/src/main.rs      # ~60 comandos Tauri (invoke_handler)
frontend/
├── index.html             # interfaz (fuente)
├── build.js               # copia index.html -> dist/ (npm run build)
└── dist/                  # lo que Tauri empaqueta (frontendDist)
supabase/
├── migrations/            # 17 migraciones (aplicar en orden)
└── ACTIVATE_pg_cron_vacuum.sql  # VACUUM semanal (pegar 1 vez en Dashboard)
docs/
├── CONTRATO.md            # contrato para apps consumidoras (v4)
└── LINEAMIENTOS.md        # decisiones de diseño internas
```

---

## Rendimiento local (SQLite)

El local es la fuente de verdad y está optimizado para BD de ~2.8M filas:

| Medida | Detalle |
|--------|---------|
| **PRAGMAs** | `synchronous=NORMAL`, `temp_store=MEMORY`, `cache_size=64MB`, `mmap_size=256MB`, `wal_autocheckpoint`, `journal_size_limit` |
| **Índices depurados** | se eliminaron 5 redundantes (`idx_venta_linea_exact`==`idx_venta_linea`, `idx_retorno_ref`==`idx_venta_fact_ref`, prefijos `idx_venta_doc_cliente`/`idx_venta_fecha`, y `idx_venta_linea_sufijo` de formato viejo). Quedan 16 → menos escritura por INSERT |
| **Insert en bloque** | `insert_ventas` usa multi-row (`QueryBuilder`, chunks de 400) en vez de 1 statement por fila |
| **`stats_por_mes`** | agregado mensual precomputado (mismo filtro de líneas del uploader); el dashboard lo lee en vez de un `GROUP BY` en vivo |
| **`analyze_db`** | `ANALYZE` + `PRAGMA optimize` tras cada captura para que el planner elija buenos planes |
| **Dims** | las tablas `dim_*`/`fact_venta_mes` son cache: se reconstruyen bajo demanda (export) y los consumidores online usan las vistas `vw_dim_*` (siempre vivas) |
| **Descarga** | `build_pending` omite meses ya completos en `raw/` y la captura usa N workers en paralelo |

Resultado medido en la BD real (2.8M filas): **2.64 GB → 2.42 GB** tras dropear índices redundantes + `VACUUM` (−225 MB), y estadísticas del planner al día.

> `VACUUM` es **local** (barato y seguro en SQLite); es distinto de `VACUUM FULL` en Supabase, que NO se debe usar por el Disk IO Budget.

---

## Protecciones

| Capa | Qué hace | Qué previene |
|------|----------|--------------|
| **Lock exclusivo** | handle `share_mode=0` durante captura | Capturas simultáneas |
| **RAII guard** | `LockGuard` libera el lock al salir de scope | Lock huérfano |
| **Abort flag** | `AtomicBool` detiene el loop | Captura infinita |
| **Dedup por línea** | elimina duplicados por `(folio_unico, id_articulo)` | Registros repetidos (preserva facturas multi-línea) |
| **Dedup client-side upload** | filtro por `(folio_unico, id_articulo)` en cada batch | Duplicados en Supabase |
| **WAL mode** | lectura/escritura concurrente | Bloques de UI |
| **Smart retry** | 3 intentos + split 2/4/10 partes + día-a-día | Descargas fallidas |
| **Batch upload** | 500 registros por request | OOM / límite de Supabase |
| **parse_f64 contexto** | `is_quantity` distingue cantidades de montos | Corrupción de montos |
| **Filtro retención en SELECT** | `WHERE mes_ref >= cutoff` antes de subir | Exceso de cuota Supabase |
| **Validación pre-upload** | bloquea sync con duplicados/nulos/negativos | Subir data corrupta |
| **Verificación post-upload** | compara conteo enviado vs recibido; marker solo avanza si coincide | Syncs incrementales rotos |
| **Pool SQLite 32 conexiones** | `max_connections(32)` con `idle_timeout(60s)` | Pool agotado en syncs grandes |
| **Reconciliación por mes** | solo meses con checksum local != remoto (`sync_months`) | Purga de ventana completa / agotar Disk IO Budget |
| **Circuit breaker** | corta tras 3 meses fallidos consecutivos y reanuda después | Martillar Supabase throttled / abortar todo |
| **Chequeo local-first** | `sync_smart` decide con SQLite, sin full-scan remoto | Gastar I/O remoto en cada apertura |
| **Modo solo-local** | `supabase_enabled=false` desactiva todo contacto con Supabase | Dependencia forzada de Supabase |
| **VACUUM FULL post-sync** | ejecutar `VACUUM ANALYZE public.ventas;` (no FULL) | Bloat de dead tuples en Supabase |

---

## Ecosistema G360

Este proyecto forma parte del ecosistema **G360** para apoyo CRM y gestión de datos en CIPSA.

### Herramientas relacionadas

- **[g360-cli](https://github.com/carloscus/g360-cli)** — CLI para inicializar proyectos G360
- **[g360-master-data](https://github.com/carloscus/g360-master-data)** — Catálogo maestro de productos
- **[g360-stock-api](https://github.com/carloscus/g360-stock-api)** — Backend de datos de stock
- **[g360-stock-reporter-lit](https://github.com/carloscus/g360-stock-reporter-lit)** — Frontend PWA de stock
- **[g360-erp-nc-sustentor](https://github.com/carloscus/g360_NC_sustentor)** — App de sustento de Notas de Crédito (consume SQLite local)

```mermaid
flowchart LR
    DB["g360-ventas-db<br/>(SQLite local)"]
    NC["g360-erp-nc-sustentor<br/>(Python/Flet)"]
    NC -->|lectura directa| DB
```

---

## Licencia

Proyecto interno del ecosistema **G360 - CIPSA**.

---

**Marca**: G360 · Microherramientas para apoyo CRM y datos en CIPSA  
**Isotipo**: 3 puntos verticales paralelos (gris-verde-gris) + chevron `>`  
**Signature**: G360 by ccusi  
**Powered by**: [g360-signature](https://github.com/carloscus/g360-signature)

---

## Contrato de datos

La documentación de contrato para apps consumidoras (cartucho offline y
Supabase online) vive en **[`docs/CONTRATO.md`](docs/CONTRATO.md)**. Cubre:

- Versionado (`CONTRACTO_VERSION = 4`) y reglas de compatibilidad
- Estructura del manifest del cartucho + verificación con SHA256
- Esquema de la tabla `ventas` (53 columnas, ★ = esencial para Supabase)
- Reglas de normalización de IDs (`id_cliente` zfill8, `id_linea`/`id_vendedor` quitan `01`)
- Clasificación de `tipo_operacion` (NCR/NDB/BDI/F01)
- Endpoints Supabase (PostgREST + vistas)
- Checklist de integración para app nueva

## Cambios recientes (nov-2026)

- **Config encriptada (DPAPI)**: credenciales en `config.enc` (Windows DPAPI,
  solo esa PC/usuario). Migración automática desde `config.json` plano → `.enc`
  + `.bak`. Wizard de primer inicio en PC nueva.
- **Allowlist en cartucho**: `manifest.json` incluye `allowed_lines` y
  `retention_days` para que el consumidor sepa el filtro aplicado.
- **Buffer -1 día**: `sync_smart` captura desde (última fecha − 1 día) para no
  perder documentos posteados con retraso en el ERP.
- **UI minimalista**: 3 tarjetas de estado (Principal/Supabase/Cartucho),
  inicio rápido diario, 3 módulos (Reportes XLSX, Config, Cartucho/Backup).
- **Reporte XLSX**: `export_monitor_xlsx` genera consolidado por mes (2 hojas:
  resumen mensual + totales) para análisis y auditoría.
- **NDB → `ajuste_valor`**: notas de débito clasificadas igual que NCR sin
  cantidad negativa (corrige vistas Supabase que no las reconocían).
- **`normalize_query_id`**: normaliza IDs de entrada del usuario para que
  búsquedas como `10214` encuentren `00010214` en la BD.
- **Captura completa 2010-2026**: 203 meses, 2.8M filas, retry automático
  ante `database is locked` (backoff 2s/4s/8s).
- **Alertas estructuradas**: `AlertCollector` con severidad (Critical/
  Warning/Info), acción sugerida y reporte JSON al final de cada corrida.

- **Menos I/O en Supabase**: el chequeo mensual del resync ya no usa `count=exact`
  (un full-count por mes); la cobertura del dashboard se cachea 5 min por sesión
  (`refreshSupabaseCoverage`, con refresco forzado tras reconciliar/sync); el
  borrado de retención subió a batches de 2000 con `order=id`.
- **Fechas en UI**: display en `dd/mm/aaaa` (`fmtFecha()` en `index.html`); el
  proceso sigue en ISO (`fecha_orig` rechaza el archivo si hay fechas inválidas).
- **Refactor de limpieza (5 pasos, `d34a207`…`7f16491`)**: `main.rs` →
  `commands/`×8 (**2475 → ~215** líneas), `uploader.rs` → fachada + 4 módulos
  (**1773 → 87**), ruta secuencial de captura delega en `process_month`
  (−358 líneas) y **36 comandos sin UI eliminados** (62 → 26). Cableados
  `abort_capture` (botón ⏹) y `save_service_role_key` (el campo de Config
  existía pero nunca guardaba). Detalle en
  [`docs/REFACTOR_PLAN.md`](docs/REFACTOR_PLAN.md).
