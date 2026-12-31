# 寄存器框架延后环境用例

以下 case 初始均为 **SKIPPED / 未执行**。单元及 MI 软件测试不替代宿主终端视觉验收或目标能力验证。记录 DebugTUI／GDB／OpenOCD 路径、版本、SHA-256、工程／目录来源、实际核心／owner、停止上下文和终端种类。硬件读取只使用专用测试固件中已允许的只读对象；本用例不为读取自动使能 FPU、切换模式或修改 MPU／PMU。

软件命令可在仓库根目录执行：`cargo test --locked`、`cargo clippy --locked --all-targets -- -D warnings`、`node scripts/test-functional.cjs --only unit`。Windows 配置本文开发环境的任务内 Cargo／Rustup 路径；不要求替换已安装 release。

| Case | 准备及操作 | 预期结果及证据 |
|---|---|---|
| REG-T01-FRAMEWORK | 用客户目录副本分别加入重复组／寄存器 ID、缺失父组、非法宽度、间接 alias 循环、缺失 reader 参数及 >4 MiB 文件；正常文件放在含中文和空格的目录。仅加载配置，不连接目标 | 非法文件给出具体错误且不回退另一目录；合法文件正确加载并显示来源；保存文件哈希和错误原文 |
| REG-T02-FRAMEWORK | 合法暂停后单次读取 CPSR，展开 N/C/M/IT，按 t 进入字段 Status，逐行或 PageDown 滚动，再 Home／Esc | M=19 时为 AArch32_SVC；IT 按 [26:25]、[15:10] 拼接；父字段不新增 MI/Tcl 读；全部枚举、描述、访问条件、状态原因可访问 |
| REG-T03-FRAMEWORK | 在已验证可读的 64／128 位对象上使用不对称原始高低字，缩至 35×12，查看 Status；若目标无合法 128 位 reader，该步骤如实跳过 | 全部原始位在帮助中可查看；Size／Access 与对象位宽一致；不由目录有定义推断 reader 可用。记录独立固件／后端基线，不以 UI 自身输出作为预期值 |
| REG-T07-FRAMEWORK | 键盘 Right／Enter、鼠标箭头展开 SIMD／Quad，PageDown／滚轮选择；搜索名称及客户中文描述；依次选择 All／Core／SIMD／System；折叠组 | 焦点、选择和滚动正确；分类与描述搜索正确；操作自身只改变偏好；自动读取仅限当前可见且合法条目，折叠组不持续读取扩展项 |
| REG-T05-HIGHLIGHT | 核心 0 的专用固件在两个允许的停止点改变 CPSR.N 或普通测试寄存器；核心 1 使用不同值。切核、换帧、重新连接，再安全读取 | 同一核／会话／帧的前后有效值变化显示琥珀色，未变字段不高亮；首次或跨上下文读取不显示旧变化；不将 peer 值用于当前核比较 |
| REG-T07-PREFERENCES | 更改进制、展开、字段、筛选和格式，保存／重开工程；切到另一核心及另一芯片的同名对象，再返回 | 当前偏好保留；其他核心／芯片／目录不串用；偏好保存不触发目标读取，不修改继承的共享 profile |
| REG-T07-RAPID-SEARCH | F429 暂停在物理 frame 0，Probe caps 后连续搜索 SCB、NVIC、SysTick；Ctrl+U、名称、Enter、Home 之间不加等待，再连续提交三次筛选。重复连接以清空样本缓存 | 保存筛选偏好后的读取无需新按键或无关日志唤醒；最终筛选值有效，无持续 registers_read 等待；每轮正常 detach。保留原工程与 ELF 哈希、每轮画面、MI/Tcl 日志、EXE 哈希和失败记录 |
| REG-T08-COLUMNS | 分别在 PowerShell、VS Code 终端，以 120×35、80×24、50×12、35×12 查看含中文及长名称的客户目录和 32／64／128 位项目；选择字段访问覆盖；点击值格式菜单 | 宽屏四列对齐，Size／Access 保持可见；窄窗保留名称和值，说明区位宽及访问属性属于选中字段；菜单命中区域位于值列。全值、枚举和原因可通过 t 查看；保存屏幕、终端字体／配色和 MI 请求计数 |

