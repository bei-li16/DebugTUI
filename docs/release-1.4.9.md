# DebugTUI 1.4.9

## 寄存器搜索

- 在寄存器视图按 `s` 搜索。暂停时输入完整寄存器名，若访问检查通过且缓存仍有效，可以直接查看数值。再次收到输入或上下文变化时会重新检查。
- 主机减少了寄存器快照的重复复制，优先接收读取结果，减少了等待期间的无效唤醒和绘制。需要读取硬件时仍以 30 ms 合并请求，搜索偏好仍按 300 ms 窗口保存。
- 保留芯片描述驱动的访问限制。缓存、能力探测和手动读取都要经过相应的保护检查。

## 维护与兼容性

- 实板搜索测试脚本支持可选的 `-EventDrivenFind`，默认仍为轮询。可用 `-TraceStages` 分析等待和终端输出。详见[测试说明](https://github.com/bei-li16/DebugTUI/blob/v1.4.9/tests/cases/register-framework.md)。
- CLI、项目 TOML 和寄存器 JSON 格式保持兼容。直接在 Rust 中构造 `Evidence` 的调用方需注意，`probe` 现在是 `Option<Arc<ProbeBasis>>`，可以共享不可变的探测依据。
- 本版沿用 1.4.8 的内置 OpenOCD、GDB 及芯片描述。升级时请保留工程配置和包外扩展。

## 安装与升级

先退出正在运行的 DebugTUI。便携用户可完整解压 `debugtui-1.4.9-win-x64.zip`。使用 npm 的用户可在 PowerShell 中执行以下命令。

```powershell
$options = @('--global', '--prefer-online', '--ignore-scripts=false')
$helpText = (npm.cmd install --help) -join "`n"
if ($LASTEXITCODE -ne 0 -or !$helpText.Trim()) { throw 'npm help failed' }
if ($helpText -cmatch '(?<![\w-])--allow-scripts(?=[\s=\]]|$)') {
    $options += '--allow-scripts=@debugtui/cli'
}
npm.cmd install @options 'https://github.com/bei-li16/DebugTUI/releases/download/v1.4.9/debugtui-cli.tgz'
debugtui --version
# debugtui 1.4.9
```

## 验证范围

响应时间受主机负载、终端和调试后端影响。高负载下仍可能出现延迟。本次构建的验证范围及限制见发布附件 `validation-1.4.9.json`。

附件校验值见 `SHA256SUMS.txt`，内置 OpenOCD 的对应源码见 `corresponding-source.zip`，DebugTUI 源码见标签 `v1.4.9`。
