//! Windows context-menu registry plan tests (pure data, no registry writes).

use std::collections::HashSet;
use std::path::Path;

use page2bit_platform::windows_shell::{
    context_menu_plan, RegistryEntry, CONTEXT_EXTENSIONS, CONVERT_FORMATS,
};

fn lookup<'a>(plan: &'a [RegistryEntry], key: &str, value_name: &str) -> &'a str {
    plan.iter()
        .find(|entry| entry.key == key && entry.value_name == value_name)
        .map(|entry| entry.value.as_str())
        .unwrap_or_else(|| panic!("missing registry entry {key} [{value_name}]"))
}

#[test]
fn plan_contains_open_and_convert_verbs_for_all_extensions() {
    let exe = Path::new(r"C:\Apps\page2bit.exe");
    let plan = context_menu_plan(exe);
    assert_eq!(plan.len(), 135, "9 extensions x 5 verbs x 3 entries");
    assert_eq!(CONTEXT_EXTENSIONS.len(), 9);
    assert_eq!(CONVERT_FORMATS.len(), 4);

    for ext in CONTEXT_EXTENSIONS {
        let shell = format!("Software\\Classes\\SystemFileAssociations\\.{ext}\\shell");

        let open_key = format!("{shell}\\Page2Bit.Open");
        assert_eq!(lookup(&plan, &open_key, ""), "Открыть в Page2Bit");
        assert_eq!(
            lookup(&plan, &open_key, "Icon"),
            r#""C:\Apps\page2bit.exe",0"#
        );
        assert_eq!(
            lookup(&plan, &format!("{open_key}\\command"), ""),
            r#""C:\Apps\page2bit.exe" "%1""#
        );

        for (format, label) in CONVERT_FORMATS {
            let verb = format!("Page2Bit.Convert.{format}");
            let key = format!("{shell}\\{verb}");
            assert_eq!(
                lookup(&plan, &key, ""),
                format!("Конвертировать в {label} (Page2Bit)")
            );
            assert_eq!(lookup(&plan, &key, "Icon"), r#""C:\Apps\page2bit.exe",0"#);
            assert_eq!(
                lookup(&plan, &format!("{key}\\command"), ""),
                format!(r#""C:\Apps\page2bit.exe" --convert-to {format} "%1""#)
            );
        }
    }

    // Spot-check the exact paths called out by the task brief.
    assert_eq!(
        lookup(
            &plan,
            r"Software\Classes\SystemFileAssociations\.pdf\shell\Page2Bit.Open",
            ""
        ),
        "Открыть в Page2Bit"
    );
    assert_eq!(
        lookup(
            &plan,
            r"Software\Classes\SystemFileAssociations\.png\shell\Page2Bit.Convert.docx\command",
            ""
        ),
        r#""C:\Apps\page2bit.exe" --convert-to docx "%1""#
    );
}

#[test]
fn plan_has_no_duplicate_entries_and_is_single_selection_only() {
    let plan = context_menu_plan(Path::new(r"C:\Apps\page2bit.exe"));
    let mut seen = HashSet::new();
    for entry in &plan {
        assert!(
            seen.insert((entry.key.clone(), entry.value_name.clone())),
            "duplicate registry entry: {} [{:?}]",
            entry.key,
            entry.value_name
        );
        assert!(
            !entry.key.contains("MultiSelectModel") && entry.value_name != "MultiSelectModel",
            "single-selection only in v1: {entry:?}"
        );
    }
}

#[test]
fn plan_quotes_executable_paths_with_spaces() {
    let plan = context_menu_plan(Path::new(r"C:\Program Files\Page2Bit\page2bit.exe"));
    let key = r"Software\Classes\SystemFileAssociations\.pdf\shell\Page2Bit.Open";
    assert_eq!(
        lookup(&plan, key, "Icon"),
        r#""C:\Program Files\Page2Bit\page2bit.exe",0"#
    );
    assert_eq!(
        lookup(&plan, &format!("{key}\\command"), ""),
        r#""C:\Program Files\Page2Bit\page2bit.exe" "%1""#
    );
    let convert = r"Software\Classes\SystemFileAssociations\.gif\shell\Page2Bit.Convert.md\command";
    assert_eq!(
        lookup(&plan, convert, ""),
        r#""C:\Program Files\Page2Bit\page2bit.exe" --convert-to md "%1""#
    );
}

#[cfg(not(windows))]
#[test]
fn install_uninstall_status_report_windows_only_error_off_windows() {
    use page2bit_platform::windows_shell::{
        context_menu_installed, install_context_menu, uninstall_context_menu,
    };
    let expected = "context menu is supported on Windows only";
    assert_eq!(
        install_context_menu(Path::new("/usr/bin/page2bit")).unwrap_err(),
        expected
    );
    assert_eq!(uninstall_context_menu().unwrap_err(), expected);
    assert_eq!(context_menu_installed().unwrap_err(), expected);
}