原始目标值必须与固件或已审查的独立后端基线比较。未取得合法权限、实际 reader 或可控停止点的步骤记录原因并保持 SKIPPED，不能记为通过。实际 PowerShell／VS Code 中文、高对比度和鼠标视觉结果另计 REG-208；本轮 Ratatui 测试不勾选该项。

快速搜索的软件回归在 `src/coordinator/queue_tests.rs`：消费已有唤醒后，分别从 worker 回复和同步回复边界继续处理排队的偏好保存、寄存器读取和状态查询。旧实现两例均超时；测试清理阶段单独唤醒并关闭线程，不把救援唤醒计为通过。

离线执行 `pwsh -NoProfile -File scripts/test-register-search-timing.ps1`，检查编辑预览、未完成画面、计时边界、分组统计、跨查询的输入与输出耗时，以及新旧版本的计时器分类。

首屏自动读取可单独验证。先运行 `pwsh -NoProfile -File scripts/test-register-first-view.ps1` 检查画面匹配和读取证据，再运行 `pwsh -NoProfile -File scripts/test-register-first-view-hardware.ps1 -ProjectFixture <隔离工程副本> -Binary <待测EXE> -Rounds 5`。使用未设筛选的 STM32F429 工程、绝对 ELF 和源码路径及 `on_exit = "detach"`，提前确认板上固件与 ELF 一致。

- 使用 212×62 的 ConPTY 保证寄存器行可见。每轮第一次启动，发送任何按键前核对 R0 数值、位宽、访问权限及同一 GDB/MI 编号的请求和响应。仅枚举名称不算读取。搜索 SCB.CPUID 后，在退出前确认偏好已写入副本。只轮询文件元数据，避免观察程序持续打开文件干扰 Windows 的原子替换。
- 每轮第二次启动复用上一次保存的副本，在第一次输入前核对已提交的筛选、Shown 1、Valid 1、SCB.CPUID 的 32 位只读值及新进程里地址 0xE000ED00 的实际读取。首次按键只能是退出。保留两次启动的 `automatic.txt` 和 `before-input.log`。仅显示分组、查找预览或放大后才出现的数值均不能证明首次自动读取成功。
- Windows 偏好写入的离线回归覆盖短暂共享冲突、持续占用、重试时检测到外部编辑和失败临时文件清理。短暂冲突只重试原子替换，持续失败应上报并保留原文件。确认 30 ms 读取合并和 300 ms 保存防抖不变。

实板执行 `pwsh -NoProfile -File scripts/test-register-search-hardware.ps1 -ProjectFixture <隔离工程副本> -WorkingDirectory <原工程目录> -Binary <待测EXE> -Rounds 5`。隔离工程中的 ELF、源码及外部配置应使用绝对路径。驱动仅在产物目录的副本保存界面偏好，不会构建、烧写、复位或写系统寄存器。

