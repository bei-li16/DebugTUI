# DebugTUI 1.4.6

本版修复 THA 系列使用 `on_exit = "resume"` 时，退出调试后核心偶尔仍保持暂停的问题。适用于 Windows x64。

## 退出调试

- 选择 `resume` 时，随包的 THA 配置通过每个已选核心的 GDB 连接执行恢复。OpenOCD 校验目标和端口，在必要时恢复一次并重新轮询。确认核心运行后，DebugTUI 才报告正常断开。
- 清理或复查失败时，调试器报告错误并释放连接。请检查目标状态。调试器不会反复继续执行，从而避免越过新的停点。
- 默认策略 `detach` 保持原行为。它让 GDB 分离，不主动发出继续命令，最终状态取决于调试后端。希望调试结束后继续运行的 THA 用户可在工程的 `[session]` 下设置 `on_exit = "resume"`。
- 保留 1.4.5 对寄存器首次显示、恢复搜索偏好和 Windows 连续输入的改进。通用远程调试在未配置专用恢复动作时仍使用 GDB 继续命令。

## 安装与升级

请退出旧版，使用完整的 `debugtui-1.4.6-win-x64.zip` 或按以下命令安装。此次修复涉及 EXE、`tools/devices/families/tha6.toml` 和 `tools/openocd/tha6.cfg`，三者应配套使用。

```powershell
npm.cmd install -g --prefer-online "https://github.com/bei-li16/DebugTUI/releases/download/v1.4.6/debugtui-cli.tgz"
debugtui --version
# debugtui 1.4.6
```

## 验证范围

发布附件中的 `validation-1.4.6.json` 列出此构建的软件测试、实板验证范围及限制。退出时的硬件复查只反映读回时刻的状态，程序稍后仍可能因为断点、异常或复位再次停止。访问受限的寄存器仍遵循原有保护策略。

安装包和手册的校验值见 `SHA256SUMS.txt`。内置 OpenOCD 的对应源码见 `corresponding-source.zip`，DebugTUI 源码见标签 `v1.4.6`。
