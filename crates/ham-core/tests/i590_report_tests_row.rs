//! Issue 590: the `report_tests` setting turns off both legs of the clean-checkout test report, the report of the delivered head and the
//! base leg that runs the same commands on the run's base commit while Cline works. The row's text says so; the Settings screen shows it
//! (`Key::row().help`). The generated table of `docs/user-guide.md` has no column for that text, so its row stays what it was
//! (`settings_docs.rs` holds the table to the registry).

#![allow(clippy::unwrap_used)]

use ham_core::settings::{Key, reference_markdown};

#[test]
fn i590_the_report_tests_row_says_it_covers_both_legs() {
    let help = Key::ReportTests.row().help;
    assert!(help.contains("base commit"), "{help}");
    assert!(help.contains("delivered head"), "{help}");
    assert!(help.contains("Only off is sent."), "{help}");
    assert!(
        reference_markdown()
            .contains("| `reportTests` | true or false | on | none | none | next run |"),
        "the generated table's row of the key"
    );
}
