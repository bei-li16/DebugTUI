# DebugTUI 1.4.3

本版修复 Windows x64 内置 OpenOCD 偶发的启动和重连等待，以及 Cortex-M 首次同批读取 NVIC 时缺少前置证据的问题。

## 升级

请使用完整的 npm 安装包或便携 ZIP，确保 DebugTUI 和内置 OpenOCD 一起更新。只替换主程序会保留旧调试服务。使用外部 OpenOCD 的工程仍按原有配置启动。

```powershell
npm.cmd install -g https://github.com/bei-li16/DebugTUI/releases/download/v1.4.3/debugtui-cli.tgz
debugtui --version
```

## 修复

- **OpenOCD**　Windows 内置 Jim Tcl 使用空的默认包搜索列表，避免初始化 JSON 扩展时访问 `//lib/jim` 网络共享。OpenOCD 配置脚本搜索和连接超时保持不变。
- **系统寄存器**　暂停并选择物理帧 0 后，`registers_read` 可在一批中读取 `["nvic.iser1","scs.ictr","scb.cpuid"]`。调试器优先读取本批明确请求且满足安全条件的只读标识寄存器，按请求顺序返回结果。
- **访问保护**　单独请求 NVIC 不会触发隐式探测。若缺少证据，提示会列出所需的标识和容量字段，也可执行 **Probe caps**。无效身份、过期证据和未实现的 bank 仍受保护。具体存在条件由所选寄存器目录提供。

## 验证与附件

本次修复在 STM32F429、CMSIS-DAP 和 FreeRTOS_Project 上进行过实板验证。受控断线测试通过终止本次会话启动的服务进程复现，未覆盖物理 USB 拔插。发布文件的验证范围见 `validation-1.4.3.json`。

附件包括完整 ZIP、两种文件名的 npm 安装包、独立 EXE、ARM 工具包、用户手册 PDF 和 TeX、内置 OpenOCD 的对应源码 `corresponding-source.zip`、验证报告及 `SHA256SUMS.txt`。DebugTUI 源码见 `v1.4.3` 标签。