- 每轮建立新连接，预热 SCB.CPUID 并执行 Probe caps。先查 8 个新目标，再查已预热的 CPUID，随后执行 9 次重复查询、9 次整串输入和 3 组三连搜。观察日志核实真实读取与缓存命中，精确读值仍需独立后端交叉核对。
- 可选 `-ExtraBurstTriplets N`，范围 0～10，默认 0。在原有 3 次三连搜之前每组追加 3 次，依次以新的 NVIC 优先级字节、已缓存的 `SysTick.LOAD`、下一个优先级字节为最终目标。按顺序使用 `NVIC.IPR59` 至 `NVIC.IPR78` 的 8 位 RW 条目，避开保留的 IRQ79。每轮共 `30 + 3N` 次查询，预期有 `10 + 2N` 次指定目标实读，最后的搜索偏好仍为 `NVIC.ICPR2`。报告记录 `extra_burst_triplets`，版本对照应使用相同的 N。按最终寄存器名区分连搜命中与实读，核对日志中每个新目标只读一次，过渡目标无新增读取。按连接轮次配对分析同一连接内的多个样本。
- 默认先等待 Find，再发送查询。`-DirectFirstRead` 可让首轮 9 个查询也整串发送。`-PollMilliseconds` 默认为 10。`-ProcessorAffinity 3` 可在 Probe 后仅将本次 DebugTUI 进程限制在前两个逻辑处理器，不产生额外负载。
- 默认按 `-PollMilliseconds` 轮询 Find，以便复测此前行为。可选 `-EventDrivenFind` 让分步查询等待 ConPTY 读取线程通知。仅当本次输入后已出现 Find 且当前仍可见才发送筛选内容。此选项不影响整串、三连搜或最终结果的确认轮询。报告记录 `event_driven_find`，每组版本对照须采用相同等待模式，两种模式分别统计。
- 在 Windows 上用 `-TraceStages` 核对输入等待、控制台查看及取出、回退解码、保存响应和读屏的分段计时。记录从提交筛选到首批输入的调用区间，排除此前等待。控制台等待包含调度和输入交付。旧版缺失标记以空值保留。
- 仅在专项测试中加入 `-ContentionThreadsPerCore 10 -ProcessorAffinity 3 -DriverProcessorAffinity 48`，在 CPU 0、1 各创建 10 个普通优先级竞争线程，CPU 4、5 用于驱动。选取本机可用且不相交的处理器掩码。默认不开启竞争。额外负载仅覆盖查询阶段，每轮结束后停止，最长 125 秒。`contention.csv` 中每个线程应覆盖全部查询且有实获 CPU 时间。分别统计基础施压、额外争用和带跟踪的结果。
- 报告中每条分步查询的 `find_open_ms` 为发送首键至 Find 首次可见的耗时，`find_driver_ms` 为 Find 首次可见至驱动开始发出筛选内容的耗时，`submit_visible_ms` 为开始发送筛选内容至提交后的完整值首次可见的耗时。三段合计等于包含驱动等待的 `elapsed_ms`（允许末位舍入差）。整串和三连搜前两项为 `null`，第三项等于全程耗时。跟踪中的 `find_wait_ms` 还包含后续输入线程收到筛选内容的时间，不可与 `find_driver_ms` 重复相加。
- 同负载对照可在至少四个可用逻辑处理器上搭配 `-ProcessorAffinity 3 -DriverProcessorAffinity 12`，将 DebugTUI 与外部压力固定在 CPU 0、1，将输入测量线程与 ConPTY 读取线程固定在 CPU 2、3。外部压力须单独设置并在各组保持一致。驱动默认不绑核，指定掩码只改变这两个线程，输入线程在测量结束或异常时恢复。报告保留两个掩码。
- 报告的 `elapsed_ms` 从发送首键计至 ConPTY 屏幕模型首次显示已提交的完整结果。核对同屏的提交标题、单项有效计数、目标名、十六进制值、位宽和权限。`observed_ms` 包含末次轮询延迟，`poll_ms` 和 `save_ms` 分别记录确认和截图保存开销。首次查询的 `cold` 组不含已预热的 CPUID。各组 P95 使用最近秩。

Windows 下启动时同步读取可见窗口尺寸，普通绘制复用缓存。收到有效的 Resize 事件时立即更新。绘制后合并安排一次后台核对，间隔约 250 ms，空闲时不连续轮询。晚于新 Resize 才返回的旧结果、零尺寸和查询错误均不得覆盖有效尺寸。后台线程创建失败时保留同步查询。用 `scripts/test-terminal.ps1` 验证连续缩放后的右下区域重绘和快捷键，用 `ui::screen::windows_size` 单测模拟阻塞、漏报和过期响应。

需要定位延迟时，给同一命令添加 `-TraceStages`。仅在启动本轮 DebugTUI 时传入 `DEBUGTUI_SEARCH_TIMING_DIR`。默认关闭，即使父进程已有设置也不继承，启动成功或失败后均恢复父进程环境。最终性能对照使用关闭跟踪的独立轮次，避免计时点扰动调度。

