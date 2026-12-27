use gentle_core::notebook::{Error, Kind, MAX_BYTES, parse};

#[test]
fn older_v4_cells_keep_order_and_exact_source_without_ids() {
    let cells = parse(
        r#"{"nbformat":4,"nbformat_minor":1,"cells":[
            {"cell_type":"markdown","source":"![local](file:///image)"},
            {"cell_type":"code","source":["  x"," = 1\n","\n"],"execution_count":0,
             "outputs":[{"data":{"text/html":"<script>"}}]},
            {"cell_type":"raw","source":[]}
        ]}"#,
    )
    .unwrap();
    assert_eq!(cells.len(), 3);
    assert_eq!(cells[0].kind, Kind::Markdown);
    assert_eq!(cells[0].source, "![local](file:///image)");
    assert_eq!(cells[1].kind, Kind::Code);
    assert_eq!(cells[1].source, "  x = 1\n\n");
    assert_eq!(cells[1].execution_count, Some(0));
    assert!(cells[1].has_outputs());
    assert_eq!(cells[2].kind, Kind::Raw);
    assert_eq!(cells[2].source, "");
}

#[test]
fn distinguishes_empty_notebooks_from_invalid_or_unsupported_input() {
    assert!(parse(r#"{"nbformat":4,"cells":[]}"#).unwrap().is_empty());
    for input in [
        "{",
        r#"{"nbformat":3,"cells":[]}"#,
        r#"{"nbformat":4,"cells":[{"cell_type":"unknown","source":""}]}"#,
        r#"{"nbformat":4,"cells":[{"cell_type":"code","source":["x",1]}]}"#,
    ] {
        assert_eq!(parse(input).unwrap_err(), Error::Invalid);
    }
}

#[test]
fn bounds_buffer_size_cell_count_and_layout_even_for_small_files() {
    let empty = r#"{"nbformat":4,"cells":[]}"#;
    let full = empty.to_owned() + &" ".repeat(MAX_BYTES - empty.len());
    assert!(parse(&full).is_ok());
    assert_eq!(parse(&(full + " ")).unwrap_err(), Error::TooLarge);

    let cell = r#"{"cell_type":"raw","source":""}"#;
    let many = vec![cell; 501].join(",");
    let tall = cell.replace("\"\"", &format!("\"{}\"", "\\n".repeat(10_000)));
    let wide = cell.replace("\"\"", &format!("\"{}\"", "a".repeat(131_073)));
    for contents in [many, tall, wide] {
        let input = format!(r#"{{"nbformat":4,"cells":[{contents}]}}"#);
        assert_eq!(parse(&input).unwrap_err(), Error::TooLarge);
    }
}
