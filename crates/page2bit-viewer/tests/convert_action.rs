//! `--convert-to` launch parsing, single-instance request validation and
//! conversion target helpers.

use std::path::{Path, PathBuf};

use page2bit_viewer::convert_action::{
    convert_request_from_instance, parse_convert_to_args, plan_launch, ConvertRequest, LaunchPlan,
    CLI_FIRST_ARGS,
};
use page2bit_viewer::jobs::{unique_output_path, TargetFormat};

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

fn existing_file(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, b"placeholder").unwrap();
    path
}

#[test]
fn convert_to_parses_both_flag_forms_and_validates_format_and_file() {
    let temp = tempfile::tempdir().unwrap();
    let pdf = existing_file(temp.path(), "plan.pdf");
    let pdf_text = pdf.to_string_lossy().into_owned();

    let expected = ConvertRequest {
        format: TargetFormat::Md,
        path: pdf.clone(),
    };
    assert_eq!(
        parse_convert_to_args(&strings(&["--convert-to", "md", &pdf_text])).unwrap(),
        expected
    );
    assert_eq!(
        parse_convert_to_args(&strings(&["--convert-to=md", &pdf_text])).unwrap(),
        expected
    );
    // Aliases and case are accepted and normalized through TargetFormat.
    assert_eq!(
        parse_convert_to_args(&strings(&["--convert-to", "MARKDOWN", &pdf_text]))
            .unwrap()
            .format,
        TargetFormat::Md
    );
    assert_eq!(
        parse_convert_to_args(&strings(&["--convert-to=DOCX", &pdf_text]))
            .unwrap()
            .format,
        TargetFormat::Docx
    );

    // Unsupported format.
    let err = parse_convert_to_args(&strings(&["--convert-to", "pdf", &pdf_text])).unwrap_err();
    assert_eq!(err, "unsupported format 'pdf'");
    let err = parse_convert_to_args(&strings(&["--convert-to=", &pdf_text])).unwrap_err();
    assert_eq!(err, "unsupported format ''");

    // Missing file.
    let missing = temp.path().join("absent.pdf");
    let err = parse_convert_to_args(&strings(&[
        "--convert-to",
        "md",
        &missing.to_string_lossy(),
    ]))
    .unwrap_err();
    assert!(err.contains("not found"), "unexpected error: {err}");

    // Directory instead of a regular file.
    let dir_text = temp.path().to_string_lossy().into_owned();
    let err = parse_convert_to_args(&strings(&["--convert-to", "md", &dir_text])).unwrap_err();
    assert!(
        err.contains("not a regular file"),
        "unexpected error: {err}"
    );

    // Extra or missing arguments.
    let err =
        parse_convert_to_args(&strings(&["--convert-to", "md", &pdf_text, "extra"])).unwrap_err();
    assert_eq!(err, "unrecognized arguments: extra");
    let err =
        parse_convert_to_args(&strings(&["--convert-to=md", &pdf_text, "a", "b"])).unwrap_err();
    assert_eq!(err, "unrecognized arguments: a b");
    let err = parse_convert_to_args(&strings(&["--convert-to", "md"])).unwrap_err();
    assert!(err.contains("expected <format> <file>"), "{err}");
    let err = parse_convert_to_args(&strings(&["--convert-to"])).unwrap_err();
    assert!(err.contains("expected <format> <file>"), "{err}");
}

