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
    let expected = format!("page2bit {}", env!("CARGO_PKG_VERSION"));
    assert!(
        stdout.starts_with(&expected),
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
fn integrate_status_is_read_only_and_bad_arguments_exit_2() {
    let status = binary().args(["integrate", "status"]).output().unwrap();
    #[cfg(windows)]
    {
        assert!(
            status.status.success(),
            "status exit {:?}, stderr: {}",
            status.status,
            String::from_utf8_lossy(&status.stderr)
        );
        let stdout = String::from_utf8_lossy(&status.stdout);
        let text = stdout.trim();
        assert!(
            text == "installed" || text == "not installed",
            "unexpected status output: {stdout:?}"
        );
    }
    #[cfg(not(windows))]
    {
        assert_eq!(status.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&status.stderr)
            .contains("context menu is supported on Windows only"));
    }

    for args in [
        vec!["integrate"],
        vec!["integrate", "bogus"],
        vec!["integrate", "status", "extra"],
    ] {
        let output = binary().args(&args).output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?} should exit 2, stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let help = binary().arg("--help").output().unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("integrate"));
}

#[test]
fn convert_to_argument_errors_exit_2_before_starting_the_gui() {
    let bad_format = binary()
        .args(["--convert-to", "pdf", "whatever.pdf"])
        .output()
        .unwrap();
    assert_eq!(bad_format.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&bad_format.stderr);
    assert!(
        stderr.contains("error: unsupported format 'pdf'"),
        "unexpected stderr: {stderr:?}"
    );

    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("absent.pdf");
    for args in [
        vec![
            "--convert-to".to_string(),
            "md".to_string(),
            missing.to_string_lossy().into_owned(),
        ],
        vec![
            "--convert-to=md".to_string(),
            missing.to_string_lossy().into_owned(),
        ],
    ] {
        let output = binary().args(&args).output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?} should exit 2, stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("error: ") && stderr.contains("not found"),
            "unexpected stderr: {stderr:?}"
        );
    }

    let sample = sample_pdf();
    let extra = binary()
        .arg("--convert-to")
        .arg("md")
        .arg(&sample)
        .arg("extra")
        .output()
        .unwrap();
    assert_eq!(extra.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&extra.stderr);
    assert!(
        stderr.contains("error: unrecognized arguments: extra"),
        "unexpected stderr: {stderr:?}"
    );

    let missing_value = binary().args(["--convert-to", "md"]).output().unwrap();
    assert_eq!(missing_value.status.code(), Some(2));
}

#[test]
fn info_subcommand_uses_cli_path() {
    // Image input exercises the CLI dispatch without requiring an installed
    // UniDoc engine (PDF `info` parses through UniDoc).
    let sample = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/desktop.png");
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
        stdout.contains("\"pages\": 1") && stdout.contains("\"scanned\": true"),
        "info output did not report the image page: {stdout}"
    );
}
