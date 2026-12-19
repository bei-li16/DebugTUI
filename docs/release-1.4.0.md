# DebugTUI 1.4.0 · R52+ 解锁、写入收尾与运行时优化

Windows x64 主版本。核心内容:**THA6206 的 Cortex-R52+ 核从"扩展寄存器全部不支持"变为软件层面完整可用**(F-04),寄存器写入能力收尾(F-07/08/09),以及测量驱动的运行时评估(F-16R)。按 R2 约束,本版为 **software-only 范围**:`board_support_verified=false`,全部硬件 case 维持 SKIPPED;实板证据批次为 1.4.1(板卡窗口出现时执行)。

安装或升级:

```powershell
npm.cmd install -g --prefer-online "https://github.com/bei-li16/DebugTUI/releases/latest/download/debugtui-cli.tgz"
debugtui --version
```

固定版本使用 `releases/download/v1.4.0/debugtui-cli.tgz`;便携安装解压完整 ZIP 使 EXE 与 `tools/` 同目录。 [使用指南](../USER_GUIDE.md) · [内置工具](../tools/README.md)

## R52+ 解锁(F-04,本版核心)

THA6206 实测两核均为 Cortex-R52+(MIDR `0x410FD161`),此前因身份门禁只认 R52(0xD13)而被全部拒绝。本版五步完成家族化:

- **TRM 差异审计**:对照 R52+ TRM(102199_0001_03_en,719 页)与 R52 TRM 逐项核对,121 项发现(96 项经独立验证)——**无任何编码、位域布局、容量或访问语义差异**,芯片特定差异仅为身份值(MIDR 复位 `0x410FD161`、PMCR `0x41162000`/IDCODE 0x16、GIC IIDR `0x0500143B`、FPSID `0x41034021`)。勘误:此前文档中的 `0x411FD160` 系笔误。审计文档与原始发现随仓库交付。
- **宿主身份模型统一**:`r52_identity` 模块成为唯一事实来源,七处硬编码门禁收编;R52+ 被识别但逐项授权——每次访问的身份、当前 Debug EL 与寄存器级授权仍然逐一验证。
- **目录**:`cortex-r52+.toml` 的 111 个继承条目全部改为审计引用(编码/位域与 R52 逐字一致,页码切换到 R52+ TRM)。
- **MMIO probe**:家族判定 + GIC IIDR 双值(R52 `0x0100…43B` / R52+ `0x0500…43B`)。
- **OpenOCD 补丁**:七处身份门禁统一为 `r52_family` helper(D13/D16),PMU 的 PMCR IDCODE 按 PartNum 判 0x13/0x16;九个生产 C 事务模型重放通过(含新增 R52+ 正向用例),Windows/Linux 双平台候选重建并各自通过九协议冒烟。`source.lock.json` 摘要已更新,前代候选归档。
- **THA6206 注入命令恢复**:`aarch64 r52_read/r52_select/banked/vfp/timer/pmu/gic` 七条只读命令重新启用;未启用任何 writer。

## 寄存器写入收尾(F-07/08/09)

- **F-07 勘误**：发布包的 F429 默认目录只有 16 个通用核心 writer，不包含 D/S/FPSCR writer。后续源码新增[显式选择的 F429 D0–D15 写入模板](stm32f429-registers.md)，不改动 Automatic，S 别名与 FPSCR 仍无独立 writer。此源码改动未重新发布为 v1.4.0。
- **F-08**:64 位 MMIO 写入按总线端序拆两个 32 位传输(`atomic=false` 如实标注),读回验证按同模型重组;BE/LE 均有测试。
- **F-09**:无声明 TCL 通道时,SVD MMIO 寄存器(8/16/32 位对齐字)经 GDB `-data-write-memory-bytes` 写入,回读用同字节序;W1C/保留位语义来自共享 SVD plan。

## 其他

- **F-01**:MI 解析器兼容 GDB 下载进度的匿名 tuple 状态记录(`5+download,{section=…}`),进度百分比恢复显示。
- **F-03**:三份 THA SVD 按 SHA-256 从 1.3.4 发布包恢复;`package.ps1` 在已声明 SVD 缺失时打包失败;`bundled_tha` 测试不再静默跳过。
- **F-16R**:运行时基准与评估——两项构建配置收益(快照热启动 wall 25-40%、回放峰值内存 34%),微基准证明进程内优化空间仅 ~3ms(不做投机微优化);空闲 CPU 0ms、SVD 惰性加载(15MB SVD 场景峰值 8.86MB)经验证。
- **F-02**:全部 43 个未勾选账本项完成四类归属标注;三个 GitHub Issue(#1/#2/#3)经代码核对后关闭。

## 验证范围

软件回归 **917 通过 / 0 失败 / 3 既有 ignored**(1.3.3 记录的 913 为历史基线,F-00 门以 914 起算零退化);严格 Clippy `-D warnings`、`cargo fmt --check`、`--demo` 快照哈希全程不变;生成器 `--check` 六目录匹配;THA 离线套件 31/31;OpenOCD 候选双平台九协议冒烟通过。

**未执行**:THA6206 扩展寄存器实板读取(F-11 第一层/第二层)、F429 写入实板(F-12)、THA5102/6104/6412 探针与烧录(F-13)、J-Link 长会话复测(F-14)、REG-208 终端视觉人工验收(F-15 的板卡部分)。上述均为板卡窗口依赖项,归 1.4.1 批次;`board_tests_executed=false` 如实标注。 [测试入口](../tests/README.md) · [1.3.4 验证记录](release-1.3.4.md)
