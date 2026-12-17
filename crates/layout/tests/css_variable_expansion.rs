use agent_browser_layout::{resolve_css_variables, resolve_custom_properties_with_cycle_detection};
use std::collections::BTreeMap;

#[test]
fn repeated_doubling_becomes_invalid_and_dependents_can_use_fallbacks() {
    let mut specified = BTreeMap::from([(
        "--v0".to_owned(),
        "\"Something really really really long\"".to_owned(),
    )]);
    for i in 0..31 {
        specified.insert(format!("--v{}", i + 1), format!("var(--v{i}) var(--v{i})"));
    }
    specified.insert("--fallback".into(), "var(--v31, green)".into());
    let values = resolve_custom_properties_with_cycle_detection(&specified, &BTreeMap::new());
    assert_eq!(
        values["--v0"].as_deref(),
        Some("\"Something really really really long\"")
    );
    assert!(values["--v10"].as_ref().unwrap().len() > 32 * 1024);
    assert_eq!(values["--v31"], None);
    assert_eq!(values["--fallback"].as_deref(), Some("green"));
    assert_eq!(
        resolve_css_variables("var(--v31, 100px)", &specified),
        "100px"
    );
    assert_eq!(resolve_css_variables("var(--v31)", &specified), "unset");
}

#[test]
fn large_valid_unicode_and_repeated_values_are_not_truncated() {
    let value = "🦀é".repeat(8192);
    let specified = BTreeMap::from([
        ("--base".into(), format!("\"{value}\"")),
        ("--copy".into(), "var(--base) var(--base)".into()),
    ]);
    let values = resolve_custom_properties_with_cycle_detection(&specified, &BTreeMap::new());
    assert_eq!(
        values["--copy"].as_deref(),
        Some(format!("\"{value}\" \"{value}\"").as_str())
    );
}

#[test]
fn output_limit_includes_adjacent_token_separators_and_trailing_text() {
    let base = "x".repeat(1024 * 1024);
    let specified = BTreeMap::from([("--base".into(), base)]);
    assert_eq!(
        resolve_css_variables("var(--base)var(--base)", &specified),
        "unset"
    );
    assert_eq!(
        resolve_css_variables("var(--base) var(--base)", &specified),
        "unset"
    );
    let inside = resolve_css_variables("var(--base)tail", &specified);
    assert!(inside.ends_with("/**/tail"));
    assert_eq!(inside.len(), 1024 * 1024 + 8);
    let specified = BTreeMap::from([("--base".into(), ".".repeat(1024 * 1024))]);
    assert_eq!(
        resolve_css_variables("var(--base)var(--base)", &specified).len(),
        2 * 1024 * 1024
    );
    assert_eq!(
        resolve_css_variables("var(--base)var(--base).", &specified),
        "unset"
    );
}

#[test]
fn oversized_values_still_visit_later_dependencies_for_cycle_detection() {
    let specified = BTreeMap::from([
        ("--base".into(), "x".repeat(1024 * 1024)),
        ("--a".into(), "var(--base)var(--base)var(--b)".into()),
        ("--b".into(), "var(--a, incorrectly-valid)".into()),
        ("--c".into(), "var(--b, green)".into()),
    ]);
    let values = resolve_custom_properties_with_cycle_detection(&specified, &BTreeMap::new());
    assert_eq!(values["--a"], None);
    assert_eq!(values["--b"], None);
    assert_eq!(values["--c"].as_deref(), Some("green"));
}

#[test]
fn unsubstituted_literal_values_keep_their_original_size_and_spelling() {
    let values = BTreeMap::new();
    for source in [
        "x".repeat(2 * 1024 * 1024 + 1),
        format!("url(data:image/png;base64,{})", "A".repeat(2 * 1024 * 1024)),
        format!("\"{}\"", "var(--literal)".repeat(180000)),
    ] {
        assert_eq!(resolve_css_variables(&source, &values), source);
    }
}
