# DebugTUI 1.4.10

## 用鼠标调整面板

- 将指针移到源码、寄存器、Watch 或 Console 之间的分界线上，按住左键拖动。窗口较小时会限制拖动范围，留出必要的阅读和输入空间。
- 右键单击一条分界线可恢复该处的默认位置。在控制台输入 `:layout-reset` 可恢复全部默认比例。
- 按 `z` 放大再还原时保留调整后的比例。面板尺寸只在当前会话生效，不写入工程配置。

## 深色主题与源码阅读

工作区采用暖炭黑底色和米白文字。亮琥珀色标签表示键盘焦点，绿色箭头标记当前执行行。执行行遇到断点时，红色断点与箭头分别显示。更新了 C/C++ 类型、嵌入式宏、函数调用、注释和头文件路径的高亮。终端需支持真彩色才能完整呈现新配色。

## Windows 输入与寄存器搜索

调整键盘事件批处理、终端输出和界面唤醒，减少连续输入时的重复工作。硬件读取仍按 30 ms 窗口合并，搜索偏好仍按 300 ms 窗口保存。保留芯片描述驱动的访问保护。本版沿用 1.4.9 的内置 OpenOCD、GDB 及芯片描述。实际响应时间受主机负载、终端和调试后端影响。

## 安装与升级

先退出正在运行的 DebugTUI。便携用户可完整解压 `debugtui-1.4.10-win-x64.zip`。使用 npm 的用户可在 PowerShell 中执行以下命令。

```powershell
$options = @('--global', '--prefer-online', '--ignore-scripts=false')
$helpText = (npm.cmd install --help) -join "`n"
if ($LASTEXITCODE -ne 0 -or !$helpText.Trim()) { throw 'npm help failed' }
if ($helpText -cmatch '(?<![\w-])--allow-scripts(?=[\s=\]]|$)') {
    $options += '--allow-scripts=@debugtui/cli'
}
npm.cmd install @options 'https://github.com/bei-li16/DebugTUI/releases/download/v1.4.10/debugtui-cli.tgz'
debugtui --version
# debugtui 1.4.10
```

## 附件与验证

验证项目及限制见 `validation-1.4.10.json`。可用 `SHA256SUMS.txt` 核对下载文件。内置 OpenOCD 的对应源码见 `corresponding-source.zip`。DebugTUI 源码见 [v1.4.10 标签](https://github.com/bei-li16/DebugTUI/tree/v1.4.10)。
