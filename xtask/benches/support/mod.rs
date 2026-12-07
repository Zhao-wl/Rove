use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
};

/// Match Criterion's output directory. Cargo may place the executable in a
/// separate build directory, so its location does not identify the target directory.
pub(super) fn criterion_output_dir() -> PathBuf {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask is in the workspace");
    resolve(
        workspace,
        env::var_os("CRITERION_HOME"),
        env::var_os("CARGO_TARGET_DIR"),
    )
}

fn resolve(
    workspace: &Path,
    criterion_home: Option<OsString>,
    target: Option<OsString>,
) -> PathBuf {
    if let Some(home) = criterion_home {
        return PathBuf::from(home);
    }
    target
        .map_or_else(|| workspace.join("target"), |path| workspace.join(path))
        .join("criterion")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_results_directory_instead_of_the_executable() {
        let workspace = Path::new("workspace");
        let external = env::temp_dir().join("rove-criterion-test");
        assert_eq!(
            resolve(
                workspace,
                Some(external.clone().into_os_string()),
                Some("other".into())
            ),
            external
        );
        assert_eq!(
            resolve(workspace, None, Some("custom-target".into())),
            workspace.join("custom-target").join("criterion")
        );
        assert_eq!(
            resolve(workspace, None, None),
            workspace.join("target").join("criterion")
        );
    }
}
