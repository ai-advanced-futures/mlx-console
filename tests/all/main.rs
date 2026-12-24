//! All tests that use the real program. They are in one test program, so they run at the same time.
//! For one part: `cargo test requests::`.

mod apply;
mod downloads;
mod models;
mod requests;
mod screen;
mod settings;
mod stage;

/// Not a test. The worlds use it as their model program.
#[test]
fn fake_program() {
    stage::fake::run();
}
