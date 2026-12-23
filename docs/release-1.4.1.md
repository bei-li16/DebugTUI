# DebugTUI 1.4.1 · 寄存器访问与运行时优化

Windows x64 软件升级。使用完整 ZIP 或 npm 包成套升级 DebugTUI、内置 OpenOCD 和寄存器目录；旧版独立 OpenOCD 不保证支持本版要求的事务协议。源码版本和 GitHub Latest 是两个独立状态，正式下载以 [GitHub Releases](https://github.com/bei-li16/DebugTUI/releases) 为准。

## 更新内容

- **R52/R52+ 寄存器访问**：将完整 MIDR、当前停止状态、寄存器来源及每核访问路径一起核对。MPU 选择器要求完整 MIDR 和新鲜容量；身份不一致时，先重新探测，不以旧样本继续写入。R52+ 的可用项仍受核心型号、修订版和现场证明约束。
- **可选写入**：R52 和已审核的 R52+ 可显式配置独立 FPSCR 控制写，范围只有 AHP、DN、FZ 和完整 RMode；默认不启用。S/D/Q 存储写仍仅限 Cortex-R52（D13），不会由 FPSCR 支持推导出 R52+ 的存储写支持。FPEXC、CPACR 和累计异常位没有新增 writer。STM32F429 仍默认 16 个通用 writer；D0–D15 写入需要显式选择生成的目录。[VFP 配置](register-vfp-proof.md) · [F429 配置](stm32f429-registers.md)
- **MMIO 与下载进度**：区分逻辑区域端序和原生字节序，64 位双 32 位传输明确非原子；部分完成和未知结果单独报告，不自动重试。恢复 GDB/MI 下载进度显示，最终错误仍按失败处理。
- **F‑16R**：会话复用已解析的不可变目录；可无损表示的内置寄存器声明在构建时预编码，继续支持原有外部 TOML、继承与来源校验。既有 Windows release 配对的 500 步软件回放中，目录共享使进程 CPU 时间中位数降低 58.89%；在此基础上，预编码使峰值工作集中位数降低 60.67%。两项指标的基线不同，不是对任意工程或板卡的性能保证。[测量方法](registers-development-status.md#f-16r-首项共享不可变寄存器目录2026-12-21本地软件验收)

## 安装、升级和证据

关闭正在运行的 DebugTUI 后，可用完整 ZIP 解压安装，也可对 1.4.1 候选 TGZ 做本地安装：

```powershell
npm.cmd install -g "C:\path\to\debugtui-cli-1.4.1.tgz"
```

```powershell
debugtui --version
```

应显示 `1.4.1`。正式发布后，固定版本路径为 `releases/download/v1.4.1/debugtui-cli.tgz`；长期使用 Latest URL 的用户可按[安装说明](../PUBLISHING.md)升级。现有工程 `debug.toml` 无需因这次升版而修改。

以随包 `validation-1.4.1.json` 和 `SHA256SUMS.txt` 核对本版附件、验证范围及 OpenOCD 对应源码。本版为 software-only，`board_tests_executed=false`、`board_support_verified=false`。原计划的实板批次仍等待硬件，不计作通过；此前版本的硬件证据不是本包的硬件验收。
