use std::{path::PathBuf, process::Command};

use crate::file_dialog::{OpenFileDialogSpec, normalize_selected_path};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PickerOutcome {
    Selected(PathBuf),
    Cancelled,
    Unavailable,
}

pub(crate) fn build_zenity_args(spec: &OpenFileDialogSpec) -> Vec<String> {
    let mut args = vec![String::from("--file-selection")];
    if let Some(title) = spec.normalized_title() {
        args.push(format!("--title={title}"));
    }
    if let Some(globs) = spec.space_separated_globs() {
        let label = globs.replace(' ', ", ");
        args.push(format!("--file-filter=Files ({label}) | {globs}"));
    }
    args
}

pub(crate) fn build_kdialog_args(spec: &OpenFileDialogSpec) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(title) = spec.normalized_title() {
        args.push(String::from("--title"));
        args.push(title.to_owned());
    }
    args.push(String::from("--getopenfilename"));
    args.push(String::from("."));
    if let Some(globs) = spec.space_separated_globs() {
        args.push(globs);
    }
    args
}

pub(crate) fn parse_dialog_stdout(stdout: &[u8]) -> PickerOutcome {
    let raw = String::from_utf8_lossy(stdout);
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    match normalize_selected_path(Some(PathBuf::from(trimmed))) {
        Some(path) => PickerOutcome::Selected(path),
        None => PickerOutcome::Cancelled,
    }
}

pub(crate) fn run_picker_command(program: &str, args: &[String]) -> PickerOutcome {
    let Ok(output) = Command::new(program).args(args).output() else {
        return PickerOutcome::Unavailable;
    };
    if !output.status.success() {
        return PickerOutcome::Cancelled;
    }
    parse_dialog_stdout(&output.stdout)
}

pub(crate) fn open_file_dialog_with(
    spec: &OpenFileDialogSpec,
    mut runner: impl FnMut(&str, &[String]) -> PickerOutcome,
) -> Option<PathBuf> {
    let zenity_args = build_zenity_args(spec);
    match runner("zenity", &zenity_args) {
        PickerOutcome::Selected(path) => return normalize_selected_path(Some(path)),
        PickerOutcome::Cancelled => return None,
        PickerOutcome::Unavailable => {}
    }

    let kdialog_args = build_kdialog_args(spec);
    match runner("kdialog", &kdialog_args) {
        PickerOutcome::Selected(path) => normalize_selected_path(Some(path)),
        PickerOutcome::Cancelled | PickerOutcome::Unavailable => None,
    }
}

pub fn open_file_dialog(spec: &OpenFileDialogSpec) -> Option<PathBuf> {
    open_file_dialog_with(spec, run_picker_command)
}
