use super::*;

fn secs(text: &str) -> u64 {
    parse(text).unwrap().unwrap().as_secs()
}

#[test]
fn zero_is_no_limit_as_a_number_or_a_string() {
    assert_eq!(parse("0").unwrap(), None);
}

#[test]
fn humantime_units_parse() {
    assert_eq!(secs("30s"), 30);
    assert_eq!(secs("10m"), 600);
    assert_eq!(secs("1h30m"), 5400);
    assert_eq!(secs("2d"), 172_800);
    assert_eq!(secs("1w"), 604_800);
    assert_eq!(secs("3min"), 180);
}

#[test]
fn a_bare_number_names_no_unit() {
    let err = parse("30").unwrap_err();
    assert!(err.contains("Units: s, m (or min), h, d, w"), "{err}");
}

#[test]
fn a_negative_budget_is_refused() {
    let err = parse("-5").unwrap_err();
    assert!(err.contains("negative") && err.contains("Units: s, m (or min), h, d, w"), "{err}");
}

#[test]
fn an_unknown_unit_or_text_is_refused() {
    for text in ["10x", "soon", ""] {
        let err = parse(text).unwrap_err();
        assert!(err.contains("Units: s, m (or min), h, d, w"), "{text}: {err}");
    }
}

#[test]
fn zero_seconds_is_refused_as_a_budget() {
    assert!(parse("0s").unwrap_err().contains("write 0 for no limit"));
}

#[test]
fn millis_of_a_budget() {
    assert_eq!(millis(parse("10m").unwrap()), Some(600_000));
    assert_eq!(millis(parse("0").unwrap()), None);
}