- 启用跟踪后，Windows 版本在退出时生成 `round-N/stages-<pid>.csv`，其中 `q` 与脚本 Stopwatch 共用 QPC 时钟。`stages-summary.json` 在所有轮次结束后生成，按 `round`、`pid`、`id` 对应 `report.json` 的查询。统计窗口从 `start` 到 `finish`，不含结果轮询及截图保存。
- `report.json` 的 `processes` 逐轮记录 PID 与实测进程优先级。普通优先级的交错比较应核对两版均为 `Normal`，保持相同的处理器掩码和外部施压条件。
- 新版 Windows 输入线程通过一次消息发送已解码的按键前缀。仅在确认键盘布局与修饰键匹配时，允许普通 Ctrl+U 与文本、Enter、Home 一起入队。组合输入、重复键和非 ASCII 等不满足条件的记录仍交给原解码器。Windows 每次最多查看 256 条原始控制台记录，按下、松开和修饰键都可能占用记录，UI 每轮仍最多处理 128 个解码事件。核对超过 128 条原始记录的整串搜索应保留末尾 Enter 和 Home 的顺序，遇到不支持的事件应停止预读。若下一次搜索已排队，允许先消费一轮输入再检查过期读取，保留原截止时间。
- `input`、`ring`、`dequeue` 的 `batch` 和 `keys` 对应批号和该批事件总数。用 `commit_batch_count` 检查从发送筛选到最后一次 Enter 所属批次的分批数，用 `commit_input_dequeue_ms` 与 `commit_dequeue_enter_ms` 区分排队和按键处理。旧版缺少批号时对应指标留空，可以参考 `filter_batch_count`，该观测值可能包含提前送入的后续导航。
- `stages-p95.json` 提供各场景分段 P95 与有效样本数。`app_ms` 由第一批筛选入队前计至最终帧开始编码，`encode_write_ms` 计至写出返回，`app_write_ms` 覆盖两段。`submit_write_ms` 还包含发送至第一批入队的时间。另查 `write_receive_ms`、`reader_visible_ms` 和 `observer_poll_ms` 以分辨管道交付、终端模型更新和测试轮询。分步查询的 Find 首帧与驱动耗时另计。写出返回晚于接收、缺少标记或无法唯一归属时保留缺失值，分段 P95 不可直接相加。
- `send_input_ms` 从发送首键到首次 `input`，即输入线程准备入队。`filter_input_ms` 从发送筛选内容到此后的首次 `input`。分开发送 Find 和筛选内容时，两项对应不同的输入。`input_read_ms`、`input_batch_ms` 只统计首次入队对应的单次读取和批量收集，扣除发送首键前的空闲等待。
- 分开发送时，`find_wait_ms` 从 Find 首次可见到开始发送筛选内容后的首次 `input`。`find_paint_count` 和 `find_flush_count` 只数严格在此区间内启动的绘制和刷新，排除显示 Find 的首帧。`find_paint_ms` 和 `find_flush_ms` 在完整配对后累计至该区间终点，两者可能重叠，不可相加或据此推断绘制原因。已观察到的安静区间记 0，缺失配对的耗时记 `null`，整串输入及时间边界不全的样本这五项均记 `null`。
- `input_dequeue_ms` 表示首次输入入队前到 UI 取出的时间。`ring_dequeue_ms` 要求首次通知位于首次输入和出队之间。`ring_wake_ms` 仅在首次通知、唤醒与出队的顺序匹配时记录，其他生产者也可能同时唤醒 UI。每个进程最多保存 65,536 个阶段标记，记录阶段名、时间和可选的输入批号、事件数，不记录按键内容及寄存器值。
- `enter_due_ms` 只计算最后一个提交到释放合并等待的时间，`over_30_ms` 为超出 30 ms 的部分。可结合请求到工作线程、请求到界面接纳、接纳到画面出现的时长和快照次数判断瓶颈。Tcl、能力同步、策略比较、绘制与界面构建分别累计完整配对的时长，阶段存在嵌套或并行，不能将它们相加作为总耗时。
- 对单次请求，`store_accepted_ms` 从工作线程开始存储结果算到 UI 接纳。仅在窗口内有唯一、顺序正确的 `publish` 和 `snapshot` 时，才拆成 `store_publish_ms`、`publish_snapshot_ms` 和 `snapshot_accepted_ms`。前者包括样本存储、工作线程发送和协调器处理。第二段包含构造快照、传递和 UI 排队，不能当成纯排队时间。`snapshot_build_ms` 和 `snapshot_assign_ms` 对应构造和 UI 赋值，是各自所在阶段的子区间。旧版没有的子区间记为 `null`。发送方标记 `worker_sent`、`snapshot_sent` 和 `snapshot_notified` 可能晚于接收标记。
- `defer_busy_count` 统计自动精确读取在一次等待帧输出前发现已排队事件、让 UI 先处理该事件的次数。此时不打乱 FIFO，不越过已取出的键。只有等待提示在请求提交后最多合并 75 ms，接到有效结果可立即绘制。读取合并窗口仍为 30 ms，偏好保存窗口仍为 300 ms。
- 单独输入 `s` 时立即显示 Find。Windows 控制台已经检测到后续输入时，暂停态且无待处理命令的寄存器搜索最多等一帧（25 ms）再显示中间编辑画面。后续编辑不能延长期限。提交、取消、鼠标或窗口事件应取消这次等待。整串输入需核对最终值、Find 中间画面出现次数和按键至结果可见的 P95。
- Windows 上精确搜索需要实读且剩余等待至少 20 ms 时，可以在原截止前 12 ms 先唤醒一次。若有输入或后台通知就照常处理。否则内部重新等待同一截止，不提前提交读取。`read_checkpoint_count` 统计这类中间计时器，旧版没有该标记时计数为 0。两段各有一条原生等待记录，均使用原业务截止评估剩余时间和超期。分析时以末次 Enter 对应的 `due` 和最后一次原生返回为准，不能把两段分别当成两笔实读。
- 对最后一次 Enter 后只有一个实读请求的样本，`deadline_wait_return_ms` 从 Enter 后 30 ms 到跨过该时刻的 UI 等待返回，`deadline_after_wake_ms` 从这次返回到 `due`。两项之和应与 `over_30_ms` 相符，允许计时舍入误差。`due_dispatch_ms` 从 `due` 到发出请求。若不存在完整跨界等待，前两项留空，仍可报告派发时间。缓存命中、截断或多个请求不能唯一归因时，不填相应时长。计时基于 UI 的 wait、wake 和 timeout 标记，不能直接推断操作系统的 Ready 状态。
- `received`、`decoded`、`finish` 分别是匹配输出块的管道读取返回、UTF-8 解码结束、终端模型更新完成的 QPC 时刻。同值重绘保留首次时刻，结果被纠正后使用新块的整组时刻。`decode_ms` 和 `feed_ms` 分别统计后两段，后者包含等待屏幕锁的时间。
- Windows ANSI 输出线程按提交顺序写入差分帧。最多允许一帧正在写、一帧排队。队列已满时先处理输入、计时器和工作线程事件，待空位出现再绘制最新状态。不可覆盖已提交的帧。模拟慢刷新、停止和写入失败，验证退出前排空、报错和终端恢复。旧式控制台保持同步。
- 若写线程尚未领取搜索忙碌提示，允许在其后追加一次结果差分，共用一次输出。核对 `frame_join` 所指的旧帧号与字节数、下一帧的累计字节数和写入顺序。写线程已取走忙碌帧时，两帧分别输出。覆盖多字节字符、跨块代理对和写入中断。
- Windows 控制台可直接写入 UTF-16。ConPTY 可能在写入调用返回前收到结果，使用 `app_write_start_ms` 和 `write_start_receive_ms` 分开统计写入开始前后耗时，Find 对应项带 `find_` 前缀。保留原有按写入返回计算的统计，缺少返回时间时留空。
- 尺寸事件仍立即生效。连续绘制停止 250 ms 后检查一次尺寸，持续活动时最多推迟至首个请求后 2 秒。核对未变化的尺寸不会引发额外唤醒，旧检查不会覆盖较新的调整。
- `frame_submit`、`frame_begin`、`frame_done` 及中间写入和刷新标记使用 `batch` 记录帧号，`keys` 记录字节数，独立于输入批号。按帧号关联 `output_queue_ms` 和 `output_worker_ms`，对 Find 分别记录 `find_output_queue_ms`、`find_output_worker_ms`。只有真正写出的帧可与终端收包配对。多帧归属不确定时保留空值。用 ConPTY 匹配画面的时间评估可见响应，UI 提交成功只表示队列接收。
- 核对轮换筛选可以复用最近 16 个小结果的行索引（筛选词最多 128 字节、最多 32 行）。目录、展开项、能力或运行时可用性变化触发重建后应清空索引。核对 `search_rows_reused` 次数，已显示中间筛选后取消应恢复原树。复用仍须重新判断有效期、上下文和权限。在忙帧显示后同一项有效快照先到的情况下，最多一次等候一帧合并响应，确认首帧、读取截止、取消与错误提示仍生效。
- 同步路径的 `diff_ms`、`encode_ms`、`write_ms`、`flush_ms` 取最后提交及结果接纳后、截至 `received` 的最后一帧内的完整配对。`write_receive_ms`、`flush_receive_ms` 分别统计该帧最后一次写出、刷新返回至读取的时间，可能包含 ConPTY 处理和读取线程调度。读取先于返回时对应值保留 `null`，不借用前一帧。时间窗口只能辅助关联，不能识别管道内的帧边界。`empty_count` 统计整个查询窗口内没有变更单元格的帧数。
- `paint_compose_ms`、`terminal_size_ms`、`all_write_ms`、`all_flush_ms` 分别累计绘制开始到界面构建前、同步查询终端尺寸、写出、刷新的时长。先在完整进程记录中配对，再按查询窗口截取重叠部分，覆盖跨查询和读取返回后的帧。`terminal_size_count` 和 `terminal_size_cached_count` 统计窗口内同步查询和使用缓存的次数。后台尺寸核对单独记录为 `terminal_probe` 和 `terminal_probe_done`。
- P6 实验版的诊断记录中，由 UI 监听 CONIN$、后台通知和截止时间。控制台唤醒记录 `ui_console_ready`，空闲等待不写短定时器明细。主动读取已有输入可能无需等待。直接取件批次包含 `input`、`ui_console_input` 和 `dequeue`，没有 `ring`，相应的线程交付时间留空。检查 Shift 和按键释放、Unicode、鼠标及 Resize 事件不会丢失后续完整搜索，正在等待读取时输入新搜索应合并到最后的目标。当前版本保留输入线程并通过通知唤醒 UI，兼容读取这一实验版的跟踪。
- `timer-summary.json` 按进程统计所有阶段标记中的计时器事件，包含启动和查询间隔。`stages-summary.json` 只计查询窗口内的标记，等待可以在窗口外开始或结束。`timer_arm_count` 统计启动次数，原生返回按 `timer_event`、`timer_elapsed`、`timer_input`、`timer_timeout`、`timer_failed`、`timer_unexpected` 分别统计通知、定时器到期、控制台输入、等待超时、失败和未知结果。`timer_condvar_count` 只计原生等待结束后实际调用条件变量补等的次数。`timer_late_count` 统计整次等待结束时已超过业务截止时间至少 10 ms 的次数。这两项与原生返回分类可以重叠。
- `round-N/waits-<pid>.csv` 每次短定时器原生等待一行。`q`、`returned`、`done` 分别是调用前、原生返回、结束复查的 QPC 时刻。`event`、`result` 记录分类和原始返回码，仅 `WAIT_FAILED` 时记录 `error`。`timeout_ms` 是传入的超时，`wait_ns`、`remaining_ns`、`condvar_count`、`condvar_ns`、`late_ns` 分别给出原生等待时长、复查时剩余时间、补等次数、补等总时长和最终超期时长。旧版没有此明细，保留 `timer_fallback_count` 合并计数，无法区分的细项为 `null`。
- 没有窗口内事件时标记 `available=false`。缺少配对的时长保留 `null`，不可当作零耗时。检查阶段记录是否达到上限并核对明细，勿将截断或旧版没有的标记解读为未发生。旧版未实现跟踪时仍保留正常的终端测量。

## 调试工作区分栏验收

- 左键拖动竖、横分界线中间的粗段，确认相邻面板的宽、高随拖动改变，松开后停止。向上滚动 Console 后点击顶边的 **Latest**，确认回到最新输出且分栏未移动。
- 调整两条分界线，按两次 `z` 放大再还原当前面板组，确认比例保留。右键单击一条线应仅复位该线，输入 `:layout-reset` 并回车应恢复全部默认比例。
- 重新调整比例，缩放终端以切换布局。确认空间不足时拖动受限，面板无重叠，恢复原尺寸后仍按该布局的比例显示。退出并重启后应使用默认比例。
