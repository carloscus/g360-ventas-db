// Test de integracion: redondeo canon en el parser (Q-014b).
// Patrón de tests/calamine_test.rs: temp_dir + CSV determinista +
// parse_export_csv(&path). Limpia el archivo temporal al final.
// Vectores golden: projects/CONTRATO.md §Redondeo.

use std::env::temp_dir;
use std::fs;

#[test]
fn parser_redondea_soles_dolares_precio_unitario() {
    let tmp = temp_dir().join("test_redondeo_parser_g360");
    fs::create_dir_all(&tmp).unwrap();
    let csv = tmp.join("ventas_redondeo.csv");

    // Fecha valida NO futura (01/01/2026). Headers requeridos por el parser:
    // ID_ARTICULO, ID_CLIENTE, FECHA_ORIG, TPO_DOC, SERIE_DOC, NRO_DOC.
    // Columnas usadas por el redondeo: CANTIDAD, SOLES, DOLARES.
    fs::write(
        &csv,
        concat!(
            "ANHO,MES,ID_CLIENTE,DOC_CLIENTE,NOM_CLIENTE,ID_LINEA,NOM_LINEA,ID_ARTICULO,NOM_ARTICULO,",
            "TPO_DOC,SERIE_DOC,NRO_DOC,REFERENCIA,FECHA_ORIG,MONEDA,CANTIDAD,CANTIDAD FAE,SOLES,DOLARES\n",
            // soles 1.005 -> 1.01 (ROUND_HALF_UP away from zero), precio = 1.01/2000 = 0.000505 -> 0.00051 (5 dec)
            "2026,01,00012345,12345678901,CLIENTE UNO,0101,LINEA A,SKU1,ARTICULO UNO,F01,201,100,,01/01/2026,Soles,2000,2000,1.005,1.005\n",
        ),
    )
    .unwrap();

    let (ventas, _stats) =
        g360_db_ventas::processor::parser::parse_export_csv(&csv).expect("parse debe completarse");

    assert_eq!(ventas.len(), 1, "debe parsearse 1 fila");
    let v = &ventas[0];

    assert_eq!(v.soles, 1.01, "soles redondeado HALF_UP: 1.005 -> 1.01");
    assert_eq!(v.dolares, 1.01, "dolares redondeado HALF_UP: 1.005 -> 1.01");
    assert_eq!(
        v.precio_unitario, 0.00051,
        "precio_unitario = 1.01 / 2000 = 0.000505 -> 0.00051 (5 dec)"
    );

    // Limpieza del archivo temporal al final.
    let _ = fs::remove_file(&csv);
    let _ = fs::remove_dir(&tmp);
}
