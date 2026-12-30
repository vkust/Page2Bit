use std::path::PathBuf;
use std::process::Command;

fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_page2bit"))
}

fn sample_pdf() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../samples/quarterly-review.pdf")
}

#[test]
fn version_prints_page2bit_name_and_version() {
    let output = binary().arg("--version").output().unwrap();
    assert!(
        output.status.success(),
        "--version exit: {:?}",
        output.status
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.starts_with("page2bit 0.1.43"),
        "unexpected version output: {stdout:?}"
    );
}

#[test]
fn help_flags_exit_zero_and_mention_convert() {
    for flag in ["--help", "-h"] {
        let output = binary().arg(flag).output().unwrap();
        assert!(output.status.success(), "{flag} exit: {:?}", output.status);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("convert"),
            "help output missing convert: {stdout:?}"
        );
    }
}

#[test]
fn unknown_option_prints_error_and_exits_2() {
    let output = binary().arg("--nope").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("error: unrecognized arguments: --nope"),
        "unexpected stderr: {stderr:?}"
    );
    assert!(
        output.stdout.is_empty(),
        "unexpected stdout: {:?}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn info_subcommand_uses_cli_path() {
    let sample = sample_pdf();
    assert!(sample.is_file(), "sample missing: {}", sample.display());
    let output = binary()
        .arg("info")
        .arg(&sample)
        .output()
        .expect("run page2bit info");
    assert!(
        output.status.success(),
        "info exit {:?}, stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("\"pages\": 3"),
        "info output did not report 3 pages: {stdout}"
    );
}
