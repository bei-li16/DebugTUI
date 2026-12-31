# 发布与安装 DebugTUI

GitHub 仓库：<https://github.com/bei-li16/debugtui>。当前通过 GitHub Release 分发安装包，npm 从 Release URL 安装；源码 push 和 Release 附件发布是两个独立操作。

## 1.4.10 发布与安装

本版新增面板分界拖动，调整工作区配色及 Windows 终端输入与输出。发布前检查 `scripts/test-pane-resize.ps1` 的拖动、复位、缩放与小窗口场景，并验证单色与真彩色终端。用已校验的 1.4.9 TGZ 检查升级和配置保留。运行 `scripts/release-assets.ps1 -IncludeTools`，核对内置 OpenOCD、对应源码、手册、校验和与验证附件。发布后复查 Latest 和全局安装。详见 [1.4.10 更新说明](docs/release-1.4.10.md)。

## 1.4.9 发布与安装

本版优化寄存器搜索、快照传递和缓存命中后的唤醒。发布前在 Windows x64 运行离线回归、分发测试和 STM32F429 实板验收。以正式版 1.4.8 的已校验 TGZ 验证升级、重复安装、配置保留及卸载。使用 `scripts/release-assets.ps1 -IncludeTools` 打包，核对内置 OpenOCD、对应源码、手册与验证附件。发布后复验 Latest 以及全局安装。详见 [1.4.9 更新说明](docs/release-1.4.9.md)。

## 1.4.8 发布与安装

本版调整 Windows 窗口尺寸查询、寄存器搜索期间的重绘与等待诊断。发布前运行离线回归、终端缩放和搜索计时测试，分别核对关闭跟踪时的响应和开启跟踪时的阶段记录。用正式版 1.4.7 的 TGZ 和 SHA256 验证升级、重复安装、配置保留和卸载。使用 `scripts/release-assets.ps1 -IncludeTools` 打包，核对内置 OpenOCD、对应源码与 PDF、TeX 手册。发布后复验 Latest 安装和全局 EXE 的 STM32F429 搜索及访问保护。详见 [1.4.8 更新说明](docs/release-1.4.8.md)。

## 1.4.7 发布与安装

本版优化寄存器搜索调度、定时器唤醒和终端输出。用正式版 1.4.6 的 TGZ 与其 SHA256 验证升级，检查重复安装、用户配置保留和卸载。使用 `scripts/release-assets.ps1 -IncludeTools` 打包，并核对内置 OpenOCD、对应源码和用户手册。发布后从 Latest 复验安装，再以全局 EXE 运行 STM32F429 搜索和访问保护检查。详见 [1.4.7 更新说明](docs/release-1.4.7.md)。

## 1.4.6 发布与安装

使用 `scripts/release-assets.ps1 -IncludeTools` 同时打包新版 EXE、THA 设备配置和 OpenOCD 脚本。保留内置 OpenOCD 的对应源码。用正式版 1.4.5 的 TGZ 验证升级，并在发布后复验 Latest 安装。退出测试记录每次断开后首次独立轮询的结果，区分目标自行运行和测试脚本后续恢复。详见 [1.4.6 更新说明](docs/release-1.4.6.md)。

## 1.4.5 发布与安装

本版修复寄存器首次显示和恢复搜索偏好后的自动读取，并优化 Windows 键盘输入。用正式版 1.4.4 TGZ 验证升级，核对内置 OpenOCD 和对应源码包的 SHA256。验收时同时检查窗口放大后的自动读取、搜索中按 End 的选中行和受保护寄存器。详见 [1.4.5 更新说明](docs/release-1.4.5.md)。

## 1.4.4 发布与安装

本版更新寄存器搜索、偏好保存、状态显示和 Probe caps 分类。沿用 1.4.3 的内置 OpenOCD 和对应源码，打包时仍需核对两者的 SHA256。用正式版 1.4.3 TGZ 验证升级，发布后从 Latest 安装并复查实际运行的 EXE。详见 [1.4.4 更新说明](docs/release-1.4.4.md)。

## 1.4.3 发布与安装

本版同时更新 Host 和 Windows 内置 OpenOCD。使用 `scripts/release-assets.ps1 -IncludeTools` 打包，核对 `corresponding-source.zip`、运行清单和 `source.lock.json`。用已发布的 1.4.2 TGZ 验证升级。发布后复查全局安装中的 OpenOCD、DLL 和启动时的 Jim 包搜索路径。详见 [1.4.3 更新说明](docs/release-1.4.3.md)。

## 1.4.2 发布与安装

