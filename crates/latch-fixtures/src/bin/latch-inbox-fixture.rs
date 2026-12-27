fn main() {
    #[cfg(target_os = "macos")]
    latch_fixtures::run_fixture(latch_fixtures::FixtureKind::Inbox);
    #[cfg(not(target_os = "macos"))]
    eprintln!("latch-inbox-fixture is a macOS AppKit fixture");
}
