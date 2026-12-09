# 发布流程（issue #76）

## Windows x64 原生发布构建

Release 工作流先从当前提交构建 `rove.exe`，再通过 `cargo xtask release --skip-build --binary`
交给现有安装器和清单流程。原生构建使用 Clang 20.1.8、Visual Studio x64 C++ 工具、Windows SDK、
Python 3 和 PowerShell 7.4 或更新版本。LLVM 默认查找 `%ProgramFiles%/LLVM/bin`，可以用
`ROVE_RELEASE_LLVM_BIN` 指向同版本工具目录。

本地从干净的候选提交复现未签名构建和打包，组件 zip 路径由组件脚本最后一行返回。

```powershell
$component = (& ./scripts/components/package-indexer.ps1 | Select-Object -Last 1)
$native = Join-Path (Get-Location) 'target/native-release'
./scripts/release/native-csharp/build.ps1 -OutputDirectory $native -RunChecks
cargo xtask release --skip-build --binary (Join-Path $native 'rove.exe') --unsigned --require-installer --component $component
```

`-RunChecks` 执行语法、C# 导航回归和无窗口语法预算。Release 的手动触发默认以未签名产物
验收这条构建路径。语法预算失败时，工作流仍保存未签名产物和预算报告，并将运行标记为失败。
构建记录 `native-build.json` 提供源码提交、IR 配置、原生对象和可执行文件摘要。
固定的 `ir.profdata` 源自 [#395 的 IR PGO 训练](https://github.com/Zhao-wl/Rove/actions/runs/48194801950)。
构建会核对 IR 配置的 SHA-256。GitHub Actions 沿用性能验收时的原生编译目录，并核对三份解析器
COFF 对象去时间戳后的 SHA-256。本地临时目录可能导致对象摘要不同，构建记录保留各自的摘要。
更新编译器、训练配置或解析器版本时，须重新生成摘要并复跑 #395 的预算和分发验收。
Windows Perf 使用同一原生编译入口。手动选择仅语法模式可运行无窗口的语法预算并上传报告，
这类结果不会作为完整 Perf 基线。

> 本文是发布的操作手册与约定。规则在 `AGENTS.md`，体积预算在 `perf/budgets.toml`，
> 组件包的约定在 [CS_INDEX_FORMAT](CS_INDEX_FORMAT.md)「组件包与安装约定」。

Rove 的发布有两条等价的路径，产出同一套产物：

| 路径 | 入口 | 什么时候用 |
|---|---|---|
| GitHub Actions | [`.github/workflows/release.yml`](../.github/workflows/release.yml)，打 `v*` tag 触发 | 正常情况 |
| 本地 | 第 3 节的原生构建、`cargo xtask release` 与 `upload.ps1` | Actions 额度耗尽时 |

两条路径都**先打 C# 索引组件包、再用 `--component` 传给发布命令**（issue #238）：漏了这一步，
签名清单 `latest.json` 的 `components` 就是空数组，已经装了索引组件的用户永远等不到这次组件更新。
Actions 自己跑 `scripts/components/package-indexer.ps1`；本地这一步是人工的，所以
**正式发布（`stable` 频道 + 非预发布版本号）漏传 `--component` 会直接失败**，
确实要发一版不带组件的就显式加 `--no-component`（只警告，照常产出）。

两条路径都调用 `xtask/src/release.rs` 打包。签名私钥来源由运行环境决定。
Actions 读 secret `ROVE_UPDATE_SIGNING_KEY`，本地读 `%LOCALAPPDATA%\Rove-release\update-signing.key`。

## 1. 产物

一次发布产出下面这些东西（都在 `target/release-dist/<版本>/`）：

| 文件 | 说明 |
|---|---|
| `Rove-<版本>-win-x64.zip` | 便携版：解压即用，不写注册表 |
| `Rove-<版本>-win-x64-setup.exe` | 安装包：用户级安装，见下一节 |
| `SHA256SUMS.txt` | 上面全部产物的 SHA-256 |
| `latest.json` + `latest.json.sig` | #149 的更新清单与 ed25519 分离签名 |
| `release-notes.md` | Release 说明草稿（SmartScreen、WebView2、卸载说明都写好了） |
| `upload.ps1` | 人工执行的上传脚本（打 tag → 建**草稿** Release → 上传） |
| `rove-indexer-cs-<版本>-win-x64.zip` | C# 索引组件手动包，保留版本目录，也随 Inno Setup 安装器分发 |
| `rove-indexer-cs-<版本>-win-x64-update.zip` | 从手动包生成的自动更新包，`component.json` 和索引程序位于 ZIP 根目录 |

**发布附件 = 这个目录里的全部文件（`upload.ps1` 除外）**，两条路径都照这个目录上传，
所以组件包必须躺在这里，而不是留在 `target/components/`。`cargo xtask release` 收工前会自检
一遍：清单引用的每个文件都在目录里且大小与 SHA-256 对得上，目录里的每个 `.zip` / `.exe`
也都被清单引用——两个方向都查，才能既防「附件有、清单没有」也防「清单有、附件没有」。

发布包的内容清单在 [`packaging/package-contents.toml`](../packaging/package-contents.toml)：
`rove.exe` + `LICENSE.txt` + `THIRD_PARTY_NOTICES.md` + `README.md`。主题、语言配置、codicons、
Markdown 预览资源等**全部嵌在 `rove.exe` 里**，所以包里没有资源目录；体积报告按来源分项列出它们。

## 2. 安装器选型：Inno Setup（2026-11-13 确认）

| 维度 | Inno Setup 6 | WiX 4/5 |
|---|---|---|
| 用户级安装（不需要管理员） | `PrivilegesRequired=lowest` 一行搞定 | 可以做 per-user MSI，但要处理 `ALLUSERS`/`MSIINSTALLPERUSER`，更绕 |
| 升级与卸载 | AppId 相同即原地升级；`uninsdeletekey` 自动收回注册表 | 组件规则（GUID、KeyPath）严格，写错容易留残留或升级失败 |
| 文件关联与右键菜单 | `[Registry]` 几行，带卸载标记 | 需要 `util:` 扩展或自定义 CA，成本更高 |
| CI 无人值守构建 | `choco install innosetup` + `ISCC.exe script.iss`，几秒 | 需要 WiX Toolset + MSBuild，构建链更长 |
| 静默安装参数 | `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART`（#149 直接用） | `msiexec /qn`，但 per-user MSI 的静默升级坑更多 |
| 产物体积 | 单个 exe，LZMA2，比 MSI 小 | MSI 通常更大 |

结论：**Inno Setup**。VS Code 的 User Installer 也是 Inno Setup，用户习惯一致；MSI 的唯一优势
（组策略部署）正好在本 issue 的「不包含」里。脚本是 [`packaging/windows/rove.iss`](../packaging/windows/rove.iss)。

安装器的约定（逐条对应验收标准，`cargo test -p xtask` 里有对脚本文本的检查）：

- 装到 `%LOCALAPPDATA%\Programs\Rove`，`PrivilegesRequired=lowest`，**只写 `HKCU`，不写 `HKLM`**；
- 可选项**默认全不勾**：桌面快捷方式、文件关联、文件右键菜单、目录右键菜单、C# 索引组件。
  其中「安装 C# 索引组件」是条件编译出来的：只有 `cargo xtask release --component <zip>`
  把组件包带进来（转成 ISCC 的 `/DComponentZip=<绝对路径>`）时才会出现，否则整段不生成；
- 文件关联走 `HKCU\Software\Classes\Rove.SourceFile` + 各扩展名的 `OpenWithProgids`，
  **不写扩展名的默认值**，所以只出现在「打开方式」里，不抢默认程序。
  清单：`.cs .json .jsonc .yaml .yml .xml .md .log .txt .shader .hlsl .lua .asmdef`；
- 右键菜单「用 Rove 打开」：文件用 `"%1"`，目录与目录空白处用 `"%V"`（路径作为启动参数 → 以它为工作区打开）。
  **不往 PATH 里加东西**（UX_SPEC §1.6：只接受启动参数，不提供 shell 命令行工具）；
- 卸载清除程序目录、快捷方式与全部注册表项；用户数据（`%LOCALAPPDATA%\Rove`）**默认保留**，
  卸载开始前弹一次确认框「是否同时删除用户数据」，默认按钮是「否」（静默卸载不问，按保留处理）；
- 静默升级：`/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /NOCANCEL /SP-`，`CloseApplications=yes`
  让安装器等 `rove.exe` 退出，`RestartApplications=no`（重启与启动参数由 #149 的更新端决定）。
  这组参数同时写进 `latest.json` 的 `installer.silent_args`，更新端照着调用即可；
- **安装器不联网**：不捆绑、不下载 WebView2 运行时，也不下载索引组件（组件来自随包的本地 zip）。

## 3. 本地发布（Actions 额度耗尽时用这条）

```powershell
# 0. 一次性：生成签名密钥对（私钥在仓库外，公钥提交进仓库）
cargo xtask release-keygen

# 1. 打索引组件包（需要 .NET 9 SDK）。**正式发布不能跳过这一步**：
#    脚本最后一行输出就是 zip 的路径，下一条命令要用它。
$component = (& ./scripts/components/package-indexer.ps1 | Select-Object -Last 1)

# 2. 构建原生 Windows x64 程序，再打包并签名
$native = Join-Path (Get-Location) 'target/native-release'
./scripts/release/native-csharp/build.ps1 -OutputDirectory $native
$binary = Join-Path $native 'rove.exe'
cargo xtask release --skip-build --binary $binary --require-installer --component $component

# 3. 核对体积与产物，然后人工上传（脚本会先让你输入 yes 确认）
cargo xtask check-size --binary $binary
powershell -NoProfile -File target\release-dist\<版本>\upload.ps1
```

要点：

- 版本号的**唯一来源**是根 `Cargo.toml` 的 `[workspace.package] version`。改版本只改那一处，
  版本资源、安装包、`latest.json`、「关于」对话框都跟着变；`cargo xtask check-version --tag v0.1.0`
  校验 tag 与它一致（CI 在打 tag 时跑同一条命令）。
- 第 1 步漏了的话，打包命令会报错（issue #238），错误里写着怎么补；
  真要发一版不带组件的就加 `--no-component`。预发布版本号（`0.2.0-rc1`）与非 `stable`
  频道只警告不失败。
- 没装 Inno Setup 时 `cargo xtask release` 会跳过安装包并给出提示，其余产物照常产出；
  加 `--require-installer` 则视为失败。ISCC.exe 的位置可以用 `ROVE_ISCC` 指定。
- 产物可复现：`Cargo.lock` 已锁定，工具链固定在 `rust-toolchain.toml`；
  Actions 会把 `rustc -vV` / `cargo -vV` 存进 `toolchain.txt` 一起上传，本地发布时请一并记录。
- **本命令不打 tag、不创建 Release、不上传任何东西**；上传是人工的一步。

## 4. 更新清单 `latest.json` 与签名

格式由 #149 定义（字段逐项说明、更新端怎么校验、怎么演练都在 [UPDATE](UPDATE.md)），
本 issue 负责生成与签名。当前字段（`schema = 1`）：

```json
{
  "schema": 1,
  "product": "rove",
  "channel": "stable",
  "version": "0.1.0",
  "released": "2026-11-14",
  "commit": "<40 位提交号>",
  "notes_url": "https://github.com/Zhao-wl/Rove/releases/tag/v0.1.0",
  "installer": { "file": "...", "url": "...", "size": 0, "sha256": "...", "silent_args": ["/VERYSILENT", "..."] },
  "portable": { "file": "...", "url": "...", "size": 0, "sha256": "..." },
  "components": [ { "id": "indexer-cs", "version": "1.2.0.0", "file": "...", "url": "...", "size": 0, "sha256": "..." } ]
}
```

`installer` 在没有产出安装包时是 `null`（例如本机没装 Inno Setup 就跑了 `cargo xtask release`），
`components` 没有可选组件时是空数组；**正式发布的清单里两者都必须有内容**：`components` 为空
意味着已装索引组件的用户拿不到这次更新（issue #238），所以漏传 `--component` 时发布命令直接失败。
`components[].version` 从手动包名解析，生成自动更新包时会核对 ZIP 内 `component.json`
里的版本。组件条目的 `file`、`url`、`size` 和 `sha256` 指向自动更新包。可选的 `manual`
字段登记手动包的同一组信息，两份 ZIP 都纳入签名清单和 `SHA256SUMS.txt` 校验。

更新端（#149）拿到这份清单后：**只有已经装了组件的机器才会下载组件包**，没装的不会被自动装上
（`rove_update::component::plan`，#43 的组件是可选的）。`cargo test -p xtask` 里有一条测试直接
把本流水线产出的 `latest.json` 喂给那个判定，两种情况都压住。

签名是**分离式**的：对 `latest.json` 的**字节**签名，写出 `latest.json.sig`，内容是一行
`ed25519 <base64 的 64 字节签名>`。验签时读同样的两个文件，**不要重新序列化 JSON**
（字段顺序或空白的差异会让验签失败）。公钥在
[`packaging/release/update-signing.pub`](../packaging/release/update-signing.pub)（同样是
`ed25519 <base64>`，带注释行），#149 把它编进 `rove.exe`。

- 私钥在**仓库外**：`%LOCALAPPDATA%\Rove-release\update-signing.key`（`ROVE_RELEASE_KEY` 可改位置）。
  xtask 从不打印私钥内容，错误信息里也只有路径。
- 校验：`cargo xtask release-verify --file <latest.json>`（发布命令自己也会先验一遍再收工）。
- 换密钥对意味着已发布的清单全部失效：`release-keygen` 发现私钥已存在时会拒绝覆盖，确需重来加 `--force`。

## 5. 体积报告

`cargo xtask check-size` 为 CI 和发布流水线生成体积报告。

- `rove.exe` 的体积与相对 M0 基线（6.2 MB）的变化；
- 发布包（`package-contents.toml` 里的全部文件）的体积；
- 嵌入 `rove.exe` 的资产分项（Markdown 预览资源、codicons、主题、语言配置、高亮查询、
  默认键位表、设置目录），这样体积长了能看出是谁长的。

C# 索引组件是独立的可选包，用 `--component <zip>` 单独报告其体积。
发布包的 30 MB 上限已于 2026-11-18 取消（#280）。

**体积的两项约定（#193，2026-11-17 实测，同一棵树、本机 MSVC）**：

| 配置 | `rove.exe` |
|---|---|
| `lto = "thin"`，`image` 默认全部格式 | 31,773,696 B |
| `lto = "fat"` | 30,922,752 B |
| `lto = "fat"` + `image` 只留 png / gif / webp / bmp / ico | **29,661,184 B** |

1. release 用 **fat LTO**（根 `Cargo.toml`）；`[profile.bench]` 仍是 thin，基准只做相对比较。
2. gpui 对 `image` 的依赖**关掉默认格式**（`vendor/gpui/Cargo.toml`），只留 gpui 自身代码要的
   解码器。Rove v0.1 不显示图片；R63 图片预览要加格式时，在那里按需加回并复测本命令。

另外，`panic = "abort"` **不能用**：`rove-syntax` 靠 `catch_unwind` 兜住单个高亮任务的 panic。

## 6. 依赖许可

`cargo xtask licenses --check`（CI 的「依赖许可汇总」任务）：

- 许可信息来自 `cargo metadata`，不需要联网，也不需要额外装工具；
- 允许的许可写在 [`packaging/licenses/allowed.toml`](../packaging/licenses/allowed.toml)，
  按 SPDX 语义判定（`A OR B` 取其一，`A AND B` 两边都要）。所以 `Apache-2.0 OR GPL-2.0-only`
  可以用，纯 copyleft 的依赖会失败；
- 汇总表 [`packaging/licenses/rust-dependencies.md`](../packaging/licenses/rust-dependencies.md)
  由 `cargo xtask licenses --write` 生成并提交；**加了依赖忘了重新生成也会失败**。

移植代码与随包资产的逐项声明仍然在 [`THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md)，
它随安装包与便携版一起分发，「关于」对话框里有一个按钮直接打开安装目录里的那一份。

## 7. Windows 安装验收清单

v0.4.0 按 [#377](https://github.com/Zhao-wl/Rove/issues/377) 在本机 Windows 11 x64 验收。
记录系统版本、测试账户、目录重定向及已安装的 .NET、WebView2、VS Code。降级场景记录实际采用的组件配置。
升级用上一正式版 v0.3.0 和本次候选安装包，记录两份安装包的 SHA-256。

| # | 步骤 | 期望 |
|---|---|---|
| 1 | 双击安装包 | SmartScreen 提示「未知发布者」→「更多信息」→「仍要运行」可放行（未签名，D11） |
| 2 | 走完向导（可选项全不勾） | 不弹 UAC，装到 `%LOCALAPPDATA%\Programs\Rove`，开始菜单有快捷方式 |
| 3 | 启动 Rove，打开一个 Unity 项目 | 能读代码、能搜索。未安装可选 C# 索引组件时，确认使用声明索引并检查状态提示。勾选组件后，在进程找不到系统 `dotnet` 的配置下验证随包运行时及精确索引 |
| 4 | 打开一个 `.md` | 有 WebView2 → 预览；没有 → 以源码打开并提示一次（**不自动下载**） |
| 5 | 「关于」对话框 | 版本 / 提交号 / 构建日期 / gpui / 索引组件状态齐全，「复制」可用 |
| 6 | 重新安装，勾上文件关联与两个右键菜单 | `.cs` 出现在「打开方式」里但默认程序不变；文件与目录右键都有「用 Rove 打开」，目录项以该目录为工作区打开 |
| 7 | 装上一正式版后装本次候选版 | 原地升级，不留旧版本目录，设置与工作区状态还在 |
| 8 | 静默升级 `setup.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART` | 无界面完成；运行中的 `rove.exe` 会被要求退出后再装 |
| 9 | 卸载（确认框选「否」） | 程序目录、快捷方式、`HKCU\Software\Classes` 下的 `Rove.*` 与 `shell\Rove` 全部消失；`%LOCALAPPDATA%\Rove` 还在 |
| 10 | 再装一次并卸载，确认框选「是」 | `%LOCALAPPDATA%\Rove` 也被删除 |
| 11 | 用户名含中文 / 空格、OneDrive 重定向的账户 | 以上全部重跑一遍 |

检查注册表残留：

```powershell
reg query HKCU\Software\Classes /f Rove /s
reg query HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall /f Rove /s
```

### v0.4.0 候选在本机 Windows 11 的实测记录

2026-12-03 在 Windows 11 x64（22631.6199）的临时标准账户中实测候选 `c1400e19d49f`。账户创建和清理使用管理员权限，安装器和被测应用以标准用户身份运行。安装目录另测了带空格的自定义路径。宿主安装了 x64 .NET 8.0.4 和 9.0.0、WebView2 Runtime 158.0.4370.45、VS Code 1.146.0。

| §7 检查 | 实测结果 |
|---|---|
| 2 默认安装 | 向导使用默认目录与默认任务，安装至当前用户的 `%LOCALAPPDATA%\Programs\Rove`，开始菜单快捷方式指向安装后的程序。 |
| 3 读码、搜索和 F12 | 同一份真实 Unity 工程中，两种组件配置均从 `MatchApplicationHost.cs` 第 19 行跳到 `MatchApplicationTimingLease.cs` 第 8 行第 25 列。未装组件时使用声明索引。装有组件时精确索引包含 3,873 个文件、177,148 个符号，F12 前后采用同一代索引。限制进程 PATH 后找不到系统 dotnet，索引子进程加载的是随包 coreclr.dll。 |
| 4 Markdown | 本机 WebView2 正常时显示渲染内容。为进程指定不存在的运行时目录后，显示源码与缺少运行时提示。重复打开时的提示次数、降级期间是否尝试联网下载仍待验证。 |
| 5 关于 | 两种安装方式的原图均显示版本 0.4.0、提交、构建日期、gpui 0.2.2 和对应的索引组件状态。“复制”按钮的真实剪贴板读回待桌面验证。 |
| 6 关联与菜单 | 已核对开始菜单、桌面快捷方式目标、文件关联及文件、目录、目录背景的 shell 命令。安装前后 .cs 默认程序对照、资源管理器实际点击与系统图标外观待桌面验证。 |
| 7–8 原地静默升级 | 旧版打开工程时启动升级，旧进程退出，安装目录保持一致，新版能够打开窗口。升级前后设置与工作区布局的哈希一致。 |
| 9–10 卸载 | 静默卸载保留用户数据。交互卸载分别选择保留和删除，两条路径都核对了确认框、卸载日志及最终文件状态。 |

本轮使用未签名的本地安装包，SmartScreen 提示尚无实测记录。测试账户使用默认配置文件路径；中文或带空格的用户名、OneDrive 重定向、任务栏和 Alt+Tab 中的安装版图标仍缺实测记录。

| 安装包或证据 | SHA-256 |
|---|---|
| 0.3.0 基线安装包 | `791e1680a45e81ead173c506e8853dc7575c81fe342b03f8837d35e5c815e134` |
| 0.4.0 候选安装包 | `9b5f239e1f0779edc4e0ae07c35896d2cd4233eea7f593886aa188e25ed3bdd2` |
| 本机归档 `377-c1400e1-installer-windows11-8-runs.zip`（含失败重试与最终回执） | `864975869d9d584cf8fffd7c6abad6df0c63bb8ddbe7df4dd64c70213f20b1c4` |

## 8. 人工事项（本 issue 不做、也做不了的）

- [ ] 把私钥备份进密码管理器，并存入 GitHub Actions 的 secret `ROVE_UPDATE_SIGNING_KEY`
      （内容就是 `update-signing.key` 的那一行 `ed25519 <base64>`）。
- [ ] 本机装 Inno Setup 6（<https://jrsoftware.org/isdl.php>）后重跑 `cargo xtask release`，
      产出安装包，按第 7 节的环境和清单完成验证。
- [ ] Authenticode 代码签名证书的采购（D11：首版不签名，SmartScreen 会提示未知发布者）。
- [ ] Release 说明里附一张 SmartScreen 提示的截图（`release-notes.md` 已写好文字说明）。
- [ ] 第 7 节第 7 条（`v0.1.0` → `v0.1.1`）跑完后，接着验自动更新的那一轮：
      见 [UPDATE](UPDATE.md) §9（装 v0.1.0 → 发布 v0.1.1 → 自动检查、下载、提示 →
      重启后版本变了且会话原样恢复）。
