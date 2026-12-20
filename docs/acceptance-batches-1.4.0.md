# F-10～F-15 无板验收与现场记录模板

本页各现场项初始为 **SKIPPED**，`board_tests_executed=false`、`board_support_verified=false`。设备、独立基线、合法权限或恢复方案缺失时逐项写原因。实际值、路由、回执或恢复不符记 FAIL，立即保留原始证据。软件模型、声明与历史板测分别归档。

## 离线入口

`node scripts/test-register-readonly-readiness.cjs --guards-only` 只核对软件样本和下列无参数入口。驱动文件名为 `scripts/test-<名称>-hardware.cjs`。报告中的 `deferred` 与软件断言计数分开。不要通配执行其他硬件脚本。

| 每驱动跳过 | 名称 |
| ---: | --- |
| 1 | f429-optional、register-modules-stm32、register-state-stm32 |
| 3 | bus-provenance、m-profile-mpu |
| 4 | m-profile-multicore、m7-cache、memory-write、mpu-regions、register-banked、register-capabilities、register-matrix、register-r52-core、register-running、register-selectors、register-vfp、register-vfp-write、register-write、variable-bitfield、variable-write |
| 5 | m-profile-modules、register-gic、register-mmio、register-mmio-probe、register-pmu、register-stm、register-timer |
| 38 | tha-bundled（单核 0、单核 1、双核各 11，双核专有 2，项目保护 1，另需授权的构建和下载 2） |

原 27 个入口跳过 104 个阶段，THA6206 另跳过 38 个，共 28 个入口、142 个跳过阶段。[原八个只读入口和夹具](../tests/cases/registers-readonly-release.md)保留。`--binary` 另做实际 EXE 离线模板验证。此处未执行 EXE、固件、实板或人工终端检查。

## F-05　人工登记矩阵证据

1. 固定本轮源码、DebugTUI、GDB、OpenOCD、目标描述和固件的版本及摘要。引用 [R52+ 差异审计](../reference/cortex-r52-plus-system-registers-audit.md)，不要把描述或静态容量当成实测值。
2. 上板窗口按本页分核记录停止代次、物理 target、实际 thread/frame、读回与独立样本。只对本次通过的具体类别补注 `verified`，附 validation JSON、原始报告和 `PROVENANCE.json` 的路径与 SHA-256。未执行的环境保留 `SKIPPED` 及原因，不覆盖历史报告。若证据不一致先记 FAIL 并隔离。
3. 附注保存在矩阵导出文件或相邻说明中，不改应用生成的基础矩阵、芯片描述或默认 `board_support_verified`。软件回放、历史板测和本轮实板证据分别记录。

## F-10、F-11　THA6206

每次复制一份记录，填写 `批次 / case / UTC / 板号与 revision / 探针与传输 / EXE、GDB、OpenOCD、配置、固件和 ELF 的 SHA256 / core、AP、target、endpoint / frame 0 停止点 / 独立读值来源 / MI、Tcl、JSONL 和截图路径 / 恢复前后 / 状态与原因`。MCAL 与 Bao 分开，逐次记录 `[0]`、`[1]`、`[0,1]`，单核 1 先确认 core0 初始化。核对镜像与只读段，禁止在生产程序上安排试写。

