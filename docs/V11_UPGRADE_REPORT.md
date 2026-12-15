# v1.0.1 → v1.1.0 升级与分发验收（#455）

2026-12-15，维护者确认将 1 MB Unity C# 首屏高亮预算从 50 ms 调整为 **60 ms**。两份原始报告按新预算复核均通过。旧工作流的失败状态和测量值保留在下表，性能数值本身没有变化。未打标签、创建 Release 或签发正式更新。是否正式发布仍由维护者决定。

修订见 [PROJECT_CHARTER §6](PROJECT_CHARTER.md)。在两批下载的产物中分别对 `rove-native-candidate/syntax-budget.json` 执行 `cargo xtask bench --from <文件> --check-budgets`。两轮均无超限项，未采集的指标不计入通过。沿用原始样本、前 50 行可见范围、均值统计和后台全量补齐策略，未修改高亮算法。修订后重新打包的验证记录见 [#490](https://github.com/Zhao-wl/Rove/pull/490)。

## 候选与判断依据

- 旧版 [v1.0.1](https://github.com/Zhao-wl/Rove/releases/tag/v1.0.1) 为 `9548b32560e4ce380eb41d2bbe066b567c030c59`。用仓库公钥验证原始 latest.json 分离签名。旧安装包 SHA-256 为 `402c48c0d89bd8fe5b2e3307870e9c60f54f3062083fa44b15da38f7c33c2f6a`。
- [候选源码](https://github.com/Zhao-wl/Rove/commit/d748613d6c70e5b449b0d79e6d80001afa075137) 为 `d748613d6c70e5b449b0d79e6d80001afa075137`，已含 [#489](https://github.com/Zhao-wl/Rove/pull/489)。Windows x64 MSVC，rustc 1.100.1，Clang 20.1.8，IR PGO，托管机 Xeon Platinum 8573C，2 核 4 线程。三份原生对象去时间戳摘要均与基准匹配。
- 本机 fmt、clippy、workspace 测试通过，Rust 汇总 2,637 通过、0 失败。没有输入时提前返回的用例已计入汇总。下列真实产物、跨版本会话及索引测试另行指定输入复跑，并核对完成日志。
- [双工程验收](V11_ACCEPTANCE_REPORT.md) 对应更早的 354fd07。其内存问题在 [#489 对应的 Perf](https://github.com/Zhao-wl/Rove/actions/runs/49488418760) 上由 61.5 降至 59.7 MB，预算 60 MB，本机两轮仍为 63.5 MB。该分支 C# 首屏 46.57 ms。[合并后主线 Perf](https://github.com/Zhao-wl/Rove/actions/runs/49498949084) 因 Actions 内部错误中断，没有形成新的预算结论。

| Windows 构建 | 测前 CPU 三次采样 | 首屏均值 | 原 50 ms 预算 | 现 60 ms 预算 |
|---|---|---:|---|---|
| [第一轮](https://github.com/Zhao-wl/Rove/actions/runs/49499076743) | 0%、8%、3% | 52.19 ms | 失败 | 通过 |
| [独立复测](https://github.com/Zhao-wl/Rove/actions/runs/49505117682) | 0%、2%、8% | 50.23 ms | 失败 | 通过 |

两次都用 release.yml 的手动 unsigned 模式。两轮分别按本轮的清单、SHA256SUMS.txt 和 native-build.json 核验。文件摘要跨轮不同，不混用。下表是实际运行安装器的**第二轮**。

| 产物 | 字节 | SHA-256 |
|---|---:|---|
| Rove-1.1.0-win-x64-setup.exe | 26,698,101 | `ad036e2fbbb21f7f08dfe93290511596a69798c4a8ce7f3ab70e7aadb9681423` |
| Rove-1.1.0-win-x64.zip | 15,047,563 | `bd1085a2d20f36dc8b1374ddf8d9f4ff24e84c8b5091b472e12116944ebf6789` |
| rove-indexer-cs-1.5.0.0-win-x64.zip | 14,760,049 | `36bb826449524740d84b14500066570628dabea46db8868b77f7d454436d2bb4` |
| rove-indexer-cs-1.5.0.0-win-x64-update.zip | 14,356,347 | `466aa870a88fa668688ea4b186072156e6dbf0c69bc8a7f9c3485e44b909d37f` |

便携版与安装后的 rove.exe 均匹配构建记录 `1c467ac1017ad33f744f6343be9de238e8763474a1903a2fae3f484704f326e2`。版本资源为 1.1.0，含 d748613d6c70。手动包去掉顶层版本目录后与更新包各 78 个文件，逐相对路径和 SHA-256 一致。

## 分项证据与边界

- **实际安装通过**。[两台全新 Windows 托管虚机](https://github.com/Zhao-wl/Rove/actions/runs/49511301931) 分别跑 clean 和 upgrade。干净安装核对用户级卸载登记、程序版本和摘要，未勾选组件时未创建组件目录。升级机先安装 1.0.1 并选择组件，再静默覆盖为 1.1.0，核对测试标记文件未变、1.5.0.0 组件格式为 v4。脚本见 [v11-install.ps1](../scripts/verification/v11-install.ps1)，仅限一次性托管机。安装时没有运行用户桌面上的安装器。
- **回环下载和校验通过**。两批各 6 项演练均通过。真实安装包经 WinHTTP 下载并核对哈希，实际解包升级组件，模拟重启后确认状态与旧组件清理。覆盖篡改安装包、错误签名和禁用更新。仅在内存中重写下载 URL 并用测试密钥签署回环副本，生产公钥拒绝该签名。正式候选签名仍待发布流程验证。
- **跨版本恢复通过**。旧版 GPUI 测试进程生成两页、搜索词 Player、未保存草稿、字号 17 和带注释设置。新进程读取原路径下旧版生成的会话与备份，断言页签顺序、活动页、搜索词、脏标记、完整草稿，设置和磁盘原文逐字不变。这项与虚机运行安装器分开执行。
- **索引迁移通过**。1.4.2.0 在临时双文件 C# 工程写出真实 v3 缓存。新版生命周期用 1.5.0.0 切换至新世代，读取 v4 并核对文件数。缺组件降级、失败重建不暴露精确快照、未安装时不自动下载另由组件与工作台测试覆盖。
- **禁用更新采样通过**。两轮在独立目录以便携版、无索引组件、临时工程和 none 模式运行 60 秒。第一轮 59 次，第二轮 63 次，均未观测到出站连接。netstat 采样可能漏掉短连接。
- **待验**。正式更新清单签名、交互式安装向导、SmartScreen、真实桌面从编辑到更新器重启的连续操作、双屏混合 DPI 及 F1 实窗遗留项。未把诊断包用于发布。

## 复跑

将已验签的上版清单、签名与组件更新包置于临时目录 baseline，候选清单和四个文件置于同级 candidate。令 ROVE_V11_PACKAGES 指向父目录，ROVE_V11_SHA 为候选完整 SHA。将已校验的两个组件分别解压，ROVE_V11_INDEXER_OLD 和 ROVE_V11_INDEXER_NEW 指向各自的可执行文件。用 ROVE_V11_PROFILE 指定独立空目录。在旧版临时工作树仅追加本票 hotexit_tests.rs 中的同名测试，先运行该测试，再在候选工作树以相同绝对目录运行。复跑前使用新的空目录。以下命令须核对完成日志，缺少输入会打印跳过。

```powershell
cargo test -p rove-ui --lib v11_upgrade_restores_old_window -- --nocapture
cargo test -p rove-lang-cs --test lifecycle v11_rebuilds -- --nocapture
cargo test -p rove-update --test rehearsal -- --test-threads=1 --nocapture
cargo xtask netwatch --exe $portableExe --mode none --seconds 60 --project $sample --require-silent
```

虚机分别准备全新的 Windows runner，将第二轮 rove-release artifact 按原目录展开，升级组在根下另放上版安装器。传入 -Packages、-Source 和 -Scenario clean 或 upgrade。执行记录所用的[一次性工作流](https://github.com/Zhao-wl/Rove/blob/29cdbc91cda15d23faee1f59c1e43c208f0fa674/.github/workflows/v11-install.yml)仅用于本次分支验证。
