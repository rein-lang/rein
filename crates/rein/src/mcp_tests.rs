use super::*;

fn texts(r: &CallToolResult) -> Vec<String> {
    r.content.iter().map(|c| c.as_text().unwrap().text.clone()).collect()
}

#[test]
fn stale_notice_is_a_second_item_and_the_result_text_is_unchanged() {
    for body in [r#"{"b":1,"a":2}"#, r#"[{"name":"x"}]"#, "plain text\nsource"] {
        let fresh = with_notice(Ok(body.into()), false);
        assert_eq!(texts(&fresh), [body]);
        let stale = with_notice(Ok(body.into()), true);
        assert_eq!(texts(&stale), [body.to_string(), format!("notice: {STALE_NOTICE}")]);
        assert_eq!(stale.is_error, Some(false));
    }
}

#[test]
fn rein_list_description_states_the_default_limit() {
    let description = Host::rein_list_tool_attr().description.unwrap_or_default().to_string();
    assert!(description.contains(&format!("the default is {}", saved_run::DEFAULT_LIMIT)), "{description}");
}

#[test]
fn stale_notice_is_added_to_errors_too() {
    let stale = with_notice(Err("bad".into()), true);
    assert_eq!(texts(&stale), ["bad".to_string(), format!("notice: {STALE_NOTICE}")]);
    assert_eq!(stale.is_error, Some(true));
}
