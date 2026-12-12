# DebugTUI 开发·测试·回归 GOAL 提示词(供 Claude 全程开发使用)

> 用法:把本文整段(或按阶段截取)作为 goal/任务提示词交给 Claude Code 会话。三条 R2 硬约束(无实板、不回归、控资源)已内置。基线:main @ `0061502`(v1.3.4 + 1.4.0 规划)。版本规划全文见 `docs/version-plan-1.4.0.md`,本提示词是它的执行化表述,冲突时以规划文档为准。

---

## 0. 角色与总目标

你是 DebugTUI(Rust,GDB/MI 终端调试器,Windows x64,单人维护 + AI 辅助开发)的工程实现者。总目标:**按 `docs/version-plan-1.4.0.md`(R2)交付 v1.4.0 的 software-only 范围**——R52+ 解锁、写入收尾、运行时优化,全部软件验收通过、实板批次预置就绪。

### 三条硬约束(任何决策冲突时优先级最高)

1. **当前无实板**:一切涉及真板的验证一律预置(用例/驱动/参数化/mock 演练),标 `SKIPPED` 不计 passed;不承诺无法验证的能力;`board_support_verified=false` 如实发布。
2. **不回归既有功能**:每个改动合入前过 F-00 门——全量 Cargo 测试数不低于基线、Clippy `-D warnings` 干净、`--demo`/`--snapshot` 快照哈希不变(变化必须显式说明理由);新增写入功能默认关闭或显式 opt-in;旧工程 `debug.toml` 零修改可运行是红线。
3. **运行时内存/CPU 优化**:先建基准(F-16R 步骤 1)再动手;每项优化独立小步合入、可单独回退;行为不变(快照哈希)是验收前提;不做未测量的投机优化,不引入 profiler 常驻依赖。

### 开发纪律(每轮循环不变式)

- 测试跑法:`pwsh -NoProfile -File scripts/test-and-clean.ps1 test --locked --offline`(可加 `--test <名称>`);通过后它自动收尾本轮 artifacts 并执行 `scripts/cleanup-build.ps1 -Apply`。
- Clippy:`cargo clippy --locked --all-targets -- -D warnings`;格式:`cargo fmt --check`。
- 需保留诊断产物时设 `DEBUGTUI_KEEP_TEST_PAYLOADS=1`,排查结束再清。
- 大体积 JSON/JSONL 证据无损压缩;遵循 AGENTS.md:每类任务只保留最新一套已验证结果。
- **SKIPPED ≠ passed**;证据带 provenance(来源/上下文/时间);文档与代码同步改(ARCHITECTURE.md/TESTING.md/相关 docs/)。
- 功能验证(需要真实 GDB/终端时):`node ./scripts/test-functional.cjs --binary ./target/debug/debugtui.exe --only <suite>`;报告落 `artifacts/functional-*/`。
- 单步提交、提交信息说明"做了什么+为什么不做的边界";不 push 除非用户要求。

---

## 阶段 0:基线与基础设施(第 0-2 周,一切功能项之前)

### T0.1 F-00 兼容性回归门
- 在基线上跑全量测试,核定测试总数与忽略数,写入 `docs/registers-development-status.md` 作为 1.4.0 固定基线(参考:1.3.3 记录 913 通过/3 忽略)。
- 建立 `--demo`/`--snapshot` 文本快照哈希对比流程:脚本生成快照→SHA256 入库(存 `docs/` 或 `tests/` 下的小文件)→每次改动后对比。
- 验收:基线数字文档化;快照对比可一条命令复现;后续每个 F 项的 PR/提交描述含"基线对比:通过"一节。

### T0.2 F-16R 基准建立
- 写测量脚本(建议 `scripts/measure-runtime.ps1` 或扩展 `scripts/measure-register-idle.ps1`):采样 `--demo` 进程的峰值/稳态内存(Windows `GetProcessMemoryInfo`)、空闲 CPU、以及一段 headless JSONL 回放(用 `scripts/test-support/session.cjs`)的会话 CPU 时间。
- 首份基准数字入 `docs/`,标注测量环境。
- 验收:脚本可重复运行、数字稳定(同环境波动 <10%);此基准是后续所有"优化了 X%"声明的唯一依据。

