//! Real restart dispatch from a custom Windows installation directory.
#![cfg(windows)]

use rove_update::{
    install,
    paths::{Pending, UpdatePaths},
};
use std::{
    env, fs,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

#[test]
fn restart_preserves_the_literal_installation_directory() {
    const ROOT: &str = "ROVE_TEST_CUSTOM_RESTART_ROOT";
    const TEST: &str = "restart_preserves_the_literal_installation_directory";
    let current = env::current_exe().unwrap();
    if let Some(root) = env::var_os(ROOT) {
        let root = PathBuf::from(root);
        let target = root
            .join("Rove %ROVE_TEST_NAME% !ROVE_TEST_NAME! & 中文")
            .join("rove.exe");
        if current.file_name() == target.file_name() {
            assert_eq!(
                current.canonicalize().unwrap(),
                target.canonicalize().unwrap()
            );
            fs::write(root.join("restarted"), b"ok").unwrap();
            return;
        }
        let paths = UpdatePaths::new(root.join("profile"));
        paths.ensure_updates_dir().unwrap();
        let pending = Pending {
            version: "1.0.1".into(),
            file: "stub-setup.cmd".into(),
            sha256: "0".repeat(64),
            size: 1,
            silent_args: vec!["/VERYSILENT".into()],
            downloaded_at: String::new(),
            component_version: None,
        };
        fs::create_dir(target.parent().unwrap()).unwrap();
        fs::copy(current, &target).unwrap();
        fs::write(pending.installer_path(&paths), b"@exit /b 0\r\n").unwrap();
        install::launch(&paths, &pending, &target).unwrap();
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let status = Command::new(current)
        .args(["--exact", TEST])
        .env(ROOT, dir.path())
        .env("ROVE_TEST_NAME", "wrong directory")
        .status()
        .unwrap();
    assert!(status.success());
    let deadline = Instant::now() + Duration::from_secs(20);
    while !dir.path().join("restarted").is_file() {
        assert!(
            Instant::now() < deadline,
            "the copied executable did not restart"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        UpdatePaths::new(dir.path().join("profile")).read_exit_code(),
        Some(0)
    );
}