本版同时更新 DebugTUI 和内置 OpenOCD。制作附件时使用 `scripts/release-assets.ps1 -IncludeTools`，核对 `corresponding-source.zip` 与随包 OpenOCD 的来源清单，并用已发布的 1.4.1 TGZ 验证升级。将本版实测和升版前的工程测试分开记录，避免混用二进制摘要。用户操作和验证边界见 [1.4.2 说明](docs/release-1.4.2.md)。

## 1.4.1 软件升级

1.4.1 包含 R52/R52+ 访问与写入边界、MMIO 和 MI 修复及两项 F‑16R 优化。该版本只做软件验收，原计划中的实板批次仍待板卡窗口。打包时使用与随包 OpenOCD 完全匹配的对应源码，并以已发布的 1.4.0 TGZ 做本地升级复验。范围见 [1.4.1 说明](docs/release-1.4.1.md)；只有完成独立的发布操作后，公网 Latest URL 才会升级。

## 1.4.0 发布与安装

1.4.0 为 software-only 范围发布(R2 约束):R52+ 家族解锁(THA6206 扩展寄存器软件层面可用)、寄存器写入收尾与运行时评估。`board_support_verified=false` 如实标注。固定版本与验证范围见 [1.4.0 说明](docs/release-1.4.0.md)。

## 1.3.4 发布与安装

1.3.4 在内置 ARM 工具中加入 THA5102 单核配置。通过下文 Latest URL 安装或升级，选核方法及验证范围见 [1.3.4 说明](docs/release-1.3.4.md)。PDF/TeX 手册、验证摘要、OpenOCD 对应源码和 SHA256 随正式版交付。

## 1.3.3 发布与安装

1.3.3 包含寄存器访问策略、F429 受控读取和 Watch 清理修复，从 main 发布为正式版 v1.3.3。新 EXE 与描述文件成套交付，版本说明区分此前完整软件基线、新 EXE 的 STM32F429 实板结果、分发升级及公网安装验证。使用下文 Latest URL 升级，详见 [1.3.3 说明](docs/release-1.3.3.md)；PDF/TeX 手册、验证摘要、OpenOCD 对应源码和 SHA256 作为独立附件交付。

## 1.3.2 发布与安装

1.3.2 修复 Symbol images 的直接保存，增加源码根继承、基本/高级设置折叠及主 ELF 双向联动。正式版通过 GitHub Release 分发，并保持固定名称 npm 附件供 Latest URL 安装。安装步骤、验证范围及限制见 [1.3.2 说明](docs/release-1.3.2.md)。运行包沿用只收录 Markdown 的规则；更新后的完整 TeX/PDF 手册作为独立附件发布，OpenOCD 对应源码及 SHA256 同时交付。1.3.0 实板基线与 1.3.2 的编辑、持久化、软件及分发验证分别列明，不混记不同二进制的结果。

npm tgz 和便携 ZIP 包含 TUI、内置 GDB/OpenOCD、芯片/探针配置、SVD 及其许可证。工程通过 `builtin:arm-openocd` 使用随包工具，用户覆盖文件保存在包外。DebugTUI EXE 由本地构建产生并打包，始终不提交到 Git；单独下载 EXE 不含工具资源，应优先使用 npm 包或完整 ZIP。

1.2.4 修复 Probe caps 绕过已选芯片描述策略的问题，增加由描述文件声明的 ETM/TPIU 能力探测及请求/状态统计，从 `main` 发布为正式 Latest，tag 为 `v1.2.4`。更新内容和用户操作见 [发布说明](docs/release-1.2.4.md)。npm/ZIP 只收录 `docs/*.md`；历史 PDF/TeX、个人审计提示词和本地参考手册不进入运行包。修改后的 OpenOCD 使用既有已固定二进制，Release 同时提供 PROVENANCE 声明且摘要匹配的 `corresponding-source.zip`；来源固定为 v0.10.0-readonly.1 的对应源码包。发布附件另带验证摘要和全附件 SHA256。

F429 专用描述随包位于 `profiles/registers/stm32f429.toml`，1.2.0 在无显式寄存器覆盖时由芯片文件自动关联，加载方法见 [F429 说明](docs/stm32f429-registers.md)。新增 `tools/debug-generic.toml` 提供通用 GDB 入口；用户 `profiles/chips/` 中带元数据的文件自动发现。维护时同步审计参考文件与此分发副本，分发测试核对文件摘要及全部继承后定义。`package.json.files` 只收录 `bin/debugtui.exe`，本地备份 EXE 保留在仓库外发清单之外。

运行 `./scripts/release-assets.ps1` 构建包含工具的 npm/ZIP 附件。`-IncludeTools` 另生成可选独立工具 ZIP，`-OutputDirectory` 可在单独目录准备候选附件。`./scripts/package-tools.ps1` 仍支持单独打包。GDB/OpenOCD 来源、许可证及对应源码说明随工具保留。OpenOCD 在本机通过 `windows.py verify` 后，用 `windows.py record-runtime --root <已验证候选目录> --directory tools/bin/openocd` 为实际分发的文件生成清单。