- 只读先核对逐核外部 MIDR，再检查 core、MPU、selector、BUS-H01～03、矩阵和已验证映射。`tests/fixtures` 中 `software_example=true` 仅供软件模型。现场 case 的 `expected_midr`（capabilities 用 `expected_raw.midr`）必须是独立取得的完整 32 位值。D13 与 D16 分别匹配 `Cortex-R52` 与 `Cortex-R52+`，型号掩码 `0xff0ffff0`，回执比较全部位。THA6206 使用 APB_1 的 `0x80410d00`、`0x80510d00` 核验 `0x410fd161`。`--expect-disabled-readers` 仅用于单独指定的旧版拒绝基线，七条命令都须为空，五项均无值、无访问。原生基线不会自动降级。
- D16 在独立 case 声明 `target`、`endpoint`、可选的 `peer_core` 和不同的 `peer_target`。MPU、selector 沿用 `r52-native-*-board.example.json` 的 `current_debug`，逐核填写 AP、target、保存的 DSPSR。Timer 要求 `require_timer_adapter=true`。随包七条 `aarch64` 命令为 `r52_read`、`r52_select`、`banked`、`vfp`、`timer`、`pmu`、`gic`。命令声明不授予写权限。每个有效样本核对 owner、上下文、响应时间、实际命令、当前 EDSCR 和物理回执，另比对独立 RAM 原值。保存的 DSPSR 不能证明当前 Debug EL。
- 第一层记录 BUS-H01～03 的 AP 读值、选核切换、无效目标拒绝与重连恢复，保留 MATRIX-H01 离线与 H02 双核导出。第二层需独立的 EL2/Hyp 固件停止点、每核 RAM 和静态中断状态，逐项记录 banked、VFP 重叠存储、Timer、PMU、GIC 和 MATRIX-H03～06。VFP 的 HCPTR 来自同一物理回执，须与固件字比较。
- PMCR 固定域 `& 0xffffff80` 逐型号为 `0x41132000`、`0x41162000`，保留原始低位，冻结基线须预先关闭计数。MMIO 仅在 `mapping_verified=true` 且固件侧为 1 时核对独立的 CPU MIDR、外部 MIDR 和两个 IIDR。D16 只接受 r0p1 `0x410fd161` 搭配 `0x0500143b`。D13 `0x411fd134` 的旧静态软件示例保留 `0x0100043b`，实板和新鲜探测须核对 `0x0101443b`。禁止猜测地址或容量。
- BANK-P04、BANK/FP-P06～08、TIMER-H03/04、低 EL ICV、MMIO-P02～06 受控负例及 MATRIX-H07 保持 SKIPPED。D16 低 EL 银行缺独立身份证据、TCP10 陷阱缺独立 HCPTR 路线、STM 未证实存在、运行态未获许可时分别跳过。禁止自动切模式、使能 FPU 或启用未知组件。
- WRITE-H01 类型变量、H02 安全核心寄存器、H03 D13 S/D/Q、H04 预留 RAM、H05 受控断连与重连、H06 MCAL/Bao 工作流均为 SKIPPED。另行授权且有独立读回和恢复点后逐项填写 `对象 / owner / 写前值 / 掩码 / 命令 / 回执 / 独立读回 / 相邻哨兵 / 恢复`。S/D/Q writer 保持 D13 限制。FPSCR 新增的算术字段写入仅有软件证据，在本现场清单中仍跳过。FPEXC 不提供写入。故障注入和无安全 scratch 的 64 位 MMIO 写也均跳过。GICR_TYPER 只读。结果未知时隔离并停止，禁止重放或盲目回滚。移除本轮 Watch 和断点，核对选择器、scratch、控制、peer 与配置哈希，按独立恢复方案确认最终状态。

## F-12、F-13　缺设备批次

每行按可用探针拆分记录。先核对映射、镜像和复位策略，连接、停核、Watch、内存、重连、恢复逐项判定。复位、下载或写入需另有明确授权。无设备时保留空证据路径。

