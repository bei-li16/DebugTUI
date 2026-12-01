# DebugTUI 1.3.4 · THA5102 单核配置

Windows x64 补丁版。内置 ARM 工具新增 THA5102 芯片描述，使用共用 THA 板级配置。Setup 中选择 `builtin:arm-openocd`、实际探针、`tha5102` 和调试核 `[0]`，再指定与板上固件匹配的 ELF 和源码根。物理 `core.0` 使用 `127.0.0.1:3333`。THA5102 的 SVD 默认留空，有对应文件的工程可手动指定。

项目配置示例：

```toml
version = 3

[tools]
profile = "builtin:arm-openocd"
probe = "cmsis-dap"

[debug]
chip = "tha5102"
cores = [0]

[program]
elf = "build/THA5102.elf"
source_root = "."
```

## 安装或升级

```powershell
npm.cmd install -g --prefer-online "https://github.com/bei-li16/DebugTUI/releases/latest/download/debugtui-cli.tgz"
```

```powershell
debugtui --version
```

固定版本可使用 `releases/download/v1.3.4/debugtui-cli.tgz`。便携安装请解压完整 Windows x64 ZIP，使 EXE 与 `tools/` 同目录。已存在的用户芯片目录可通过随包的芯片描述发现 THA5102。 [使用指南](../USER_GUIDE.md) · [内置工具](../tools/README.md)

## 验证范围

软件回归覆盖芯片和核心选择、OpenOCD 离线配置加载、原生 GDB 会话、安装包中的资源和旧版本升级。原生 GDB 用例运行本机测试程序。THA5102 的探针连接、物理 AP 通道、芯片复位和烧录仍待实板验收。既有 STM32F429 实板结果见 1.3.3 的验证记录。 [测试入口](../tests/README.md) · [1.3.3 验证](release-1.3.3.md)
