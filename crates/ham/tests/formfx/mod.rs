//! Issue 520: the New run screen opens on the prompt view, and the tests that render or key the whole form right after `n` set the form
//! layout first. This module is declared by `crates/ham/tests/all.rs` alone: the shared `support` module is also built by the test programs
//! of `ham-admin` and `ham-e2e` (included by its path), and `ham-admin` has no `ham-core` to name.
#![allow(dead_code)]

/// `app` opens the New run screen on the whole form, as it did before the prompt view (`ui.new_run_layout = "form"`). The tests that
/// render or key the form right after `n` call this first; their assertions are the ones they always had.
pub fn form_layout(app: &mut ham::tui::App) {
    app.set_new_run_layout(ham_core::config::NewRunLayout::Form);
}

/// [`form_layout`] for an app that is returned: `App::new_direct(..)` with the form layout.
pub fn on_form(mut app: ham::tui::App) -> ham::tui::App {
    form_layout(&mut app);
    app
}
