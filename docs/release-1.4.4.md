# DebugTUI 1.4.4

本版改善寄存器视图的连续搜索、偏好保存和状态显示，细分 Probe caps 结果。适用于 Windows x64。

## 安装与升级

正常退出旧版后执行以下命令。便携用户请完整解压 `debugtui-1.4.4-win-x64.zip`。

```powershell
npm.cmd install -g --prefer-online "https://github.com/bei-li16/DebugTUI/releases/download/v1.4.4/debugtui-cli.tgz"
debugtui --version
# debugtui 1.4.4
```

## 寄存器视图

- **连续搜索**　预先整理目录检索文本，批量处理已经到达的输入。按 Enter 后短暂等待，合并还没发出的可见行自动读取。已发出的读取仍可能完成，实际响应时间受主机负载和探针影响。
- **偏好保存**　连续确认的搜索按视图分别合并保存。正常退出或切换工程时会处理待保存的确认内容。Esc 取消当前编辑，编辑时展开树节点也保留上一次确认的搜索词。
- **状态显示**　未读、只写、未实现和访问受限各显示一次。对未读取项保留具体原因，例如读取有副作用或能力未知。过期值仍带警告。
- **Probe caps**　分开统计有效、未知、受限和失败等结果。JSONL 调用方可读取 `result.statistics.probe_outcomes`。探测样本、能力事实和寄存器目录总数分别统计。

## 访问保护与交付

沿用 1.4.3 的芯片描述、内置 OpenOCD 和访问策略。搜索不会授权读取受保护的地址。Cortex-M 的 NVIC 仍需当前上下文中的有效身份和容量证据。可在暂停、物理帧 0 下执行 **Probe caps**。

附件包含完整 ZIP、两种文件名的 npm 安装包、独立 EXE、ARM 工具包、手册 PDF 和 TeX、内置 OpenOCD 对应源码 `corresponding-source.zip`、发布验证摘要 `validation-1.4.4.json` 和 `SHA256SUMS.txt`。DebugTUI 源码见 `v1.4.4` 标签。实板验证范围以验证摘要所列设备和测试项目为限。
