# DebugTUI 1.4.7

Windows x64。本版改善寄存器视图中快速搜索、重复搜索和结果显示的响应速度。

## 寄存器搜索

- 在寄存器视图按 `s` 搜索，输入完整名称并按 Enter。目标处于暂停状态时，若当前上下文的缓存值有效、寄存器可见且策略允许自动读取，界面可提前显示一次结果。显示缓存值不代表发起了新的硬件读取。
- 连续输入时优先处理已排队的搜索按键，减少中间画面与重复快照处理。Windows 短时等待可由输入事件打断，不支持高精度定时器时使用原有等待机制。
- 保留 30 ms 读取合并和 300 ms 偏好保存窗口。寄存器访问条件仍来自芯片描述和当前调试上下文，手动读取限制与禁止访问规则保持不变。
- 测试脚本增加可选的分段计时和测试驱动线程隔离。常规调试默认关闭跟踪。

## 安装与升级

退出正在运行的 DebugTUI。可直接解压 `debugtui-1.4.7-win-x64.zip`，也可以在 PowerShell 中安装完整 npm 包。以下命令只在当前 npm 支持时显式允许本包的安装脚本。

```powershell
$options = @('--global', '--prefer-online', '--ignore-scripts=false')
if ((npm.cmd install --help | Out-String) -match '(?<![\w-])--allow-scripts(?![\w-])') {
    $options += '--allow-scripts=@debugtui/cli'
}
npm.cmd install @options 'https://github.com/bei-li16/DebugTUI/releases/download/v1.4.7/debugtui-cli.tgz'
debugtui --version
# debugtui 1.4.7
```

安装验证脚本也会检查 npm 支持的参数。升级时保留用户已有的设备和寄存器配置。

## 验证范围

发布附件 `validation-1.4.7.json` 记录本次构建的测试范围与限制。响应时间受目标、调试后端和主机负载影响。此前一次偶发的秒级读取延迟在后续专项长测中未复现，确切原因仍未确认。

校验值见 `SHA256SUMS.txt`，内置 OpenOCD 的对应源码见 `corresponding-source.zip`，DebugTUI 源码见标签 `v1.4.7`。
