use crate::handler::scripting_support::parse_request_from_parts;
use rmux_core::{ManagedSessionStore, OptionStore, TargetFindContext};
use rmux_proto::{RmuxError, SessionName, Target, TerminalSize};

#[test]
fn scripting_session_name_consumers_preserve_empty_diagnostic() {
    let name = SessionName::new("alpha").unwrap();
    let mut sessions = ManagedSessionStore::new();
    sessions
        .create_session(name.clone(), TerminalSize { cols: 80, rows: 24 })
        .unwrap();
    let context = TargetFindContext::new(Some(Target::Session(name)));
    // Each parser family that consumes parse_session_name, including both
    // source and replacement names and compact-flag sibling paths.
    for (command, arguments) in [
        ("new-session", vec!["-s", ""]),
        ("new-session", vec!["-ds", ""]),
        ("new-session", vec!["-t", ""]),
        ("new-session", vec!["-dt", ""]),
        ("has-session", vec!["-t", ""]),
        ("kill-session", vec!["-t", ""]),
        ("rename-session", vec!["-t", "", "replacement"]),
        ("rename-session", vec![""]),
        ("attach-session", vec!["-t", ""]),
        ("detach-client", vec!["-s", ""]),
        ("detach-client", vec!["-as", ""]),
        ("list-clients", vec!["-t", ""]),
        ("list-clients", vec!["-rt", ""]),
        ("list-windows", vec!["-t", ""]),
        ("list-windows", vec!["-rt", ""]),
        ("set-environment", vec!["-t", "", "KEY", "value"]),
        ("set-environment", vec!["-ht", "", "KEY", "value"]),
        ("show-environment", vec!["-t", ""]),
    ] {
        let error = parse_request_from_parts(
            command.to_owned(),
            arguments.into_iter().map(str::to_owned).collect(),
            None,
            &sessions,
            &OptionStore::default(),
            &context,
        )
        .unwrap_err();
        assert_eq!(error, RmuxError::EmptySessionName, "{command}");
        assert_eq!(
            error.to_string(),
            "invalid session name: session names must be non-empty"
        );
    }
}
