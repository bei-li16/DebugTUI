# DebugTUI 1.4.5

本版修复寄存器首次显示或恢复搜索后偶发停留在 `Not read` 的问题，并优化 Windows 连续搜索。适用于 Windows x64。

## 安装与升级

正常退出旧版后执行以下命令。便携用户请完整解压 `debugtui-1.4.5-win-x64.zip`。

```powershell
npm.cmd install -g --prefer-online "https://github.com/bei-li16/DebugTUI/releases/download/v1.4.5/debugtui-cli.tgz"
debugtui --version
# debugtui 1.4.5
```

## 寄存器视图

- **首次显示**　暂停后打开寄存器视图或放大窗口，程序会根据实际可见行重新检查自动读取条件，无需额外按键。
- **恢复搜索**　重新打开工程时，已确认的搜索词会随视图恢复。符合当前访问条件的可见寄存器会自动读取。尚在编辑的筛选不会触发自动读取。
- **输入响应**　快速输入时减少重复筛选和无效刷新。编辑中按 End 或 PageDown，按当前筛选结果定位。Windows 会成批处理已排队的普通文本和无修饰的确认及行首、行尾导航。实际响应仍受终端、主机负载和调试探针影响。

## 访问保护与交付

沿用 1.4.4 的芯片描述、内置 OpenOCD 和访问策略。搜索不会授权读取受保护的地址。Cortex-M 的 NVIC 仍需当前上下文中的有效身份和容量证据。可在暂停、物理帧 0 下执行 **Probe caps**。

附件包含完整 ZIP、两种文件名的 npm 安装包、独立 EXE、ARM 工具包、手册 PDF 和 TeX、内置 OpenOCD 对应源码 `corresponding-source.zip`、发布验证摘要 `validation-1.4.5.json` 和 `SHA256SUMS.txt`。DebugTUI 源码见 `v1.4.5` 标签。实板验证范围以验证摘要所列设备和测试项目为限。