THA6 的 `tools/svd/THA6*.svd` 不提交 Git；本地存在的文件随 npm/ZIP 分发。需要附带这些 SVD 时，在 `tools/svd/` 准备相应文件，来源和摘要见 [SVD 说明](tools/svd/README.md)。`package.json.files` 显式收录工具运行资源（包含 `tools/svd/`）；打包脚本按本地实际文件核对 npm 清单，不额外检查 THA SVD 是否存在或为空。不要用 `git archive` 生成的源码包代替完整运行包。

开发分支的生产打包门禁要求 `profiles/install.cjs`、`profiles/devices.toml`、M 公共/M3/M4/M7/R52/R52+ 六份目录、两份只读项目模板、三份基础工程模板及只读指南/用例入口。npm 清单缺项或 ZIP 内容与源码不一致时失败；`docs/`、`tests/README.md` 和 `tests/cases/*.md` 随包交付，测试代码、fixtures、开发脚本仍禁止混入，工具仅允许已声明的运行资源。npm 自动收录父目录 README，因此清单显式包含这份文档，隔离测试保留相同目录结构。发布前运行 `node scripts/test-register-distribution.cjs --binary target/release/debugtui.exe`，以真实脚本、独立 npm prefix/config 验证初始化、升级保留及五个核型号的目录来源。默认旧包是模拟 fixture；真实历史包需同时提供 `--previous-package`、`--previous-sha256` 和 `--previous-version`，摘要先对照该 Release 的 SHA256SUMS。[目录交付自检](docs/register-distribution.md) 记录证据与限制；它不代替最终安装或公网验收。

历史版本 `0.10.0-readonly.1` 从 `codex/register-debugging` 发布为 prerelease，tag 必须指向经过完整验证的开发分支提交；不设置 Latest，不替换正式版 latest 地址。附件保留固定 `debugtui-cli.tgz` 和版本化名称，安装使用该 tag 的 `/releases/download/v0.10.0-readonly.1/debugtui-cli.tgz`。发布后以 `scripts/test-release.ps1 -ReleaseTag v0.10.0-readonly.1 -PreviousVersion 0.9.3` 验证指定版本的公网附件及升级。修改后的 OpenOCD 候选与对应源码作为独立附件，声明软件验证通过、实板未验证，不放进 TUI 包。

## 当前发布方式：GitHub Release + npm URL 安装

安装和升级使用同一个地址：

```powershell
npm install -g --prefer-online "https://github.com/bei-li16/DebugTUI/releases/latest/download/debugtui-cli.tgz"
debugtui
# 卸载
npm uninstall -g @debugtui/cli
```

每次正式发布都保持附件名 debugtui-cli.tgz 不变，将 Release 标记为 Latest；附件内部 package.json 和 EXE 的版本正常递增。GitHub 的 latest 地址自动跳转到最新正式 Release 的同名附件。版本化的 debugtui-cli-<版本>.tgz 同时保留，用于固定版本安装或回退。

发布步骤：

1. 更新版本、完成测试。执行 `./scripts/release-assets.ps1 -IncludeTools` 打包运行附件，工具未变更时省略 `-IncludeTools`。
2. 将本版的 `corresponding-source.zip`、`validation-<版本>.json` 和发布手册放入同一附件目录。执行 `python -I scripts/verify-release-assets.py --assets artifacts --finalize`，核对各包的 OpenOCD 文件、源码清单、验证报告以及 EXE，并生成完整附件列表和 `SHA256SUMS.txt`。使用其他附件目录时替换 `artifacts`。
3. 执行 `./scripts/test-release.ps1 -LocalAssetsDirectory artifacts -PreviousVersion <上一版本>`，验证这些附件的升级、重复安装和卸载。离线复测可同时指定 `-PreviousPackage` 和 `-PreviousPackageSha256`，使用已核对的历史安装包。
4. 提交源码和发布脚本，推送提交及对应 `v<版本>` 标签。`bin`、`target` 和 `artifacts` 不提交。创建草稿 Release，上传 `release-assets.json` 中 `assets` 列出的文件及 `SHA256SUMS.txt`，填写发布说明，再发布为 Latest。保留固定名称 `debugtui-cli.tgz`。
5. 发布后执行 `./scripts/test-release.ps1 -PreviousVersion <上一版本>`，从公网 Latest 地址复验。

URL 安装不要求用户登录 npm，也不要求该包名已注册到 npm Registry。此模式的升级方式是重新执行上述 install URL 命令；Registry 的 @latest 与 npm update 是另一套机制。

以下章节用于将来选择直接发布到 npm Registry 时操作，当前 Release 分发不需要执行 npm publish。

