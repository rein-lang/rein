use super::*;
use clap::CommandFactory;

#[test]
fn cli_reference_starts_with_notice_and_lists_every_command() {
    let doc = cli_reference();
    assert!(
        doc.starts_with(GENERATED_NOTICE),
        "missing generated notice"
    );
    for sub in Cli::command()
        .get_subcommands()
        .filter(|c| !c.is_hide_set())
    {
        let heading = format!("`rein {}`", sub.get_name());
        assert!(doc.contains(&heading), "reference lacks {heading}");
    }
}

#[test]
fn shell_word_quotes_a_key_with_shell_characters() {
    use crate::cli::shell_word;
    assert_eq!(shell_word("main.vip=yes"), "main.vip=yes");
    assert_eq!(shell_word("main.b>fn.ok=true"), "'main.b>fn.ok=true'");
    assert_eq!(shell_word("main.vip=<value>"), "'main.vip=<value>'");
    assert_eq!(shell_word("a'b=1"), "'a'\\''b=1'");
    assert_eq!(shell_word("p={\"pr\":\"x\"}"), "'p={\"pr\":\"x\"}'");
}