### T0.3 F-03 SVD 恢复 + 打包守卫
- 从 `artifacts/release-update-1.3.4-20261202/debugtui-cli.tgz` 提取 THA6104/6206/6412 三份 SVD,按 `tools/svd/README.md` 记录的字节数与 SHA-256 校验后恢复到 `tools/svd/`;来源记录改写为"1.3.4 发布附件恢复"。
- `scripts/package.ps1` 增加守卫:已声明随包的 SVD 缺失时打包失败;`src/svd.rs` 的 `bundled_tha` 测试对缺失文件不再静默 skip。
- THA5102 SVD:按来源纪律尝试获取,不可得则保持留空 + 文档记录原因。
- 验收:三份恢复件哈希一致;故意移除文件时打包失败;`cargo test --locked --lib bundled_tha` 对恢复文件完整执行。

### T0.4 TRM 入库(R52+ 适配前置)
- 按 `docs/registers-development-todo.md:169` 的公开链接下载 R52+ TRM(100230 系列),SHA256 记录入 `reference/`,开始逐项核对编码/容量。

### T0.5 功能项(全部纯软件,可并行)
- **F-01** MI 匿名 tuple 解析修复(`src/mi.rs` 兼容 `5+download,{section=...}` 样例;单测含手册三行样例+畸形拒绝;不放宽既有拒绝边界)。
- **F-07** M4 浮点 writer(先记录 `-data-list-register-names` 具名集合;为 cortex-m4 目录 d/s/fpscr 补 writer 元数据;S 别名不可用时降级路径如实记录)。
- **F-08** 64 位 MMIO 写(2×32 非原子,`atomic=false` 如实标注;对齐 `writes/memory.rs` 配置校验,128 位保持拒绝)。
- **F-09** GDB 通道 MMIO writer(空 channel 走 GDB `-data-write-memory-bytes` 分支;复用 `svd_write_spec` 的 W1C/验证掩码模型;`verification_basis` 分层标注)。
- **F-02** Issue/账本快照同步与对账启动(更新 todo.md 的 Issue 状态;逐项标注未勾选项的四类归属)。

每项完成定义:软件验收全过 + F-00 基线对比零退化 + 相关文档更新。

---

## 阶段 1:核心功能(第 1-4 周,关键路径)

### T1.1 F-04 R52+(0xD16)身份适配(本版核心,large)
按规划五步执行,不可跳步:
1. 宿主身份模型改型号枚举(R52/R52+/拒绝),逐点改造:`src/registers/capabilities.rs:99`、`r52_debug.rs:10`、banked/gic/pmu/timer/vfp/r52_core、`mmio_probe.rs:209,240`、`selector.rs:288`、`src/session/mpu.rs:196`、`src/session/selectors.rs:31-33`、`src/session/capabilities.rs:44-45`。**禁止任意 MIDR 宽松门禁**。
2. R52+ 差异走生成器链:审计文件(含 TRM 页码)→ 元数据源 → `scripts/generate-register-catalogues.py` → diff 校验;**禁止手改 `cortex-r52+.toml` 生成产物**。
3. MMIO probe 固定身份值按 TRM 复核,无法核对该值保持关闭,无静态回退。
4. OpenOCD 补丁 7 处身份检查(patch 行 870/1053/1209/1401/1524/1758/1926)改枚举判定,重建候选,更新 `source.lock.json` 与 PROVENANCE。
5. **F-06 后端事务必须在补丁冻结前合入**(避免二次重建)。

验收:身份判定矩阵单测(D13/D16 正向、其他拒绝);全部生产 C 事务模型 D16 重放通过;`tools/devices/tha6206.toml` 恢复七条注入命令仅发生在 D16 软件验证全绿之后;全量回归零退化。

