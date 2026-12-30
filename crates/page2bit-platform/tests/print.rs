//! Platform print helper validation tests (no real print job is spawned).

use page2bit_platform::print::print_pdf;

#[test]
fn print_pdf_rejects_missing_files_and_directories() {
    let missing =
        std::env::temp_dir().join(format!("page2bit-print-missing-{}.pdf", std::process::id()));
    let _ = std::fs::remove_file(&missing);
    assert!(!missing.exists());
    let error = print_pdf(&missing).expect_err("missing file must be rejected");
    assert!(
        error.contains("missing") || error.contains(&missing.display().to_string()),
        "unexpected error: {error}"
    );

    let directory = std::env::temp_dir();
    assert!(directory.is_dir());
    let error = print_pdf(&directory).expect_err("directories must be rejected");
    assert!(!error.is_empty());
}