#[test]
fn plan_launch_classifies_cli_gui_files_and_convert_to() {
    assert_eq!(
        plan_launch(&[]).unwrap(),
        LaunchPlan::Gui {
            files: Vec::new(),
            convert: None
        }
    );
    for first in CLI_FIRST_ARGS {
        assert_eq!(
            plan_launch(&strings(&[first, "rest"])).unwrap(),
            LaunchPlan::Cli,
            "first arg {first} must dispatch to the CLI"
        );
    }
    for flag in ["convert", "info", "engines", "serve", "integrate", "parse"] {
        assert!(CLI_FIRST_ARGS.contains(&flag));
    }

    let err = plan_launch(&strings(&["--nope"])).unwrap_err();
    assert_eq!(err, "unrecognized arguments: --nope");

    let temp = tempfile::tempdir().unwrap();
    let pdf = existing_file(temp.path(), "doc.pdf");
    let png = existing_file(temp.path(), "page.png");
    match plan_launch(&strings(&[&pdf.to_string_lossy(), &png.to_string_lossy()])).unwrap() {
        LaunchPlan::Gui { files, convert } => {
            assert_eq!(files, vec![pdf.clone(), png.clone()]);
            assert!(convert.is_none());
        }
        other => panic!("expected GUI file launch, got {other:?}"),
    }

    let pdf_text = pdf.to_string_lossy().into_owned();
    match plan_launch(&strings(&["--convert-to", "xlsx", &pdf_text])).unwrap() {
        LaunchPlan::Gui { files, convert } => {
            assert!(files.is_empty());
            assert_eq!(
                convert,
                Some(ConvertRequest {
                    format: TargetFormat::Xlsx,
                    path: pdf.clone()
                })
            );
        }
        other => panic!("expected convert launch, got {other:?}"),
    }
    match plan_launch(&strings(&["--convert-to=pptx", &pdf_text])).unwrap() {
        LaunchPlan::Gui { convert, .. } => {
            assert_eq!(convert.unwrap().format, TargetFormat::Pptx);
        }
        other => panic!("expected convert launch, got {other:?}"),
    }
    let err = plan_launch(&strings(&["--convert-to", "bogus", &pdf_text])).unwrap_err();
    assert_eq!(err, "unsupported format 'bogus'");
}

#[test]
fn instance_requests_validate_format_and_source_file() {
    let temp = tempfile::tempdir().unwrap();
    let pdf = existing_file(temp.path(), "report.pdf");

    let request = convert_request_from_instance("markdown", pdf.clone()).unwrap();
    assert_eq!(
        request,
        ConvertRequest {
            format: TargetFormat::Md,
            path: pdf.clone()
        }
    );
    let err = convert_request_from_instance("pdf", pdf.clone()).unwrap_err();
    assert_eq!(err, "unsupported format 'pdf'");
    let missing = temp.path().join("missing.pdf");
    let err = convert_request_from_instance("docx", missing).unwrap_err();
    assert!(err.contains("not found"), "unexpected error: {err}");
    let err = convert_request_from_instance("docx", temp.path().to_path_buf()).unwrap_err();
    assert!(
        err.contains("not a regular file"),
        "unexpected error: {err}"
    );
}

#[test]
fn target_format_parse_and_unique_output_path_are_reused() {
    assert_eq!(TargetFormat::parse("md"), Some(TargetFormat::Md));
    assert_eq!(TargetFormat::parse("markdown"), Some(TargetFormat::Md));
    assert_eq!(TargetFormat::parse("docx"), Some(TargetFormat::Docx));
    assert_eq!(TargetFormat::parse("xlsx"), Some(TargetFormat::Xlsx));
    assert_eq!(TargetFormat::parse("pptx"), Some(TargetFormat::Pptx));
    assert_eq!(TargetFormat::parse("pdf"), None);
    assert_eq!(TargetFormat::parse(""), None);

    let temp = tempfile::tempdir().unwrap();
    let source = existing_file(temp.path(), "doc.pdf");
    let first = unique_output_path(&source, TargetFormat::Docx);
    assert_eq!(first, temp.path().join("doc.docx"));
    std::fs::write(&first, b"x").unwrap();
    let second = unique_output_path(&source, TargetFormat::Docx);
    assert_eq!(second, temp.path().join("doc (2).docx"));
    std::fs::write(&second, b"x").unwrap();
    let third = unique_output_path(&source, TargetFormat::Docx);
    assert_eq!(third, temp.path().join("doc (3).docx"));
}