| 批次 | 代表性组合与检查 | 状态 / 原因 / 证据 |
| --- | --- | --- |
| F-12 | F429 FreeRTOS `[0]`，记录下载进度、M 模块和 MPU 只读结果。M4 浮点、GDB MMIO 写与 WRITE-H06 另行授权。`register-state-stm32` 捕获 `ui-replay.json`，退出后用独立 OpenOCD 确认恢复运行 | SKIPPED / 缺板及固件窗口 / — |
| F-13a | THA5102 `[0]`，核对 AP、chipreset 与烧录策略，缺 SVD 单列 | SKIPPED / 缺板 / — |
| F-13b | THA6104 `[0]`，单核端口与 SVD 抽查 | SKIPPED / 缺板 / — |
| F-13c | THA6412 `[0,1,2,3]` 与 `[1,3]`，核对后者仅开放 3334、3336，检查非选核隔离 | SKIPPED / 缺板 / — |
| F-13d | 在兼容板上分别选 J-Link、ST-Link 代表组合，记录 SWD/JTAG、实际 DPIDR，JTAG 对照 `0x6BA00477` | SKIPPED / 缺受控组合 / — |

THA6206 MCAL 脚本固定使用该板布局；其他芯片不套用其 AP 地址和下载流程。在持板前，用参数化入口核对选核、端口、探针和传输。这只解析随包 OpenOCD 配置，`init` 受到保护，不连接探针或执行复位。以下三例分别覆盖单核 CMSIS-DAP、单核 ST-Link 以及非连续选核 J-Link：

```powershell
node scripts/test-tha-tools.cjs --chip tha5102 --cores 0 --probe cmsis-dap --transport swd
```

```powershell
node scripts/test-tha-tools.cjs --chip tha6104 --cores 0 --probe stlink --transport swd
```

```powershell
node scripts/test-tha-tools.cjs --chip tha6412 --cores 1,3 --probe jlink --transport jtag
```

现场核对仍按[独立配置](../tests/cases/chip-profiles.md)进行。离线报告不能抵扣板级步骤。

## F-14　J-Link 长会话对照

固定主机、板卡、固件与符号哈希、连接方式与频率、GDB 和 J-Link GDB Server V7.94e、超时和操作顺序。分时独占探针，记录型号、序列号与固件版本。每次从一致停止点计时，保留 52～53 秒前后或首次异常时的原始 MI 和 Server 日志。逐事件记录寄存器失真、断点失败及等待停止超时。

| 组别 / 状态 | 探针型号与可核验来源 | 起始 UTC / 单调时间差 | 操作 / PC 与寄存器原值 / 断点结果 / 等停耗时 | 首次异常、日志与恢复 |
| --- | --- | --- | --- | --- |
| A 现有 / SKIPPED | 待提供 | — | — | 无独占设备 |
| B 正品或其他型号 / SKIPPED | 待提供 | — | — | 无对照设备 |

当前结论为未定，问题未关闭。禁止增加超时、循环重连掩盖失败，不能凭其他探针单次成功判定原因。

## F-15　REG-208 与三个 ignored 用例

每个终端、尺寸和配色组合分别填写 `终端及版本 / 字体与缩放 / 行列 / 普通或高对比 / 键盘与鼠标焦点 / 中文长说明与完整高位 / 状态及旧值来源 / 打开详情前后 MI、Tcl 计数 / 截图 / 结果与原因`。参照[列与菜单](../tests/cases/register-framework.md)、[宽窄窗口](../tests/cases/register-status-cancel.md)，检查滚动、缩放、关闭与命中区，查看详情不得产生读取。

- PowerShell 和 VS Code 终端各测 120×35、80×24、35×12，两种配色。SKIPPED，缺真实终端截图和人工检查。
- `native_unicode_clipboard` 需备份并恢复 Windows 剪贴板，核对中文、制表符和换行。SKIPPED，未进行真实剪贴板操作。
- `tha6206_source_selection_to_real_watch` 需 F-11 的 `DEBUGTUI_SOURCE_PROJECT` 与 `DEBUGTUI_RENDER_DIR`。SKIPPED，缺板。
- `stm32_board_capture_replays_valid_stale_refresh_and_rendering` 需 `DEBUGTUI_REGISTER_UI_REPLAY` 指向 F-12 真实捕获及可加载工程。SKIPPED，缺捕获。回放与 TestBackend 结果单列，不能抵扣实机终端检查。
