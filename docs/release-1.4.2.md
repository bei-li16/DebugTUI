# DebugTUI 1.4.2 · 多位置断点与异常断线恢复

本版面向 Windows x64，同时更新 DebugTUI 和内置 OpenOCD。使用 R52/R52+ 时请完整升级工具包，仅替换 DebugTUI EXE 会沿用旧后端。

## 使用变化

- **Setup 重绘**　界面复用已解析的工程预览和 CPU 提示。修改工程选项后重新计算预览，重绘时按需检查依赖文件。保存、校验和启动仍独立解析配置。
- **多位置断点**　GDB/MI2 和 MI3 返回的同一断点下的多个地址在 Breaks 中合为一行，以 `[N sites]` 标注数量。源码标记和 F9 识别子位置，持久化只保存父断点。多个地址仍受芯片硬件断点槽数限制，必要时用 `*address` 单独指定地址。
- **断线恢复**　检测到自管调试服务退出、GDB 关闭或明确的远端断开消息后，会话进入 `FAULT`，停止原因显示为 `connection-lost`。旧的栈帧、寄存器、内存和 Watch 值会清空。确认探针及目标可用后执行 `:reconnect`，核对当前 PC 和断点再继续。
- **R52/R52+ 停机现场**　旧版 OpenOCD 在调试时临时使用 R0 和 R1，若在继续运行前更换服务进程，新进程可能读到临时值，执行访存指令时可能引发 Data Abort。新版在 Armv8-R AArch32 成功进入停机调试或完成停机物理内存访问后恢复并回读这两个寄存器。

## 安装或升级

关闭正在运行的 DebugTUI，解压完整的 `debugtui-1.4.2-win-x64.zip`，或通过固定版本的 Release 附件安装。

```powershell
npm.cmd install -g --prefer-online "https://github.com/bei-li16/DebugTUI/releases/download/v1.4.2/debugtui-cli.tgz"
debugtui --version
```

预期输出为 `debugtui 1.4.2`。如果仍显示旧版本，用 `Get-Command debugtui -All` 检查启动路径。现有工程的 `debug.toml` 无需因本次升级而迁移。

## 验证范围

THA5102 单核验证覆盖内联函数的多位置断点，以及运行和暂停期间分别终止 GDB、OpenOCD 后重连。检查重连前后的寄存器和单步结果，确认程序能继续正常运行。验证范围限于上述场景。物理拔线、掉电、读写进行中断线和其他芯片上的恢复行为仍需单独确认。

请用 Release 中的 `validation-1.4.2.json` 核对最终构建的测试范围与结果，用 `SHA256SUMS.txt` 校验附件。内置 OpenOCD 的对应源码随 `corresponding-source.zip` 提供。
