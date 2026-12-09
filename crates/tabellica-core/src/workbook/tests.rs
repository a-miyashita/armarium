use super::*;

const SAMPLE: &str = "\
-- tabellica workbook 1
-- @param month_start date = 2026-11-01
-- @param month       text = 2026-11

-- Orders of the month
-- @cell pg-prod -> orders_2026 limit=500
SELECT id
FROM orders  -- all
WHERE ordered_at >= :month_start;

-- @cell local -> report

  SELECT count(*) AS n
FROM orders_2026;

-- The file for the boss
-- @output report -> out/report_{:month}.xlsx
";

fn remote(connection: &str, target: &str, limit: Option<u64>) -> CellSpec {
    CellSpec::Remote {
        connection: connection.into(),
        target: target.into(),
        limit,
    }
}

fn local(target: &str) -> CellSpec {
    CellSpec::Local {
        target: target.into(),
    }
}

fn param(name: &str, param_type: ParamType, value: &str) -> ParamValue {
    ParamValue {
        name: name.into(),
        param_type,
        value: value.into(),
    }
}

fn parse(text: &str) -> Document {
    let d = Document::parse(text);
    assert_eq!(d.problems, [], "{text}");
    d
}

fn messages(text: &str) -> Vec<(u32, String)> {
    let d = Document::parse(text);
    d.problems
        .into_iter()
        .map(|p| (p.line, p.message))
        .collect()
}

#[test]
fn reads_the_header_of_armarium_and_keeps_it() {
    let old = SAMPLE.replacen("-- tabellica workbook 1", "-- armarium workbook 1", 1);
    let doc = parse(&old);
    assert!(doc.problems.is_empty(), "{:?}", doc.problems);
    assert_eq!(doc.cells.len(), parse(SAMPLE).cells.len());
    assert!(doc.text().starts_with("-- armarium workbook 1\n"));
}

#[test]
fn knows_both_workbook_extensions() {
    assert!(is_extension("tabsql"));
    assert!(is_extension("armsql"));
    assert!(!is_extension("sql"));
}

#[test]
fn parses_the_sample() {
    let d = parse(SAMPLE);
    assert_eq!(
        d.values(),
        [
            param("month_start", ParamType::Date, "2026-11-01"),
            param("month", ParamType::Text, "2026-11")
        ]
    );
    assert_eq!(d.cells.len(), 3);
    assert_eq!(d.cells[0].spec, remote("pg-prod", "orders_2026", Some(500)));
    assert_eq!(
        d.sql(0),
        "SELECT id\nFROM orders  -- all\nWHERE ordered_at >= :month_start;"
    );
    assert_eq!(d.cells[1].spec, local("report"));
    assert_eq!(d.sql(1), "  SELECT count(*) AS n\nFROM orders_2026;");
    assert_eq!(
        d.cells[2].spec,
        CellSpec::Output {
            name: "report".into(),
            path: "out/report_{:month}.xlsx".into()
        }
    );
    assert_eq!(d.cells[2].line, 17);
}

#[test]
fn writing_the_same_values_changes_nothing() {
    for text in [
        SAMPLE.to_string(),
        SAMPLE.replace('\n', "\r\n"),
        format!("\u{feff}{SAMPLE}"),
        SAMPLE.trim_end().to_string(),
    ] {
        let d = parse(&text);
        assert_eq!(d.text(), text);
        for i in 0..d.cells.len() {
            assert_eq!(d.set_spec(i, &d.cells[i].spec).unwrap().text(), text);
            if i < 2 {
                assert_eq!(d.set_sql(i, &d.sql(i)).unwrap().text(), text);
            }
        }
        assert_eq!(
            d.set_value("month", "2026-11").unwrap().text(),
            text,
            "only the value changes"
        );
        let same: Vec<ParamEdit> = d
            .values()
            .into_iter()
            .map(|p| ParamEdit {
                old_name: Some(p.name.clone()),
                param: p,
            })
            .collect();
        assert_eq!(d.set_params(&same).unwrap().text(), text);
        let lf = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
        assert_eq!(d.set_text(&lf).text(), text);
    }
}

#[test]
fn changes_only_one_part() {
    let d = parse(SAMPLE);
    let d2 = d.set_sql(0, "\n\nSELECT 1\n-- end\n\n").unwrap();
    assert_eq!(d2.sql(0), "SELECT 1\n-- end");
    assert!(d2.text().contains(
        "-- Orders of the month\n-- @cell pg-prod -> orders_2026 limit=500\nSELECT 1\n-- end\n\n-- @cell local"
    ));
    assert_eq!(d2.sql(1), d.sql(1));

    let d3 = d.set_spec(0, &remote("pg2", "my orders", None)).unwrap();
    assert!(d3
        .text()
        .contains("-- Orders of the month\n-- @cell pg2 -> my orders\nSELECT id"));
    assert_eq!(d3.cells[0].spec, remote("pg2", "my orders", None));

    let d4 = d.set_value("month", "2026-12").unwrap();
    assert!(d4.text().contains("-- @param month       text = 2026-12\n"));
    let crlf = parse(&SAMPLE.replace('\n', "\r\n"));
    let crlf = crlf.set_sql(0, "SELECT 1\nFROM t").unwrap();
    assert!(crlf
        .text()
        .contains("limit=500\r\nSELECT 1\r\nFROM t\r\n\r\n-- @cell"));
    assert_eq!(crlf.sql(0), "SELECT 1\nFROM t");
}