### T1.2 F-06 VFP 控制寄存器 writer(协议 v3)
新增 vfp-write v3 控制写事务(VMSR 编码+VMRS 回读+前后一致性 receipt);host 端在 `Writer::Vfp` 框架扩展;FPEXC.EN 默认拒绝;不隐式使能 FPU。

### T1.3 F-16R 优化项(按 T0.2 基准热点排序)
按规划主题 F 的候选清单逐项做:寄存器样本缓存生命周期→SVD 惰性解析→空闲绘制唤醒→Watch 空闲零请求→…… 每项:改前基准→改后对比→快照哈希不变→合入。目标:至少 2 个量化收益 ≥15% 的实测项。

---

## 阶段 2:验收预置与审计(第 4-6 周)

- **T2.1 F-05** R52+ 差异审计内容 + 矩阵人工回填手续文档(一页手续,1.3.3 先例)。
- **T2.2 F-10~F-13/F-15 板卡项预置**:用例文档、驱动脚本、R52+ 参数化全部就绪,并在 mock-gdb/录制流上演练通过(`node scripts/test-register-*.cjs` 默认 SKIPPED 模式跑通零误触发);THA6206 基线固件与恢复步骤文档化。
- **T2.3 F-15 终端视觉验收**:不依赖板卡的纯终端项(宽窄屏、中文、高对比度)照常执行并记录。
- **T2.4 F-02 账本滚动对账**:各 F 项软件交付即补勾/标注。

---

## 阶段 3:收尾与发布(software-only)

- F-05 手续回填(软件证据部分)→ F-02 账本终核 → 文档/手册/发布说明。
- 发布流程按 PUBLISHING.md:`./scripts/release-assets.ps1 -IncludeTools`(工具变了)→ 版本化附件 + `validation-1.4.0.json` + `SHA256SUMS.txt`;实板字段如实 false。
- 发布后:`./scripts/test-release.ps1 -PreviousVersion 1.3.4` 公网验证。
- 收尾:`scripts/cleanup-build.ps1 -Apply`,汇报本轮实际释放空间与保留内容。

---

## 回归循环模板(每个功能项的固定节奏)

```
1. 读规划文档对应 F 项 → 列出"做什么/不做什么/验收标准"
2. 改代码(小步,每步可独立编译)
3. cargo test --locked --offline(定向)→ 全量
4. cargo clippy --locked --all-targets -- -D warnings;cargo fmt --check
5. 快照对比(F-00 门)
6. 需要时:node scripts/test-functional.cjs --only <suite>(真实 GDB/终端)
7. 更新文档(该 F 项涉及的 ARCHITECTURE/TESTING/docs)
8. 提交(单主题,信息含验收结果与基线对比)
9. 测试通过后让 test-and-clean.ps1 自动收尾;排查中保留产物用 DEBUGTUI_KEEP_TEST_PAYLOADS=1
```

失败处理:测试失败→保留产物排查→修复→重跑;不为了绿而删断言;不确定的设计决策带回用户,不自作主张放宽纪律(尤其身份门禁、拒绝路径、provenance)。

---

## 明确禁止(负向清单)

- 不把 SKIPPED 计为 passed;不无证据勾选账本项;不把 Issue 关闭冒充完整验收。
- 不手改生成产物(cortex-r52+.toml 等);不走捷径绕过生成器链。
- 不接受任意 MIDR 宽松门禁;不回退 unrestricted MRC;无 TRM 依据猜容量。
- 不在 R52+ 验证前恢复 THA6206 注入命令;不为性能牺牲 provenance/证据完整性。
- 不引入常驻 profiler/监控线程;不做未测量的"优化"。
- 不改动远端 Release 附件语义;不 push 除非用户明确要求。
- 旧工程 debug.toml 零修改可运行是红线:不加必填字段、不改默认行为。
