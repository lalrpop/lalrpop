use super::*;

use std::io::Write;
use tempfile::NamedTempFile;

#[test]
fn test_features_to_string() {
    assert_eq!(
        "// features: bar,foo".to_string(),
        features_to_string(&Some(BTreeSet::from([
            "foo".to_string(),
            "bar".to_string()
        ])))
    );
    assert_eq!("// features: ".to_string(), features_to_string(&None));
}

#[test]
fn test_needs_rebuild() {
    let mut lalrpop_file = NamedTempFile::new().unwrap();

    writeln!(lalrpop_file, "Some grammar file").unwrap();

    let mut rs_file = NamedTempFile::new().unwrap();

    writeln!(rs_file, "{}", LALRPOP_VERSION_HEADER).unwrap();
    writeln!(rs_file, "deadbeef").unwrap();
    writeln!(rs_file, "// features: ").unwrap();
    writeln!(rs_file, "{}", options_to_string(&Session::new())).unwrap();

    assert!(
        needs_rebuild(
            lalrpop_file.path(),
            rs_file.path(),
            &None,
            &options_to_string(&Session::new())
        )
        .unwrap()
    );

    let mut rs_file2 = NamedTempFile::new().unwrap();

    writeln!(rs_file2, "{}", LALRPOP_VERSION_HEADER).unwrap();
    writeln!(rs_file2, "{}", hash_file(lalrpop_file.path()).unwrap()).unwrap();
    writeln!(rs_file2, "// features: ").unwrap();
    writeln!(rs_file2, "{}", options_to_string(&Session::new())).unwrap();

    let feats = Some(BTreeSet::from([
        "ghi".to_string(),
        "def".to_string(),
        "abc".to_string(),
    ]));
    let feats2 = Some(BTreeSet::from([
        "ghi".to_string(),
        "def".to_string(),
        "abc".to_string(),
        "xyz".to_string(),
    ]));

    assert!(
        !needs_rebuild(
            lalrpop_file.path(),
            rs_file2.path(),
            &None,
            &options_to_string(&Session::new())
        )
        .unwrap()
    );
    assert!(
        needs_rebuild(
            lalrpop_file.path(),
            rs_file2.path(),
            &feats,
            &options_to_string(&Session::new())
        )
        .unwrap()
    );

    let mut rs_file3 = NamedTempFile::new().unwrap();

    writeln!(rs_file3, "{}", LALRPOP_VERSION_HEADER).unwrap();
    writeln!(rs_file3, "{}", hash_file(lalrpop_file.path()).unwrap()).unwrap();
    writeln!(rs_file3, "// features: abc,def,ghi").unwrap();
    writeln!(rs_file3, "{}", options_to_string(&Session::new())).unwrap();

    assert!(
        !needs_rebuild(
            lalrpop_file.path(),
            rs_file3.path(),
            &feats,
            &options_to_string(&Session::new())
        )
        .unwrap()
    );
    assert!(
        needs_rebuild(
            lalrpop_file.path(),
            rs_file3.path(),
            &None,
            &options_to_string(&Session::new())
        )
        .unwrap()
    );
    assert!(
        needs_rebuild(
            lalrpop_file.path(),
            rs_file3.path(),
            &feats2,
            &options_to_string(&Session::new())
        )
        .unwrap()
    );
}

#[test]
fn test_codegen_options_change_triggers_rebuild() {
    // Changing a codegen-affecting Configuration option (here emit_comments)
    // must regenerate the .rs file, just like changing the feature set does
    // (#1139). Otherwise build.rs edits silently keep stale generated code.
    fn write_grammar_and_sentinel_rs() -> (NamedTempFile, NamedTempFile, NamedTempFile) {
        let mut grammar_file = NamedTempFile::new().unwrap();
        writeln!(grammar_file, "grammar;").unwrap();
        writeln!(grammar_file, "pub Foo: () = {{ \"b\" => () }};").unwrap();

        let mut rs_file = NamedTempFile::new().unwrap();
        writeln!(rs_file, "{}", LALRPOP_VERSION_HEADER).unwrap();
        writeln!(rs_file, "{}", hash_file(grammar_file.path()).unwrap()).unwrap();
        writeln!(rs_file, "// features: ").unwrap();
        writeln!(rs_file, "{}", options_to_string(&Session::new())).unwrap();
        writeln!(
            rs_file,
            "// options: emit_comments=false,emit_whitespace=true,emit_report=false,macro_recursion_limit=200,unit_test=false"
        )
        .unwrap();
        writeln!(rs_file, "// sentinel: stale generated code").unwrap();

        let report_file = NamedTempFile::new().unwrap();
        (grammar_file, rs_file, report_file)
    }

    // Same options as the header: no rebuild, sentinel stays.
    let (grammar_file, rs_file, report_file) = write_grammar_and_sentinel_rs();
    process_file_into(
        Rc::new(Session::new()),
        grammar_file.path(),
        rs_file.path(),
        report_file.path(),
    )
    .unwrap();
    let contents = std::fs::read_to_string(rs_file.path()).unwrap();
    assert!(
        contents.contains("sentinel"),
        "unchanged options should not rebuild: {contents}"
    );

    // emit_comments flipped on: must rebuild and drop the sentinel.
    let (grammar_file, rs_file, report_file) = write_grammar_and_sentinel_rs();
    let mut session = Session::new();
    session.emit_comments = true;
    process_file_into(
        Rc::new(session),
        grammar_file.path(),
        rs_file.path(),
        report_file.path(),
    )
    .unwrap();
    let contents = std::fs::read_to_string(rs_file.path()).unwrap();
    assert!(
        !contents.contains("sentinel"),
        "changing emit_comments should rebuild: {contents}"
    );
    assert!(
        contents.contains("FooParser"),
        "regenerated parser: {contents}"
    );

    // emit_whitespace flipped off: must rebuild too.
    let (grammar_file, rs_file, report_file) = write_grammar_and_sentinel_rs();
    let mut session = Session::new();
    session.emit_whitespace = false;
    process_file_into(
        Rc::new(session),
        grammar_file.path(),
        rs_file.path(),
        report_file.path(),
    )
    .unwrap();
    let contents = std::fs::read_to_string(rs_file.path()).unwrap();
    assert!(
        !contents.contains("sentinel"),
        "changing emit_whitespace should rebuild: {contents}"
    );
}
