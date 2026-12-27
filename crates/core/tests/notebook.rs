use gentle_core::notebook::{Cell, Error, Kind, MAX_BYTES, OutputKind, parse};

fn with_outputs(records: &str, count: usize) -> Vec<Cell> {
    let cell = format!(r#"{{"cell_type":"code","source":"x","outputs":[{records}]}}"#);
    let cells = vec![cell; count].join(",");
    parse(&format!(r#"{{"nbformat":4,"cells":[{cells}]}}"#)).unwrap()
}

#[test]
fn saved_records_keep_order_and_only_plain_text() {
    use OutputKind::*;
    let cells = with_outputs(
        r#"{"output_type":"stream","name":"stdout","text":["tool","()\n","\n"]},
           {"output_type":"stream","name":"stderr","text":"warning"},
           {"output_type":"error","ename":"Error","evalue":"bad","traceback":["\u001b[31mline\u001b[0m","Error: bad"]},
           {"output_type":"error","ename":"Oops","evalue":"failed","traceback":[]},
           {"output_type":"display_data","data":{"text/html":"<script>","text/plain":["a","b"]}},
           {"output_type":"execute_result","data":{"text/plain":"42","image/png":"not base64"}},
           {"output_type":"display_data","data":{"image/png":"only"}},
           {"output_type":"future","text":"ignored"}"#,
        1,
    );
    let records: Vec<_> = cells[0]
        .outputs
        .iter()
        .map(|o| (o.kind, o.text.as_str(), o.rich))
        .collect();
    assert_eq!(
        records,
        [
            (Stdout, "tool()\n\n", false),
            (Stderr, "warning", false),
            (Failure, "line\nError: bad", false),
            (Failure, "Oops: failed", false),
            (Plain, "ab", true),
            (Plain, "42", true),
            (Unsupported, "", true),
            (Unsupported, "", false),
        ]
    );
}

#[test]
fn unknown_payloads_do_not_hide_the_input_or_later_streams() {
    let cells = with_outputs(
        r#"{"output_type":"future","data":[1,2]},
           {"output_type":"future","data":"opaque"},
           {"data":null,"text":{},"output_type":"future"},
           {"output_type":"stream","name":"stdout","text":"still here"}"#,
        1,
    );
    assert_eq!(cells[0].source, "x");
    for output in &cells[0].outputs[..3] {
        assert_eq!(output.kind, OutputKind::Unsupported);
    }
    assert_eq!(cells[0].outputs[3].text, "still here");
}

#[test]
fn omitted_record_is_not_decoded() {
    let first = [r#"{"output_type":"stream","name":"stdout","text":"ok"}"#; 50].join(",");
    let cells = with_outputs(
        &format!(r#"{first},{{"output_type":"future","data":null}}"#),
        1,
    );
    assert_eq!(cells[0].outputs.len(), 50);
    assert!(cells[0].omitted);
}

#[test]
fn stale_outputs_on_non_code_cells_do_not_hide_code_results() {
    let stale = r#"{"output_type":"stream","name":"stdout","text":"old"}"#;
    let records = [stale; 50].join(",");
    let edited = ["markdown", "raw", "markdown", "raw"]
        .map(|kind| format!(r#"{{"cell_type":"{kind}","source":"edited","outputs":[{records}]}}"#))
        .join(",");
    let cells = parse(&format!(
        r#"{{"nbformat":4,"cells":[{edited},{{"cell_type":"code","source":"x",
        "outputs":[{{"output_type":"stream","name":"stdout","text":"VISIBLE!"}}]}}]}}"#
    ))
    .unwrap();
    assert!(cells[..4].iter().all(|cell| !cell.has_outputs()));
    assert_eq!(cells[4].outputs[0].text, "VISIBLE!");
    assert!(!cells[4].omitted);
}

#[test]
fn utf8_cuts_leave_the_remaining_bytes_for_later_results() {
    let wide = format!(
        r#"{{"output_type":"stream","name":"stdout","text":"{}"}}"#,
        "€".repeat(6000)
    );
    let records = [wide.as_str(); 8].join(",");
    let cells = with_outputs(
        &format!(r#"{records},{{"output_type":"stream","name":"stdout","text":"VISIBLE!"}}"#),
        1,
    );
    let cell = &cells[0];
    assert_eq!(cell.outputs.len(), 9);
    assert!(
        cell.outputs[..8]
            .iter()
            .all(|o| o.truncated && o.text.len() == 16_383)
    );
    assert_eq!(cell.outputs[8].text, "VISIBLE!");
    assert!(!cell.outputs[8].truncated && !cell.omitted);
}

#[test]
fn control_only_traceback_uses_the_cleaned_exception_message() {
    let cells = with_outputs(
        r#"{"output_type":"error","ename":"ValueError","evalue":"\u001b[31mmissing policy\u001b[0m","traceback":["\u001b[0m","\t"]}"#,
        1,
    );
    let error = &cells[0].outputs[0];
    assert_eq!(error.kind, OutputKind::Failure);
    assert_eq!(error.text, "ValueError: missing policy");
}

#[test]
fn bounds_saved_results_across_cells_without_losing_source() {
    let stream = r#"{"output_type":"stream","name":"stdout","text":""}"#;
    let cells = with_outputs(&[stream; 51].join(","), 5);
    assert_eq!(cells[0].outputs.len(), 50);
    assert!(cells.iter().all(|c| c.omitted && c.has_outputs()));
    assert!(cells[4].outputs.is_empty());
    assert_eq!(cells[4].source, "x");

    let wide = stream.replace("\"\"", &format!("\"{}\"", "€".repeat(6000)));
    let cells = with_outputs(&wide, 10);
    assert_eq!(cells[0].outputs[0].text, "€".repeat(5461));
    assert!(cells[0].outputs[0].truncated);
    assert!(cells[9].omitted);
    assert!(cells[9].outputs.is_empty());
    let tall = stream.replace("\"\"", &format!("\"{}\"", "\\n".repeat(500)));
    let cells = with_outputs(&tall, 11);
    assert_eq!(cells[0].outputs[0].text, "\n".repeat(499));
    assert!(cells[0].outputs[0].truncated);
    assert!(cells[10].omitted);
}

#[test]
fn skips_large_rich_data_and_empty_records_beyond_the_cell_limit() {
    let data = "0,".repeat(500_000);
    let tail = ",{}".repeat(100_000);
    let records = format!(
        r#"{{"output_type":"display_data","data":{{"application/json":[{data}1e999],"text/plain":"ok"}}}}{tail}"#
    );
    let cells = with_outputs(&records, 1);
    assert_eq!(cells[0].outputs[0].text, "ok");
    assert!(cells[0].outputs[0].rich);
    assert_eq!(cells[0].outputs.len(), 50);
    assert!(cells[0].omitted);
}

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
