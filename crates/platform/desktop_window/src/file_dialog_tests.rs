use std::path::PathBuf;

use smol_str::SmolStr;

use crate::file_dialog::{
    OpenFileDialogSpec, encode_utf16_nul, normalize_selected_path, open_file_dialog_with,
    prepare_windows_dialog_args,
};

#[test]
fn open_file_dialog_spec_normalizes_title_and_extensions() {
    let default_spec = OpenFileDialogSpec::default();
    assert_eq!(default_spec.normalized_title(), None);
    assert!(default_spec.normalized_extensions().is_empty());
    assert_eq!(default_spec.windows_filter_spec(), None);
    assert_eq!(default_spec.space_separated_globs(), None);

    let blank_title = OpenFileDialogSpec::new("   \t\n ");
    assert_eq!(blank_title.normalized_title(), None);

    let spec = OpenFileDialogSpec::new("  Import RSA Private Key  ")
        .with_extension(".PEM")
        .with_extensions([
            " *.crt ",
            "pem",
            "../evil",
            "a/b",
            "a\\b",
            "bad ext",
            "bad;ext",
            "bad*",
            "tar.gz",
            "trailing.",
            "double..dot",
            "",
            "...",
            &"x".repeat(33),
        ]);
    assert_eq!(spec.normalized_title(), Some("Import RSA Private Key"));
    assert_eq!(
        spec.normalized_extensions(),
        vec![
            SmolStr::new_static("pem"),
            SmolStr::new_static("crt"),
            SmolStr::new_static("tar.gz"),
        ]
    );
    assert_eq!(
        spec.windows_filter_spec(),
        Some((
            String::from("Files (*.pem, *.crt, *.tar.gz)"),
            String::from("*.pem;*.crt;*.tar.gz"),
        ))
    );
    assert_eq!(
        spec.space_separated_globs(),
        Some(String::from("*.pem *.crt *.tar.gz"))
    );
}

#[test]
fn prepare_windows_dialog_args_encodes_utf16_and_omits_empty_fields() {
    let empty_args = prepare_windows_dialog_args(&OpenFileDialogSpec::new("   "));
    assert_eq!(empty_args.title_wide, None);
    assert_eq!(empty_args.filter_name_wide, None);
    assert_eq!(empty_args.filter_spec_wide, None);

    let pem_spec = OpenFileDialogSpec::new("Select PEM").with_extension("pem");
    let pem_args = prepare_windows_dialog_args(&pem_spec);
    assert_eq!(pem_args.title_wide, Some(encode_utf16_nul("Select PEM")));
    assert_eq!(
        pem_args.filter_name_wide,
        Some(encode_utf16_nul("Files (*.pem)"))
    );
    assert_eq!(pem_args.filter_spec_wide, Some(encode_utf16_nul("*.pem")));
}

#[test]
fn open_file_dialog_with_normalizes_empty_and_cancelled_results() {
    assert_eq!(normalize_selected_path(None), None);
    assert_eq!(normalize_selected_path(Some(PathBuf::new())), None);
    assert_eq!(
        normalize_selected_path(Some(PathBuf::from("/keys/kalshi.pem"))),
        Some(PathBuf::from("/keys/kalshi.pem"))
    );

    let spec = OpenFileDialogSpec::new("Import").with_extension("pem");
    assert_eq!(open_file_dialog_with(&spec, |_| None), None);
    assert_eq!(open_file_dialog_with(&spec, |_| Some(PathBuf::new())), None);
    assert_eq!(
        open_file_dialog_with(&spec, |s| {
            assert_eq!(s.normalized_extensions(), vec![SmolStr::new_static("pem")]);
            Some(PathBuf::from("kalshi.pem"))
        }),
        Some(PathBuf::from("kalshi.pem"))
    );
}

#[test]
fn gate2_probe_extension_filter_and_path_edge_cases() {
    let max_ok = "a".repeat(32);
    let too_long = "a".repeat(33);
    let spec = OpenFileDialogSpec::new("Test").with_extensions([
        "", "   ", ".", "*", "*.*", " * .pem ", ".*.pem", "..pem", "PEM", ".pem", "*.Pem",
        "a+b_c-1", &max_ok, &too_long,
    ]);
    assert_eq!(
        spec.normalized_extensions(),
        vec![
            SmolStr::new_static("pem"),
            SmolStr::new_static("a+b_c-1"),
            SmolStr::new(max_ok),
        ]
    );
    assert_eq!(normalize_selected_path(Some(PathBuf::from(""))), None);
    assert_eq!(
        normalize_selected_path(Some(PathBuf::from("   "))),
        Some(PathBuf::from("   "))
    );
}
