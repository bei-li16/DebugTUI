# DebugTUI 1.4.8

Windows x64。本版调整终端窗口缩放和寄存器搜索时的重绘方式，并增加可选的分段计时。现有工程无需修改 `debug.toml`。

## 窗口与寄存器搜索

- 在 Windows 上，DebugTUI 启动时读取窗口尺寸，绘制时复用缓存。调整窗口大小后，界面按缩放事件更新布局，并在后台核对实际尺寸。如果先前的查询较晚返回，界面会忽略过期结果。
- 在寄存器视图按 `s` 搜索，输入名称后按 Enter 确认。搜索期间减少纯动画重绘，优先处理输入和结果显示。目标暂停且当前访问条件允许时，界面可以先显示有效的缓存值。
- 保留 30 ms 读取合并窗口和 300 ms 偏好保存窗口。寄存器的自动读取、手动读取和禁止访问条件仍由芯片描述及当前调试上下文决定。

## 延迟诊断

日常调试默认关闭跟踪。维护者可在源码仓库运行 `scripts/test-register-search-hardware.ps1` 时添加 `-TraceStages`，分别观察输入、窗口查询、终端写出和刷新耗时。等待明细区分事件唤醒、定时器到期、原生等待超时、失败和其他返回，并单独记录实际补等及超过业务截止时间的时长。诊断字段和计时边界见[寄存器测试说明](https://github.com/bei-li16/DebugTUI/blob/v1.4.8/tests/cases/register-framework.md)。

## 安装与升级

先退出正在运行的 DebugTUI。便携用户可完整解压 `debugtui-1.4.8-win-x64.zip`。使用 npm 的用户可在 PowerShell 中执行以下命令。

```powershell
$options = @('--global', '--prefer-online', '--ignore-scripts=false')
$helpText = (npm.cmd install --help) -join "`n"
if ($LASTEXITCODE -ne 0 -or !$helpText.Trim()) { throw 'npm help failed' }
if ($helpText -cmatch '(?<![\w-])--allow-scripts(?=[\s=\]]|$)') {
    $options += '--allow-scripts=@debugtui/cli'
}
npm.cmd install @options 'https://github.com/bei-li16/DebugTUI/releases/download/v1.4.8/debugtui-cli.tgz'
debugtui --version
# debugtui 1.4.8
```

## 验证范围

响应时间受主机负载、终端和调试后端影响。高负载下仍可能出现延迟。本次构建的验证范围及限制见发布附件 `validation-1.4.8.json`。

附件校验值见 `SHA256SUMS.txt`，内置 OpenOCD 的对应源码见 `corresponding-source.zip`，DebugTUI 源码见标签 `v1.4.8`。
