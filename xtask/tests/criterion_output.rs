use std::{env, ffi::OsStr, path::PathBuf};

#[path = "../benches/support/mod.rs"]
mod support;

#[test]
fn standalone_writer_uses_the_same_override_as_criterion() {
    let output = support::criterion_output_dir();
    if let Some(home) = env::var_os("CRITERION_HOME") {
        assert_eq!(output, PathBuf::from(home));
    } else {
        assert_eq!(output.file_name(), Some(OsStr::new("criterion")));
    }
}
