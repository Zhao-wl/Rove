//! 更新服务从安装位置选择后台下载或便携版提示。
#![cfg(windows)]

use rove_ui::update::{Step, UpdateService};
use rove_update::{install, Manifest, Outcome, UpdateMode, Updater, Version};
use std::path::Path;

#[test]
fn install_location_controls_background_downloads() {
    let local = Path::new(r"C:\Users\reader\AppData\Local");
    let registered = Path::new(r"D:\Tools\Rove");
    let manifest = Manifest::parse(br#"{"schema":1,"product":"rove","version":"1.1.0","installer":{"file":"setup.exe","url":"https://example.invalid/setup.exe","size":1,"sha256":"0000000000000000000000000000000000000000000000000000000000000000","silent_args":["/VERYSILENT"]}}"#).unwrap();
    let available = Outcome::Available {
        manifest: Box::new(manifest),
        required: false,
    };
    for (exe, registered, downloads) in [
        (r"D:\Tools\Rove\rove.exe", Some(registered), true),
        (r"\\?\D:\Tools\Rove\rove.exe", Some(registered), true),
        (r"D:\Zip\rove.exe", Some(registered), false),
        (r"D:\Tools\Rove\rove.exe", None, false),
        (
            r"C:\Users\reader\AppData\Local\Programs\Rove\rove.exe",
            None,
            true,
        ),
    ] {
        let portable = install::is_portable(Path::new(exe), Some(local), registered);
        let updater = Updater::new(Version::parse("1.0.0").unwrap(), UpdateMode::Default, None);
        let mut service = UpdateService::with_updater(updater, portable);
        let expected = if downloads {
            Step::Download
        } else {
            Step::Status {
                key: "update.status.portable",
                args: vec![("version", "1.1.0".to_string())],
            }
        };
        assert_eq!(
            service.on_check_finished(&available, false),
            expected,
            "{exe}"
        );
    }
}