#[test]
fn builds_a_workbook_from_nothing() {
    let mut d = parse(&new_text());
    d = d
        .set_params(&[ParamEdit {
            old_name: None,
            param: param("m", ParamType::Text, ""),
        }])
        .unwrap();
    d = d.insert_cell(0, &local("b"), "").unwrap();
    d = d
        .insert_cell(0, &remote("pg", "a", None), "SELECT 1")
        .unwrap();
    d = d.set_sql(1, "SELECT * FROM a\n").unwrap();
    let out = CellSpec::Output {
        name: "b".into(),
        path: r"D:\x\b.csv".into(),
    };
    d = d.insert_cell(9, &out, "").unwrap();
    assert_eq!(d.problems, []);
    assert_eq!(
        d.text(),
        "-- tabellica workbook 1\n-- @param m text =\n\n-- @cell pg -> a\nSELECT 1\n\n\
         -- @cell local -> b\nSELECT * FROM a\n\n-- @output b -> D:\\x\\b.csv\n"
    );
    // Typing in an empty cell that is not the last one.
    let d = d.insert_cell(1, &local("c"), "").unwrap();
    let d = d.set_sql(1, "SELECT 2 -- x").unwrap();
    assert_eq!((d.sql(1).as_str(), d.cells.len()), ("SELECT 2 -- x", 4));
    let d = d.set_sql(1, "-- only a comment").unwrap();
    assert_eq!(d.sql(1), "-- only a comment");
    let d = d.set_sql(1, "").unwrap();
    assert_eq!(
        (d.sql(1).as_str(), d.sql(2).as_str()),
        ("", "SELECT * FROM a")
    );
}

#[test]
fn moves_and_removes_cells_with_their_comments() {
    let d = parse(SAMPLE);
    let names = |d: &Document| -> Vec<String> {
        d.cells
            .iter()
            .map(|c| match &c.spec {
                CellSpec::Remote { target, .. } | CellSpec::Local { target } => target.clone(),
                CellSpec::Output { path, .. } => path.clone(),
                CellSpec::Invalid { text } => text.clone(),
            })
            .collect()
    };
    let m = d.move_cell(0, 2);
    assert_eq!(m.problems, []);
    assert_eq!(
        names(&m),
        ["report", "out/report_{:month}.xlsx", "orders_2026"]
    );
    assert_eq!(m.sql(2), d.sql(0));
    assert!(m.text().ends_with(
        "-- Orders of the month\n-- @cell pg-prod -> orders_2026 limit=500\nSELECT id\nFROM orders  -- all\nWHERE ordered_at >= :month_start;\n"
    ));
    assert_eq!(m.move_cell(2, 0).text(), SAMPLE);

    let r = d.remove_cell(1);
    assert_eq!(names(&r), ["orders_2026", "out/report_{:month}.xlsx"]);
    assert!(r.text().contains("-- The file for the boss"));
    let r = d.remove_cell(2);
    assert!(!r.text().contains("-- The file for the boss"));
    assert_eq!(r.sql(1), d.sql(1));
}

#[test]
fn edits_the_parameter_list() {
    let d = parse(SAMPLE);
    let d = d
        .set_params(&[
            ParamEdit {
                old_name: Some("month".into()),
                param: param("label", ParamType::Text, "a = b"),
            },
            ParamEdit {
                old_name: None,
                param: param("n", ParamType::Integer, "5"),
            },
        ])
        .unwrap();
    assert!(d.text().starts_with(
        "-- tabellica workbook 1\n-- @param label text = a = b\n-- @param n integer = 5\n\n-- Orders"
    ));
    assert_eq!(d.values()[0].value, "a = b");
    let twice = ParamEdit {
        old_name: None,
        param: param("n", ParamType::Text, ""),
    };
    assert!(d.set_params(&[twice.clone(), twice]).is_err());
    let bad = ParamEdit {
        old_name: None,
        param: param("a b", ParamType::Text, ""),
    };
    assert!(d.set_params(&[bad]).is_err());
    assert!(d.set_value("n", "1\n-- @cell x -> y").is_err());
}

#[test]
fn reports_problems_with_their_lines() {
    assert_eq!(messages("SELECT 1\n")[0].0, 1);
    assert!(messages("-- tabellica workbook 2\n")[0].1.contains("'2'"));
    let m = messages(
        "-- tabellica workbook 1\nSELECT 0;\n-- @param a date\n-- @param b text = 1\n-- @param b text = 2\n\
         -- @cell x\nSELECT 1;\n-- @cell local -> r limit=5\n-- @output r -> r.txt\nSELECT 2;\n",
    );
    let lines: Vec<u32> = m.iter().map(|x| x.0).collect();
    assert_eq!(lines, [2, 3, 5, 6, 8, 9, 10], "{m:?}");
    // Another comment with `@` is only a comment.
    let d =
        parse("-- tabellica workbook 1\n-- @author me\n-- @cell local -> a\n-- @todo x\nSELECT 1");
    assert_eq!(d.sql(0), "-- @todo x\nSELECT 1");
}

#[test]
fn names_cannot_change_the_structure() {
    let d = parse(SAMPLE);
    for spec in [
        local("a\n-- @cell local -> b"),
        remote("pg", "a limit=5", None),
        remote("local", "a", None),
        remote("p g", "a", None),
        remote("pg", "", None),
        CellSpec::Output {
            name: "a -> b".into(),
            path: "c.csv".into(),
        },
    ] {
        assert!(d.set_spec(0, &spec).is_err(), "{spec:?}");
    }
}
