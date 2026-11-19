use std::process::Command;

#[test]
fn json_output_registers_all_five_frozen_tests() {
    let current = std::env::current_exe().expect("current test binary");
    let binary = rmux_os::build_identity::resolve(current.as_os_str())
        .expect("candidate test executable identity");
    let output = Command::new(binary)
        .arg("--list")
        .output()
        .expect("enumerate the actual rmux unit tests");
    assert!(output.status.success(), "test enumeration failed");
    let listing = String::from_utf8(output.stdout).expect("UTF-8 test listing");
    let prefix = "cli::json_output::tests::framing::";
    let registered: std::collections::BTreeSet<_> = listing
        .lines()
        .filter_map(|line| line.strip_prefix(prefix)?.strip_suffix(": test"))
        .collect();
    assert_eq!(
        registered,
        std::collections::BTreeSet::from([
            "clients_and_sessions_keep_their_existing_framing_and_types",
            "filter_length_prefix_preserves_expanded_values_and_template_literals",
            "filtered_rows_keep_boundaries_after_empty_false_and_true_values",
            "length_prefix_decoder_rejects_truncation_invalid_utf8_and_missing_terminators",
            "panes_round_trip_utf8_byte_lengths_and_all_string_fields",
        ]),
        "the frozen framing module must be compiled and registered exactly once",
    );
}
