use agent_browser_dom::{input_number_value, input_value_as_number, step_input_value};

#[test]
fn calendar_steps_cross_gregorian_and_iso_year_boundaries() {
    for (ty, from, to) in [
        ("date", "0099-12-31", "0100-01-01"),
        ("date", "1900-02-28", "1900-03-01"),
        ("date", "2000-02-28", "2000-02-29"),
        ("week", "2015-W53", "2016-W01"),
        ("datetime-local", "1969-12-31T23:59", "1970-01-01T00:00"),
    ] {
        assert_eq!(
            step_input_value(ty, from, None, None, None, None, 1, 1)
                .unwrap()
                .as_deref(),
            Some(to)
        );
        assert_eq!(
            step_input_value(ty, to, None, None, None, None, -1, 1)
                .unwrap()
                .as_deref(),
            Some(from)
        );
    }
    assert_eq!(
        input_number_value("week", input_value_as_number("date", "2018-12-31")).unwrap(),
        "2019-W01"
    );
}

#[test]
fn stepping_respects_the_attribute_base_and_handles_extreme_counts() {
    assert_eq!(
        step_input_value("range", "1.5", None, None, Some("1"), Some("0.5"), 1, 1)
            .unwrap()
            .as_deref(),
        Some("2.5")
    );
    assert_eq!(
        step_input_value("number", "0", None, None, None, None, -1, i32::MIN)
            .unwrap()
            .as_deref(),
        Some("2147483648")
    );
    assert_eq!(input_number_value("number", -0.0).unwrap(), "0");
    assert_eq!(input_number_value("number", 1e21).unwrap(), "1e+21");
}
