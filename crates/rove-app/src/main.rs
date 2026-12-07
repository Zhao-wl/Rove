// 发布版是窗口程序：双击启动时不再附带一个控制台窗口。埋点仍写到 stdout，
// 由 `xtask startup` 这类把 stdout 接成管道的调用方读取；没有控制台时写入被丢弃。
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
use std::time::{Instant, SystemTime, UNIX_EPOCH};
fn main() {
    #[cfg(all(windows, feature = "native-five-decoration-probe"))]
    if std::env::var_os("ROVE_FIVE_DECORATION_PROBE").is_some() {
        std::process::exit(rove_ui::skeleton::run_five_decoration_probe());
    }
    match rove_update::install::restore_launch_arguments() {
        Ok(true) => return,
        Ok(false) => {}
        Err(error) => eprintln!("恢复更新前的启动参数失败：{error}"),
    }
    let started = process_start();
    println!(
        "MAIN_EPOCH_MS {}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis()
    );
    let strings = rove_ui::skeleton::appearance::strings().unwrap();
    let message = |key| rove_ui::skeleton::appearance::message(&strings, key, &[]);
    // #28：`rove.exe <路径>`。没有参数就是空窗口（欢迎页）；参数是文件就打开文件，是文件夹就作为
    // 工作区打开；不存在的路径照常开窗口，内容区显示错误占位页（UX_SPEC §6.4），不弹模态框。
    let (extensions, args) = split_extensions_arg(std::env::args_os().skip(1));
    let (user_dir, rest) = parse_args(args);
    let startup = rove_ui::welcome::startup::plan(rest);
    // #104：应用唯一的设置服务（共享 VS Code 的 settings.json，热加载）。
    let settings = match rove_ui::app_settings::open(user_dir) {
        Ok(settings) => settings,
        Err(e) => {
            eprintln!("{} ({e})", message("app.noUserDir"));
            std::process::exit(2)
        }
    };
    rove_ui::skeleton::launch_with_settings(startup, settings, started, extensions);
}

/// 拆出 `--vscode-user-dir`（FEATURES §13 规则 1），其余参数都是要打开的路径（#28）。
fn parse_args(
    args: impl IntoIterator<Item = std::ffi::OsString>,
) -> (Option<std::path::PathBuf>, Vec<std::ffi::OsString>) {
    rove_config::paths::split_user_dir_arg(args)
}

fn split_extensions_arg(
    args: impl IntoIterator<Item = std::ffi::OsString>,
) -> (Option<std::path::PathBuf>, Vec<std::ffi::OsString>) {
    let mut args = args.into_iter();
    let mut extensions = None;
    let mut rest = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--vscode-extensions-dir" {
            extensions = args.next().filter(|path| !path.is_empty()).map(Into::into);
        } else if let Some(path) = arg
            .to_str()
            .and_then(|s| s.strip_prefix("--vscode-extensions-dir="))
        {
            extensions = (!path.is_empty()).then(|| path.into());
        } else {
            rest.push(arg);
        }
    }
    (extensions, rest)
}

/// Include loader time before main on the supported Windows platform.
fn process_start() -> Instant {
    let now = Instant::now();
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::FILETIME,
            System::Threading::{GetCurrentProcess, GetProcessTimes},
        };
        let mut created: FILETIME = unsafe { std::mem::zeroed() };
        let mut exited = created;
        let mut kernel = created;
        let mut user = created;
        // SAFETY: current-process pseudo-handle is valid and all four FILETIMEs are writable.
        let ok = unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        };
        if ok != 0 {
            let ticks = ((created.dwHighDateTime as u64) << 32) | created.dwLowDateTime as u64;
            // FILETIME is 100ns since 1601, Unix epoch starts in 1970.
            if let Some(ticks) = ticks.checked_sub(116_444_736_000_000_000) {
                let start = UNIX_EPOCH + std::time::Duration::from_nanos(ticks * 100);
                if let Ok(age) = SystemTime::now().duration_since(start) {
                    if let Some(instant) = now.checked_sub(age) {
                        return instant;
                    }
                }
            }
        }
        eprintln!("PROCESS_CLOCK_UNAVAILABLE: falling back to main entry");
    }
    now
}

#[cfg(test)]
mod tests {
    use super::{parse_args, split_extensions_arg};
    use std::{ffi::OsString, path::PathBuf};

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn extensions_override_is_not_taken_for_a_project_path() {
        let (extensions, rest) = split_extensions_arg(args(&[
            "--vscode-extensions-dir",
            "first",
            "--vscode-user-dir",
            "settings",
            "project",
            "--vscode-extensions-dir=second",
        ]));
        assert_eq!(extensions, Some(PathBuf::from("second")));
        assert_eq!(
            parse_args(rest),
            (Some(PathBuf::from("settings")), args(&["project"]))
        );
    }

    #[test]
    fn user_dir_argument_is_not_taken_for_a_path_to_open() {
        assert_eq!(
            parse_args(args(&["--vscode-user-dir", r"D:\Cursor\User", r"D:\Game"])),
            (Some(PathBuf::from(r"D:\Cursor\User")), args(&[r"D:\Game"]))
        );
        assert_eq!(
            parse_args(args(&[r"D:\Game", r"--vscode-user-dir=E:\VSCodium"])),
            (Some(PathBuf::from(r"E:\VSCodium")), args(&[r"D:\Game"]))
        );
        // 不传时由 rove-config 按环境变量与 %APPDATA% 解析。
        assert_eq!(parse_args(args(&["proj"])), (None, args(&["proj"])));
        assert_eq!(
            parse_args(args(&["--vscode-user-dir", "X"])),
            (Some(PathBuf::from("X")), vec![])
        );
    }

    /// #28：多个路径参数全部保留；没有参数是空窗口（欢迎页）。
    #[test]
    fn every_path_argument_is_kept_and_no_argument_is_an_empty_window() {
        assert_eq!(
            parse_args(args(&[r"D:\Game", r"D:\Other", "a.cs"])).1,
            args(&[r"D:\Game", r"D:\Other", "a.cs"])
        );
        let startup = rove_ui::welcome::startup::plan(parse_args(args(&[])).1);
        assert!(startup.is_empty_window());
    }
}
