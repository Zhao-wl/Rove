//! Exercise the zero-argument bootstrap in a real process and inspect its native argv.
#![cfg(windows)]
use rove_update::{
    install,
    paths::{Pending, UpdatePaths},
};
use std::{
    ffi::OsString,
    process::Command,
    time::{Duration, Instant},
};

#[test]
fn restarted_process_receives_the_original_native_arguments() {
    const RECEIPT: &str = "ROVE_TEST_RESTART_ARGUMENT_RECEIPT";
    let args: Vec<OsString> = vec![
        "--exact".into(),
        "restarted_process_receives_the_original_native_arguments".into(),
        "--skip".into(),
        "--vscode-user-dir=D:\\共享 设置\\%TEMP% & !".into(),
        "--skip".into(),
        "--vscode-extensions-dir=相对目录\\图标 主题\\".into(),
        "--skip".into(),
        "含引号\"与反斜线\\".into(),
    ];
    if let Some(path) = std::env::var_os(RECEIPT) {
        let receipt = std::path::PathBuf::from(path);
        let root = receipt.parent().unwrap();
        let current = std::env::current_exe().unwrap();
        let updated = root.join("rove.exe");
        if current.file_name() != updated.file_name() {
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
            std::fs::copy(current, &updated).unwrap();
            std::fs::write(pending.installer_path(&paths), b"@exit /b 0\r\n").unwrap();
            install::launch(&paths, &pending, &updated).unwrap();
            return;
        }
        if install::restore_launch_arguments().unwrap() {
            return;
        }
        assert_eq!(
            std::env::current_dir().unwrap().canonicalize().unwrap(),
            root.canonicalize().unwrap()
        );
        assert_eq!(std::env::args_os().skip(1).collect::<Vec<_>>(), args);
        assert!(std::env::var_os("ROVE_UPDATE_RESTART_ARG_COUNT").is_none());
        std::fs::write(receipt, b"verified").unwrap();
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let receipt = directory.path().join("receipt");
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .current_dir(directory.path())
        .args(args)
        .env(RECEIPT, &receipt);
    assert!(command.status().unwrap().success());
    let deadline = Instant::now() + Duration::from_secs(15);
    while !receipt.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(std::fs::read(receipt).unwrap(), b"verified");
    assert_eq!(
        UpdatePaths::new(directory.path().join("profile")).read_exit_code(),
        Some(0)
    );
}
