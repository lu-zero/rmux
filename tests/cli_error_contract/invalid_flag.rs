use std::error::Error;

use super::common_cross::CrossPlatformHarness;

#[test]
fn invalid_flag_diagnostic_matches_tmux_without_changing_literal_parsing(
) -> Result<(), Box<dyn Error>> {
    let harness = CrossPlatformHarness::new("invalid-flag-diagnostic")?;
    harness.success(["new-session", "-d", "-s", "errors"])?;

    // D321/D322: freeze the exact tmux diagnostic independently of the
    // temporary invalid-option class in the inherited S2272 fixture.
    for literal in ["-:1: literal output", "-Q"] {
        let flag = if literal.starts_with("-:") {
            "-:"
        } else {
            "-Q"
        };
        for queued in [false, true] {
            let mut args = vec!["display-message", "-p", literal];
            if queued {
                args.extend([
                    ";",
                    "set-option",
                    "-g",
                    "@invalid-flag-canary",
                    "unexpected",
                ]);
            }
            let output = harness.run(args)?;
            assert_eq!(output.status.code(), Some(1), "{output:?}");
            assert!(output.stdout.is_empty(), "{output:?}");
            assert_eq!(
                output.stderr,
                format!(
                    "command display-message: {} flag {flag}\n",
                    if flag == "-Q" { "unknown" } else { "invalid" }
                )
                .as_bytes(),
                "{output:?}"
            );
        }
        assert_eq!(
            harness.stdout(["show-options", "-gqv", "@invalid-flag-canary"])?,
            ""
        );

        let separated = harness.run(["display-message", "-p", "--", literal])?;
        assert_eq!(separated.status.code(), Some(0), "{separated:?}");
        assert_eq!(separated.stdout, format!("{literal}\n").as_bytes());
        assert!(separated.stderr.is_empty(), "{separated:?}");
    }
    Ok(())
}
