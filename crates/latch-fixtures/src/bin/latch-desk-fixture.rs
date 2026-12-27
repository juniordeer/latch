fn main() {
    #[cfg(target_os = "macos")]
    latch_fixtures::run_fixture(latch_fixtures::FixtureKind::Desk);
    #[cfg(not(target_os = "macos"))]
    eprintln!("latch-desk-fixture is a macOS AppKit fixture");
}