## 1. 账号与包名

先在 npmjs.com 注册账号，验证邮箱并启用双因素认证（2FA），然后在项目目录执行：

```powershell
Set-Location G:\Data\GitFiles\DebugTUI
npm.cmd login --registry=https://registry.npmjs.org/
npm.cmd whoami --registry=https://registry.npmjs.org/
```

GitHub 的 `bei-li16` 与 npm 账号独立。当前 `@debugtui/cli` 是暂定包名，只有拥有 npm `debugtui` 用户/组织作用域的发布权限才能使用它。首次发布建议用自己的 npm 用户作用域：

```powershell
$npmUser = npm.cmd whoami --registry=https://registry.npmjs.org/
if ($LASTEXITCODE -ne 0) { throw '请先完成 npm login' }
npm.cmd pkg set "name=@$npmUser/debugtui"
```

例如 npm 用户名确实为 `bei-li16` 时，包名就是 `@bei-li16/debugtui`。包名包含作用域不影响命令名：安装后仍执行 `debugtui`。

`package.json` 已配置 GitHub repository、homepage、issues，以及 `publishConfig.access=public` 和官方 Registry。源码沿用仓库的 Apache-2.0；第三方工具条款见 `NOTICE`。

## 2. 打包、安装验证和发布预演

首次发布现有已测试的 0.2.0，在本地发布构建仍存在时可以跳过重编译：

```powershell
.\scripts\package.ps1 -SkipBuild
.\scripts\test-npm.ps1

$pack = (Get-Content .\artifacts\npm-pack.json -Raw | ConvertFrom-Json)[0]
$tgz = Join-Path .\artifacts $pack.filename
npm.cmd publish $tgz --dry-run --access public --registry=https://registry.npmjs.org/
```

包名改变后，重新打包会生成对应的新文件名；从 `npm-pack.json` 读取名称，避免发布旧包。测试脚本跟随当前 package.json 的名称与版本，不写死作用域。`--dry-run` 仅预演，不上传包。

从新检出的源码开始、或改了源代码/版本时，先构建再打包：

```powershell
.\scripts\build.ps1 -Test
.\scripts\build.ps1 -Release
.\scripts\generate-notices.ps1
.\scripts\package.ps1 -SkipBuild
.\scripts\test-npm.ps1
```

构建环境参见 [使用指南](USER_GUIDE.md#开发与验证)。开发者需要 Rust 和链接器，最终 npm 用户不需要这些构建工具。构建变更涉及调试链路时，按 [测试说明](https://github.com/bei-li16/DebugTUI/blob/main/tests/README.md) 选择对应实板回归。

## 3. 正式发布

检查预演结果后，发布同一个已测试的 tgz：

```powershell
npm.cmd publish $tgz --access public --registry=https://registry.npmjs.org/
```

按 npm 提示完成 2FA。交互发布使用自己的账号登录即可；不要把账号密码、验证码或 token 写入项目文件。

验证 Registry 中的版本与安装入口：

```powershell
$name = (Get-Content .\package.json -Raw | ConvertFrom-Json).name
npm.cmd view $name version --registry=https://registry.npmjs.org/
npm.cmd install -g "$name@latest" --registry=https://registry.npmjs.org/
debugtui --version
debugtui --demo
```

发布后的包页面为 `https://www.npmjs.com/package/<完整包名>`。当前包只支持 Windows x64。

## 4. 后续升级

每次发布使用新的版本号，例如 `0.2.0` → `0.2.1`。同时更新 `package.json` 和 `Cargo.toml` 的版本，重新构建、测试、打包、发布。打包脚本会核对 npm 版本与 EXE 的 `--version`，避免发布新版本号却仍携带旧 EXE。已发布的同名同版本不能覆盖。

用户退出正在运行的调试程序后，通过以下命令升级；项目配置和日志存放在安装目录之外，不会随安装替换：

```powershell
npm.cmd install -g @你的npm用户名/debugtui@latest
```

版本回退使用明确版本号，例如 `@你的npm用户名/debugtui@0.2.0`。

## 参考

- [GitHub：最新 Release 与固定附件下载地址](https://docs.github.com/en/repositories/releasing-projects-on-github/linking-to-releases)
- [npm install：从 URL 安装压缩包](https://docs.npmjs.com/cli/v11/commands/npm-install/)
- [npm：创建及发布带作用域的公开包](https://docs.npmjs.com/creating-and-publishing-scoped-public-packages/)
- [npm publish：tgz、dry-run 和版本限制](https://docs.npmjs.com/cli/v11/commands/npm-publish/)
- [npm 发布的双因素认证要求](https://docs.npmjs.com/requiring-2fa-for-package-publishing-and-settings-modification/)
