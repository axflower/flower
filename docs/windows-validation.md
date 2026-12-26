# Flower Windows 验证记录

## 0.7.21 写作窗口与原文写回

扩写和帮写使用前台面板，润色使用独立的候选浮层。旧的窗口重入用例仍调用润色，无法继续验证前台面板。现在分别用扩写替换原选区、用帮写在原光标插入。用例还检查选区或文字被改后再恢复、切换激活实例、关闭原窗口、撤销激活和面板失去前台时必须拒绝写回。

在 Windows 交互桌面上，将 `FLOWER_CONSENT_TEST_DIR` 指向专用空目录，再将 `FLOWER_WRITING_INTERACTIVE` 设为 `1`，运行以下命令。

```powershell
cargo test --locked --lib -- --ignored --test-threads=1 --nocapture native_expansion_shortcut_selection_preview_and_safe_replace native_writing_owned_window_foreground_roundtrip_and_cleanup
```

如果系统拒绝后台进程取得焦点，按提示在 60 秒内点击本次测试创建的 `Flower isolated writing fixture` 窗口，待前台稳定后让测试继续。每个用例都要核实前台窗口、编辑控件和 TSF 上下文。超时或前台不符仍会失败。未设置交互选项时保留原有的即时检查。

两项测试已在自建窗口通过。另验证了扩写 801 字上屏、拒绝重复写入和退出后释放观察器。使用合成文本、临时设置和固定结果，未调用在线服务或注册输入法。真实应用中的安装、切换和选区兼容性需单独验证。

## 0.5.28 搜索框外观、设置入口、WOW64 和 Ctrl 快捷键

- 更新基线为 `207a78c`，版本号 0.5.27。本机 `SearchHost.exe` 已加载该版本 `flower.dll`，进程令牌的 `TokenIsAppContainer` 为 1。开始菜单宿主与搜索宿主需分别核对。观察到的 WPS 12.1.0.29690 为 i386，未加载原来仅有的 AMD64 DLL。
- 候选窗口用原生 HWND 覆盖隐藏后重新显示前读取外观和可见时的定时更新。独立的临时注册表项覆盖所有皮肤与明暗模式组合以及非法值。在临时、无能力的 AppContainer 中读取同一格式的隔离外观编号成功，打开写权限被拒，父进程回收测试项及临时 profile。实际设置和词库没有参与这项验证。
- 使用两个位数的原生客户端分别直接加载对应 DLL，通过 `DllGetClassObject` 取得类工厂、创建 `ITfTextInputProcessor` 并查询 `ITfKeyEventSink`，释放前后核对 `DllCanUnloadNow`。此检查没有安装或写入 COM 注册。双视图的冲突、补注册、回滚与清理顺序由注册计划测试覆盖。
- 修复前仅走 TSF 回调，按下 Ctrl 后 `OnTestKeyDown(C)` 会返回 TRUE。新增回归要求预测及实际 C/V 回调均透传，覆盖左右 Ctrl、线程键态滞后、重复键与恢复普通拼音。已有消息通路仍覆盖预编辑和英文模式。
- 在隔离的 `FLOWER_TEST_SCRATCH` 下，Release i686 库定向测试 12 项通过，包括原生可写 ACP 文档拼音提交、直接 TSF、消息队列、外观更新和剪贴板快捷键。x64 注册测试 26 项通过。x64 库四线程运行 332 项通过、45 项忽略、1 项失败，`native_auto_phrase_commit_is_safe_immediate_cross_context_and_durable` 在第 3 号场景预测 X 时失败。同一测试二进制独立运行该测试时 8 个场景均通过，并行失败原因尚未确定。
- 桌面验收需使用 EXE 安装并启动 Flower。确认两个注册表视图指向同一版本，常驻宿主重开后实际加载此版本。分别从任务栏和开始菜单搜索输入拼音，修改外观再回到搜索，核对候选窗和齿轮打开的设置窗口。用 32 位 WPS 空白文档测试 `nihao`、选词、复制粘贴和继续输入。隔离测试未覆盖用户会话中的系统协议提示、实际安装和卸载或这些桌面操作。

## 0.5.27 候选窗首帧

Windows 11 本地桌面反馈在记事本等应用中可以输入拼音并用空格上屏，但没有候选窗。开发机使用 Windows 11 构建 26200，未连接到反馈中的测试机。

- 在 0.5.26 上，新增测试 `native_first_frame_is_ready_without_pumping_host_messages` 发现调用显示函数后，窗口已经标记为可见，却还没有可用于选词的首帧。复现的是这一时序问题，无法据此确定测试机上的唯一成因。
- 0.5.27 使用普通非激活窗口。候选区域先在内存绘制，再通过 GDI 复制到窗口，复制失败时直接绘制。显示或更新后同步处理本窗口的绘制请求。系统负责外框圆角。继续尊重宿主接管、焦点和输入上下文条件。
- 首帧测试覆盖首次显示、模拟复制失败、重新显示、首项点击命中和隐藏后撤销点击。TSF 测试同时检查可见性与当前候选帧，宿主要求隐藏时两者都应为假。
- 本机 Release 工作区回归 625 项通过，58 项按默认配置忽略。单独启用设置预览、窗口键盘、当前安装位置以及真实模型的 5 项测试并通过。打包脚本测试 100 项通过，1 项因符号链接不可用而跳过。格式和严格 Clippy 通过。
- 独立候选窗从合成按键到处理完窗口绘制的耗时中位数，长句 13.24 ms，混拼 6.26 ms，退格 4.65 ms。对应第 95 百分位为 23.54、12.92、7.03 ms。没有测量宿主应用或屏幕刷新。
- 测试机验收需安装新版并确认宿主已重启。打开新记事本，按 Win+Space 切换到 Flower，输入 nihao 后先不按空格，确认候选可见。依次验证数字直选、翻页、鼠标选词、Esc、切走返回、重新打开应用。旧版常驻程序须完全退出才能加载新 DLL。

## 0.5.24 开始菜单与直接 TSF 回调

- 用户现场反馈 Edge 可切、开始菜单不可切。只读模块查询确认 SearchHost 与 Edge 均加载
  `0.5.23-cb8b23dce473/flower.dll`，当前 COM 路径同版，排除简单的旧 DLL 路径解释。
- 无 WM 消息的 `native_tsf_direct_shift_switches_without_window_messages` 在旧实现实际失败，
  补齐两阶段 TSF 通路后通过。随后新增真实 context Push/Pop 和释放边界用例，初版分别失败，
  清理旧手势及结束观察记录后均通过。共 6 项直接 TSF/双路用例通过，原消息队列回归保持。
- 本轮完整库一轮 323 通过、2 项旧测试失败、44 忽略；两项失败都仍要求预测恒为 FALSE。
  按新契约更新预测请求及重复查询纯度断言，保留实际透传、拼音提交、学习及失焦断言，
  两项分别定向复验通过。有效覆盖为 325 项，不把重跑叠加计数；44 项未执行。
  行为验证在版本提升前运行，同一按键实现随后用于 0.5.24 严格静态检查及正式构包。
- 这验证原生接口通路，不等于真实开始菜单硬件验收。不自动安装、注册、结束 SearchHost
  或修改用户配置；本版安装后须确认常驻搜索进程已加载新 DLL，再现场复测。

## 0.5.23 Shift 消息队列回归

- 当前观察契约见 `design/shift-message-observation-0.5.23.md`。生产采用当前线程
  WH_GETMESSAGE，取代只依赖 TSF Trace 的通路；只有 HC_ACTION/PM_REMOVE 的按键消息
  推进手势，保持原始 MSG 与修饰键透传，保留 token、焦点、上下文及重复检查。
- `native_message_queue_standalone_shift_roundtrip` 在 0.5.22 旧实现中实际运行，
  因“已取出的 Shift 消息未进入观察器”断言失败；换为线程消息观察后通过。
  测试真实经过 PostThreadMessageW/PeekMessageW，包含 PM_NOREMOVE 不推进，
  PM_REMOVE 建立手势、预测不接管 Shift 和松开切换。
- 同组原生测试接入消息队列，覆盖组合键/英文符号透传、大写与 Caps 覆盖、失焦失效，
  并补充右 Shift 双向切换、原始拼音完整提交、不残留学习，以及重叠订阅与解除后的 DLL 登记释放。
- 此为隔离 TSF 文档及本线程队列验证，不注入全局键、不安装或注册，不代表故障机实际硬件输入验收。
  未注册 TIP 的 AdviseKeyEventSink 返回 E_INVALIDARG 的早期探针不算行为复现；
  单独的 Trace 计数为零也不等于故障机 Trace 未送达。
- 全库验证须设置隔离的 `FLOWER_TEST_SCRATCH` 和 `FLOWER_WRITING_FIXTURE_DIR`。
  同步两处旧词库夹具：AI 拼写样例按当前首选“悬在在那里上班”验证仅修正首音节，
  额外“那→哪”仍拒绝；scope/提交用例采用已有独立数键反馈测试覆盖的“会议/回忆”同音对，
  保留安全与敏感范围、失败提交、跨 context、Store 重载及学习计数的正负断言。
  此处仅更新测试数据，不改变候选排序、学习或隐私门禁实现。

## 0.5.22 用户自行选择路径

- 用户明确取消机器安装路径owner/DACL及应用包ACE准入，见
  `design/user-selected-install-path-0.5.22.md`。旧版此类拒绝测试不代表新版期望。
- 定向验证：路径模块16项通过（含9个显式启用的隔离测试）、注册集成26项通过、
  安装器41项通过、运行期规范路径入口1项通过，格式与严格Clippy通过。
- 普通用户owner、可修改且无应用包ACE的隔离目录通过只读检查，检查和准备已有根
  前后owner/ACE相同。创建缺失目录的非提升失败路径如实报错、不留半成品。
- 本机 `D:\Software\Flower` 用新版debug检查工具只读预检通过，目标未创建，
  `D:\Software` ACL未改变。卷根仍拒绝，直接选择非空大Software目录受结构/容量限制。
- 尚未在真实目标执行管理员prepare、安装/注册或Windows宿主加载验收。
  路径通过不证明任意目录均可被受限进程读取；本版不自动更改已有ACL。

## 0.5.21 自定义安装目录

- 目录页显示默认的系统 `Program Files\Flower`，支持选择其他本地固定盘上的专用新目录
  或空目录。路径检查在目录页只读执行，最终安装位置在复制前仍须通过目录安全和旧安装检查。
- 用非提升的 Inno 夹具运行生产目录页回调和路径检查函数。`/DIR` 预填的带空格 D 盘路径
  正确进入回调并通过，检查未创建目标。原生工具还通过了 `D:\Flower` 和 `D:\Apps\Flower`，
  拒绝 D 盘卷根和不安全的祖先。空目录通过专用目录检查，非空目录和同名文件被拒绝。
- Python 打包与安装器 99 项测试中 98 项通过，1 项按既有条件跳过。
- 完整 ZIP 共 174 个文件，168,877,849 字节，SHA-256 为
  `d4e88475b8462ab6970308dc3d94bd61a678dc1a600705c369e01858886855b5`。
  安装器 144,881,819 字节，SHA-256 为
  `6dfd618fa1a51fd436f4c90584a9525906793bd72a685e873a01713a2830caa8`。
  已核对两包关联、版本说明、Cargo.lock、包内三个 PE 的图标和两个 EXE 的帮助入口。
  安装器数值版本为 `0.5.21.0`，未签名。
- 当前机器的 COM 注册指向 C 盘的 0.5.20。未在该机器安装 0.5.21，未实测新版注册、
  从自定义目录卸载或真实桌面输入。

## 0.5.20 字幕语境统计与常用词排序

- 从 PLOS 补充材料离线重建 SUBTLEX-CH 派生表。原始 99,121 行保留 50,328 个
  多字词形和原始上下文计数；与锁定词库匹配 46,504 个词形、46,560 个规范拼音词对。
  原始 ZIP、成员、派生表与许可摘要固定。既有拼音索引和拼写数据的摘要与 0.5.19 一致。
- 空历史重测两个新报告样例及旧搭配。隔离个人历史中分别选择过一次“钢材”和“袁媛”，
  再输 `gangcai`、`yuanyuanbugou` 仍首选“刚才”“远远不够”。另验“钢材”可选提交、
  `gangcaijiage` 首选“钢材价格”，较接近的“靠后/考后”和“会议/回忆”仍能按个人证据调整。
- 0.5.19 和 0.5.20 对照覆盖 2,743 组共用完整拼音的两字或三字词。所选组的字幕首词
  至少出现于 16 个上下文，计数至少是第二词的四倍。字幕首词位列首选的组数从 2,108
  增至 2,653，位列前三从 2,694 增至 2,740，出现在首屏从 2,741 增至 2,743。
  545 组升到首选，原有首选均保留。该对照衡量默认候选与字幕语频的一致性。
- 35 个独立编写的日常词句和业务词组检查首选由 34/35 提高至 35/35。
  最终参数通过排序集成套件 21 项、数据与原生 ACP/TSF 定向检查 8 项，以及简拼、混拼、
  整句、补全和短输入纠错回归 39 项。定向 Clippy 通过。
- Python 包边界测试 99 项中 98 项通过、1 项跳过。另通过来源重建 `--check`，
  校验打包所需资料及 DLL 内嵌数据同步。该轮构包时桌面仍注册 0.5.18，未实测 0.5.20 桌面输入。
- 完整 ZIP 共 174 个文件，168,877,820 字节，SHA-256
  `c18dda39c422f2880870e6063d7f0fc580a1a8558f87e364c2cf17ccd16e4927`。
  安装器 144,860,560 字节，SHA-256
  `0ab22a4a00fb33413e799fcc7f5425b63e7ededbf5bc9550d61cda6e2b933302`。
  已核对 ZIP 与安装器的哈希关联、包内说明、Cargo.lock、三个 PE 的图标和两个 EXE 的帮助入口。
  安装器版本资源为 `0.5.20.0`，未签名。

## 0.5.19 常用搭配与全拼排序

使用 Cargo.lock 固定的真实内置词库，注入空个人历史，按生产综合评分运行 19 组样例。
0.5.18 有 8 组首选不符，0.5.19 的 19 组均以预期规范读音成为首项，且按 `1` 完整提交。
“现在的”和“显示的”在空历史基线已通过；另用高权重混拼回归验证输入 `de` 时全拼在前，
竞争词仍可选，明确分音的 `d'e` 可正常选词。真实词库中，“靠后”默认在前，选过“考后”后
个人偏好可以反转两者顺序。

- Windows x64 的候选、混拼、整句、补全、个人回读集成测试共 56 项通过；
  默认词库人工偏好词对核验和原生 ACP/TSF 定向测试共 7 项通过。
- `cargo fmt --all -- --check`、定向 Clippy `-D warnings` 和 `git diff --check` 通过。
  打包与安装器脚本的 98 项用例中 97 项通过、1 项跳过。
- 重新生成的内嵌词表、索引与拼写数据摘要和基线一致。保留 0.5.18 词库锁定提交；
  独立词库仓库未改动，较新提交里的新增许可来源未纳入本包。
- 验证使用隔离个人数据和可写 ACP 测试文档。未安装 0.5.19，未做真实桌面输入验收。
- 完整 ZIP 为 168,367,245 字节，SHA-256 为
  `d618c4f739e407e1c83de5189b30a85b34c09e6743119713a07fb2027cc0edde`。
  安装器为 144,542,903 字节，SHA-256 为
  `3b1dc1f8274722c270ee1d498b149ef98ece64f5b2ff6d91468921ff3d59a8e0`。
  已核对 ZIP 的 171 个文件、分发说明、Cargo.lock、三个 PE 的图标和两个 EXE 的帮助入口。
  安装器版本为 `0.5.19.0`，清单绑定上述 ZIP 摘要，Authenticode 状态为未签名。

## 0.5.18 同音最近选择：有历史和宿主清空回归

用户确认新增独立有界偏好，设计见 `design/recent-homophone-preference-0.5.18.md`；
先在 0.5.17 上以固定公开历史复现清空前文后退回第二，再实施修复。
根因与完整测试身份见 `selection-feedback-testing.md` 的 0.5.18 补充。

- 16 项本地排序/Store 集成、2 项最近偏好单测、2 项真实 Owner/可写 ACP 回归通过。
  ACP 由宿主清空正文并通知 TSF 后同框重输仍保持该例首项，取消不改学习数据；
  28 个原生学习范围用例和 worker 重载定向通过。精确计数、安全拒绝和极大词频差控制保留。
- 最终 `cargo test --target x86_64-pc-windows-msvc --lib -- --test-threads=1`：
  319 项通过、0 失败、40 忽略。先前并行全库的一个旧排序预期已按新合同修正，
  两个未改宿主夹具失败随后单独及串行通过，不隐去先前执行。
  全集成逐套仍有原有 AI 去重和首屏配额两个断言失败，其余目标通过。
- 产品严格 Clippy、格式与差异空白检查通过；全目标 Clippy 仍仅有
  `settings_ui.rs:3749` 的既有测试 `needless_range_loop`，未修改或抑制它。
- 新旧 8 个交错 Release 进程（各 4 次）固定负载中位数：基础加载 16.5→16 μs，
  首键 2377.5→2124 μs，暖查询 P95 293.25→291.05 μs，按键 P95
  38.1296→39.06875 ms，最大值 40.4706→43.0118 ms。P95 约 +2.5%，
  不宣称零差异、统计等价或实际宿主时延；该 probe 不是全面个人历史性能基准。
  解码只查快照中预先派生的有界索引，不按候选扫描全部近期记录或按键读盘。

### 完整本地包

- ZIP：`flower-0.5.18-windows-x64.zip`，168,365,817 字节；
  SHA-256 `1005d634730869837bc39cf6604f6c9a10fab0dfb2783896b9ad1f0ec55d6ce5`。
- EXE：`flower-0.5.18-windows-x64-setup.exe`，144,266,809 字节；
  SHA-256 `87624c54de915991dccf2bc51bc698a7d4c39c06fa09aa0c93bbaf610163252c`。
- 包内 171 文件，展开 418,385,864 字节；161 个 AI/data/licenses 资产与 0.5.17
  逐字节相同，README 与冻结的 `docs/distribution.md`、Cargo.lock 与源码一致。
  外 SHA、包内清单/manifest、真实 PE/导出和固定许可校验通过；两个 EXE 帮助退出 0
  且非空，三个 PE 共 27 项图标与 ICO 相同。
- 安装器数值版本 0.5.18.0、显示版本 0.5.18、NotSigned，九图标、外摘要、
  manifest 及来源 ZIP 关联通过；没有执行安装器。
  组包/安装脚本未改，复用上一轮 97 项 Python 执行（96 通过、1 跳过）证据，
  本版本完整制品另行实际构建及校验。
- 后续仅调整 cfg(test) 原生预期及不随包审计记录；冻结随包说明和产品逻辑未再改变。
  验证后五个制品复制至 `dist/` 并复核摘要，不覆盖 0.5.17 或其它旧包。
  证据在本轮 `all-tests.log`、`lib-serial.log`、`clippy-all.log`、`performance.json`、
  `package-verification.json`、`installer-verification.json` 和交付校验记录。

### 当前桌面事实与未覆盖

用户反馈时只读确认安装目录为 `0.5.17-b33eae6d5357`，Edge/Explorer 实际加载该目录 DLL，
摘要与已交付 0.5.17 相同。此次没有执行安装/卸载、注册、关闭应用或修改个人词典。
0.5.18 尚未安装到实际搜索框，不能声称现场问题已验收；仍需授权交互升级后用户手测。
未创建 Git 提交、标签、推送或发布。

## 0.5.17 选词反馈与无损索引：本地制品验证

设计依据为 `design/selection-feedback-and-size-0.5.17.md`；详细根因、固定公开
排序对照及学习链路见 `selection-feedback-testing.md`，实际体积/性能见
`package-size-audit.md`。基线为 `d72a012` 的正式 0.5.16，未创建提交、标签或发布。

### 源码与隔离原生检查

- 真实 builtin 的 `huiyi` 数字 2 正确产生“回忆”学习事件；原首次个人加分不足，
  不是保存接口失效。增强有界次数/近期加权，保留综合评分、大词频差控制及原安全门禁。
  序号溢出重基准同步保留更长近期窗口，schema 和 generation 规则不变。
- `local_context_ranking` 最终 14 项通过，`user_dictionary` 34 项通过、1 个 helper
  默认忽略；`adaptive_input` 2 项、`common_ranking` 8 项、`mixed_composition` 4 项通过。
  长度格式及损坏/预算回归 12 项通过，完整构建期 oracle 逐项验证全部键/词条/边/引用顺序。
- 两项真实 Windows TSF 回归通过：Owner 安全 scope 的生产数字选择、同 context 下次首项、
  worker drain 后新服务/Store 回读及精确 count=1；可写 ITextStoreACP 安全 scope 的
  数字选择与空格提交，读回“回忆回忆”。这些夹具未全局注键或触碰用户文档。
  最后移动测试模块后，交流 prior 的有序/真实词对/有界/无 huiyi 特例测试另行通过。
- 产品库、两个程序和 `ranking_probe` 的严格 Clippy、全仓格式检查及差异空白检查通过。
  全目标严格 Clippy 仍仅被未修改的 `settings_ui.rs:3749` 测试
  `needless_range_loop` 阻断；本次测试模块顺序 lint 已修复，没有修改无关设置测试或抑制 lint。
  全量集成逐套仍有 `ai_candidates` 去重及 `pinyin_session` 首屏配额两个既有断言失败，
  前任务已在未修改基线复现；未放宽断言或借本次修改修复无关行为。
- 最近一次全库为 315 项通过、1 项帮写快捷键预测失败、40 项忽略；相同失败在
  `d72a012` 的只读归档 0.5.16 独立构建中复现。后增 ACP 及序号边界单独定向通过，
  不把多个执行拼成一次全库全绿。

### 最终 ZIP 与安装器

- 最终 ZIP 为 `flower-0.5.17-windows-x64.zip`，168,366,772 字节；
  SHA-256 `b33eae6d5357d9b2089ed8736f57f76d23c2e3c7ee4cf624433886b2ed51ab6f`。
  外部校验、单顶层/白名单、包内逐文件清单、manifest、真实 x64 PE/导出及固定资产/许可核验通过。
- 171 个文件展开为 418,385,725 字节；与 0.5.16 文件集合一致，161 个 AI/data/licenses
  文件逐字节相同。README 与冻结的 `docs/distribution.md`、Cargo.lock 与当前源码相同。
  最终 DLL SHA-256 `95727c00a84139448c888df4737501856c3d64d58fd839beb69c058c2c7b1b5f`。
- 三个 PE 的 27 个嵌入图标图像与源 ICO 一致；两个 EXE `--help` 均等待进程退出、
  确认退出码 0 且帮助非空。没有执行用户启用、注册或 GUI 启动入口。
- 标准安装器从上述最终 ZIP 构建，未采用 64 MiB 字典实验。构包后仅移动/格式化
  cfg(test) 模块及更新不随包的审计/验证记录，产品逻辑和冻结的随包说明未改变。
  早期实验目录制品不作为本次交付，最终证据见 `final-package-verification.json`、
  `final-installer-verification.json` 和对应构建/资源/帮助检查输出。
- 最终 EXE 为 `flower-0.5.17-windows-x64-setup.exe`，144,276,093 字节；
  SHA-256 `07ecd87b38bad10d303219c22b9477ec66ace7170d484bab83077cad8cebee2e`。
  数值版本为 0.5.17.0，显示版本为 0.5.17，签名状态 NotSigned；九个安装器图标
  与源 ICO 一致，外部摘要、manifest 的大小/摘要及来源 ZIP 关联一致，未执行安装器。
- Python 组包与安装器测试本轮合并运行 97 项，96 项通过、1 项跳过；没有通过跳过
  失败用例放宽制品校验。最终五个制品在验证后复制至 `dist/`，拒绝覆盖已有文件，保留旧包。

### 本机边界

本轮用户只另行授权清理已确认旧诊断/预安装备份；6 个指定目录已逐文件核验并删除，
释放 2,409,598,427 字节。当前版本目录仍仅正式 0.5.16，个人词典/设置和历史 dist 保留。
清理不构成新包的体积收益，也不构成新版本安装授权。

本轮未安装/注册 0.5.17、关闭用户应用或替换已加载 DLL；当前用户继续使用 0.5.16。
Edge 与记事本中新版同框数字 2 选词反馈仍需用户授权安装后现场手测。
未签名本地测试包，不把隔离 TSF、PE 可运行检查或编译通过称为真实桌面/安装卸载验收。

## 0.5.16 开始搜索候选修复的本机证据

- 用户最初确认：开始搜索中输入 `nihao` 后空格可提交“你好”，但没有候选。
  当前用户已启用 Flower，机器原绑定 0.5.15。不能把它当作按键/提交本身完全失效。
- 分阶段诊断发现：开始搜索允许自绘、编辑及布局成功，但事后绑定候选 owner 返回
  `0x80070057`。仅独立窗口临时置顶未取得成功桌面证据，不能声称已修复。
- 在创建时指定宿主归属后，搜索进程实际加载新诊断 DLL；日志有
  `PopupOwnedCreate`、`PopupShow`、`PopupVisible`、`CommitUpdate` 成功，
  同进程未走 `PopupFallback`。用户确认“候选、提交、隐藏正常”，形成真实本机正向证据。
  设置搜索与记事本另有用户正常输入对照，不外推微信/WPS或其它 Windows 版本。
- 测试中曾出现搜索关闭/无响应。按用户明确授权仅退出并重启 SearchHost，确认旧进程退出，
  不结束 Explorer、开始菜单或其他应用。不能用进程 `Responding=true` 否定用户看到的异常。
- 临时诊断切换还暴露 TSF 注销后的缓存配置：机器配置项已不存在，枚举仍返回该配置，
  原工具读取描述失败。补齐机器项存在性复核后，真实注销/重新注册及当前用户启用成功；
  没有手写 TSF 内部项、删除用户缓存或覆盖未知注册。
- 全量集成中 `ai_marks_existing_correction_without_duplicate_or_learning` 与
  `first_page_quotas_fill_short_tiers_and_resize_without_changing_selection` 失败；
  从 HEAD `075b42d` 只读归档出的 0.5.15 在同机同工具链独立构建后复现相同断言。
  本次未修改这些引擎行为或测试断言，不能将全仓描述为零失败。

### 最终 Release 与本机验收

- 完整 0.5.16 Release ZIP 与 EXE 已生成并交付 `dist/`，保留 0.5.15。
  ZIP SHA256：`53be3ad4df2a6a0f7ff5adc61361d3d96b8de67725fef12d9896e127a8e932ad`；
  EXE SHA256：`512a9eeae34c187d0e487a2c4297edcfbb7b15f1f5a88ceae09278e2b7d464a3`。
  已核外部校验、包内逐文件哈希、manifest、固定资产与许可、真实 PE/导出、两个 EXE 帮助、
  三个载荷及安装器各九图标、安装器版本及来源 ZIP 关联；包内 README 与构包时分发说明逐字节一致。
- 完整载荷复制到新的受保护稳定版本目录，逐文件再次核对后真实注册、普通用户启用。
  搜索进程实际加载 `0.5.16-53be3ad4df2a` 下的 Release DLL，
  DLL SHA256 为 `8ffe9d7eba879234d4366fee2ec94c71027a8f7ac97a468c54c846fe4cfce427`，
  与 ZIP 内一致；当前用户 Enable=1，安装目录安全检查通过。不再使用写日志的诊断构建。
  用户最终明确确认：开始搜索候选、选词提交、离开后隐藏正常，设置搜索和记事本也正常。
- 候选窗口 21 项、UIElement 5 项定向回归通过；产品库与两个程序的
  Clippy `-D warnings`、格式及 Git 差异空白检查通过。Python 组包测试 58 项通过、1 项跳过，
  安装器测试 38 项通过。修正测试固定用户路径与图标检查脚本的 PowerShell 5.1 兼容性，
  未放宽许可或图标逐字节比对。
- 全库回归最近一次为 312 项通过、1 项命名管道夹具连接失败、40 项忽略；该失败定向重跑通过。
  另一次全库的不同管道夹具曾失败、随后通过，不将这些执行记录伪报为一次全套全绿。
  全目标 Clippy 被未修改的设置界面测试 `needless_range_loop` 阻断；产品目标严格检查通过。
- 包未签名，没有发布、推送或创建标签；EXE 本身的完整安装/卸载流程与干净系统验证未运行。
  本机验证针对已核验 ZIP 的稳定目录注册及三个具体宿主，不外推所有应用或 Windows 版本。

## 开始搜索能选输入法、但按键或提交失败

- 先在开始搜索和设置搜索分别确认实际加载的 Flower DLL 路径和版本，并核对当前用户启用、
  现代界面分类和 DLL 读取执行权限。模块加载不等于 Windows 已完成输入法激活。
- 只在明确启用 `FLOWER_TSF_DIAGNOSTIC_FILE` 的调试构建上记录阶段、进程 ID 和 HRESULT；
  正式构建不记日志。选用宿主本身可写的受控诊断位置，不为日志开放安装目录或用户数据。
  没有日志也可能只是宿主无权写该位置，不代表没有回调。
- 对同一测试版，分别在开始搜索、设置搜索和记事本手动输入 `nihao` 再按空格。
  用 `ActivateResult`、`AdviseKeyTrace`、`AdviseKeySink` 区分已加载与已激活；
  `TestKeyDown`、`KeyDown` 和焦点拒绝区分预测与实际处理；`RequestKeyEdit`、
  `EditSessionResult`、`EditTargetRejected` 与 `CommitUpdate` 区分写入请求、实际编辑和提交。
  只记录阶段结果，不记录按键值、输入文本或进程路径。
- 实际能看到预编辑、能看到候选、能提交汉字是三项不同的验收结果。
  若键盘提交失败，单独修正候选窗的可见性不能当作输入修复。
- 排查期间还观察到旧版 DLL 在两个宿主中触发 `0xc0000409`。独立 Windows 测试证明：
  两张面板线程状态表先销毁时，旧的关闭路径会触发 Rust 异常；回归测试修前失败、修后通过，
  另验证了仍存活的润色窗口可以正常关闭。退出崩溃和开始搜索输入失败仍须分别验收。

## 0.5.11 本地完整包与默认交付规则

用户明确要求以后修改验证完成后直接打包、不要直接发布。项目约定已记录于
`design/local-build-and-publication.md`，本次继续构建刚完成修复的 0.5.11，
旧版完整包保留，不自动发布、安装或注册。

- ZIP：`dist/flower-0.5.11-windows-x64.zip`，168,963,362 字节；
  SHA-256 `438281a7add90789b6443102f36fe7bb2a48468bee9961b3dbc39f0c7f6b6dc0`。
- EXE：`dist/flower-0.5.11-windows-x64-setup.exe`，144,448,677 字节；
  SHA-256 `9d4db322aa6d48d6d0ba87b9c135cae201b0a9bcc9b233a73c82456573a21170`。
- 两个 `.sha256` 和安装器 `.manifest.json` 同目录交付。完整 ZIP 共 171 个文件，
  展开 437,319,425 字节，164 项固定资产与 0.5.10 逐字节一致；
  两 EXE 的 `--help` 返回 0，包内 README、Cargo.lock 与冻结源码身份一致。
- 完整扩写/润色规范仍内嵌于 DLL 和设置程序；完整输入索引仅在 DLL、
  后台原始种子仅在设置程序，大小及摘要未变化。三个 PE 共 27 项图标与源 ICO 一致，
  应用 manifest 仅存在于设置程序。
- 安装器数值版本为 `0.5.11.0`，图标、清单、外部摘要和来源 ZIP 摘要核对通过。
  构包过程采用正常产品 profile，复用源码阶段 83 项定向检查及 Clippy 等有效证据，
  未重新执行未变化的全仓功能测试。

以上为未签名本地测试包，未执行安装器，未安装/卸载、注册或发布，
不将隔离 Trace 夹具等同于用户实际应用的系统键盘投递验收。
本次会话证据为 `package-0.5.11-inputs.json`、`package-0.5.11-verification.json`、
`package-0.5.11-resources.json`、`installer-0.5.11-verification.json` 及 `delivery-0.5.11.json`。

## 0.5.11 候选简化与原生按键源码验证

用户要求隐藏候选来源文字、统一 AI 快捷键标题，并修复复制粘贴、
中文 Shift 大写、Caps Lock 和英文符号。合同见
`design/input-commands-case-and-clean-candidates.md`。本节记录 0.5.11 源码阶段，
后续本地构包见上节；未安装/注册，不覆盖已交付 0.5.10 包。

- 普通/联想候选直接显示正文，AI/拼写纠正仅尾带 `√`；内部来源、正文、
  排名与学习身份保留，原生布局及 UIElement GetString 使用同一显示格式。
  设置页标题为 AI帮写、AI润色、AI扩写，已检查实际窗口截图和键盘操作。
- 原实现为观察手势，对修饰键及 pending 下的原生键预测 TRUE，实际又返回 FALSE。
  现通过线程管理器的 ITfKeyTraceEventSink 记录真实按键历史；预测只声明确实消费的键。
  Ctrl+C/V 等宿主命令、英文/Caps 状态的普通键与符号、修饰键释放原生透传，
  精确 Flower 写作快捷键和 Ctrl+Shift+F 保留。
- Trace 订阅使用弱 activation、token、owner 及 RAII Unadvise，不形成 COM 环；
  订阅失败不回退吞键，失焦/上下文代际/重复等检查保持。
  中文 Shift+字母直接输出大写，原拼音先完整还原、不学习，基础模式不切换。
  Caps Lock 读系统 toggle 位覆盖基础模式，关闭后恢复；组词原始提交不切基础模式。
- 定向检查最终 **83 项通过**：57 项引擎/字符映射/显示/补全/拼写/布局集成检查，
  以及 26 项原生 Trace、Shift、修饰手势、快捷键、UIElement、真实窗口和设置检查。
  修饰观察测试按 Trace→Test→仅 TRUE 调实际回调执行；另检查实际订阅/解除和旧 token 失效。
  单独补验纯修饰扩写快捷键的两种释放顺序与夹键取消、在线开关实时启停及焦点恢复。
- Release 原生链接和 Clippy（lib/bins/tests，`-D warnings`）通过；
  测试命令显式用 `--config 'profile.release.panic="unwind"'`，避免既有 cdylib/集成测试
  abort/unwind 同名产物冲突，产品 profile 没有更改。词典与种子摘要均未变化。
- 旧手势夹具已改为先观察物理事件；release helper 的返回值表示动作结果，
  不是原生按键消费。适配中曾出现不安全接口 downcast，已改为显式传已有 SharedActivation，
  相关夹具重验通过。UIElement 夹具取消延迟 builtin 覆盖；长文分页数据改为一个完整长项和
  部分前缀项，满足当前只保留一个完整长候选的合同，不放宽长文/分页/失效断言。

这是源码和隔离原生接口证据：Trace 回调由夹具直接驱动，不等于已验证所有真实系统投递。
未读写用户剪贴板、用户文档/真实配置/凭据，未请求真实模型 API；未安装到用户实际应用复测。
未执行整个仓库全部测试，历史无关失败未以此标为已修复。详细源码身份及日志在本次会话
`input-0.5.11-verification.json` 和 `p11` 验证产物中。

## 0.5.10 本地完整包

用户在扩写源码验收后明确要求“打包0.5.10”。使用标准
`scripts/package.py --ai-assets … --output-dir …` 构建完整 ZIP，再用
`scripts/installer.py --package … --output-dir … --iscc …` 构建 EXE。
沿用既有完整 AI 资产与 Inno Setup 6 压缩设置，未重跑未受影响的全仓功能测试。

- `dist/flower-0.5.10-windows-x64.zip`：168,958,149 字节；
  SHA-256 `76558518784635cffe08da6ac7aa198a50381f9c128acb2bd18edd37c41c3911`。
- `dist/flower-0.5.10-windows-x64-setup.exe`：144,493,178 字节；
  SHA-256 `b99ced025ad5ad0e47326736750358d76b7978c501f2cf7026a1e2f071296f7d`。
- 两个外部 `.sha256` 及安装器 `.manifest.json` 同目录交付。
  ZIP 共 171 个文件，展开 437,316,834 字节；164 项固定资产与 0.5.9
  逐字节一致。随包 README、Cargo.lock 及冻结源码身份核对通过，
  两个 EXE 的 `--help` 返回 0，设置帮助包含 Ctrl+Shift+1/2/3。
- DLL 与设置程序实际内嵌完整扩写和润色规范；完整词典索引仅在 DLL，
  后台原始种子仅在设置程序，摘要与此前版本一致。
  三个 PE 共 27 项图标图像与源 ICO 一致，应用 manifest 仅附于设置程序。
- 安装器数值版本为 `0.5.10.0`，图标、外部摘要、清单及来源 ZIP 的摘要核对通过。
  ZIP/EXE 分别比 0.5.9 增加 5,208 / 47,347 字节，保留全部旧包。
- 包含 AI 扩写及 Ctrl+Shift+3；源码阶段 118 项通过、1 项前台夹具受系统限制的
  边界继续保留，随包说明已明确。未调用真实模型 API 评测效果。

这是未签名本地测试包，未执行安装器、安装/卸载、注册、用户启用或实际应用宿主验收，
未创建 Git 提交/标签或发布到 GitHub。构包证据为本次会话的
`package-0.5.10-inputs.json`、`package-0.5.10-verification.json`、
`package-0.5.10-resources.json`、`installer-0.5.10-verification.json`；
复制后的交付摘要另记于 `delivery-0.5.10.json`。

## 0.5.10 选区 AI 扩写源码验证

用户要求根据主动选区扩写、可选字数、默认 Ctrl+Shift+3。
合同见 `design/ai-expansion.md`，源码版本 0.5.10；本节记录源码阶段，后续本地构包见上节。
已交付的 0.5.9 ZIP/EXE 保留，未将新源码能力归入旧包。

- 独立扩写窗口只接受安全非空单选区及可靠替换绑定，原文只读；
  目标总字数为 100–2000 的完整整数，须大于原文，默认 500，
  原文已有 500 字则默认 800。选择字数不生成，完整预览后明确替换一次。
  空选区、私密范围、只读或绑定失效不转为手动/插入任务。
- 两协议共用内嵌扩写规范，只发送显式材料；允许主题相关一般解释和明确假设示例，
  保留事实、立场、否定、条件和承诺，不虚构真实数据、经历、原因或期限。
  扩写输出上限独立为 2400，旧任务仍为 800；SSE、worker、窗口和 TSF 同步写回均校验。
- Wire version 2 记录可选扩写快捷键；旧设置无冲突时补默认 3，
  旧自定义已占 3 时保留原组合、扩写为未设置。显式禁用回读不自动恢复，
  三项碰撞、完整旧默认迁移及读取不写盘均有覆盖。
- 独立静态审查发现旧单槽 `TF_DEFAULT_SELECTION` 查询不能证明选区唯一。
  已改为从索引 0 查询两槽，严格要求仅一项，捕获和写回复核共用；
  错误/部分返回也释放所有 COM 引用，复审批准。
- Release libtest 实际编译通过；完整索引及后台种子的大小、条数和 SHA-256
  与 0.5.8/0.5.9 一致。定向检查最终 118 项通过：
  写作请求/协议/传输/worker 71、设置 17、窗口状态 15、
  快捷键及修饰手势 6、单选区结果拒绝 1、隐私捕获/观察者 1、
  输出预算及既有写回/默认入口 4、自有扩写控件及设置窗口 3。
  扩写窗口验证常用/自定义字数、原文只读、未自动生成、一次应用、
  96/144/192 DPI 小窗控件可达；已查看其实际截图及第三快捷键设置截图。
- `cargo clippy --locked --offline --release --lib --bins --tests -- -D warnings`、
  `cargo fmt --all -- --check` 和 `git diff --check` 通过。Clippy 发现的数组
  `each_mut` 超出 Rust 1.75 最低版本要求和无效同类型转换已修正；
  最后仅重验受影响的单选区、隐私捕获、写回预算及扩写控件等 8 项，
  其余 110 项源码及执行条件未受影响，继续复用有效结果，未重跑整个仓库。
- 新 TSF 预算测试首次读回只获 512 字，原因是测试辅助读取缓冲区仍为 512；
  将测试缓冲区扩充为覆盖完整输出后，800/801、2400/2401 及不增长拒绝全部通过，
  未修改生产输出或放宽断言。
- 另 1 项显式运行的端到端夹具
  `native_expansion_shortcut_selection_preview_and_safe_replace` 未通过：
  Windows 在自有宿主创建阶段拒绝 `SetForegroundWindow`，
  尚未进入快捷键及替换动作。不绕过前台门禁，不能据此声称端到端通过。
  历史 0.5.9 Ctrl-only 夹具失败未在本轮重跑或改断言。

验证使用隔离 Store、自有 HWND/TSF 文档及固定假结果，未读用户正文、真实设置或凭据，
未请求用户模型 API。协议与安全接线不等于真实供应商扩写质量或实际应用宿主验收。

## 0.5.9 默认 AI 快捷键与编辑式润色

用户要求默认帮写 Ctrl+Shift+1、润色 Ctrl+Shift+2，并改善润色只重复原句或换词。
基线为已发布 v0.5.8 的 `ead8408`。合同见
`design/editorial-polish-and-default-shortcuts.md`，本节记录源码阶段验证，
本地构包记录见下节。未覆盖已发布文件、标签或安装目录。

- 默认使用主键盘 1/2 与精确 Ctrl+Shift。`writing_shortcuts` 序列化增加 version 1，
  无版本/版本 0 的完整旧 Ctrl+Alt / Ctrl+Space 默认对在读取时迁移，
  partial 与其它自定义保留，不自动写盘；新版主动保存旧组合可稳定回读。
  默认、恢复默认、CLI、内嵌帮助及当前开发说明已同步。
- 润色通过 `src/writing/prompts/polish.md` 内嵌编辑规范，结构重组、衔接和
  有依据的适度展开仅作用于 Polish。通顺、正式、简洁仍为原枚举，
  两种 API 协议共用规范；帮写、500/800 字边界和 2048 token 预算保持。
  不增加第二次模型调用或外部技能下载，材料仍仅在用户 JSON 数据区。
- 静态独立审查发现示例将明确“有问题”弱化为“待确认”，已修正为保留
  “仍存在问题”的判断；另一示例也收窄到首次点击困惑与提示。
  修正后复审批准，未将静态审查当作真实供应商的输出质量证明。
- `cargo test --locked --offline --release --lib --no-run` 原生编译成功。
  完整索引构建对照通过，索引、种子和 TSV 摘要仍与 v0.5.8 相同。
  `cargo clippy --locked --offline --release --lib --bins --tests -- -D warnings`、
  `cargo fmt --all -- --check` 和适配 CRLF 的 `git diff --check` 通过。

定向 libtest 使用本 Thread 隔离 Store、临时目录及自有 HWND/TSF 文档，
串行显式运行匹配的 ignored 项，共 41 项：**40 通过、1 项失败**。
通过范围包括全部设置测试、两协议/三风格/简繁的请求与材料隔离、
帮写规则保持、内嵌帮助、新默认生产预测/真实按键/重复不重发/关闭零捕获、
旧纯修饰与 Ctrl+Space 自定义、两个在线设置原生夹具及主设置预览。

失败项为
`native_writing_key_prediction_repeat_and_composition_preserved`：
Ctrl-only 负例的预测返回 TRUE。保留的 v0.5.8 测试程序在同机同样失败，
其 SHA-256 为 `957fc9878a0894ae49eba67bd4f6999755fb6737e34b12f5ce5a407c3eccacd3`。
临时诊断显示回调之前 GetKeyState 已读到 Ctrl+Shift，而非夹具期望的仅 Ctrl，
精确匹配因此返回 Draft；没有 pending Shift/纯修饰手势。
探针和修饰别名试验未解决该夹具差异，均已移除；生产按键读取和原断言未放宽。
不将该项标为通过或宣称所有原生预编辑交叉路径已验收。

最终代码恢复到 40 项通过时及独立审查对应的相同内容身份，
复用这些未受影响结果，不因临时诊断尝试清零有效证据。
源码及检查摘要见本 Thread artifacts 的 `writing-0.5.9-verification.json`。
自有窗口截图位于 `p9/settings-preview-32220/`，根已查看
`settings-category-2.png`，新默认组合、恢复默认和提示均清楚可见。

固定公开评价材料见 `polish-evaluation.md`，属于人工验收判据，不是已实测模型产出。
本轮未读取用户密钥、发送用户正文或调用其付费模型 API；
真实润色质量与实际桌面宿主尚未验收；本地安装包的独立核验见下节。

### 0.5.9 本地构包

用户明确要求构建安装器与 ZIP，不发布 GitHub。标准 `scripts/package.py`
以离线 Cargo、锁定依赖执行 Windows x64 Release 的 DLL/register/settings 构建，
再由标准 `scripts/installer.py` 和现有 Inno Setup 编译器包装。
沿用 0.5.8 的完整固定 AI 资产及 LZMA2/32 MiB 字典/solid 压缩设置。

| 交付目标 | 字节数 | SHA-256 |
| --- | ---: | --- |
| `dist/flower-0.5.9-windows-x64-setup.exe` | 144,445,831 | `4ca4d34c4735b2c386981acfd30a614c6a567d0ad69f587284b39a3cc6a153ff` |
| `dist/flower-0.5.9-windows-x64.zip` | 168,952,941 | `5abe50edaf8a878243fa5a09701eac2828e67f1a9a36a6403d87e201a9e8deb7` |

ZIP 与安装器分别较 0.5.8 增加 4,152 / 6,123 字节。171 个文件的展开载荷
为 437,289,342 字节，164 个固定资产与 0.5.8 逐字节一致。
随包 README 与冻结的 `docs/distribution.md`、Cargo.lock 精确匹配；
源文件摘要与上一节审查及测试版本相同，三个 PE 摘要对应本次 x64 Release。

完整片段检查确认新编辑规范同时进入 DLL 和 settings，设置帮助包含新默认
Ctrl+Shift+1/2；完整输入索引仍仅在 DLL、后台 seed 仍仅在 settings。
两个 EXE 的 `--help` 均退出 0。27 个图标图像与源 ICO 相同，
应用清单仍仅在 settings，三个 PE 及安装器均为 `NotSigned`。
安装器数值版本为 0.5.9.0，其图标、外部摘要、构建清单与来源 ZIP 关联通过。

两制品、各自 `.sha256` 及安装器 `.manifest.json` 共五文件交付到 `dist`，
复制后重新核摘要一致。保留已有 0.5.7/0.5.8 制品。
本轮复用未变源码的 40 通过/1 个旧基线同样失败、Clippy 和静态审查记录，
新增核验仅覆盖发布链接、完整制品和资源，没有把组包成功当作真实模型质量证据。

详细证据位于本 Thread artifacts 的 `package-0.5.9-inputs.json`、
`package-0.5.9-verification.json`、`package-0.5.9-resources.json`、
`installer-0.5.9-verification.json` 及 `delivery-0.5.9.json`。
未发布 GitHub，未运行安装器、注册或改变用户输入法状态；
真实安装/卸载与桌面宿主仍属独立验收。

## 0.5.8 完整离线包体积优化

本轮继续基于 `4525227` 及已保留的首键修复，不恢复此前撤销的实验代码。
合同为 `design/compact-builtin-index.md`，首键与快照边界继承
`design/instant-first-input.md`。完整输入索引采用列式布局、共享读音、
连续/显式 ID 和 BFS 隐式 child；运行期仍直接惰性查询，无全表解压或重建。
设置程序改用完整保留合格记录的后台修复种子，不再携带完整输入索引。

### 数据、功能与实际检查

- 构建逐 entry、bucket、全部树边与终端对照原动态对象。保持 1,754,389 个
  拼音键、2,088,650 条词条，以及文本、规范读音、权重、常用分类和顺序。
  V2 索引 204,842,819 字节，SHA-256 为
  `e6721232fec34ae1ffc0bd8460b58fe3032461fd4bd3bb528a78b38a79698cca`；
  源 TSV 摘要仍为
  `1ee69faf37c8a74705991222101ab584a5ad73bddbe77e14147996c429eb2c0b`。
- 后台种子保留 2,056,201 条记录，原始 UTF-8 为 63,104,557 字节，SHA-256 为
  `d027619cc393cbcade00965e706a80cf0c48f7e24daa5d29435b45ff3ffdb191`。
  正式入口使用原文，由外层 ZIP/Inno 压缩；生产不额外解压或复制整份种子。
  两工厂共用原插入、排序、去重及 top4 算法，构建游标仅复用相邻读音前缀。
- 显式运行 seed/cursor 的 8 项测试均通过，含完整内置修复树对照。
  所有节点、child、terminal 文本/读音/分数及顺序的完整指纹均为
  `e54a1fdde58a82447b5f7bc44919767410ae84ad95f0852100a852def264fc80`。
  分离计时的纯构建为原 Lexicon 工厂 1.666 秒、种子工厂含校验 1.730 秒；
  不将指纹遍历和释放时间混入构建耗时。
- 最终引擎实际命中 53 项：52 通过、1 项完整树对照默认 ignored；
  该 ignored 项已在上述显式 8 项中执行通过。覆盖惰性正反序、实际访问预算、
  overlay/学习隔离、宽 label，以及分组首字节探针的完整区间/非空检查。
  未消费音节的坏 UTF-8 尾字节可延后验证，真正消费时仍拒绝。
  一次早期错误筛选器命中 0 项，仅作为构建结果；随后已实际运行上述 53 项。
- 消费者回归为 97 通过、3 项与下方未修改基线相同的失败、1 项真实模型默认 ignored。
  另显式运行 `ai_inference::real_fixed_model_probe`，实际命中 1 项并通过，
  用已核验的固定本地模型，无下载或在线 API。
  原生首键/AI 后台三项通过；共用 Store 的 timer 夹具曾并行 setup 拒绝访问，
  仅该项串行复测通过，不放宽生产行为或断言。
- `cargo build --locked --offline --release --lib --bin flower-register
  --bin flower-settings --example lexicon_probe --target x86_64-pc-windows-msvc`
  成功；仍有原有导出 `PRIVATE` 的 LNK4104 提示。
  `cargo clippy --offline --release --lib --tests --example lexicon_probe -- -D warnings`、
  `cargo fmt --all -- --check` 及适配 CRLF 的 `git diff --check` 均通过。
  组包/安装器代码未再改变，复用此前 96 通过、1 个符号链接环境跳过的证据。

### 同机交错输入性能

最终发布程序按 BAAB ABBA 顺序各运行四个新进程，固定公开负载，无用户输入。
V1 探针保留自首键修复基线，原二进制版本为 0.5.4，运行期代码和索引对应
0.5.7 的 V1；不伪称它是另行构建的 0.5.7 元数据。系统文件缓存未清除。

| 指标（各进程结果的中位数） | V1 | 最终 V2 |
| --- | ---: | ---: |
| 基础初始化 | 15 μs | 22 μs |
| 首个拼音按键 | 2.863 ms | 2.895 ms |
| 小 overlay | 319 μs | 304.5 μs |
| 暖查询 P50 | 64.05 μs | 68.40 μs |
| 暖查询 P95 | 395.95 μs | 426.45 μs |
| 引擎按键 P95 | 46.1042 ms | 46.28455 ms |
| 引擎按键最大值 | 54.131 ms | 55.20775 ms |
| 拼音键数 / 固定负载最大候选数 | 1,754,389 / 930 | 1,754,389 / 930 |

核心输入时延接近基线：首键约增加 0.032 ms，按键 P95 约增加 0.18 ms。
独立暖查询微基准 P95 增加 30.5 μs，未将其隐藏或声称所有指标零差异。
V2 首次新进程首键曾测得 7.208 ms，其余三次为 2.869–2.905 ms；
原始全部运行保留，未删除该值。该测量不是统计等价证明、物理磁盘冷启动
或真实桌面切换验收。优化前分组重复解码造成约 3% 的按键差异，已局部修正；
不以这些旧结果替代最终数据，也不将波动当作因果加速证据。

### 完整制品与交付

标准 `scripts/package.py`、`scripts/installer.py` 均成功，沿用 LZMA2、
32 MiB 字典及 solid compression。未增加安装解压字典内存。

| 制品 | 0.5.7 字节 | 0.5.8 字节 | 减少 |
| --- | ---: | ---: | ---: |
| ZIP | 282,245,884 | 168,948,789 | 40.14% |
| 安装器 EXE | 213,744,496 | 144,439,708 | 32.42% |
| 171 个文件展开载荷 | 731,045,496 | 437,279,063 | 40.18% |

完整验包通过：外层摘要、包内清单/摘要、171 个文件集合及 164 个非程序/版本说明
资产与旧包逐字节一致；README 与冻结的 `docs/distribution.md`、Cargo.lock
逐字节一致。三个 PE 摘要对应最终 x64 Release 构建，DLL 为 207,585,280、
settings 为 64,407,040、register 为 386,048 字节。完整片段检查确认 DLL
含 V2 输入索引但无 raw seed，settings 含 raw seed 但无完整输入索引。

两个 EXE 的 `--help` 均退出 0，27 个图标图像与源 ICO 相同。
settings 独有 Common Controls / PerMonitorV2 / asInvoker 应用清单，
DLL/register 不携带它；三个 PE 均为 `NotSigned`。
安装器数值版本 0.5.8.0、图标、外部摘要、构建清单及来源 ZIP 关联均通过，
安装器同为 `NotSigned`。

| 交付目标 | SHA-256 |
| --- | --- |
| `dist/flower-0.5.8-windows-x64.zip` | `a95c2a9cd579e2286b354cbef509e39dd31eb3f02a7978462c4ed6ebdad6bf44` |
| `dist/flower-0.5.8-windows-x64-setup.exe` | `e5d7a984d9210515973636e2819dad76b565a7a763262bac1bce9975449fcb0e` |

随两制品交付各自 `.sha256` 和安装器 `.manifest.json`，保留 0.5.7 对照。
复制后重新核对五文件与已验收 artifacts 的摘要一致。
详细证据为 `package-0.5.8-verification.json`、`package-0.5.8-resources.json`、
`installer-0.5.8-verification.json`、`compact-size-comparison.json` 和
`delivery-0.5.8.json`。未运行安装器、注册、切换输入法或改动用户配置；
实际桌面宿主及安装/卸载仍未验收。

### 方案取舍与证据

未采用额外 FOR 位打包：raw 大幅减少，但 deflate 仅再省约 3.32 MiB，
不足以支持增加每次查询解码成本。未采用生产 seed 内层 zlib 解压：
完整结构虽然等价，但增加后台初始化成本；最终改由外层容器压缩原文。
模型、ORT、词库来源审计、许可及完全离线安装均保留，不降低模型精度。

本 Thread artifacts 的 `compact-source-identities.json`、
`compact-performance-final.json` 保存最终源文件和探针摘要及全部原始运行；
`compact-performance.json`、`compact-performance-extended.json` 为局部优化前历史，
不冒充最终性能结果。未注册、切换用户输入法或读取真实用户文档。

## 切换后首次输入延迟修复

本轮源码基线为 `4525227`（Cargo 版本 0.5.4），合同为
`design/instant-first-input.md`。用户随后确认 `dist` 中 0.5.5/0.5.6 是已撤销实验修改
构建的旧包，明确要求清理旧构建、使用当前源码重建。因此本次分发版本标为
0.5.7，以当前保留的代码和首键修复为准，不恢复被撤销修改。

原 Release `lexicon_probe` 在新进程中测得 `cold_load_us=8914070`，
`pinyin_keys=1754389`，首个拼音事件同步进入该初始化；非空 overlay
还会复制基础表并重建简拼/混拼索引。该测量未清除系统文件缓存，
不是物理磁盘冷启动，也不等于用户宿主各阶段的完整耗时。

修复将基础解析/去重/常用分类/索引生成与完整往返校验放到构建期，
运行期建立内嵌只读视图。个人词条及学习只更新触及的 bucket/trie 路径。
离线 AI 安全目录检查及客户端启动使用 activation 持有的后台任务；
owner timer 非阻塞安装完成结果，失败不随每键重试，退出取消/join。

隔离测试只使用固定公开输入、自有 TSF 文档和注入 Store/初始化器，
不注册、安装、切换当前用户输入法或注入全局按键；不请求真实模型 API。

### 已验证的结果

- 完整构建逐项验证 1,754,389 个全拼 key、2,088,650 条词条、全部简拼 bucket
  及 trie 边/终端的顺序与元数据。源 TSV SHA-256 为
  `1ee69faf37c8a74705991222101ab584a5ad73bddbe77e14147996c429eb2c0b`，
  索引为 `729da131c7879c2e32de6aa7a58dd83899e897b91f5d365540c756131f82595b`。
- `cargo test --offline --release --lib engine::`：38 项通过。
  覆盖完整词典权重/常用分类、字库查词可达、动态/只读索引等价、
  overlay/学习隔离、混拼/补全统一预算及候选合同。
  原常用词测试对每个词扫描全表，已改为同条件的一次收集后查询，
  保留完整词条与分类断言，避免测试自身的重复全表扫描。
- 原生过滤 `native_ai_startup` 与
  `native_dormant_lexicon_prediction_and_first_real_input` 命中 3 项并通过。
  生产首字母排队阻塞的初始化器时仍可提交个人词条；覆盖失败不重试、
  timer→`ai_idle`、线程未退出不 join、activation 身份、取消及晚成功清理。
- Release 新进程探针：`cold_load_us=50`、`first_pinyin_key_us=6196`、
  `small_overlay_load_us=751`。初始约 8.9 秒的基础建表成本已移出运行期；
  固定后续键工作负载 P95 约 48 ms，未宣称所有按键或实际宿主均达到同一耗时。
  未清系统文件缓存，未将隔离引擎测量当作完整桌面切换验收。
- 查询性能独立审查曾发现预算前物化整个 bucket/出边，返修为惰性视图后复审通过。
  实际访问计数覆盖 8,192 项候选的 limit 0/1/4、4,096 分支的小预算，
  及 2,050 边的正反序/分组；不是仅断言最终预算数字。
- 消费者集成测试实际运行 93 项：90 项通过、3 项失败。通过范围包含
  `lexicon_quality`、`local_completion`、`pinyin_sentence`、`pinyin_session`、
  `short_spelling`、`single_initial`、`spelling_candidates`、`auto_phrases`、
  `chinese_script`，以及调序/混拼中其余用例。
  失败项为 `adaptive_input` 的
  `builtin_ambiguities_promote_only_one_step_and_keep_raw_domains_separate`
  （“时间/事件”位置断言），以及 `mixed_composition` 的
  `core_mixed_ranks_are_measured_not_assumed_first`（`zhesm` 缺“这什么”）和
  `builtin_cross_word_pairs_commit_full_and_mixed_with_canonical_learning`
  （`jintianxx` 缺“今天学习”）。
  已通过 `git archive HEAD` 在隔离副本还原未修改的 `4525227`，
  使用副本独立 target 复测：同一调序单例失败、混拼 4 项中同样 2 项失败，
  位置及断言一致。未改这些既有行为或放宽测试，不把整套消费者标为全绿。
- Release 默认 `panic=abort` 与集成测试 unwind 构建曾触发同名库产物冲突及链接失败；
  仅在测试命令增加 `--config 'profile.release.panic="unwind"'` 后完成上述运行。
  产品 Cargo profile 保持原样。`cargo fmt --all -- --check`、
  `git diff --check` 和
  `cargo clippy --offline --release --lib --tests --example lexicon_probe -- -D warnings`
  均通过。复审后仅将测试计数器设为 const 初始化、旧仅供测试的 reading helper
  标为 `cfg(test)`，不改变生产查询或上述指标的适用性。

只读索引采用未压缩偏移编码，大小为 280,859,706 字节；以较大的内嵌数据
换取直接查询和共享映射，新包体积见下方重构包记录，不宣称分发包瘦身。
源码、索引及探针摘要保存在本 Thread artifacts 的 `first-input-after.json`。
后续按用户授权重建分发包；用户真实宿主、注册/启用/安装/卸载仍属独立验收。

### 0.5.7 清理与重构包

用户明确要求删除旧构建并以当前代码重建，已清理 `dist` 中 44 个旧分发文件。
清理前对旧 0.5.4 ZIP 完整验包，并将固定九文件 AI 资产单独校验保留；
没有恢复旧实验代码，也没有重新下载或替换模型。旧文件清单和摘要保存在
本 Thread artifacts 的 `rebuild-preparation.json`。

`cargo build --locked --offline --release --lib --bin flower-register --bin flower-settings
--target x86_64-pc-windows-msvc` 及标准 `scripts/package.py`、`scripts/installer.py`
均成功。三个 PE 合计 566,146,048 字节，完整展开载荷为 731,045,496 字节，
因此构建器/安装器的总载荷预算调整为 1 GiB；单文件和压缩 ZIP 仍为 512 MiB，
AI 子载荷仍为 256 MiB，资产白名单、摘要与路径门禁未放宽。

组包/安装器测试实际运行 97 项，96 项通过、1 项因当前环境不能创建符号链接而跳过。
新增小型 ZIP fixture 验证总预算边界：恰等于预算时通过，少一字节时拒绝，
独立于单文件/压缩 ZIP 限额。复用上一节未受影响的输入功能与性能证据，
没有把版本元数据及组包改动当作重跑全仓功能测试的理由。

新 ZIP 的 171 个文件、外层摘要、包内摘要/manifest、词库和 AI 许可均已校验；
随包 README 与冻结的 `docs/distribution.md`、Cargo.lock 逐字节相同，
三个程序与此次 Release 构建摘要相同。两个 EXE 的 `--help` 均退出 0，
27 个图标图像与源 ICO 相同。设置应用清单只存在于 settings，
不进入 TSF DLL/register；安装器数值版本为 0.5.7.0，图标资源存在。
三个基础 PE 和安装器均为 `NotSigned`。

| 交付目标 | 字节数 | SHA-256 |
| --- | ---: | --- |
| `dist/flower-0.5.7-windows-x64-setup.exe` | 213,744,496 | `67f9eb977b26ad4773d492ff3be8a0968c1000cbcb13d78213a0d26913edf331` |
| `dist/flower-0.5.7-windows-x64.zip` | 282,245,884 | `b2aaa166719bbd66b1d183242dcfe73a60ce5d8257a0701a7094f05c252ca29b` |

`dist` 只交付本次版本的 ZIP、EXE、各自 `.sha256` 和安装器来源清单。
详细验包及资源证据位于本 Thread artifacts 的 `package-0.5.7-verification.json`、
`package-0.5.7-resources.json`、`installer-0.5.7-verification.json`。
未运行安装器、未修改注册/用户启用状态，也未覆盖在用 DLL；
这是未签名测试包，不标为已完成真实桌面或安装/卸载验收的正式发行。

## 0.5.4 候选间距、AI 功能页与未上屏本地补全

本轮合同为 `design/candidate-spacing-and-local-completion.md`。
用户确认只做尚未上屏时的整句补全，不做已上屏续写；默认离线，不自动发送日常输入。
没有新增词库数据，也没有修改词库依赖或模型/runtime。

### 行为与实现边界

- 候选文字尾部留白为 6 个逻辑像素，候选之间独立空隙为 12 个逻辑像素，
  按 DPI 缩放；空隙不属于任何候选的点击区域。保留行高、分页、长句换行、
  滚动、齿轮居中和旧绘制帧失效门禁。
- “启用在线 AI 功能”及费用说明从“常规”移到“AI 功能”页。
  总开关仍默认关闭，显式保存后立即生效；没有改变模型、焦点、隐私或写回授权规则。
- 本地补全要求至少三个完整全拼音节，支持连写和显式 `'`，不扩展为混拼/简拼补全。
  输入 `junbujianhuanghe` 时，真实内置词库可召回“君不见黄河之水天上来”，
  显示“· 联想”，选择前不提交整句。短前缀有歧义时可能推荐其他已收录词句。
- 每次刷新最多一条联想，普通最佳和唯一纠正保留；小页容量不足时联想可在后页。
  提交只消费真实已输入 raw，confirmed 只拼一次，整体简繁转换；
  联想不进入普通学习、相邻调序、自动词学习，也不作为在线/离线纠错的普通输入源。
- 查询复用共享音节树，不另建全量补全索引。前缀节点/边预算 512，
  后代节点/边/词条预算 4096；基础/手工表无结果时自动词表复用剩余预算。
  只在预算内已检查集合中择优，不承诺全表最优或任意句子生成。

### 定向验证与独立核查

本轮最终通过 **97 个不同的定向测试**，重复重验不另计：

- 引擎集成 61 项：`ai_candidates` 6、`engine_router` 5、`local_completion` 8、
  `pinyin_sentence` 17、`pinyin_session` 25。
  覆盖真实 builtin 召回、普通首项保留、完整音节门槛、取消/删除/原拼提交、
  confirmed/繁体、纠正与联想隔离、小页翻页、Space/Enter 与不学习。
- 查询预算单测 2 项，覆盖三个短完整音节及耗尽后的预算复用。
  后者是查询级证据；自动词表回退复用预算由静态调用链核对，
  不宣称另有 session 回退集成测试。
- 原生 TSF 1 项：`native_local_completion_commits_only_explicit_selection`，
  在自有文档中走生产按键回调，选择前读回 raw，数字选择后读回完整诗句，
  普通学习/调序事件为空；不向用户文档全局注键。
- 原生界面 33 项：`popup::` 22、`settings_ui::` 过滤命中 11
  （其中主设置 9、在线设置 2），使用注入 Store 与自有 HWND。
  覆盖 96/144/192 DPI 空隙不可命中、绘制帧安全、分类可见性、保存及小窗 Tab。
  短图夹具原固定物理高度在高 DPI 下触发保守清空，改为按 DPI 缩放并断言非空及七项呈现，
  仅重验受影响截图单例；未改生产门禁。
- 初次补全 fixture 排名预期与自身权重不符，按实际排名修正预期，没有为例句硬编码排名。
  原生测试误对 `usize` 调用 `unwrap()` 导致的一次 lib 编译失败已修复并补验；
  此前已通过的 61 项集成证据继续有效。
- `cargo fmt --all -- --check` 与
  `cargo clippy --offline --all-targets -- -D warnings` 均通过。

UI 独立审查批准范围限于最终 `popup.rs`、`settings_ui.rs`：
SHA-256 分别为
`9ed6f1e884582d859b39aab8e29ec1464ed7b8ebd482916718805d52034d95c1`、
`c66de58d7267129888eb76b6b7da8d5b0d37ec81e10667c7de13d685f4d750a8`。
审查核对代码、最终图片及 33 项测试证据，没有另跑 Cargo，不外推为全仓批准。
另有引擎只读事实核查，指出的短音节、边计数、跨表预算及小页合同问题已修正并补核；
它不是正式绑定的引擎审查批准。

最终图片为 UI 执行会话 artifacts 下
`popup-final/own-hwnd-{short,long,long-scroll}-{light,dark}-{96,144,192}.png`、
`popup-final/short-contact-sheet.png` 及
`settings/settings-preview-41912/settings-category-{0,1,2}.png`、
`settings/settings-route-41912/settings-small-tab-focus.png`。
根已亲看短候选明暗三 DPI 拼图、常规及 AI 功能页，确认间距与分组；
旧 `popup/` 短图不作为最终证据。自有 HWND/TSF 不等于所有真实浏览器、桌面或多屏验收。

### 0.5.4 测试包

标准 `scripts/package.py` 与 `scripts/installer.py` 已完成 Windows x64 Release/Inno 构建。
验包通过：171 项 payload、外部摘要、包内摘要/manifest、AI/词库/许可、PE 导出，
随包 README 与冻结的 `docs/distribution.md`、Cargo.lock 及三个 Release PE 逐字节一致。
两 EXE 的 `--help` 均退出 0，非法 `--writing extra` 退出 1，不打开 GUI。
27 个图标匹配源 ICO，settings 应用 manifest 未进入 DLL/register，
安装器数值版本为 0.5.4.0，三个基础 PE 及安装器均为 NotSigned。
基础 Rust PE 未要求存在 FileVersion 资源；版本身份由 manifest 和精确摘要绑定。

| 交付目标 | 字节数 | SHA-256 |
| --- | ---: | --- |
| `dist/flower-0.5.4-windows-x64-setup.exe` | 111,674,190 | `972c633a05749cb04eb11398b397805a06db44d2acaa5e89749a6660b750d020` |
| `dist/flower-0.5.4-windows-x64.zip` | 134,211,369 | `db9e13bfa27d53dfff5afed963e0b70081b261632bbd82f7cc9271dd498e5e1b` |

本 Thread artifacts 的 `package-0.5.4-verification.json` 保存源摘要与验包事实，
`package-0.5.4-resources.json` 保存资源事实，复制交付由 `delivery-0.5.4.json` 记录。
旧 0.5.3、0.5.2、0.5.1、0.5.0、0.4.23 的 ZIP/EXE 摘要保持不变。
组包与安装脚本未改，复用既有脚本测试，不重跑无关全仓套件。

未执行安装/注册/启用/卸载，不覆盖在用 DLL、不强杀用户进程；
未读取真实用户配置、密钥、正文或剪贴板，未调用真实推理 API。
实际宿主输入、目标硬件、多屏、系统快捷键冲突及升级/卸载仍需测试环境验证。
这是未签名测试包，不标为已完成桌面验收或签名正式发行。

## 0.5.3 设置启动资源与在线总开关即时生效

用户明确约2500MB为`flower-settings.exe`，浏览器已勾选在线AI，
希望保存后无需重切Flower即可唤起帮写。权威补充合同为
`design/settings-resources-and-live-online-toggle.md`。

### 变更及证据

- TSF激活先保留无词条的休眠快照与已验证个人overlay；首次真实非命令拼音字母才
  安装完整词表并启动既有离线broker。窗口打开/焦点、OnTest、Tab、数字及在线快捷键
  不触发完整词表初始化，未删除词条或关闭纠错。初次真正中文输入仍有加载成本，
  该进程真正加载后的共享词表仍会缓存，不宣称所有输入进程都固定低内存。
- 内置词表由“解析→先构建索引→标注常用词→重建索引”改为
  “解析→标注→一次性构建最终索引”。候选数据/排名未改。
  休眠路由可处理不依赖词表的中文标点；初始化时替换各context词表，
  保留引号方向等状态，不清掉这些上下文。
- 设置个人词典只在首次进入“词库与学习”时异步读取；常规、AI和快捷键页不预读。
  仍保留加载中禁写、失败不覆盖和取消join；设置提示明确区分总开关即时生效与其他配置重切。
- 快捷键实际使用时读取总开关最新Store，去掉旧activation的enabled双重拒绝；
  仍要求当前有效activation/context/focus，OnTest不读Store。模型目标快照和润色子开关、
  隐私/选区/一次性写回未放宽。

### 资源测量的范围

本Thread自有测试进程、隔离Store、关闭离线模型，采样工作集/私有字节。
旧探针确切运行1项，在完成昂贵词表初始化后因未注册TSF按键接收器参数
`E_INVALIDARG`失败，约48.90秒、峰值工作集4,281,217,024字节。
这仅为激活初始化阶段的资源线索，不是完整注册激活成功，也不是用户设置进程的实测。
首次探针选择器拼错曾运行0项，该结果无效，未纳入性能结论。

修改后相同初始化阶段已不构建词表；探针显式检查新进程中的builtin未初始化、
失败advise回滚，并单列未注册限制。有效探针1 passed，记录内部初始化19ms、
峰值工作集82,337,792字节（约78.5MiB）、采样私有字节58,400,768。
记录在本Thread artifacts的`activation-baseline-0.5.3.json`与
`activation-validated-0.5.3.json`；早期失败/零项记录亦保留，不改写为通过。
此数字不能外推为用户实际桌面首屏速度、浏览器已加载内存或完整生命周期。

### 定向验证

- 即时总开关1项：旧activation保持false、最新Store保存true，生产CtrlAlt回调
  无需新建activation即可创建真实帮写HWND；随后Store关闭为0捕获/0窗口。
- 休眠首键1项：OnTest对Tab/数字/修饰/字母均不初始化；真实中文引号不加载，
  首次字母安装builtin＋隔离overlay，真实NI/Space提交目标用户词条，
  前后双引号方向保持。测试本地词表，不启动真实模型或外发请求。
- 设置UI9项最终通过；初两项仍假设首屏自动读词典，更新为先进入词典分类，
  保留取消/坏文件保护及生产键盘验证后只重验失败两项。
- 词表13项、引擎路由5项、分段句子17项、AI候选6项通过，涵盖真实字表可达、
  常用词/多音字、overlay隔离、混拼预算、候选及学习/提交消费者。
- 另补模型目标不匹配拒绝、润色关闭拒绝、已开面板确认后撤销授权3项，均实际命中通过。
  与初始化探针合计56个不同定向测试通过，未重跑未受影响的0.5.2全部套件。
- 最终`cargo fmt --all -- --check`及
  `cargo clippy --offline --all-targets -- -D warnings`通过。

未读取真实用户配置、密钥、正文或剪贴板，未全局注键、安装注册/启用或覆盖在用DLL。
用户浏览器的硬件按键、前台策略和安装升级仍需测试环境验收；
不得将隔离真实HWND成功冒充用户现场全部问题已证解决。

### 0.5.3 测试包

标准`package.py`完成Windows x64原生Release构建，`installer.py`完成真实Inno编译。
固定九文件AI资产未变，未下载模型/运行库。171载荷及包内/外摘要、许可、词库、
真实PE/导出和安装器源ZIP关联已核验；包内README与冻结的`docs/distribution.md`、
Cargo.lock和三个Release PE逐字节一致。两EXE的help成功、非法写作参数退出1且不启动窗口，
27图标匹配源ICO、settings应用manifest未进入DLL/register；安装器数值版本0.5.3.0。
三个Rust PE仍不要求不存在的FileVersion资源，四PE均NotSigned。
打包脚本未改，复用此前95通过/1符号链接权限跳过的边界证据，未惯性重跑。

| 交付文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `dist/flower-0.5.3-windows-x64-setup.exe` | 111,676,922 | `e8c443b015910880843037cfb575027f2f5e09a1b89d5d79898833ec7b117a1a` |
| `dist/flower-0.5.3-windows-x64.zip` | 134,202,952 | `9a368a840efcdf07e804c057824b54c22f3e3ef846e97ae4c1f16aa75101a89e` |

附两份`.sha256`与安装器manifest；旧0.5.2/0.5.1/0.5.0/0.4.23包保持不变。
本Thread artifacts的`package-0.5.3-verification.json`保存源摘要及验包事实，
另有`package-0.5.3-resources.json`及`delivery-0.5.3.json`。
未运行安装器，仍是未签名测试包，不称正式发行或完整桌面验收。

## 0.5.2 常规总开关、快捷键恢复与候选配额

本轮权威合同为`design/general-online-ai-and-candidate-quotas.md`。
新增在线AI总开关默认关闭，旧配置缺字段同样关闭；只控制在线帮写和润色，
不关闭离线AI纠错。润色仍要求子开关、有效模型及安全选区。
首屏7项无纠正时为1整句＋3词组＋3单字；用户确认纠正仍留首屏第2项，
因此有纠正时为1整句＋1纠正＋2词组＋3单字。类不足仅用真实前缀补齐。
旧缺迁移标记的默认9项在读取时迁7，不重写文件；新保存的自定义9保持。

### 行为与界面验证

- 共享设置15项、模型配置9项、内嵌帮助1项最终通过。旧JSON保留模型及偏好，
  但缺在线总开关不构成授权；保存模型不自动启用。初编译缺测试literal新增字段，
  已补齐；一项旧legacy测试仍期待默认润色授权，按新总开关合同改为拒绝并单例通过。
- 候选引擎7项、AI集成6项、分段句子17项、拼音会话25项，共55个不同测试最终通过。
  增加真实前缀消费、层不足补齐、页大小/高亮身份、同文完整项升级AI来源后仍保留配额、
  confirmed前缀不误判短正文及纠正不学习回归。一项新增前缀测试误用Enter，
  修为克隆会话验证Enter原拼、原会话Space选前缀并保留尾raw/无学习，单例重验通过。
  生产选择语义未为测试改动。
- 设置UI9个不同测试通过：默认常规页、总开关opt-in/opt-out保存和最新模型/润色/发送
  偏好合并、分类无“当前 ·”、按钮仅组合名、实际排队消息录制/取消和小窗Tab可达。
  根亲看初图发现白卡与footer重叠，仅回收卡片/说明矩形，随后4项布局/截图/小窗回归通过；
  最终常规和快捷键截图已亲看，卡片底与footer有24逻辑像素间距。
- popup21个不同测试最终通过：AI状态不占行/高度、不引发几何/绘制和命中帧失效，
  齿轮最右整框垂直居中、不随内部滚动移动，以及clip失败、旧帧和延迟点击。
  旧状态行坐标断言在删除状态行后失效，改为真实viewport边界，仅重验该失败单例。
  根亲看短暗96、长亮144、滚动暗192图，保留长句尾字及齿轮抗锯齿。
- 快捷键/在线门禁22个不同测试最终通过。修复明确失焦、context/代际失效后
  WritingGesture的held/releasing残留；未把同步开窗时序风险或旧DLL当成用户现场已证根因。
  真实生产OnTestDown/Down/OnTestUp/Up在自有TSF无composition文档成功创建帮写HWND，
  检查WRITING_PANELS、is_open、IsWindow及捕获会话恰一次，不以提示计数替代开窗。
  覆盖两种CtrlAlt顺序、generic/left别名、真实keyup位形、缺release失焦后的新组合恢复、
  OnTest纯预测、AltGr/串键/repeat拒绝及最后modifier release透传。
- 总开关关闭时捕获会话0、窗口0；私密/空选区则会有一次只读scope/selection安全检查，
  正文读取路径0、窗口/后续任务0，不能将两种“零捕获”混为零只读会话。
  已开帮写窗口生成前、确认返回后、启动worker前重读授权，撤销后不发请求。
  润色生产open_popup接收同一Store，开窗及worker前复核。
- 独审对引擎、常规设置及在线门禁给出限定批准。门禁补审发现旧测试首次pre-HWND validate
  已撤销授权，不能证明所称post-HWND时序；只修该测试，先证明无新增窗口且保持授权，
  再观察真实新增HWND、生产State归属及job=None后撤销，并断言拒绝和窗口销毁。
  该单例确切命中1 passed后补审闭合，未重跑未受影响22项，也未放宽生产门禁。
  审查静态核验并复用执行证据，不宣称审查者亲跑Cargo。
- 最终`cargo fmt --all -- --check`、
  `cargo clippy --offline --all-targets -- -D warnings`通过，
  `cargo check --offline --lib --bins`通过。严格检查发现的测试初始化风格及unused mut
  由根改为等价构造，无生产行为变化，复用原动态证据。

界面图均来自自有HWND；不等于外部真实宿主、多屏或硬件按键验收。
未使用真实配置/凭据/正文/剪贴板或API，未全局注键、安装、注册、启用或覆盖在用DLL。
用户仍需在测试环境验收系统Ctrl+Space冲突、实际宿主焦点时序和安装/卸载。

### 0.5.2 测试包

标准`package.py`原生Release构建及`installer.py`真实Inno编译完成，固定九文件AI资产
沿用已验证版本，未改模型或运行库。组包脚本未变，复用0.5.0的95通过/1权限跳过
边界套件证据，本轮不重复运行。171载荷、ZIP/包内摘要、许可/词库/AI、真实PE及导出、
安装器与源ZIP关联均核验；README与冻结的`docs/distribution.md`、Cargo.lock及
三个Release PE逐字节一致。两EXE help退出0、非法写作参数退出1且不开窗口。
27图标与源ICO匹配，应用manifest仅在设置EXE；安装器数值版本0.5.2.0，
四个PE均NotSigned。基础Rust PE不要求不存在的FileVersion资源。

| 交付文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `dist/flower-0.5.2-windows-x64-setup.exe` | 111,639,664 | `370c9d259251294906e8fd69c0651a847609c12a493cad51b6200e033f57e082` |
| `dist/flower-0.5.2-windows-x64.zip` | 134,201,615 | `2208ee7ed6605f60b2cf3dff2611f12899b0468da7835676bc3d7f556766c882` |

对应`.sha256`及setup manifest一并交付，旧0.5.1、0.5.0与0.4.23哈希不变。
本Thread artifacts保存`package-0.5.2-verification.json`（含源快照）、
`package-0.5.2-resources.json`及`delivery-0.5.2.json`。
最终常规/快捷键截图在本Thread artifacts的`u52/settings-preview-32596/`。
未运行安装器，未签名测试版不标为完整桌面验收或正式发布。

## 0.5.1 自定义快捷键与七项候选测试包

本轮按`design/custom-shortcuts-and-seven-candidates.md`实施：新默认Ctrl+Alt帮写、
Ctrl+Space润色，设置直接按键录制；新配置润色开启但仅主动安全选区＋快捷键才外发，
明确保存的关闭值保留。候选固定数量分页（新默认7），普通长句仅保留最佳一条，
同时允许唯一纠正句；其后优先真实2–3字前缀词与单字。候选自然宽度/完整换行、
齿轮抗锯齿和设置去标题收紧布局已同步。

### 本轮验证

- 根串行执行共享配置14项、模型配置8项、发送偏好2项、内嵌帮助1项，
  另显式运行ignored的`model_api_isolated_scope_and_merge`1项，全部通过。
  旧精确默认快捷键迁移、新显式自定义旧组合保留、润色false保留和模型切换
  不强关enabled均有回归。最初链接被另一自有测试EXE占用，执行0项；
  对方测试结束后才串行补验，不把链接失败算成测试通过。
- 复用实施范围的有效证据：TSF快捷键13项、引擎/拼音/纠正50项、
  原生popup20项、设置录制/小窗/保存合并11项。四个真实执行者均有独立
  限定审查批准；审查为静态核对并复用测试，不宣称审查者亲跑Cargo。
  过时页大小/布局/模型切换断言按新合同更新后，仅补验受影响单例。
- 最终统一`cargo fmt --all`，`cargo fmt --all -- --check`及
  `cargo clippy --offline --all-targets -- -D warnings`通过。
  独审后只有rustfmt等价格式调整，未清零未受影响的行为证据。
- 根亲看长句/短词、亮暗主题、放大齿轮及输入/快捷键分类截图；
  自有HWND与离屏生产绘制证据不等于真实用户宿主或多屏桌面验收。
- 使用既有固定九文件AI资产，标准`package.py`原生Release构建及
  `installer.py`真实Inno编译通过，未改模型或运行库。打包脚本未改，
  复用0.5.0的96项边界套件结果（95通过、1符号链接权限跳过），本轮未重跑。
- 171个载荷、ZIP/包内摘要、安装器与源ZIP关联、固定AI/许可/词库、
  AMD64 PE及导出由标准验证器核验。包内README与冻结的
  `docs/distribution.md`、Cargo.lock及三个Release PE逐字节一致。
  两EXE的`--help`成功，设置帮助含新快捷键，非法参数退出1且不启动写作。
- 三个PE共27个图标与源ICO匹配，设置应用manifest只存在于设置EXE；
  安装器数值版本0.5.1.0。版本探针首次因Inno字符串尾部填充空格拒绝，
  核对数值字段及生成定义后仅规范化字符串空白，不修改制品或放宽版本值。

| 交付文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `dist/flower-0.5.1-windows-x64-setup.exe` | 111,662,280 | `c49d94050d2e4ad8bf7be1fac418fc529ef0e479b88b7056bdc15381243968e1` |
| `dist/flower-0.5.1-windows-x64.zip` | 134,201,568 | `ed9325f3d80a08ea472f94cfefb5340ba5d8ca89d8255c7879642904cf6a93c9` |

对应`.sha256`及setup manifest一并提供，旧0.5.0与0.4.23制品哈希保持不变。
详细源快照和验包记录在本Thread artifacts的`package-0.5.1-verification.json`、
`package-0.5.1-resources.json`及`delivery-0.5.1.json`。

仍为未签名测试包，未在本机执行安装/注册/启用/卸载，不覆盖在用DLL；
未读真实配置、凭据、用户正文或剪贴板，未调用真实模型API或全局注键。
用户测试环境仍需验收安装升级/卸载、Windows快捷键冲突、实际宿主输入、
选区预览/使用及多DPI。此前用户确认DeepSeek可生成，本轮不将该反馈外推
为所有供应商可用，也不宣称修复GLM Coding Plan的真实服务问题。

## 0.5.0 Windows x64 测试安装包

已按用户要求从当前0.5.0源码构建Release载荷，使用标准`package.py`及`installer.py`
生成完整离线ZIP与Inno Setup EXE，不是把开发EXE直接当安装器。
固定九文件AI资产从已核SHA的旧0.4.23 ZIP精确提取，再按当前可信manifest验证；
未更换模型、运行库或下载新资产。

| 交付文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `dist/flower-0.5.0-windows-x64-setup.exe` | 111,659,560 | `36b8073b35b362e081c5dc29d412dc3d241620486be1f05e2e778003c392ac9e` |
| `dist/flower-0.5.0-windows-x64.zip` | 134,188,869 | `b1edfdc66557fcf255e31be6e194364984761a987e357954ac943b0b39668b02` |

同时提供对应`.sha256`及安装器构建manifest。安装器版本资源为0.5.0.0，
全部PE均未签名，安装器未在本机执行。旧0.4.23制品哈希保持不变。

### 本轮构包证据

- Python打包/安装器边界套件共96项：95项有效通过、1项符号链接权限跳过。
  初次一个用例在260字符临时路径写入失败；缩短本Thread临时目录后仅该单例重验通过，
  没有改动测试断言或绕过边界，不将初次整套描述为全通过。
- 首个产物未含构建期间补充的分发说明，快照一致性检查拒绝交付；
  文档冻结后在新目录重新构包，保留首稿、未覆盖；最终包内README与当前
  `docs/distribution.md`、Cargo.lock、三个Release PE逐字节一致。
- 171个载荷、ZIP/包内哈希、安装器与源ZIP关联、固定AI九文件、完整许可及词库验证通过。
  三个载荷PE均AMD64，设置EXE为GUI子系统，DLL导出由标准打包器验证。
- 两个包内EXE的help退出0，设置程序`--writing extra`退出1且不打开窗口。
  三个PE的27张图标与源ICO一致；设置完整应用manifest只嵌入设置EXE，不附TSF DLL。
- 三个Rust载荷按现有RC未定义FileVersion资源，身份使用包manifest及精确SHA；
  初次探针错误要求它们都有版本资源后已按源码与实际元数据纠正，
  不将其空值伪称0.5.0；安装器数值版本实际为0.5.0.0。
- 本轮只更新测试版说明并构包，功能证据按前述各影响范围复用，不机械重跑所有Rust套件。
  未进行机器安装/注册、用户启用/停用、卸载、真实模型请求、用户正文或密钥访问。
  实际桌面兼容、完整安装卸载、真实服务和多屏体验留给用户测试环境。

本Thread artifacts保存`package-0.5.0-verification.json`、`package-0.5.0-resources.json`
和`delivery-0.5.0.json`。当前包仍为未签名测试版，不标记正式发布或完整桌面验收通过。

## 0.5.0 最新调整：模型设置大窗口、低开销滚动与Coding诊断

用户已确认DeepSeek可以生成；本轮不修改其请求参数、连接或凭据选择。
模型设置默认从620×560物理像素改为约820×900逻辑像素，按目标显示器DPI缩放、
在工作区内居中夹限；小工作区继续滚动，不强制最大化。

- 换行控件与卡片几何缓存；只有尺寸/DPI/高级区变化重建布局，滚动/焦点滚入
  不再创建字体、测量文字或重建布局。批量移动禁旧像素复制与逐子重绘，统一异步刷新。
- 高精度滚轮余量保留；边界位置不变不重复重绘，原生下拉展开时不接管滚轮。
- 3个不同定向测试通过：默认尺寸96/144/192DPI与小工作区；自有窗口连续往返滚动；
  小窗口键盘/焦点/owner及宿主退出。滚动普通/高级区布局、字体、测量新增计数均0，
  顶/底越界额外重绘0；同位置客户区直接RGB与完整重绘一致，普通区另比PrintWindow。
  初次短名称加exact选择器命中0项未计通过，改正确筛选后才取得上述证据。
- 根亲读默认大窗口及高级小窗口PNG，关键选择与保存按钮可见；图仅自有HWND，
  不采集桌面，像素/合成轮滚证据不外推所有真实鼠标、DWM或实际跨屏DPI切换。
- 独审发现生产消息泵每条消息后强制旧焦点可见会抵消手动滚动，已修为仅真实焦点变化、
  键盘导航和必要布局变更时调整。新增真实投递消息的生产模态泵夹具通过：
  顶部编辑框/下拉框保持焦点，滚轮及滚动条后继续timer/paint不反弹，
  Tab/ShiftTab实际切换焦点且滚入；仅测试UI线程设置还原Shift，无全局注入。
  受影响滚动像素及小窗键盘两个夹具重验通过。本轮不同UI测试合计4项，
  不将同步消息像素测试单独当成真实消息循环的交互证明。

GLM的Coding Plan问题与窗口问题分开：官方FAQ明确套餐适用指定工具/环境，
自建应用应使用标准API服务。没有确认Flower可享用套餐额度，手填模型ID不增加权限，
模型目录获取失败也不单独证明生成不可用。HTTP500不足以认定套餐限制或具体参数为根因。
本轮未知Coding错误保留安全HTTP数值及最多9位纯数字业务码，过滤原始message/非数字code；
已知鉴权、额度、超时等分类保持，非Coding入口不变，不伪装工具/切端点/增加自动重试。
根亲跑transport12项、请求/安全文案6项共18项通过，包含DeepSeek合成回归和未发送句柄关闭；
没有读取真实密钥、用户配置、正文或调用推理API。
最终独审批准窗口/滚动与直接安全诊断范围；格式检查、严格全目标Clippy及原生开发构建通过，
保留既有COM导出PRIVATE链接建议警告。初次格式检查因UI新增换行失败，当次未运行后续门禁，
最终格式化后才通过，不把初次链条说成全通过。

官方来源：`https://docs.bigmodel.cn/cn/coding-plan/faq`的套餐应用场景条款，
及`https://docs.bigmodel.cn/cn/coding-plan/overview`的适用工具说明。
后续构建身份使用本Thread artifacts的`flower-0.5.0-model-settings-scroll-development.json`；
无新安装包、安装/启用、覆盖在用DLL或真实Coding账户推理成功证据。

## 0.5.0 最新配置体验：选择模型、保存并使用与可诊断失败

用户实际反馈为“连接已切换，但生成失败”：智谱`/api/v1`显示服务不可用，
DeepSeek根基址显示响应格式无效。未取得当时HTTP状态、协议、模型ID或真实服务回包，
因此下述改进不能冒充已证明用户账户的完整根因或真实推理已经恢复。
权威变更见`design/custom-model-api.md`顶部最新修订。

- 普通界面默认Chat，Responses移至高级设置并保留旧连接协议，不静默迁移。
  模型改为显式获取目录后的下拉选择，不自动选第一个收费模型；服务不支持标准
  目录时可高级手填ID，不能省略真实请求的model参数或从密钥猜测。
- 显式GET基址`/models`不发正文、不生成、不自动保存。30秒总期限、可取消，
  最多256KiB/512个唯一合法ID；TLS、禁重定向/隐式认证/cookie与关闭栅栏不退。
  获取目录无需伪造模型ID；空新密钥仅允许从同ID/基址/协议保存目标读取凭据。
- 主按钮“保存并使用”先处理/核验目标凭据，再合并最新连接并激活，回读scope；
  失败/部分成功准确报告，显示实际当前模型及“未调用验证”。
- 浅底白色卡片、字体层级与强调色主按钮已实现；根亲读普通/高级客户区PNG。
  只用自有窗口、假目录、空密钥框，不采集桌面。小窗口焦点/滚动、原生下拉键盘
  和删除凭据确认后目标复核仍有隔离证据。
- HTTP请求错误和5xx显示安全状态数字，不再把404一律称作格式错误；
  智谱1211为模型不可用，标准/Coding入口可分类业务码，重试仍只原标准入口。
  精确DeepSeek官方Responses配置在读密钥/建任务前拒绝并提示Chat；
  其官方Chat请求添加已文档化的非思考参数，不向任意兼容服务注入扩展。
- 官方已核Coding Plan限制适用工具；Flower不伪装工具或保证套餐额度，
  不自动把`/api/v1`改成标准入口并转发密钥。帮助区分它与标准`/api/paas/v4`。

本轮根亲跑写作非stream **41项通过**（含目录、错误分类、配置、worker、帮助）；
decoder未改，原17项流证据与13项Settings DTO证据按影响范围复用，不重复执行/累计。
界面 **9个不同测试有效**：原8项通过，修复后新增1项并重验原2项受影响用例通过。
独审发现KEY变更清空明确模型的P2，已分离为仅取消旧目录并保留选择/手填模型，
且强制晚成功不覆盖、新假密钥与原模型保存应用回读正确。真实凭据/模型API未参与。
早期后端测试被界面中间态编译阻断，执行数0，不算通过。
后端/配置及界面两个局部最终独审批准；最终格式检查、严格全目标Clippy、
Windows原生开发构建和diff空白检查通过，仅保留既有COM导出PRIVATE链接建议警告。
实际EXE的help退出0，`--writing extra`退出1且无窗口；三个PE均AMD64，设置EXE为GUI子系统。

详细调查位于本Thread artifacts的`model-application-investigation.md`；
本轮开发身份和门禁记录使用`flower-0.5.0-model-selection-development.json`，
不覆盖前轮构建记录。旧安装包和在用DLL未更新，没有新安装器或真实服务质量/费用验收。

## 0.5.0 最新接入：自定义模型 API 双协议

当前权威接入合同为`design/custom-model-api.md`，覆盖以下历史记录中固定智谱、
单一凭据槽及旧帮助正文的相应条款。程序内帮助现内嵌`docs/model-api-setup.txt`。

### 配置与安全

- 设置的AI功能提供“模型 API…”管理入口，帮写与润色参数设置均可进入；
  最多16组连接，每组填写名称、Chat Completions/Responses、HTTPS API基址和模型ID，
  明确设置当前连接。保存不联网，不自动买额度或选择付费目标。
- 密钥不进Settings JSON，仅存当前用户凭据管理器；槽身份绑定连接ID/基址/协议，
  不把旧智谱密钥转发新目标。新目标需重新确认，润色外发关闭后须再次明确启用。
- 每次任务使用同一验证快照完成告知、凭据选择、请求构造与传输；确认或告警后
  当前目标变化则不启动。润色在选区捕获前及启动前核对激活快照与最新授权。
- Responses仅HTTP/SSE文本，不是WebSocket/Anthropic/OAuth/工具协议适配。
  reasoning内容不外显；文本可位于非零output_index，但完成状态和全部正文快照严格一致。

### 有效证据与返修

- 后端/配置合计49项不同测试通过：执行者17项`writing::stream`，根32项
  `writing:: -- --skip writing::stream`。另根Settings DTO 13项通过。
  配置与发送偏好用本Thread隔离Store；真实WinHTTP句柄夹具不调用SendRequest。
- 模型管理/设置原7项定向测试通过，另新增自有管理窗口预览1项、注入删除替身的
  确认后复核1项通过。帮写/确认/润色消费者23项不同定向测试通过；
  一项旧折叠区布局断言曾失败，更新已移除控件的预期后仅该单例重验通过，
  不将首次整条命令描述为全通过。早期共享代码未完的编译阻断不算执行测试。
- 三个局部独立审查最终批准。Responses中间item/part完成事件缺少状态/正文核对
  曾被发现并修复，新增3条确定性回归且首错锁存，最终completed不能洗白incomplete。
  密钥删除确认后核对的新profile曾与实际使用的冻结profile不一致，现已严格核对
  窗口归属、选择、编辑字段和最新保存目标。改选择/地址/关闭/解绑/取消均0次删除，
  未变时恰1次且target匹配；测试不触碰真实凭据。
- 根亲读新管理窗口的连接区与密钥说明区客户区PNG，确认协议、基址、模型ID、
  当前选择和关键说明可见；截图只来自自有HWND，不采集桌面。
- 收尾只做rustfmt及测试断言等价的`slice::from_ref`调整；该删除确认单例重验通过。
  最终格式检查、严格全目标Clippy、原生`cargo build --offline`及diff空白检查通过。
  首次Clippy仅因测试中不必要clone失败，修正后才通过，不把首次链条说成全部通过。
  三个PE均为AMD64，设置EXE为GUI子系统；实际开发EXE的help退出0且含模型API说明，
  `--writing extra`退出1、不打开窗口。保留既有COM导出PRIVATE链接建议警告。

开发构建身份及最终门禁见本Thread artifacts的
`flower-0.5.0-custom-model-api-development.json`。未进行真实服务商连通/权限/生成质量
或费用验证，未访问真实用户凭据/配置/正文；付费并不保证不繁忙或不限流。
没有生成新安装包、安装/注册/启用、替换在用DLL或执行Git提交；旧dist仍不含此功能。

## 0.5.0 最新交互：帮写发送确认“不再提示”

适用 `design/writing-send-confirmation.md`。生成草稿确认框加入默认未选的
“不再提示”，只有勾选后点击发送才保存；取消、Esc、关闭及默认 Enter 均不保存。
设置 → AI 功能的“恢复帮写发送确认”立即恢复提示，已打开的面板在下次生成时重读。
偏好绑定当前供应商与模型，不能沿用到未来不同发送目标。

### 本轮证据

- 执行者的22项不同定向测试通过：5项确认相关显式隔离测试、
  6项设置普通测试及11项帮写普通测试。仅使用注入Store、自有窗口和假任务，
  未读取真实用户设置或凭据、未启动真实推理请求。
- 根亲跑 consent 2项、设置DTO 13项通过；覆盖缺省/坏配置失败关闭、
  跨Store读取、scope变化重新确认、恢复及保留最新其他字段。
- 独立审查批准限定的确认与存储接线范围；另亲跑确认原生夹具及设置键盘路由，
  验证未选/发送选中/取消/Esc/关闭/默认Enter、owner恢复，
  恢复命令不串成主表单保存。重复执行不累计为新增覆盖。
- 主设置保存合并磁盘最新确认偏好，避免旧表单快照覆盖；保存偏好失败仍允许
  本次明确发送，但告知“本次可发送，未记住偏好”，下次仍需确认。
- 根已亲读确认框自有窗口截图；严格全目标Clippy通过。
  格式检查初次仅根新增helper换行与模块排序失败，机械格式修正后检查通过，
  不把初次整条命令描述为全部通过。
- Windows原生 `cargo build --offline` 通过，保留既有LNK4104导出PRIVATE建议警告。
  三个PE均为AMD64，设置EXE为GUI子系统；显式等待进程的CLI检查确认
  `--help`退出0，已移除的`--polish`退出1。首次PowerShell直接调用GUI程序
  未取得退出码，不计作验证通过；改用`Start-Process -Wait`后取得有效证据。
  `git diff --check`通过；未组包、安装、注册/启用或Git提交。

完整设置遍历/恢复按钮真实鼠标点击、故障创建、WM_QUIT、保存失败消息框期间取消
等异常交错没有全部动态注入，异常路径以源码审查补充；不外推真实硬件输入或桌面验收。
本轮免费模型只做公开资料比较，未切换供应商/模型，未验证国内网络、实际免费配额、
真实模型质量或服务成功率。开发构建身份见本Thread artifacts中的
`flower-0.5.0-send-consent-development.json`，旧安装包不包含本轮改动。

## 0.5.0 最新修复：清晰滚动、可靠性与自定义快捷键

适用 `design/writing-reliability-and-shortcuts.md`，覆盖下方旧默认Ctrl+1/2和来源控件约定。
新默认帮写Ctrl+Shift+1、润色Ctrl+Shift+2，可在设置的快捷键分类分别选择；
固定Ctrl+Shift修饰，支持字母、数字、F1–F12，保留Ctrl+Shift+F，冲突拒绝保存。
旧配置缺字段迁入新默认，不注册全系统热键，激活快照在重新切换Flower后生效。

### 绘制与显示

帮写移除来源说明和解除目标绑定按钮，但不移除实际插入授权/一次性消费检查。
父窗口裁剪子控件、批量移动且不复制旧像素、父子统一重绘，不透明清底；
无变化状态不反复重设控件，流式结果追加保留编辑选区和首个可见行。
11项UI测试及1项显式自有窗口夹具通过并经独立审查。
合成连续thumbtrack、滚轮和键盘滚动返回后，稳定客户区RGB与完整重绘逐像素一致；
主代理已亲读修复后正常图与重试设置图。这是隔离绘制证据，不冒称已操作用户桌面。

### 限流处理

公开官方说明明确1302为账号速率限制，1305为模型服务过载；旧版把它们合并，
不能据旧统一提示断定用户实际原因。新代码分别提示账号、模型过载、
周期用量及套餐/密钥类型，未知HTTP429保持安全回退，不输出供应商message。

进程内只允许一个活动在线生成，门禁不覆盖其他宿主进程或同账号其它应用。
帮写连接配置增加默认关闭的会话选项“繁忙时自动等待后重试（最多2次）”。
只有明确开启、已知1302/1305且没有任何正文时才允许重发；最多3次尝试共享90秒，
退避3/8秒加轻微抖动，并尊重Retry-After，等待可取消。有效超预算秒数及超长数字
保守停止，不把解析上限降成0后提前重发；鉴权、额度、未知429、网络超时和部分正文不重试。
不切换服务商、模型或付费服务，每次重发可能计额。

后台经独立审查及返修确认。初次指定五文件24项通过，补充大Retry-After
解析→分类→尝试计数用例后，对受影响retry/Retry-After定向复验通过；
末次仅Runtime参数组织、类型别名和冗余转换清理，行为证据继续有效。
取消/发布同步、流式正文先于同读取内后续错误发布、执行租约释放均单独覆盖。
没有访问真实账号/密钥或推理服务，**没有真实成功率改善的实测数字**。

### 设置与快捷键证据

设置按输入与外观、AI功能、快捷键、词库与学习四个真实分类组织；
保留现有表单/即时保存时机、词库加载错误禁写和清空确认。
自定义键保存/恢复默认/冲突不覆盖文件、在线参数与键位互相保留等有隔离验证。
设置8项主窗口检查和1项在线参数合并检查有效；补修主消息循环焦点可见性后，
仅重验受影响原生键盘用例：480×360自有窗口四分类共192次Tab/Shift+Tab，
焦点控件每次完整进入视口，未发起保存/清空或创建用户数据。
设置范围经独立复审批准，主代理亲读输入、快捷键及词库分类客户区截图。
设置DTO13项、内置帮助1项通过；快捷键/Waiting消费者5项不同定向测试通过，
含中英文、配置快照、旧Ctrl+1/2直通、自定义后旧默认失效、纯预测与重复键/组词保护。
不重跑旧被系统拒绝前台的宿主恢复夹具，不将上述证据外推实际宿主兼容性。
本轮四个实施范围（后台、帮写绘制、快捷键路由、分组设置）均已独立局部批准。
最终格式检查、严格全目标Clippy、Windows原生开发构建及diff空白检查通过，
保留既有COM导出PRIVATE链接建议警告。源码仍为0.5.0开发版，无新安装包，
未自动安装/注册、读取真实密钥、调用实际推理或提交Git。

## 0.5.0 最新交互：独立帮写、设置参数与原文旁润色候选

当前权威契约为 `design/ai-writing-and-inline-polish-0.5.0.md`。
用户已撤销旧双页签和独立润色工作窗口，选择生成/预览不改原文的候选浮层。
下面的上一轮记录保留为历史证据，不代表当前仍有双页签或 `--polish` 窗口。

### 实现与验证

- 帮写仅接受 Draft，润色工作页和参数已移除；卡片、字体、主次按钮、
  连接配置折叠和本地“使用帮助”已实现。11项普通测试与1项显式自有窗口夹具通过；
  260/300/360逻辑宽度、144/192 DPI可达性验证通过，极窄窗口提供必要横滚，
  正常宽度不出现横滚。主代理已亲读正常帮写、帮助与小屏截图。
- 主设置提供“在线 AI 设置”，配置润色风格、字形和外发授权，缺省不启用。
  当前用户受保护密钥仍由明确按钮保存/删除，不读取已保存明文，不自动生成。
  2项隔离Store/真实自有模态窗口测试、9项主设置测试通过，覆盖保存不重置其他字段、
  Enter不执行保存/删除、Esc恢复owner及短窗口焦点自动滚动。
- Ctrl+2仅在明确启用且安全非空选区和绑定均有效后开始；
  新浮层不激活、不接管Enter/Space/数字采纳，原文直到点击“使用”才可能改变。
  新原焦点保持写回路径没有放宽帮写窗口的焦点恢复门禁。
  浮层/TSF合计13项不同定向测试通过，含3项显式自有HWND夹具；
  未启用零捕获、配置快照、源失效/晚结果/单次消费等被分别验证。
- 根新增及受影响的设置DTO11项、内嵌帮助1项、CLI7项通过。
  请求协议、传输和后台任务未改，继续复用上一轮在线基础19项证据，
  不把重跑或同一测试多次计为新增覆盖。
- 帮写/帮助、在线设置、浮层/TSF三个局部均经独立审查批准。
  收尾对帮写仅做rustfmt，对在线设置仅重排cfg(test)模块及初始化语法，
  生产内容一致，已有行为证据继续有效。
- 最终格式检查、严格全目标Clippy、Windows原生开发构建和diff空白检查通过。
  实际开发EXE的 `--help` 仅保留 `--writing`，旧 `--polish` 返回失败且不打开窗口；
  三个PE为AMD64，设置EXE为GUI子系统。仍有既有COM导出PRIVATE链接建议警告。

### 帮助、构建与边界

`docs/glm-4.7-flash-setup.txt`为程序内帮助唯一正文，
`writing::help::SETUP_GUIDE`内嵌后离线可读。步骤包含官网注册、模型标准API密钥
（不是Coding Plan）、在Flower保存、首次合成样例、启用润色以及限流/费用/隐私提示。
主代理核对了官方快速开始的密钥类型区分，没有注册账户或获取真实密钥。

开发程序仍为 `target/debug/flower-settings.exe --writing`。
真实智谱推理质量/时延、真实前台宿主成功写回、多显示器体验及安装升级尚未验证；
旧的前台恢复夹具在当前环境被系统拒绝，未重复无变化失败或绕过限制。
本轮自有窗口/假结果通过不等于已安装输入法的真实Ctrl+2现场已验收。
旧 `dist` 包不变，未组包、安装、注册/启用或Git提交。
新开发身份和证据记录在本Thread artifacts的
`flower-0.5.0-inline-polish-development.json`，不覆盖上一轮记录。

## 0.5.0 在线 BYOK 写作：开发实现与待完成的宿主验收

适用合同 `design/ai-writing-panel-0.5.0.md`，实施顺序见
`docs/plans/ai-writing-0.5.0-implementation.md`，使用说明见
`docs/online-writing.md`。源码版本已改为 0.5.0，不代表发布或整体验收通过。

已实现独立写作模块、固定智谱 GLM-4.7-Flash、当前用户凭据管理器、
有界 SSE/后台任务、原生双页签面板及 Ctrl+1/2 的 TSF 接线。
不新增本地生成权重，既有离线纠错不变；无真实密钥、真实推理或用户文档参与测试。

### 当前有效证据

- 在线基础：合并 **19 项**隔离测试有效。先前 17 项中的未受影响结果继续复用，
  worker 返修后 5 项通过（原 3 项加 2 项新回归），不重复累计测试数。
  覆盖每字节 UTF-8/CRLF、多行 SSE、异常/超限、固定请求、密钥内存格式、
  HTTP 业务错误分类及取消/发布交错；真实 WinHTTP 创建后不发送即关闭，
  验证 HANDLE_CLOSING 生命周期栅栏。在线基础独立审查批准。
- 面板：**8 项**纯状态测试和 **1 项**显式原生自有窗口夹具通过。
  覆盖旧任务恢复、手动撤销绑定不可复活、应用失败/重复消费、
  输入 501 字、编辑结果 801 字、回调重入销毁、焦点导航及高 DPI 滚动可达。
  只捕获自有客户区截图，主代理已亲读；未访问凭据、剪贴板或网络。
  面板局部独立审查批准。
- TSF：租约重入回归、精确主键盘快捷键和三条普通 `native_writing_*`，
  合计 **5 项**通过；直接编辑会话证明严格 scope、捕获上限、源变更拒绝、
  同步写回与一次性资格。另复用未受影响的符号/简繁和 Shift 原生定向证据，
  不将底层写入测试冒充真实面板前台往返。
- 回归：`engine_router` 合并 **5 项**、`keyboard_symbols_settings` **5 项**、
  `flower-settings` 二进制单元测试 **7 项**有效。发现旧 `@` 直通预期与
  0.4.23 已确认符号规则冲突，仅将预期改为处理并补控制字符负例；
  未改引擎实现，原 4 项有效证据保留，失败单例已定向复验通过。
- Windows 原生 `cargo build --offline` 成功。开发输出的三个 PE 均为 AMD64，
  `flower-settings.exe` 为 GUI 子系统；实际 `--help` 包含两个新入口，
  `--writing extra` 返回失败且不打开面板。PE 未提供版本资源，
  0.5.0 来自 Cargo 源码/构建身份，不把空资源版本冒称验证通过。
- 最终 `cargo fmt --all -- --check`、
  `cargo clippy --offline --all-targets -- -D warnings` 和 `git diff --check`
  通过。普通原生链接仍有既有的 COM 导出 PRIVATE 建议警告；
  这不等于严格 Clippy 失败，也不等于已签名发布。

### 明确未通过的集成检查

显式运行
`native_writing_owned_window_foreground_roundtrip_and_cleanup --ignored --test-threads=1`
**失败，未跳过**：系统拒绝测试进程取得前台，报
`system denied foreground for the isolated host`。尚未走到真实面板创建、
嵌套窗口重入、原焦点恢复和成功写回的组合断言，不能用普通测试替代该证据。
夹具只使用自有窗口和隔离 TSF context，无全局注键、AttachThreadInput 或用户宿主。
其中撤销路径模拟 activation 失效并调用生产关闭，不等于完整 Deactivate COM 验收。

后续须在正常允许自有进程取得前台的交互环境中重新运行该夹具并完成独立复核，
再判断宿主集成可否验收。真实在线质量/时延、账号额度/注册条件、
实际应用兼容、发送中的网络取消故障、安装升级与签名也尚未验证。
不得为了“测试通过”放宽焦点/来源/一次性校验，或默认读取用户现存密钥。
最终 TSF 独立审查为 **inconclusive**：租约缺陷已修复、5 项普通测试经独立复验，
未发现新增确定缺陷，但缺少完整前台成功路径的证据，不能视为批准。

### 开发构建而非新安装包

可从 `target/debug/flower-settings.exe --writing` / `--polish` 手动打开开发面板；
独立启动只提供手动输入和复制，不具有宿主写回授权。
旧 `dist` ZIP/安装器保持不变，本轮未组包、安装、注册/启用、
修改真实配置或提交 Git，不能把当前开发 EXE 当作已经发布的完整安装。
开发 PE 身份另记录于本 Thread artifacts 的
`flower-0.5.0-development-build.json`。

## 0.4.23 齿轮、简繁热键、Shift 符号及设置响应

适用合同 `design/keyboard-symbols-and-settings-launch.md`。
候选右侧改为 GDI 矢量齿轮，沿用原点击票据与分页预算；
96/144/192 DPI、明暗主题、中孔/边界及失败 DC 的离屏像素断言通过。
不依赖图标字体，也不改变应用品牌 ICO。

精确 `Ctrl+Shift+F` 由真实首 keydown 翻转一次，OnTest 不变更活状态，
repeat 不再次翻转，Shift 手势取消且英文状态不变。
组词时保留 raw/caret/原 confirmed/学习身份，重新投影并撤销旧 AI/候选票据；
同 activation 跨 context 生效，重新激活按设置页默认载入，不按键写盘。
Shift+= 输出 `+`，Shift 数字原中文标点与新增 ASCII 符号均实际提交；
原 =/- 与小键盘翻页、其余命令组合直通仍保持。
旧测试中把 + 当翻页或断言 ASCII 符号不消费的期待已针对性更新，
保留命令直通、正常翻页、内光标与精确提交断言，不放宽为仅“handled”。

### 新执行与复用

- 6 组集成合并有效 **34 项通过**：中文标点 8、简繁 9、新键盘 5、
  翻页 2、caret 8、Shift 2。caret 的旧 + 翻页别名失败后改为真实符号提交，
  其余导航仍精确验证 caret，受影响单例补验通过。
- 设置程序单测 **7 项通过**，含严格参数、Unicode、后台/GUI 不申请控制台策略。
- 齿轮 3 项、设置 UI 7 项普通 + 2 项显式原生预览/键盘通过；
  原生按键/worker/安全目录/既有 Shift 4 项通过。
- 两个限定范围独立审查批准，另有独立定向复验。
  严格全目标 Clippy 通过；集中 fmt 发现齿轮源格式后仅 rustfmt 修正，
  最终 fmt 与正常仓库换行配置下的 diff 检查通过。
- 词库、模型、压缩及打包资产语义不变，复用此前数据/模型/打包边界证据；
  未重复执行全量词库或模型质量套件，真实组包仍执行全部适用资产校验。

### 设置启动证据

旧 0.4.22 已交付设置 EXE 的 PE 子系统实读为 3（CUI）；
新 release 实读为 2（GUI），GUI 模式不申请控制台。
新 PE 的重定向 `--help`、`unicode U+4E2D`、非法参数的 stderr/退出码、
非法登录模式静默失败均通过；没有执行实际启用或读取用户词典命令。
TSF launcher 同时使用 CREATE_NO_WINDOW，不调用 cmd/shell。

完整安装安全检查由 activation 拥有的单 worker 执行，重复点击合并，
owner 在 AI 关闭时仍 poll，复核 token/foreground/epoch/generation 后才启动。
取消和停用会 join，join 前保持 DLL ObjectRegistration，不 detached。
120ms 人工校验 fixture 的排队调用为 44.3/51.1μs；
80ms 延迟放行 fixture 的停用加 join 为 80.3993ms。
后者明确表明 join 仍可能等待在途 I/O，不是所有阶段无等待的承诺。

GUI 首次 WM_PAINT 先显示窗口/加载提示，再启动初始词典 worker；
加载/错误状态同时禁用控件及 handler 写操作。
原生 fixture 验证首屏在被阻塞读取完成之前已显示，直接写 handler 拒绝、
坏文件原字节保持、销毁取消与晚结果拒绝。自有窗口记录约 46.10/31.60ms，
包括绘制及截图检查，**不是实际用户机器启动时间**。
主代理已亲读自有加载状态截图；没有截取用户桌面或读取真实用户词典。

### 新制品

| dist 文件 | 字节 | SHA256 |
| --- | ---: | --- |
| flower-0.4.23-windows-x64.zip | 133909852 | b653d37afdc3320e9cc4bd26a6d16d1e2e0e3d2af258a36e5c7dba68fc107fd4 |
| flower-0.4.23-windows-x64-setup.exe | 111519457 | 85bcb6962b31e96c9af352bfdf9d1562e76509e0ab8c2ffae326c396d2bac1ef |

标准真实 release ZIP + Inno 编译完成。171 文件，展开 206842363 字节；
包内外摘要、manifest、三 AMD64 PE/导出、固定 AI/审计/转换资产、
三个程序及安装器各 9 张图标、版本 0.4.23 与源 ZIP 关联验证通过。
同目录另交付两份 .sha256 和 setup.manifest.json，旧 0.4.20–0.4.22 不覆盖。
仍为 NotSigned 本地测试候选，保留 NOASSERTION 数据状态与安装字典内存边界。
未自动安装、注册/启用、修改 Run 或真实配置，也未冒称用户实际宿主现场已验收。

## 0.4.22 通用简繁、设置入口与无损存储

用户选择默认简体、可切换通用繁体，不做台湾术语替换。
实现与验收契约见 `design/chinese-output-settings-and-size.md`。
引擎保留原始词条/学习/排名和 AI proof 身份，在候选、分页、预编辑与实际提交
使用一致的上下文投影；跨段“头 + 发”显示“髮”并提交“頭髮”，
“干 + 杯”会改写未提交前缀时显示完整“乾杯”。AI 完整句不重复前缀。
旧配置默认简体，非空组词拒绝改模式，设置保存后重新激活载入。

候选窗右侧独立“设置”按钮扣除真实分页预算，不占候选编号；
延迟回调检查已呈现帧及当前激活，从本 DLL 同目录的受保护安装启动设置，
无 shell/PATH/提权、不提交或学习。UIless、隐藏、旧帧、滚动及尺寸变化拒绝旧点击。
设置页面两列主题/字形标签及下拉框已通过自有窗口原生预览和键盘路由，
截图经主代理亲读，不是用户桌面截图或实际安装后 EXE 体验证明。

### 合并有效验证

- 库测试首轮 139 通过、1 个设置闭合几何断言失败、8 默认忽略；
  受影响设置布局及测试修复后 5 项普通、2 项显式忽略的原生测试通过。
  合并库证据为 140 通过、8 默认忽略，其中 2 项原生 UI 已另行实际执行通过。
- 18 组受影响集成合并 133 通过、2 个显式真模型用例忽略；
  另有新简繁 9 项、AI 候选 4 项通过。未重跑无关模型质量数据集。
- 旧测试适配保留原目的：普通事件按原词身份与投影显示对应；
  已有用户词典 schema 3 不再误断言为 2；真实“什么意思”整词与明确两词
  无整句组合 fixture 分开；同音候选逐页完整比较归一后输出并提交末项；
  五例混拼仍精确断言实际普通排名 1/4/2/4/2，不改生产权重或排名迎合旧数值。
- Python 打包/安装器 95 通过、1 项符号链接权限跳过，后续边界断言定向通过。
  嵌套审计 ZIP、可信转换资产和新依赖完整许可正文经独立审查批准。
  原始词表压缩还原全字节与损坏拒绝单测通过；严格全目标 Clippy、fmt、diff 检查通过。
- 简繁/提交/按钮及压缩代码独审、上下文返修和最终版本复审通过。

### 制品及边界

新 ZIP 为 171 文件，展开 206782421 字节；与旧版对比及性能测量见
`docs/package-size-audit.md`，固定模型/ORT 及词库词对未删减。
ZIP SHA256：`516bf7366fb4c2401dc10d4afc2a1fd865daafed1f6337e830961bc9ce97a36e`。
最终安装器 111480579 字节，
SHA256：`aa0c00be9e9d78735e077c53bfc78d2a1e041fd94f6f8467b4bd024d850410e3`。
默认 8 MiB 字典的初次安装器只留会话证据，不交付。

包内外摘要、单顶层、清单、AMD64 PE/导出、固定 AI、审计包内四原文件、
转换数据及许可校验通过；两个 EXE `--help` 退出码 0；
三个程序与最终安装器 MAINICON 各 9 图与源 ICO 一致。
安装器版本 0.4.22、NotSigned、源 ZIP 摘要关联已核对。
旧 0.4.20 和 0.4.21 归档保持原摘要，不自动覆盖或安装。

仍为本地未签名测试候选；词库新增数据 NOASSERTION 权利状态不变。
未注册/启用、未修改用户配置或登录项、未验证真实宿主输入及安装卸载。
仅安装阶段解压字典估计多 24 MiB，不能称安装总内存或耗时不变。
当前 emoji 仅目录收录，未新增拼音触发候选，文档明确提供 `Win + .` 系统入口。

## 0.4.21 完整词库本地测试构建

源码版本及 Cargo.lock 根版本更新为 0.4.21；Git 词库仍固定为
`flower-dict 0.2.0` 的 `d01e9ac5f6309e05344017ebce4680cf537854a9`，
没有升级其他依赖。打包适配契约见 `design/expanded-dictionary-packaging.md`。
Python 打包/安装器套件运行 90 项，89 通过、1 项因符号链接权限跳过；
之后新增的 2 项安装器集成测试单独通过，合并为 91 通过、1 跳过。
独立审查核对四脚本内容身份并补验 6 项定向测试，通过本轮限定范围。
此前未受影响的词库、引擎和真实 Git 消费证据继续有效，未机械重跑模型质量套件。

标准 `scripts/package.py --ai-assets ... --output-dir ...` 完成真实 MSVC
release 构建和组包，再以 `scripts/installer.py --package ... --iscc ...`
调用真实 Inno Setup 6 编译安装器。固定 AI 九文件来自已核对摘要的旧 ZIP，
提取后再次按仓库可信 manifest 验证，未下载或替换模型/运行库。

| dist 制品 | 字节 | SHA256 |
| --- | ---: | --- |
| flower-0.4.21-windows-x64.zip | 133039882 | 9215aed6ba453d25aa589feabf555a8db1cd6658d0f6e6de1f908704a850b3b2 |
| flower-0.4.21-windows-x64-setup.exe | 113940243 | f52ea174739f0273c18957da9af9bc518c9054be25220c6b36796be2abae3312 |

ZIP 为单顶层 160 个文件，展开 358426693 字节，低于整包 512 MiB 上限；
AI 自有 256 MiB 边界不变。包内外摘要、manifest、三个真实 AMD64 PE、
DLL 必需导出、固定扩充资产与许可正文验证通过。
注册及设置 EXE 的 `--help` 均以退出码 0 返回。
三个程序各 9 张嵌入图像与源码 ICO 匹配；
安装器资源只读映射后的 MAINICON 九图也逐字节匹配。
安装器文件及产品版本为 0.4.21，签名状态为 NotSigned，
构建清单的源 ZIP 摘要关联通过。复制至 dist 时拒绝任何同名覆盖；
旧 0.4.20 ZIP/EXE 摘要保持原值。

同时交付两份外部 `.sha256` 与安装器 `.manifest.json`。
词库真实 `spdx: null`、`NOTICE.md`、`NOASSERTION`、
`local-test-only` 和自动读音未逐词人工核对状态均保留。
本次仅完成本地未签名构建，不代表新增词目公开再分发条件已核定；
未运行安装器、未注册/启用、未验证真实桌面输入或安装卸载。

## 公开词库独立crate的联调记录

公开`data/pinyin`及生成/数据测试脚本已迁到独立词库，当前已接入GitHub上的`flower-dict 0.2.0`，固定提交`d01e9ac5f6309e05344017ebce4680cf537854a9`；83个下载源文件的差异仅有6个文本换行，其余逐字节一致，词表与许可正文完全一致（见`docs/dictionary-crate.md`）。下方0.1.0/crates.io记录是历史验证，不能当作本轮Git来源或扩充数据的验收。
首次迁移在两次逐文件摘要核对与原工作树一致后才移除Flower副本；不读取个人用户词典。
人工usage分类的135个词对也移入独立数据，是否应用该prior仍由消费者决定。
crate 0.1.0无第三方运行依赖、禁止unsafe，提供18张all/16张default表、借用条目迭代、
原始TSV、许可元数据和精确静态asset访问，不引入Windows或Flower候选类型。
原默认拼接顺序及分隔字节保持，4743969字节摘要
`a6b48442a0f9cb83fcadb08948c8504985795981f86061d897b5f2a9f80fec94`，
默认词对并集仍201109。

独立crate源码3项数据/错误回归与README示例1项通过；实际53文件发布归档重建校验通过，
归档4056359字节，SHA为
`35c3d1242dd4b230e7bf6d37a5279cc84fd230fe6c3a323ed4736556a2a771b8`，
其解包副本的3项测试及1项文档示例也通过。完整来源仓库的30项Python数据测试及
3个生成器`--check`合并有效通过。首轮因测试cwd下会话scratch相对路径错误有1项失败，
按实际Flower会话绝对目录补跑通过；未篡改数据或降低断言。
发布白名单排除大原料、provenance/rejected、用户数据、模型和凭据；
jieba频次快照及标准库生成器为保留既有分发验包证据而明确携带。

Flower在旧数据目录已删除时，相关查词、分类、质量、路由与session43项通过，
完整库136通过、8默认忽略，严格Clippy通过。Python分发测试首轮83项中82通过1跳过；
独审发现许可标题占位和异常同名根manifest可被接受，返修采用CC-BY-SA/Unicode完整正文
可信原始字节SHA与统一根manifest身份核对，14项定向回归通过并复审批准。
实际组包又发现unicode-ident合法Unicode3版权年份变体，亲读全文后仅增加该版本精确SHA，
另2项完整收集及截断/改条款拒绝通过，窄范围复审批准。未把标题/文件名视为许可全文。

实际MSVC联调ZIP生成并通过安装器只读包验证：155载荷（原151加独立crate四个许可/归属文件），
manifest记录flower-dictionary0.1.0及并存许可、已携带其MIT/Unicode/CC-BY-SA正文和NOTICE；
数据读取实际直接依赖manifest目录，不猜兄弟路径或回退旧数据树。
联调包仅留会话artifacts，不覆盖此前dist0.4.20交付，旧ZIP和EXE摘要保持。
上述阶段验证的是明确本地path依赖；crates.io上传曾因未配置Cargo令牌而拒绝，
不把dry-run或path联调称为registry已经发布。

维护者随后自行发布0.1.0，Cargo实际从crates.io下载该版本，Flower已移除path并更新锁定来源：
`registry+https://github.com/rust-lang/crates.io-index`，registry校验值为
`2b7e0eed72e32737ed72ddc83d57b69128f141d71d932edd210d4d9e6b9fc634`。
下载包50个非Cargo规范化的源码、数据和许可文件与已审定候选逐字节一致，
没有把发布归档整体摘要与候选归档摘要混淆；打包器实际定位Cargo registry的manifest目录，
不再依赖兄弟checkout。此前未受影响的数据、库和独立审查证据继续有效。
切换registry后补验`cargo check --locked --all-targets`、21代表词的全拼/简拼/混拼普通提交
单例及5项resolver/许可/确定性打包消费者测试均通过。再次实际组包和安装器只读包验证通过，
155载荷的manifest将字典依赖标为registry，所有包内拼音数据与下载的registry资产逐字节一致。
此ZIP仍仅为联调产物，未覆盖已有dist包；本轮未执行新安装或桌面输入操作。

## 0.4.20：网络口语词库、新图标与用户词典操作说明

独立项目人工短语从155扩至803条，新增648条，保持MIT和人工权重100，
不冒称统计词频，也未更换Unihan、CEDICT、jieba或THUOCL上游快照。
全默认表按规范拼音/文字并集审计，200591对增至201109对，净新增518、旧词对丢失0。
官方分类生成器基于新人工表重生成清单和去重：CEDICT补充表内49个词对移至人工层，
其余14张基础、核心和分类表逐字节不变；当前分类合并91409对，相对新baseline补充80667对。
数量、来源、许可、可信SHA与打包测试同步，未放宽原摘要门禁。

独立只读核对逐条审阅新增拼音及操作说明，发现“活人感”“蚌埠住了”两处根候选读音错误，
根修为`huo'ren'gan`和`beng'bu'zhu'le`；“别落东西”已修为`bie'la'dong'xi`。
复核最终表SHA为`0b61378faaecc1a53f71400b402d1f3af3ae65b7be2b5b545b2785290fc8fdae`。
803条均通过实际builtin精确查词与简拼分页选择完整提交；
21个网络、口语、多音代表项在全拼、简拼、混拼下共63次普通完整提交通过，不冒充AI建议。
分类全词对查词、品牌/儿化、混拼组句、单字母和自动词消费者等合并44项定向证据通过。
新增“也是”产生合法的“什么也是”，使`shenmeys`中“什么意思”的普通相对排名2变3，
保留候选与完整提交断言、按数据原因更新测量基线，未改排名算法迎合旧位次。

库首轮135通过、1失败、8默认忽略；失败是原生拼写候选测试在数字2的OnTest预测断言。
不修改生产规则或弱化断言，仅补固定case诊断后，原单例两种输入独立复验通过，
合并136项有效通过证据；首次失败原因未确定，不将它归因为已证环境问题。
Python打包/安装器82项中81通过、1跳过，分类离线`--check`、严格Clippy和格式检查通过。
首次打包单测曾因分类baseline仍锁旧人工表而失败，已通过正式生成器同步并完整复验，
没有仅改期望或关闭摘要验证。

用户词典说明现在明确UTF-8 TSV、真正Tab、拼音/权重、实际EXE路径及PowerShell步骤。
命令行导入导出、同名组保留启停、新组默认停用、GUI已有组启停与切换生效均核对实现；
个人/专业往返隔离单例通过。不带`--domain`导出为manual、auto、已启用专业组的可用快照，
不含内置词、停用专业库、排序和分组状态，不能当完整备份。未对真实用户词典运行示例。

图标使用用户提供的1254×1254透明PNG原字节，项目PNG摘要为
`870826557ca7e3a6ded64b2210bad64cf32ea79ddf3719131ee988ff70fb15e8`；
官方生成器输出16至256的9帧ICO，摘要为
`7b79f06e37654c6d5b19aa756c6a94b43c020cc73b9f75527d71ed76d115c5fc`。
不修改用户原图，不删除Windows图标缓存或重启Explorer。
词库变化可能影响AI的普通来源，本轮未重跑239条纠错质量集，旧版质量比例不作为新版统计。

MSVC/Inno Setup 6.7.3完整组包与验包通过：151载荷、9固定AI文件、13分类表、
803人工词、许可/README/Cargo.lock、PE导出/导入、内外SHA与安装器源ZIP关联一致。
旧0.4.19及更早制品哈希未变；安装器四段0.4.20.0、NotSigned。
以不执行代码的资源映射核对三个PE各9帧、安装器9帧，共36个图像与新ICO逐字节一致；
设置独有visualstyles/PerMonitorV2/asInvoker manifest未泄漏至DLL。
包内真实AiClient及原生WM_TIMER/IPC/模型/数字提交两个显式单例通过，
保留四旧误拼、正确对照、CSC、快打及前缀回包前后继续输入，观察自有broker退出。
首次请求约1930毫秒，后续约22–311毫秒；未调用安装、注册、启用或自启动入口。

未改负载的release `lexicon_probe`实测：冷加载893096微秒、暖lookup P50为65900纳秒、
P95为410600纳秒，空router clone平均117纳秒；含密集长输入的按键P95约22.95毫秒、
最大约55.73毫秒。这是开发机固定负载，不是用户应用端到端时延或跨硬件保证。
真实安装/卸载、微信等用户宿主、目标CPU及Windows桌面图标缓存表现仍未验收。

## 0.4.19：候选稳定刷新与逐段自动词

权威合同见`design/stable-popup-and-auto-phrases.md`。同屏刷新不再先隐藏候选窗，
普通与AI生产发布改用只更新快照的入口，再按当次caret做一次布局。
自有真实HWND连续6轮快照/revision/caret更新的WM_SHOWWINDOW计数均为0；
几何消息分别为0、1、1、1、1、1，每轮仍绘制。AI状态改变不翻转可见性，
相同几何/状态重发没有几何消息；真正隐藏一次，隐藏后更新不擅自复显。
工作区限界、目标DPI预算、绘制裁剪失败拒绝旧命中和状态行无命中回归通过。
popup局部独立审查核对精确文件身份后批准，不代表真实多屏或DWM视觉验收。

新增schema3自动词与有界小索引，旧schema1/2只读迁移、开关及数据保留，
不从旧学习计数创建新词。Store的迁移、roundtrip、原子复合提交、批次拒绝、
4096近期顺序、总记录限制、并发合并、关闭/清空generation、worker drain与重载，
共34个普通测试的合并有效证据通过；独立审查批准该范围并复验4项关键检查。
严格Clippy发现两处测试默认值后赋值，根等价改为结构初始化后通过，不改变生产行为。

真实builtin确认原先没有“新加卷”exact，输入`xinjiajuan`逐次普通选择“新、加、卷”，
前两步不产生新词事件，最终完整提交才记录`xin'jia'juan / 新加卷`。
隔离Store与worker保存后重载，新session全拼`xinjiajuan`、简拼`xjj`、混拼`xinjiaj`
均可作为完整普通候选提交，已有词不重造。5项新增引擎回归还覆盖多字段选择、
规范读音、取消/未完raw/原拼/一次整句不造词、标点不入词、已有显式排名优先及组词中拒换索引。
补充用例最初误假定缩写前缀可作部分候选，以及单字缩写尾部不会触发既有额外字母拼写建议；
核对现有解码/拼写规则后改用完整前缀加末段多音节简拼，不修改生产规则迎合测试。

新增原生单例在真实TSF隔离文档内串生产OnTest/OnKey与编辑提交，8种条件覆盖：
安全scope、私密scope61、未知999、S04/S08、关闭兼容、关闭记忆及属性失败。
成功条件下正文为“新加卷”，当前activation立即再次全拼首项一次提交，
新context简拼可达，worker drain后Store恰有一条规范自动词；
拒绝条件下正文仍正常提交，但内存和持久化都没有自动词。AI关闭不阻断普通记忆。
不读取真实词典或用户文档，不全局注键；该夹具不等价于具体软件的Activate/Advise现场。

完整库测试136通过、8默认忽略；本轮相关引擎/候选/光标/Shift/拼写/路由消费者76通过，
严格Clippy与diff空白检查通过。混拼普通排名的旧断言未排除后来插入的可选拼写建议，
本轮只修为测量普通候选相对排名，保留原排名、读音与完整提交断言，生产排序未改。
根引擎与Windows接线另有独立只读核对，未发现确定缺陷；这不冒充正式review批准。
未改模型、概率规则和239条固定纠错金标，质量统计复用下节0.4.18范围，不宣称0.4.19重跑239推理。

实际MSVC/Inno Setup 6.7.3完整离线组包通过，151载荷、9固定AI文件、
13类词表、许可/README/Cargo.lock/PE/内外SHA及安装器源ZIP关联核对通过；
旧0.4.18与更早交付哈希未变。27个嵌入图像与源ICO相同，
设置独有manifest、安装器四段0.4.19.0和NotSigned状态核对通过。
新包内真实AiClient与原生WM_TIMER/IPC/模型/数字提交两个显式单例通过，
包含旧四种误拼、正确对照、CSC、快打、前缀已返回或仍在途后继续输入；
首次请求约2100毫秒，后续约23–318毫秒，只停止并观察自有broker退出。

本版仍为未签名测试版。真实微信、目标CPU、实际安装/卸载、真实多显示器视觉仍待验证，
不把隔离窗口消息计数或模型probe当成这些现场已通过。

## 0.4.18：组合拼写、单字母词频与微信普通学习兼容

用户确认浏览器/记事本普通选词可前移，微信同raw连续选普通候选完全不动，
并再次确认保持每次只前移一位。权威合同见
`design/composed-spelling-and-learning-compatibility.md`，机制调研见
`input-ranking-research.md`。

普通学习现在与AI复用已有S04/S08自定义窗口兼容检查和兼容设置，
独立于AI总开关；当前activation开关复制后释放借用再调用COM，
原焦点/token/epoch/revision/context generation/claim、敏感与异常拒绝保持。
真实自定义HWND＋生产TSF context的28场景覆盖S04/S08、关闭兼容、AI关闭仍可普通学习、
非首位普通完整候选、下一同raw相邻一步、跨context、worker drain与隔离Store重载；
明确敏感、未知类型、属性失败及焦点失效均保持拒绝。
独立限定审查批准两个平台文件，并独立复验身份/preflight、Shift与学习worker。
执行者曾一次在Shift手势断言失败，具体原因未定，未归因为已证环境问题；
审查者与根后续独立复验均通过，生产Shift规则未改、断言未弱化。

根完整库测试134通过、8项默认忽略，格式与严格Clippy通过。
引擎定向common_ranking7、pinyin_sentence17、single_initial6、short_spelling4、
composed_spelling2及共享key预算单测通过；未为文档或提交阶段机械重跑无关持久化全套。
合法短两词覆盖检查的一处返修已加入`ni + hao`、无整词`nihao`的回归，
避免正确输入出现“你和哦”组合提议。预算前置最多189次查询，修复查询共用4096上限。

`jintainzaoshang`、`jintianzaosahng`均通过真实builtin键入、标识“✓ 拼写”、
显式选择、完整提交“今天早上”及无学习/个人排序事件验证。
旧219条金标不变，新增20条中的16条误拼正例全部可完整提交目标；
全部239条中167条正例命中132、漏报35（79.0%），原219条目标命中保持116/151。
43条正确控制和29条拒绝控制均没有AI改写，分别有1和8条包含可选词典备选，
正确控制仍有11条实际来源与金标不匹配；1条非金标AI建议、3条词表不支持记录未隐去。
完整JSON/CSV及逐项候选见`correction-test-set.md`和独立纠错测试ZIP。

这些是开发机i7-10700、隔离窗口、固定离线模型的证据，
不等于用户微信进程、目标i5-12490F、真实安装/卸载或所有软件均已通过。
默认词频仍受来源数据与读音级频率限制，没有为品牌或例句编造权重。

实际MSVC/Inno Setup 6.7.3构建与完整验包通过：151载荷、9固定AI、13类词表、
许可/README/Cargo.lock/PE导出/内外SHA/安装器源ZIP关联均核对，
旧0.4.17及更早摘要保持。27个图标图像、设置程序独有manifest、安装器0.4.18.0通过，
签名状态NotSigned。包内真实AiClient及WM_TIMER/IPC/模型/数字提交单例通过，
首次请求1994.07ms，后续固定请求约26–316ms；自有broker停止并观察退出。

| 交付物 | 字节 | SHA256 |
| --- | ---: | --- |
| flower-0.4.18-windows-x64.zip | 71,745,359 | `f9b6e550f99ca1936582c55a7f123995c417fd110573aca32daa46c511d521dd` |
| flower-0.4.18-windows-x64-setup.exe | 65,205,227 | `078975cb5556dfdf034be04cfeabf2a80c6a8b6e74a44a398fa652c3c20cebba` |

## 0.4.17：短词拼写与额外音节建议，固定广测试集

权威契约为 `design/broad-pinyin-correction.md`。新增建议显示“✓ 拼写”，与真实模型的
“✓ AI”分开；不降低模型概率门槛，不改普通首项或已提交正文。
`xuexo` 与 `xueerunishuixingzhou` 都通过真实builtin候选、显式选择和完整提交验证，
另在隔离原生TSF文档中逐键输入、数字选择并读回“学习”和“学如逆水行舟”。
原生夹具未启用学习存储，不将其单独称为持久化无写入验收；
引擎直接断言无学习事件/个人前移，另覆盖确认前缀、退格恢复、再次选择及取消。

固定219条数据不因失败改金标：151条单编辑正例、40条正确控制、28条歧义/拒绝控制。
最终正例116条可完整提交目标（76.8%），35条漏报；
来源为普通完整候选6、词典拼写106、真实AI4。逐项数据、CSV和失败记录见
`correction-test-set.md` 及独立纠错测试ZIP。候选只消费部分raw不算成功。
40条正确控制没有AI改写和额外拼写提议，其中11条有原解码与金标不同的问题；
28条拒绝控制没有AI改写，其中2条有可选词典备选。
正例中另记录1条非金标AI建议、3条模型词表不支持错误，均保留原始响应而不隐去。

全目标普通测试在旧词频测试处停下后，按既有有界16384优先策略修正两条过时断言，
保留显式最大自定义权重优先；从停止处补完其余集成套件，全部通过。
严格Clippy和格式检查通过；搜索模块8项集成及预算/边界单测通过限定独审。
实际模型旧四类错误、正确句、他/她及旧CSC对照显式运行通过。
一次仅按最小跨度排序曾造成旧多字正例退化，已改为词库/局部跨度两路交替取样，
仍共用前4项、32调用/3秒与16384搜索状态预算，并重验原失败和完整219条。

以上为开发机i7-10700、固定离线资产和隔离文档证据，
不代表用户i5-12490F、新包安装/卸载或微信等真实宿主已经验收。
不能保证任意单字、多处误输、词库外词及合法歧义输入都唯一还原。

MSVC与Inno Setup 6.7.3实际构建完成，151项载荷、9项固定AI资产、13类词表、
内外SHA256、源ZIP关联、README与锁文件、三个PE/导出及许可核对通过。
图标27个嵌入图像匹配源ICO，设置程序独有manifest，安装器四段版本0.4.17.0，
签名状态NotSigned。旧0.4.16及更早归档摘要保持不变。
包内真实AiClient单例与原生WM_TIMER/IPC/模型/数字选择提交单例均通过，
覆盖旧四类误输、正确句及前缀在途/已完成后继续输入；自有broker已停止并观察退出。
首次请求2167.14ms，后续固定请求约25.76–357.07ms，不外推其他机器的冷启动时间。

| 交付物 | 字节 | SHA256 |
| --- | ---: | --- |
| flower-0.4.17-windows-x64.zip | 71,736,017 | `955e2b1963f9ba6e4c8051f210a67421532ad075b9fadfe66560de543266ce44` |
| flower-0.4.17-windows-x64-setup.exe | 65,196,062 | `01fe808200934859fb4ab75f76908d9cdfd892c8b5623011ac256c05cc83ae4a` |

## 0.4.16：按目标CPU日志修复拼音漏报，并移除输入框版本文字

用户提供0.4.15修订3报告后，确认helper、固定模型与ORT摘要匹配，且替换/交换/多字
正例返回None，漏字和旧CSC有效。随后同机对照取得实际门禁数值：
目标i5-12490F上，xuan/xain/xiaan都已生成“现在在哪里上班”，原字概率分别为
0.719006、0.571809、0.586833，均通过原0.90不确定度门禁；
目标masked概率均为0.909324，低于旧0.95，替换margin为14.350193。
执行机i7-10700对应masked概率0.968941，解释了旧本机通过和目标机漏报的差异。
这不是资产缺失、三秒超时或宿主显示问题的证据，也不证明具体量化内核或硬件故障。
此前取消source门禁的隔离候选在同机对照仍失败，已否决，没有合入。

### 实现与范围

权威合同为 `design/cpu-robust-spelling-evidence.md`。
保留原CSC0.98/4、原字局部概率<0.90、单次拼音编辑、局部跨度及前后缀证明、
等长margin4、32次/3秒预算、焦点/版本票据、范围隐私与AI不学习。
目标最弱改字概率>=0.95仍需局部增益>=1.0；
仅[0.90,0.95)窄区间可在取得完整局部masked证据且增益>=2.0后救回。
低于0.90、空证据、非有限值或非法概率拒绝；不能用一个高置信字遮住另一低置信改字。
不改模型/runtime/词库、不按“选→现”或CPU名称硬编码，不取消source门禁。

候选状态绘制改回原AI状态标签，移除Flower版本前缀，S编号和交互语义保持。
版本核对留在设置及独立诊断，不让诊断版本常驻输入框。
默认离线AI与用户已选择的S04/S08兼容设置不变，已保存的关闭选择继续保留。
本轮仍基于用户HEAD `fb769c502a8d62f0f78fc6ed08f86880cfd77bca` 的工作区，
未执行Git暂存/提交/回退，也未安装、注册、启用、改Run、关闭用户软件或读取个人正文/词典。

### 实际验证

- 数值回归实际覆盖目标机0.909324、gain不足/足够、0.90/0.95边界、
  多改字最弱证据、空/NaN/Infinity/超出概率范围拒绝。
- 真实固定模型单例显式命中1项通过：四类误输非None金标，原正确“选”句与正确现句、
  旧CSC/难例保持；新增“请选择需要的选项”“我们选择在这里见面”
  “这个选项已经保存”及他/她正确控制无误改。
  执行者曾因固定资产路径定位失败未推理，根补正确绝对路径后取得上述有效结果，
  不把未运行记录算通过。
- 定向消费者ai_candidates4、ai_spelling普通3、ai_typo5及状态文字1通过；
  另2个默认ignored不计通过，其中正式真实模型单例已另行显式执行。
  严格Clippy、格式及diff检查通过，匹配最终源码身份的独立审查批准。
- 包内生产AiClient单例1通过，实际9固定请求，首次2193.75ms，其余24.78–240.94ms；
  四误输/正确句和旧CSC断言有效，自有broker退出已观察。
- 包内真实WM_TIMER→只读会话→生产IPC/模型→候选注入→数字2提交单例1通过33.18秒。
  覆盖快打、前缀完成后继续、前缀在途继续；纠正显式选择后完整提交且不学习。
  “我们选杂”前缀仍可Failed，完整正确句随后恢复NoSuggestion，不称所有前缀成功。

该联合证据的数值边界测试及执行机真模型通过，不等于新包已在目标i5完整运行；
目标机新包的最终masked局部增益与实际微信体验仍须用户复测。
现有未受影响的单字、混拼、范围、注册、词库及Python组包/安装器证据继续复用，
不因补丁号或文档更新重跑所有套件；未变引擎不重新测词库性能。

### 完整离线制品

真实MSVC与Inno Setup 6.7.3构建，安装器数值版本0.4.16.0、NotSigned。
151 payload、9个固定AI文件、13表嵌入及许可、README与分发说明逐字节一致、
Cargo.lock、内外摘要、源ZIP关联、帮助/Unicode/非法启动参数和无ORT静态导入均核验。
三个PE共27图标匹配，settings-only manifest保持；旧0.4.15及更早制品摘要不变。

| 文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `flower-0.4.16-windows-x64.zip` | 71,705,186 | `4ff7a396c8a2f42a23d25293eccc984b4b8b87da8d3cc6f7bc16c7d5951663cf` |
| `flower-0.4.16-windows-x64-setup.exe` | 65,180,727 | `82314fdcbb6efa91ff7038d7db8848c920de8305e4dcb2d28b95c4780a823666` |

仍是供目标机验证的未签名测试包，不标成已经完成真实微信/登录/安装卸载验收的正式发布。
升级按正常停用、保存工作、退出旧宿主、卸载/安装流程，不覆盖已加载DLL。

## 0.4.15：单字母候选与默认AI范围兼容

用户要求只输入一个首字母也有相关汉字，并再次报告AI未生效。
当前HEAD为用户在执行间提交的 `ff40cc5cef4d7193e38297767fd4c7a3f3397acc`；
本轮增量保留在工作区，代理未执行Git暂存、提交或回退。
合同见 `design/single-initial-candidates.md` 和
`design/default-ai-scope-compatibility.md`，用户步骤见
`default-ai-compatibility-testing.md`。

### 现场证据与授权取舍

截图确认 `xuanzaizainalishangban` 的首项“选在在哪里上班”，状态“无纠正建议”；
微信返回S04未声明。只读注册、记事本模块路径与历史ZIP摘要对照确认：
注册指向0.4.13，打开的记事本却加载0.4.12目录DLL，旧目录helper已不存在。
不把磁盘摘要当成已加载映像内存身份，不据此断言全部故障的唯一原因。
未读取个人正文、标题或词典，未自动关闭用户应用、安装、注册、启用、改Run或已有ACL。

用户在获知自定义敏感框可能不声明范围的局限后，明确选择默认兼容微信等应用、
默认开启纠错。新配置默认true、旧JSON缺字段true、显式false保留；
新兼容开关不重新打开原来明确关闭的AI。UI包含可关闭选项及风险说明。
新增通行仅针对S04/S08，保留真实focus/view同进程线程及祖先关系、可编辑style检查，
原生Edit/RichEdit仍检查密码掩码，自定义窗口不发送消息或查询文字。
发送与发布各在合法只读cookie重查，不缓存通过结果；普通学习范围不扩权。
明确密码/PIN/私密、不支持类型、损坏接口和其他错误不获新增custom通行权。
这不是“能识别所有密码框”的保证。

候选AI状态前显示当前DLL编译版本 `Flower 0.4.15`，不以设置程序标题或注册表替代。
模型/阈值/拼音证明不变，AI继续只追加建议并显式选择提交，不改原首项或已上屏正文。

### 单字候选与自动回归

首字母索引收录规范单音节单字，仅raw长度1时作为顶层候选读取；
原单音节exact优先，文字去重，保留完整reading及真实consumed=1。
不将单字简拼边加入长输入词图，不增加旧beam或搜索预算。
默认 `l` 首页实际为“了、来、里、两、老、路、另、连、类”。
5项集成覆盖规范提交/学习、多音去重、完整音节优先、继续输入/退格/Esc、
overlay/学习快照隔离。旧40项相关集成通过（ai_typo4、common7、mixed4、caret8、
sentence17；另1项真实模型基线默认忽略）。
旧词图候选计数断言已显式纳入新增的独立单字候选，不以扩大beam掩盖失败。

安全门禁执行者定向10项通过，其中新2项使用真实TSF只读cookie及自有非Edit HWND，
覆盖S04/Empty开关、敏感/不支持/损坏响应、password/readonly/disabled、
无效view、COM回调中样式变化，以及发送后范围/焦点/设置变化拒发布、不学习。
跨进程/跨线程HWND和style查询API失败未单独制造，相关拒绝分支由复用代码及独审静态核对，
不冒称这些故障注入实际执行。
正确绑定终态的独立静态安全/功能审查批准，根随后仅格式化及局部UI说明高度收束。

根集中库130通过、8忽略，settings程序5通过，新单字集成5通过；
明确覆盖新设置默认/旧配置/关闭持久化、版本文字与旧引擎/TSF/AI消费者。
严格Clippy、格式及diff检查通过。真实自有设置窗预览1项显式执行通过：
两项默认勾选、取消兼容不关闭AI、表单读回正确；实际查看自有窗口图像。
预览发现说明区域超卡片4像素后，仅改高度并补边界断言，
定向卡片和预览再次各1项通过，重新构建最终包；不重跑无关全库。
草稿包未交付，最终包与源身份另外核对。

### 正式性能、包内真实模型与原生组合

同release固定负载与保留的0.4.14探针交错三轮，0.4.15首次词库初始化
915427–934334us，按键p95为23.00–23.73ms，空router clone均值69–84ns；
0.4.14对应902948–968422us、22.47–22.74ms。按键p95三轮中位数
22.6034→23.2688ms；key数量仍118251。没有全词库逐键扫描或无界搜索，
但不把这组本机开发负载称为零开销、用户宿主端到端时延或跨机器性能保证。

最终包内生产AiClient显式单例通过：9个固定请求，首次约2147ms，其余约26–265ms，
xuan/xain/xin/xiaan正例均断言非None金标，正确句无建议，旧CSC有效。
最终包内真实WM_TIMER、只读会话、生产IPC/模型、候选注入与数字2完整提交单例通过，
覆盖快打、前缀完成后继续、前缀在途继续；AI不学习，正确句最终NoSuggestion。
“我们选杂”前缀仍可Failed，完整正确句随后恢复NoSuggestion，
不将所有前缀描述为成功或None。测试只停止并wait自己持有的broker。
custom S04门禁测试与真实模型组合分别证明对应环节，不冒充真实微信端到端验收。

### 完整离线测试制品

真实MSVC和Inno Setup 6.7.3构建，安装器数值版本0.4.15.0、NotSigned。
151 payload、九个固定AI文件、13表嵌入、完整许可、README与分发文档字节、
Cargo.lock、内外摘要及源ZIP关联、帮助/Unicode/非法启动参数、无ORT静态导入均核验。
三个PE共27张图标匹配，应用manifest仅在settings；旧0.4.14及此前归档摘要未变。

| 文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `flower-0.4.15-windows-x64.zip` | 71,706,026 | `c8bcb8008f895e3cfc264edd8b0017328ad1d28d01ce2c013a4239bbbea2284e` |
| `flower-0.4.15-windows-x64-setup.exe` | 65,183,243 | `b543736882f1e20697e2291fbadcb63fbb575fc6d18af78d18e3b53194794b1b` |

仍未实际安装、登录自启动或在升级后微信/记事本现场输入，不标成已完成桌面验收的发布；
须由用户保存工作并正常退出旧宿主、按旧版卸载流程升级，再确认候选状态中的新DLL版本。
现有Python组包/安装器81通过1跳过的未受影响证据继续复用，未重复执行未改脚本套件。
项目MSRV 1.75仍没有真实1.75工具链证据。

## 0.4.14：静默登录自启动、UIElement与通用混拼

继续既有未提交工作区，HEAD仍为
`7ae1e3cae17298e03efff97f30d880ec69ef8ae2`，未执行Git暂存或提交。
用户确认微信/WPS均为64位、记事本正常；微信无拼音/文字，WPS切换列表没有Flower。
本轮未运行安装器、注册/启用命令或真实Run写入，未读用户正文/词典、全局注入按键、
关闭用户应用或改已有ACL。权威合同见 `design/startup-uiless-and-mixed-composition.md`，
实机复测入口见 `startup-and-mixed-testing.md`。

### 已实现范围与边界

- 完成页“启动 Flower”下面增加默认不勾选的“开机自启动”，两项独立以原用户执行。
  登录时静默启用后退出，不开设置、不改默认输入法、不加载模型；含登录参数的非法组合
  也静默失败。HKCU Run只接受缺失或精确本安装命令，未知类型/内容拒覆盖、拒删。
  提升卸载不能冒充原用户清理HKCU，各启用用户须先从开始菜单关闭自启动再停用；
  未关闭可能留下失效引用。纯存储测试不证明真实登录、安装或跨账户卸载。
- Activate与ActivateEx共用初始化并保存flags，完整候选UIElement Begin/Update/End。
  仅公开当前引擎页为一个页面；宿主拒显时所有自绘候选/AI状态行及旧鼠标帧均不可见，
  隐藏HWND仍供原AI定时器。COM重入、旧元素、失焦、提交/取消及停用清理有隔离回归。
  0.4.14 当时仅登记 UIELEMENTENABLED；0.5.15 的现代界面注册条件见
  [Windows 系统搜索中的普通输入](../design/startup-uiless-and-mixed-composition.md#windows-系统搜索中的普通输入)。
  新能力作为独立第四资源纳入完整性、冲突、安装/逆序回滚和孤立安装器检测，
  补能力失败不删除已有keyboard-only安装的资源。
- 混拼保留原legacy beam8/edge4，另用独立有界supplemental lane，
  共享一次查询与16384状态预算；原完整零缩写候选原序保留，不加整句特例或单字简拼。
  跨词全拼/混拼完整提交、规范读音、真实raw消耗和学习身份已核验。
  默认词库测得名次：`zheshism→这是什么`第5、`zhesm→这什么`第1、
  `shenmeys→什么意思`第2、`womensr→我们输入`第3、`weixinxx→微信消息`第4；
  可达不等于任意意图首项，允许翻页。

### 自动验证与独审

集中执行库和受影响消费者：库127通过、8忽略；settings5、ai_candidates4、
ai_typo4通过1忽略、category3、common_ranking7、mixed4、caret8、sentence17、
session22、registration26，合计227通过、9忽略、0失败。
settings覆盖严格参数与纯Run存储，registration覆盖四资源事务及写后失败保留旧资源。
安装器/组包Python套件81通过、1跳过；跳过与ignored不计通过。

自启动限定独审通过。混拼首审发现同分规则写成缩写数优先，修为合同规定的
score降序、词段数、缩写数、text、reading后，新绑定独审通过；
根仅将合成测试的两处vec改等价数组，精确单例实际命中1项通过。
UIElement完整独审发现仅测试消费的生产死代码门禁问题，保留flags存储、
限定测试包装及等价Settings初始化后，UIElement定向5项通过，新绑定增量独审通过。
严格 `cargo clippy --locked --all-targets -- -D warnings`、格式检查和diff检查通过。

真实固定模型单例显式执行并通过：xuan/xain/xin/xiaan均得到非None目标
“现在在哪里上班”，正确句对照无误改，旧CSC仍有效。
包内生产AiClient实际发送9个固定请求并通过，冷请求约2087ms，其余约24–245ms。
真实WM_TIMER→只读会话→生产IPC/模型→候选注入→数字2完整提交的隔离原生组合通过：
覆盖快打、前缀完成后继续、前缀在途继续；建议不学习，正确句最终无建议。
首轮原生组合因旧xain首候选“喜爱嗯在在哪里上班”断言失败，
与独立builtin及模型记录核对后仅更新为本轮实际“喜爱内在在哪里上班”，
未改生产或放宽非None/提交断言，仅重验受影响原生单例通过。
“我们选杂”前缀仍可能Failed，后续完整正确句恢复NoSuggestion，
不能把全部前缀请求称为成功或None。测试仅停止并回收自有broker。

同一release固定 `lexicon_probe` 与保留的0.4.13基线交错三轮：
0.4.14首次词库初始化934488–1034169us，按键p95为23.34–25.95ms；
0.4.13对应882414–991086us、23.23–23.74ms。
按键p95三轮中位数23.2626→23.4175ms，空router clone新均值67–79ns。
这是本机固定负载，不是磁盘冷启动、宿主端到端时延或跨机器性能保证。
没有改变release优化策略、模型、runtime、源词库权重或转为联网安装。

### 完整离线测试制品

真实MSVC与Inno Setup 6.7.3构建，安装器数值版本0.4.14.0，仍为NotSigned。
151个payload、九个固定AI文件、13表嵌入及完整许可、README与分发文档逐字节一致、
Cargo.lock、内外摘要、源ZIP关联、帮助/Unicode/非法参数、无ORT静态导入全部核验。
三个PE共27张图标匹配，visualstyles/PerMonitorV2/asInvoker仅在settings程序；
旧0.4.13及此前受保护归档哈希未变。未运行有效自启动启用/关闭命令。

| 文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `flower-0.4.14-windows-x64.zip` | 71,701,028 | `3de70e6ef3659b9b8aa8bf77cb7821d0ef1e7b3c4c99eda9e4d1c0a2df9333e7` |
| `flower-0.4.14-windows-x64-setup.exe` | 65,183,677 | `d1ee180d997bf59f5447ca82efab8fd8b1748d570bb44837121140eb1fbf5a3a` |

实际微信/WPS输入、Win+Space列表、真实登录自启动、安装/卸载及另一账户提升仍未验收；
协议及隔离组合通过不证明这些现场已修好。本版是供用户复测的未签名测试包，
不标为已完成桌面验收的正式发布。项目MSRV 1.75仍未由真实1.75工具链验证。

## 0.4.13：拼音内部光标、COM身份和默认分类词库

以既有0.4.12未提交工作区继续实施；Git HEAD仍为用户0.4.11提交
`7ae1e3cae17298e03efff97f30d880ec69ef8ae2`，未进行Git写操作。
用户指出微信与VSCode切换Flower后按键无反应；未自动运行安装器、改注册、
全局注入按键、关闭用户应用或读取真实用户正文/词典。
权威行为见 `design/caret-hosts-and-category-lexicons.md`，
复测操作见 `caret-and-categories-testing.md`。

### 光标和宿主边界

新增raw内部光标；Left在当前页首项时进入拼音，Right先到末尾再移动候选，
支持插入、Backspace、Delete、分隔符、confirmed恢复及UTF-16位置。
纯光标不重新解码/学习；内部编辑暂停AI，末尾恢复；OnTest继续纯预测。
begin/replace在同一TSF写cookie中设置折叠选择，校验UTF-16边界和实际移动量。
8项新caret、22项旧session、17项sentence通过；候选popup23及router5亦通过。
初次新caret测试将11字母长度误写10，修正精确期望后通过，没有放宽保持光标契约。

context key改为查询规范IUnknown身份，查询失败拒绝，不使用零值或原接口地址兜底。
同一COM对象的不同接口地址不再被视为不同文档，保留焦点、epoch、generation和强引用。
扩充可写ITextStoreACP宿主，新增4项native_host_boundary：
规范身份/preflight、生产按键及提交、锁/选择拒绝、真实内部光标与UTF-16边界，
执行者与独审均实际命中4项通过，旧ACP scope和Shift路径亦通过。
不能保证宿主部分写入后拒绝选择时回滚，也不将隔离回归称为微信/VSCode现场通过。
UIless/ActivateEx完整协商未实现，未仅注册能力GUID冒称支持。

### 分类词库与默认可达

THUOCL固定提交 `a30ce79d895d01ab5132a5c74c29703ff7efb4cc` 的11类词表，
结合固定CEDICT精确词级读音及严格单音字组合，生成13张默认表。
有多个已知读音的字不使用首选读音猜词；坏DF不修数字，合法DF=0保留。
独立CEDICT补充放开旧jieba交集/专名默认过滤，儿化只使用来源明确的末尾r。
THU的MIT、CEDICT的CC BY-SA、Unicode及其他许可分别保留。

13表全局91,458个唯一词对，相对旧默认净增80,722个；儿化627对，其中335对原默认未收录。
分类生成8项Python及离线 `--check` 通过，独审独立复算并批准匹配版本。
原base/core/proper/人工日常表字节不变；新的微信规范词对纳入有界日常分类，
来源权重未改，不把人工prior或DF映射冒称新统计词频。

实际引擎验证全部91,458词对的默认exact lookup，
品牌全拼/简拼/混拼“法拉利、麦当劳、微信”及5组儿化完整提交，3项集成全部通过。
分类词对可达不代表每项简拼首屏；较多同音候选仍允许翻页。

### 集中证据与性能

COM身份改变影响多个消费者，且默认词库增加，因此本轮集中运行一次库与受影响集成：
库119通过、8忽略；adaptive2、ai_candidates4、ai_ipc3、ai_typo4通过1忽略、
category3、common_ranking7、sentence17、session22、spelling_candidates6通过。
首次库执行因未设置隔离scratch的学习fixture失败；
补齐环境后的集中执行已包含该fixture通过，不将环境失败说成产品修复。
未将ignored计为通过。

扩词后另实际执行真模型 `ai_spelling`，3项通过，包含四种误输及正确句对照：
xuan仍纠为现在、xain仍纠为现在、xin由旧CSC纠正、xiaan首项变为“下岸在在哪里上班”
仍纠为“现在在哪里上班”；正确“我们选在哪里见面”“他们选在这里上班”无建议。
旧模型资产与阈值没有变化，不能把旧词库模型结果直接外推为此次新数据证据。

同一固定release `lexicon_probe`：冷加载913445us，118251个拼音key，
暖lookup p50=66400ns/p95=408900ns，空router clone均值109ns，
固定按键负载p95=23470500ns/max=30555800ns。词库快照继续共享。
这些是本机开发负载，不是用户宿主端到端时延或跨机器保证。

### 独审、分发与包内组合

caret引擎、分类流水线、COM/ACP及公共接线均由独立审查核对实际内容身份并批准。
分类分发初审发现重算清单后的空表/零统计及非法音节可被接受；
返修绑定代码可信manifest和已核验base音节（另有来源明确r/sei），11项受影响检查通过。
旧审查续跑绑定过期不作为最终批准，另以新审查绑定最终返修版本并独立11项通过。
未受影响的前轮Python结果复用：76项执行、75通过、1项因环境不能建符号链接跳过。
全目标严格Clippy、fmt和差异检查通过；后续仅更新ignored测试中因扩词变化的xiaan首项基线，
生产代码未因此改变。

完整MSVC ZIP、Inno安装器构建及只读核验通过，五文件以拒绝覆盖方式复制到 `dist/`，
逐文件源/目标摘要一致。未运行安装器。

| 文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `flower-0.4.13-windows-x64.zip` | 71,659,705 | `cfdefbcbf1c7cec77de288d103c1c722b1632df25b9f3000db0221eed56b3d2c` |
| `flower-0.4.13-windows-x64-setup.exe` | 65,154,907 | `7116e9fc94e2e784d35d4b9dfe29388a248f6afef4489b0da64eee7fe5f67276` |

151个payload、固定9个AI文件、分类13表及许可原路径、内外摘要、
README逐字节快照、Cargo.lock、源ZIP关联与全部分类表内嵌均核验。
TSF DLL仍无ORT静态导入；help/Unicode/非法参数检查通过。
三PE共27张图标匹配，v6/PerMonitorV2/asInvoker仅在settings；
安装器固定数值版本为0.4.13.0，签名NotSigned。显示字符串为带空格的0.4.13，
最初字符串比较失败后改为核对四段固定版本，未重建或替换制品。
旧0.4.12/0.4.11/0.4.10/0.4.9/0.4.6归档摘要不变。

真实包内AiClient测试命中1项，内部9请求均符合预期：
冷xuan修复2114.03ms，热xain221.01ms、xin25.18ms、xiaan188.37ms，
正确句与旧空metadata CSC兼容；首次计时含首次资产/词库/索引/模型加载，
broker已预绑定，不含桌面去抖或绑定前启动。自有broker已停止并wait，退出码1来自主动结束。

另实际命中真实WM_TIMER→只读scope→实际raw/reading→包内模型→发布→TSF数字2提交测试，
15组快打/停顿/在途重叠场景，1项通过、29.86s，126项过滤而非全部通过。
公开中途前缀“我们选杂”一次请求未观察到响应，状态为Failed；
继续输入后的完整正确句正常无建议，未将该前缀故障伪称模型None或每请求成功。
完整误输句均正确建议并提交，正确句不改；客户端shutdown/join和自有broker停止已观察。
这些组合仍不替代真实宿主激活、安装卸载、多屏或实际Rust1.75工具链验收。

## 0.4.12：单次拼音误输、普通学习发布与有界默认排序

基线为用户提交的 `7ae1e3cae17298e03efff97f30d880ec69ef8ae2`（0.4.11）。
用户要求xuan误输也可纠正为“现在在哪里上班”，普通第二候选下次应前移，
并改善默认常用词次序。未读取真实用户词典/正文、未注入全局键、未安装注册。

### 用户实机反馈复核：复测已恢复，原失败根因未定

最新实机报告（诊断修订2）中，helper、DLL、模型和ORT摘要均匹配已交付0.4.12。
四类误输均返回“现在在哪里上班”，两个正确句无建议，旧CSC正常，七项全部符合预期：
替换1516.73ms、交换206.11ms、多字186.27ms、漏字28.67ms；首条包含冷加载。
报告中自有broker退出已观察到，`loaded_modules` 仍为空，不能据此确认记事本加载映像身份。
随后询问用户实际输入的当前状态，用户明确答复“现在已能纠正”。
因此当前实际输入恢复已有用户反馈支持；此前故障的具体原因仍未确认。
诊断未修改设置/模型/生产代码，不能将时序相关性描述成诊断自动修好了输入法。
保留原0.4.12安装器与ZIP，无需为这次恢复修改阈值或发布无依据的代码修复。

用户首次返回的诊断报告在读取注册DLL路径后报“drive为空”，请求列表为空。
根在Windows PowerShell 5.1用同类 `\\?\C:\Program Files\Flower\versions\…` 路径
复现：脚本的 `Split-Path` 不能直接处理该表示。诊断修订2仅将本地verbatim盘符路径
转换为PowerShell可用表示，保留原注册路径和canonical IPC身份；后台纠错尚未因此验收。
在PowerShell 5.1验证了报告中的C盘路径转换、普通/扩展路径的自动helper定位、
显式helper及摘要一致性，UNC/设备等其他形式不被盲目剥前缀；
再以扩展路径运行真实包内后台，七请求全部符合预期，自有broker退出已观察到。

交付后用户提供记事本截图：xuan替换、xain交换、xiaan多字均显示“无纠正建议”，
只有xin漏字走旧CSC成功；用户明确确认已安装0.4.12，并完全退出、重开记事本。
因此下方隔离测试通过不代表这三类已在用户宿主可用，不能将反馈归因旧DLL。

本次补测从真实builtin EngineRouter构造请求，经已交付helper和AiClient运行9个请求：
四类误输均命中、正确句无建议、旧CSC兼容，首条xuan包含冷加载约1462.51ms，
后续xain约203.07ms、xin约22.88ms、xiaan约187.34ms。另补显式ignored原生组合测试，
覆盖真实按键、WM_TIMER、安全只读cookie、实际请求、真实客户端/模型、发布及数字2提交读回。
快打和前缀完成后继续输入共12场景通过；前缀请求仍在途时继续输入的3场景亦通过，
完整句为新id且未被旧前缀None结果覆盖。仍未复现用户记事本的失败。

未据此调整模型阈值或宣称已修复，也未替换原0.4.12制品。
新增 `scripts/diagnose-ai-pinyin.ps1` 固定句诊断，将在用户机器读取Flower模块/程序摘要，
通过同一后台管道区分后台无建议、超时与宿主链路差异；
操作与报告边界见 `ai-pinyin-diagnosis.md`。后续修复以该实机证据为依据。

### 复现与通用修复

builtin的wenti首项“问题”、第二“文体”（wen'ti、consumed=5）。
数字、选择API、方向加Enter/空格能产生正确事件，安全owner下生产提交和Store重载通过；
不能将未复现通用事件错误说成所有真实宿主均正常。原生控件的学习仍用旧严格scope，
与已能工作的AI兼容不同，是本轮修复的实际发布门禁。

普通学习现接受与AI相同的文本类型，并在四类声明缺失/失败下复用已授权的原生组合检查；
明确密码/PIN/私密/其他异常、显式关闭及失效票据仍拒绝。完整普通候选每次只前移一位，
不同raw仍独立，AI候选不学习。19场景原生测试覆盖builtin数字、方向Enter/Space、
mouse revision动作提交、同/跨context、worker drain和隔离Store重载；
取消、关闭、失焦、无效cookie编辑失败与敏感反例通过。
mouse证据从动作分发开始，不称真实像素点击。adaptive_input两项亦通过。

13个固定全拼基线本来首项正常，但人工日常bool层使邮件436压过研究35029，
睡觉1730压过世纪21100。改为规范词对的有界排名分数max(raw,16384)，保留原频率，
不修改TSV或伪称新增统计数据。初测4096丢失shenmeys→什么意思，调16384后恢复，
且研究/世纪仍先于低频日常竞争项。lexicon十项、common_ranking七项通过。
134规范pair完整性验证通过；旧名单中未对应完整词条的“您好/喝水”不被当作已有pair。
多音词“重点chong'dian”的合法次义共享文字频率问题未伪造数据解决。

### 拼音生成、模型和结构证明

旧链实测xuan→“选在在哪里上班”、xain→“喜爱嗯在在哪里上班”，CSC均None。
新增后台规范拼音trie与单次Damerau编辑词图，普通输入路径不搜索；
共享16384状态、每终点/成本4词条、beam8、最多8候选。跨词条交换额外形式不重置预算，
耗尽只保留完整且距离复验通过的候选；无元音拟声音节仅在本修复路径排除。
六项集成、三项预算/边界测试和release金标单例通过。
release索引构建约66.66ms，五个搜索约3–8ms；这是生成器时间，不是完整AI延时。

保持旧CSC0.98/4和等长2字/25%限制。新拼音路径另组合raw距离证明、原局部不确定度、
masked改字概率/差值和局部语言分数提升，不凭全句流畅度放行。
四类实际builtin＋模型正例如下：

| 类型 | raw | 原首项 | 输出 |
| --- | --- | --- | --- |
| 替换 | `xuanzaizainalishangban` | 选在在哪里上班 | 现在在哪里上班 |
| 交换 | `xainzaizainalishangban` | 喜爱嗯在在哪里上班 | 现在在哪里上班 |
| 漏字 | `xinzaizainalishangban` | 新在在哪里上班 | 现在在哪里上班（旧CSC优先） |
| 多字 | `xiaanzaizainalishangban` | 下按在在哪里上班 | 现在在哪里上班 |

替换例原字自概率0.702528、目标masked概率0.968941、margin14.827553、
局部分数提升9.832519，7次前向、约209ms热阶段；交换约240ms、多字约212ms。
正确“我们选在哪里见面”“他们选在这里上班”及原正确拼音均保持不变。
模型/推理测试include-ignored实际十项通过，未将未运行ignored项计为通过。
尾shangbn/bann和hoa虽生成可达目标，本轮实际模型未展示建议，分类复测文档明确列为边界。

Request/Response新增默认空metadata兼容旧CSC帧；源reading和raw只在scope门禁后发送，
client/server/引擎发布均验证证明，公共音节的其他汉字不得连带修改。
纯测试覆盖不同长度、无关字修改、两编辑、stale、confirmed reading和AI无学习。
新增真实WM_TIMER/只读cookie测试捕获实际builtin raw/source/reading，
fake有效proof发布第二AI、数字2真实提交并读回TSF；无关哪→那proof被拒，
两例均无学习及排行。该测试是接线证据，不冒充真实模型。

### 集中检查与审查

共享协议/引擎消费者范围较广，本轮集中运行一次库及受影响集成：
库113通过、7忽略；adaptive2、common7、ai_candidates4、ai_typo4、
ai_ipc原2（新增metadata边界后3项）、ai_inference6、ai_builtin1、spelling6通过。
随后仅补新native单例和实际ignored模型路径，不重跑未受影响全套。
严格Clippy初因测试模块不在文件尾失败，机械移动模块后全目标Clippy、fmt和差异检查通过，
模型代码未改，不将机械排序当作需要重复模型测量的理由。
生成器、模型/协议/引擎和学习/默认排序三项独审均批准实际版本。

### 正式制品与包内生产管道

MSVC release、ZIP及Inno构建完成，五个交付文件已复制到 `dist/`，
逐文件核对源与目标SHA-256一致；未运行安装器。

| 文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `flower-0.4.12-windows-x64.zip` | 68,400,115 | `c4fed1dd7e75af75c0360a47e66eba70cf877fe183143307b22a5834de2477fb` |
| `flower-0.4.12-windows-x64-setup.exe` | 64,136,674 | `4aac1c566d3930cedcee8c23b1d9a55652dfb535ecca633b22ab50437b55d539` |

129个payload、固定9个AI文件的大小/摘要、内外摘要、安装器关联源ZIP、
README逐字节快照、Cargo.lock和词库内嵌均通过核验。help、Unicode和非法参数检查通过，
TSF DLL没有ORT静态导入。三个PE共27张图标匹配源文件；仅settings带
v6/PerMonitorV2/asInvoker manifest，安装器版本资源为0.4.12.0，签名状态NotSigned。
既有0.4.11/0.4.10/0.4.9/0.4.6归档摘要保持不变。

真实包内helper与生产AiClient的隔离测试命中1项并通过，内部依次验证四个请求：

| 请求 | 结果 | 时间 |
| --- | --- | ---: |
| 空metadata旧CSC：“请问现在那里上班” | “请问现在哪里上班” | 1240.89ms |
| `xuanzaizainalishangban` / “选在在哪里上班” | “现在在哪里上班”，附精确reading证明 | 197.00ms |
| 正确“我们选在哪里见面” | 无建议 | 39.16ms |
| 正确“今天心情很好” | 无建议 | 27.26ms |

首项包含首次请求的资产核验、索引和模型冷加载；broker已预绑定，
不包含绑定前进程启动及桌面输入去抖。其他三项为后续热请求，不是实际宿主显示耗时。
client shutdown/join、自有broker kill/wait均完成；观察到的退出码1来自测试主动停止，
不作为服务自然退出成功的证据。本项证明真实模型和包内生产管道，
不代替安装目录门禁及用户桌面宿主端到端验收。

分类人工复测见 `pinyin-and-ranking-testing.md`；实际用户宿主、安装卸载、
多屏、MSRV1.75及签名发行仍需另验，不把隔离测试合称桌面端到端已通过。

## 0.4.11：原生文本框AI兼容、逐字保留纠错与长候选显示

用户确认0.4.10已在Edge产生AI建议，新版记事本和Explorer重命名仍受限，截图为S03。
用户进一步明确长句问题是中文候选省略，并选择“兼容普通原生编辑框”，接受系统
非密码检查不能补出应用缺失的私密声明。基线为用户提交的
`e1c5c376fa738b7c2bd79a6997dee340dc5d52a5`，本轮未操作真实用户文档或安装注册。

### 固定模型质量比较

先固定24条等长汉字错句及人工金标，再运行24次正确对照（其中21条不同句子）。
对每句同一批真实logits比较四种策略，结果如下；部分纠正指所有编辑符合金标、
但仍有错误保留，不能计为整句成功：

| 策略 | 完整金标 | 部分纠正 | 无建议 | 错误编辑 | 正确句误改 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 原整句否决，0.98/4 | 6 | 0 | 18 | 0 | 0 |
| 逐字保留，0.98/4（采用） | 7 | 2 | 15 | 0 | 0 |
| 整句否决，0.95/3 | 7 | 0 | 17 | 0 | 2 |
| 逐字保留，0.95/3 | 8 | 1 | 15 | 0 | 2 |

“他取得了优异成积”中的“积→绩”置信度0.996057、margin8.9346；
原策略被低置信“他→她”（0.807964）连带否决。新策略保留“他”，得到完整金标。
降低阈值会将正确句“他正在认真学习”“他提出了宝贵意见”的“他”误改为“她”，因此不采用。
模型未预测或置信度不足的错字仍可能漏报，不把这些小集合数字作为通用准确率。

更新后的生产Corrector实际命中并通过3项显式ignored测试：
固定质量集、严格“成积→成绩”与正确句不改、10条真实builtin拼音→首候选→AI建议链。
确认生产结果7条完整、2条部分、15条无建议、0错误编辑及0正确句误改。
`zhunishengrikuaile`真实首项“住你生日快乐”现在得到“祝你生日快乐”，
AI建议可插入、正确金标句保持原文。复测语句及步骤见 `ai-correction-testing.md`。
独审批准匹配的生产及测试内容；根另运行5项推理纯测试通过，1项独立真模型探针未重复运行，
不把该ignored项计为通过。新增合成回归覆盖低置信或非单汉字预测不否决另一处高置信修正。

### 候选显示与兼容边界

长页按当前PaintFont/GDI字宽逐Unicode标量换行，窗口高度受工作区限制，
超高内容内部滚动，候选身份/页范围/提交正文不变；短页保持紧凑。
首轮10项绘制/原生窗口证据与23项候选模型测试通过，根检查自有离屏高亮预览，
确认长尾汉字和AI标记完整。测试不截图桌面或读用户文档。
独审发现新增GDI裁剪失败和绘制失败后命中未联动的问题，已要求定向返修；
最终返修证据另列，初版不能当作最终批准。

原生兼容只用于AI且只接受Property/Value/Undeclared/Empty四类读取问题，
要求同进程同线程焦点、TSF view关联、受支持Edit/RichEdit类、可编辑非密码样式及
原生密码字符查询。明确私密/PIN/密码和其他异常仍拒绝，学习仍0/57/58；
文件名3仅加入AI白名单。旧原生11项及新增自有Edit/RichEdit/TSF view正反例通过。
首轮SendMessageTimeout的同线程50ms保证不成立，跨线程超时夹具不能当生产证明；
已改定契约为原生类过程只读查询、绕开应用子类拦截，不声称任意宿主代码可被硬实时抢占。

### 最终返修与审查

原生兼容最终改用GetClassLongPtrW(GCLP_WNDPROC)与CallWindowProcW，
自有Edit和RICHEDIT50W子类夹具验证普通消息确实可被子类伪报，
生产只读类过程查询绕过子类（计数为0），但真实密码掩码仍拒绝；
空/销毁窗口取类过程失败拒绝。最终native_compat三项及scope_policy一项通过，
补审另独立执行三项通过，关闭旧超时保证问题。

长候选返修检查SaveDC/IntersectClipRect错误，恢复DC并停止失败帧的候选绘制；
NULLREGION按零候选处理。只有成功呈现且完整快照、DPI、状态、滚动、客户区及
窗口几何仍匹配时才授权鼠标命中。新增真实HWND生产state故障注入单例通过，
包括不污染状态行、无不可见Select、重绘恢复及旧帧失效；滚轮命中和可见刷新两个
直接受影响单例分别通过。补审批准最终内容，原AA/完整尾字/23项候选模型证据继续有效。

返修后严格全目标Clippy、全仓fmt及差异空白检查通过。
模型、原生兼容和长候选的独审均绑定实际最终文件身份；全部返修已完成。

### 真实组包与交付

MSVC ZIP与Inno安装器构建成功，129个payload、固定9个AI文件、
内外摘要、源ZIP关联、README/lock、词库嵌入、帮助及非法参数核验通过；
TSF DLL无ORT静态导入。三个PE共27张图标匹配，settings-only v6/PerMonitorV2/
asInvoker应用manifest正确，安装器数字版本0.4.11.0，签名状态NotSigned。
旧0.4.10、0.4.9和0.4.6制品摘要保持不变，新五文件拒绝覆盖复制到dist并逐文件核对。

从已核验包直接运行真实settings EXE的显式 `ai probe`，两个新增纠正正例与两个正确句
对照均符合预期：成积→成绩、住你生日快乐→祝你生日快乐，
“他正在认真学习”“他提出了宝贵意见”均无改动；各完整进程约807–880ms。
这包含进程启动、资产校验与冷加载，不是热推理延时；该显式探针不替代TSF门禁或用户现场。
模型质量、原生夹具、弹窗绘制、真实包内推理分别记录，不将其合称真实宿主端到端已通过。

| 文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `flower-0.4.11-windows-x64.zip` | 67,498,248 | `9177ca5ccfa6966aed795c533b80dd0d3076774df6a714349416d6ce8e0617b4` |
| `flower-0.4.11-windows-x64-setup.exe` | 64,125,786 | `3e01a527d406f25ef94e59f3412b35e53a31bc5b6f1619cfaf537a618179c61f` |

尚未验证真实记事本/Explorer恢复、实际安装卸载、多屏、Rust1.75编译或签名发行；
本轮未安装注册、改默认输入法、触碰用户正文或自动关闭用户应用。

## 0.4.10：AI文本类型兼容与候选圆角抗锯齿

用户反馈Edge和文本文档仍显示“AI范围受限”，圆角边缘有颗粒感。
本轮没有读取真实用户正文、注入全局按键、安装/注册/启用输入法或修改已有ACL。

### 范围调查与修复边界

微软ITfInputScope官方示例使用GetAppProperty；源码复核确认VARIANT转IUnknown
引用管理正确，不能把GetProperty当作应用声明的等价兜底。
新隔离ACP宿主模拟Chromium RequestSupportedAttrs/RetrieveRequestedAttrs的声明方式，
在真实STA/ThreadMgr/Context和只读编辑会话中验证：默认0通过，private61、空列表及
VT_EMPTY拒绝；同range的GetProperty为E_FAIL。单例真实命中并通过，不能据此宣称
已复现或修复用户现场的Edge/编辑器故障。

AI允许类型新增搜索50、增量搜索52、中文半角53/全角54、本地文字55及无表情聊天68，
保留默认0/正文57/聊天58。本地学习仍限0/57/58；未知、密码/PIN、私密、混合敏感及
读取失败仍拒绝。发出和发布两处门禁保留，拒绝原因改为固定S01–S11枚举，
不持久记录输入、路径或宿主元数据。用户现场失败分支仍需新版编号确认。

最终实现按选择器先列出再执行：`native_tests::`命中11项并全部通过，
`scope_policy`命中1项并通过。包括真实owner及ACP的已知文本正例、学习范围保持、
所有敏感类型、混合/未知/空/未声明/属性失败，以及无效VARIANT、空unknown、QI失败、
scope读取失败、异常count/null列表和失败时已分配指针的释放路径。
独审批准该范围及固定拒绝原因契约。严格全目标Clippy、全仓fmt检查和git diff --check通过；
未更改的模型、IPC、引擎候选与设置交互复用0.4.9有效证据，不以重复全套替代现场验证。

### 圆角绘制

生产函数用8×8子采样覆盖率与当次背景预混合，再以顶向下32位DIB绘制，
保持4逻辑像素圆角、6逻辑像素末尾留白、实际字宽、候选点击和分页不变。
五项candidate_paint_tests通过，覆盖96/144/192/480 DPI、明暗和彩色背景、
多级混合色、颜色通道、四角对称、相邻范围不污染、单像素/极小及非法尺寸。
独审批准对应绘制增量。根从生产源码提取同一helper生成自有离屏对比图，
已检查新圆弧过渡；该图不代表真实宿主文字渲染或多屏验收。

### 构建与制品

真实MSVC ZIP与Inno安装器构建成功，129个payload、9个固定AI文件、
内外摘要、源ZIP关联、源码README快照、词库嵌入、帮助/非法参数和TSF无ORT静态导入均核验。
三个PE共27张图标匹配，只有settings EXE包含v6/PerMonitorV2/asInvoker应用manifest。
安装器固定数字版本为0.4.10.0（展示字符串为0.4.10），签名状态NotSigned。
初次资源检查用展示字符串与四段数字版本直接比较而失败；改查固定数字字段后通过，
无需重跑已通过的图标/manifest检查。旧0.4.9及0.4.6归档摘要未变。
五个新交付文件以拒绝覆盖方式复制到dist，并逐文件校验与已验证源相同。

| 文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `flower-0.4.10-windows-x64.zip` | 67,492,079 | `58443b9e4eadfad835c9bd04511ac4d83fbbc0aa2b5af07bec63bd33f5b18acb` |
| `flower-0.4.10-windows-x64-setup.exe` | 64,133,358 | `4991a673298a646037020fc146b50a4032caaa2daa002ae96abc437de13a5288` |

真实Edge/编辑器的恢复、实际安装卸载、多屏、Rust1.75编译和签名发行尚未验证。
AI模型、阈值与IPC未改变，本轮不重复0.4.9的真实模型/生产broker证据，
也不把那些独立推理结果当成当前用户范围门禁已经通过。

## 0.4.9：AI运行期路径修复、卡片设置与入口名称

用户截图明确显示“AI组件不可用”，本轮定位为初始化之前的失败阶段，
不再以模型或InputScope猜测代替证据。注册代码保留canonical的 `\\?\C:\...` 路径，
模块查询可返回同样形式；此前直接传给只接受普通盘符的安装目录检查，存在提前拒绝路径。
新增运行期专用语法适配，仅剥离verbatim本地盘符前缀后重用原validate_spelling，
不扩大安装CLI语法，不canonicalize掩盖链接，后续祖先/整树/owner/DACL/reparse/hardlink
检查全部保持。具体用户安装路径与ACL仍未读取或修改，不能说所有组件故障均由此导致。

### 修复与视觉证据

- 规范化正反例2项实际列出后运行通过，覆盖普通/verbatim、空格/Unicode及非法/设备/UNC等。
  根原生选择器12项通过、1个预览显式忽略；其中真实测试EXE的canonical路径和普通路径
  进入相同安全门禁，用户可写payload仍返回UnsafeDirectory，不以临时目录冒充可信安装。
  路径适配及消费者接线限定静态独审通过。
- 初始化固定状态进一步区分模块路径、路径形式、目录安全、缺helper/模型目录、
  客户端和timer失败。没有增加正文或本机路径日志，没有放宽两次scope门禁及5秒预算。
- 原生设置改为760×680逻辑客户区、双列四卡片、多级字号、深青主按钮、灰色次按钮、
  独立危险操作与可见焦点。保留候选/AI表单保存、学习/专业词库立即保存与清空确认。
  两个store注入，refresh/action不绕开注入读取真实用户词典。
- 首轮独审发现owner-draw按钮被IsDialogMessage先消费Enter可能误保存的P1，已返修：
  生产预处理先于IsDialogMessage，关闭/清空/编辑框分别路由，展开下拉Enter/Esc仍原生处理，
  Tab/ShiftTab/Space不被新增路由吞掉。新冻结补审批准关闭原问题。
  最终UI7项通过，包含自有原生窗口生产路由、关闭不写文件、两个下拉、危险命令路由、
  注入store、坏词典保护及字体替换稳定；阻塞式确认/完整人工键盘操作不冒称已执行。
- 真实自有窗口normal/error PNG已由根检查，无中文裁切或重叠；预览采用fixture私有v6上下文，
  自动销毁自有窗口，只读/写独占fixture词典，不截取桌面、不改用户设置或全局按键状态。
  根保留 `flower-settings-0.4.9-preview.png` 与 `flower-settings-0.4.9-error-preview.png` 产物。
  单个截图不等于真实多屏验收。
- 仅settings EXE附加v6/PerMonitorV2/asInvoker manifest，并在GUI创建前初始化标准控件，
  TSF DLL不接收应用manifest或更改宿主DPI。原三个PE图标继续保留。
- 新安装器快捷方式为“启动 Flower”“停用 Flower”，参数仍为enable/disable，
  未改变普通用户权限或默认输入法。5项安装器源码门禁通过；旧快捷方式和安装未自动改写。
  严格全目标Clippy及fmt通过。早期路径测试曾因并行未完成代码编译失败，未算通过；
  最终有效测试只按实际命中记录。

### 实际组包与资源核验

真实MSVC/Inno构建成功，129个payload/固定9个AI文件；标准文件名、内外摘要、
源码资产清单、README/源ZIP关联、词库嵌入、帮助及非法参数核验通过。
三个PE的27张图标匹配源ICO；资源只读映射确认只有settings EXE拥有
Common-Controls v6/PerMonitorV2/asInvoker声明，未将该应用manifest附加给TSF DLL或注册工具。
安装器固定版本0.4.9.0、NotSigned；源码快捷方式名与enable/disable参数另由5项门禁检查。

| 文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `flower-0.4.9-windows-x64.zip` | 67,489,977 | `a02b79b6af2d2d37891abb17861d5ff2a3660d48ed86edf41e407d2340556558` |
| `flower-0.4.9-windows-x64-setup.exe` | 64,109,480 | `721c5a045fd78dec347427282c932608bf84c19218a157d95a8bbdee8dff4325` |

正式包生产AiClient单例实际命中1项：持有自己的真实broker，首请求“那里→哪里”
802.42ms，正确句None 22.61ms；shutdown/join后主动停止并wait自有broker。
不是浏览器/可信安装目录的端到端证明，不把主动kill后的退出码1当自然退出成功。
两个制品及校验/安装器清单共5文件以拒绝覆盖方式复制到 `dist/`，旧版归档保留。
全局Clippy/fmt与正式包证据在最终UI返修内容上取得，未将初版证据外推为键盘修复通过。

本轮未安装、注册、启用、修改真实词典/已有ACL/默认输入法、读取用户正文、
全局注入按键、关闭用户应用或执行Git写操作。真实用户安装、浏览器和多屏仍待复测。

## 0.4.8：AI现场状态与冷加载等待

用户在浏览器/Electron中未看到0.4.7示例，且不知道如何确认AI开关。
本轮没有取得具体浏览器和实际InputScope返回值，因此不将未知范围、开关、低完整性
或旧DLL猜测为用户现场已证实根因。执行环境只读注册检查存在指向缺失旧DLL的记录，
也不能代表用户测试进程实际加载状态；未修改注册/已有安装/用户设置。

### 修复与证据

- 候选窗增加不可选、无正文的固定AI状态行，区别关闭、组件不可用、等待完整候选、
  安全范围受限、检查中、无建议、已有建议、超时和只读会话失败。
  不恢复旧页码或翻页按钮，不参与候选编号/点击/提交，不写日志或持久状态。
  单一私有布局统一更新、绘制、定位和命中，状态高22逻辑像素、DPI缩放与边界夹限。
  该文件8项定向通过，限定独审批准；隐藏窗不因状态更新而显示。
- IPC和TSF共同结果期限从1000ms改为5000ms，按键仍不等待推理。
  独立传输线程、latest-only、取消join和所有旧票据/两次InputScope门禁保持。
  真实AiClient+命名管道人工1200ms响应回归通过，IPC模块10项通过；非模型性能证据。
- 增加真正WM_TIMER消息泵驱动的隔离原生测试，不靠手动idle模拟定时器投递：
  私密范围零请求、无建议状态、模拟已用1200ms预算仍可发布、输入后清状态、
  关闭/组件缺失状态及待读cookie超时收束均通过。假transport不冒充真实模型。
- 只读核对发现两个遗漏并修复：迟到发送回调自身也检查queued期限，在构造source前拒绝；
  迟到发布回调保留Failed而不是错误Waiting。清理匹配pending时仅把Checking清为Waiting，
  不覆盖具体拒绝原因，也不影响新票据。新增真实异步read回调测试不预先tick清理，
  验证超期queued/dispatched零新请求/不注入/pending清除及准确状态。
  最终原生AI5项通过；根直改经定向只读返修复核无剩余确定问题，不冒称正式全范围审查。
- 严格全目标Clippy与fmt通过；新增正式包生产client测试另做定向Clippy通过。
  一次短选择器加exact命中零测试，未计通过；随后改为正确选择器实际命中1项。
  设置标题显示编译版本，开关标注“勾选=开启，取消=关闭”和保存后切换步骤。

### 制品及真实生产客户端探针

单一完整AI ZIP/Inno安装器真实构建，129个payload/固定9个AI文件，
内外SHA、源码信任清单、README、源ZIP关联、词库嵌入、帮助和非法参数、
TSF无ORT静态import、图标27张及安装器固定版本0.4.8.0/未签名核验通过。

| 文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `flower-0.4.8-windows-x64.zip` | 67,484,853 | `fc81695acdc99a5c625989561471f435535268c165b746e705548aae6f960f22` |
| `flower-0.4.8-windows-x64-setup.exe` | 64,119,728 | `72f1a07904febca0cab197faf504cc17b2fedbc059a14467d992ea78547ad132` |

两个制品、校验文件及安装器清单共5文件以拒绝覆盖方式复制到 `dist/`，
与验证源逐字节一致；包内README仍匹配当前分发说明，旧0.4.7 ZIP/EXE哈希未变。

`tests/ai_live.rs` 的显式ignored单例实际命中1项：在已核验包中启动并持有自己的broker，
只等待其bind（模型仍未加载），随后用生产AiClient而不是.NET替代客户端提交固定句：
“请问现在那里上班”明确得到“请问现在哪里上班”，869.83ms；
“今天心情很好”明确得到None，32.05ms。生产client shutdown/join后，
终止并wait自有broker，已观察退出（主动终止的退出码1不当作自然退出成功）。
RAII保证断言失败也回收该child，不杀用户进程。该显式probe使用自有验证目录，
不证明生产安装目录ACL、真实浏览器或真实宿主端到端。

没有放宽空VARIANT、未知/密码/私密InputScope，也没改模型阈值/词库。
真实浏览器/记事本、安装卸载、Rust1.75、签名发行仍未覆盖；未全局注入按键、
读取用户正文、修改用户词典/已有ACL/默认输入法、关闭用户应用或执行Git写操作。
状态排查说明随包内README分发。以下为待用户实测的项目，不计为本轮已通过：

| 项目 | 操作 | 预期/需要记录 |
| --- | --- | --- |
| 版本和开关 | 设置标题确认0.4.8，勾选AI并保存，切走再切回 | 组词时出现AI状态行；没有则核实旧宿主DLL。 |
| 浏览器与记事本对照 | 各在新建空白普通文本框输入完整 `qingwenxianzainalishangban`，不提交、不翻页，停顿最多5秒 | 安全范围允许时出现“请问现在哪里上班 ✓ AI”；范围受限则记录应用/输入框和状态，不承诺所有宿主通过。 |
| 无需纠正 | 完整输入 `jintianxinqinghenhao`，保留未上屏 | 安全范围允许时显示“已检查：无纠正建议”，不是必须出现对号。 |
| 晚到结果 | 输入整句后立即Esc或切走，再等待5秒 | 不再插入旧建议、不改已提交文字；返回组词后不保留旧状态。 |
| 开关反向 | 关闭并保存、重新切换，再输入 | 明确显示AI已关闭，普通候选/中文标点仍能使用。 |
| 中文标点 | 中文模式输入逗号句号、`nihao`后逗号，再切英文模式输入标点 | 中文为 `，。`/`你好，`，英文保持宿主符号；状态行不可当候选点击提交。 |

反馈须包含应用名称、AI状态行和首两候选，避免再次把“无对号”误当作唯一故障信号。

## 0.4.7：单一完整包、AI对号与中文标点

以用户已暂存的0.4.6工作区为基线，未回滚、重置或重新暂存用户改动。
按新授权只生成内置模型的完整版本，外部名称不带ai，内部仍强制 `variant=ai`、
固定九文件及源码信任清单。新默认开启，旧JSON缺字段采用新默认，
显式保存的关闭值始终保留；保存设置后仍需重新切换输入法。

### AI可见性与标点修复

- 真实内置词库48项诊断找到：`qingwenxianzainalishangban` 的源为
  “请问现在那里上班”，模型实际纠正为“请问现在哪里上班”，但后者已在普通候选，
  旧去重直接丢弃了AI结果。根按新契约改为移除普通同文副本，作为第2项 `✓ AI` 展示，
  保留首项、不重复、选择不学习；不是降低0.98/4阈值或改词库制造正例。
- 严格真实模型与内置引擎单例明确要求 `Some(预期纠正)`，验证标记、全部页仅一份、
  显式选择提交纯正文和无学习/提升事件，1项通过。48项诊断的通过仅代表诊断完成，
  不作为纠错验收。测试格式随后仅作rustfmt调整，功能证据仍有效。
- 中文模式转换常用中文标点、括号、省略号、破折号及独立单双引号；
  组词中单引号仍是分音符，Shift数字不会误选候选，快捷键、英文和原翻页键保留。
  标点确认完整候选后追加，不能完整消费时保留尾部原拼音。
- 根新增真实TSF标点测试发现空闲时无composition的commit曾错误访问composition范围；
  已改在合法写cookie中直接InsertTextAtSelection并移光标，不读周边正文。
  flags初编译类型错误已修为Windows强类型，未削弱断言。
  原生测试覆盖空闲逗号、组词句号、OnTest引号方向不变与英文直通，修复后通过。

### 验证范围

库测试首轮86通过、1失败、5显式忽略；失败的标点原生路径修复后，
受影响native8项通过，其余未受影响结果复用，未宣称最终整库重跑。
AI候选4、中文标点8、router5、paging2项全部通过；sentence17项复用执行者结果。
旧两个断言按新标点契约更新后实际运行通过，没有保留跳过来掩盖失败。
严格全目标Clippy通过；唯一格式遗漏为新增诊断文件，格式化后全项目fmt check通过。
历史LNK4104 PRIVATE导出警告仍在。

分发两套测试合并有效证据为69项中68通过、1真实符号链接权限跳过，
相应模拟reparse通过；不是最终全量重跑。标点与单一分发分别限定独审通过，
根的同文AI复用、空闲TSF插入、默认值和标记另经只读事实核对未发现确定缺陷。

真实MSVC/Inno构建成功，129个payload；标准文件名、完整AI记录、内外摘要、
安装器源ZIP关联、固定九文件、README限制说明、词库嵌入、帮助/非法参数、
TSF无ORT静态import均核验通过，旧0.4.6两变体四个制品哈希不变。
三个载荷PE的27张图标匹配源ICO。安装器固定版本0.4.7.0/未签名，
文本版本含Inno固定长度尾空格；最初未trim的字符串断言失败，后按实际原始值及固定版本确认。

| 文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `flower-0.4.7-windows-x64.zip` | 67,482,106 | `821c180def8b4b5f37849475f663face35e0de3f5901f602ec423075d80a972c` |
| `flower-0.4.7-windows-x64-setup.exe` | 64,096,901 | `54e9c7ecaec5849dd7af6a274ec893ad25b042435e7e0556b53bff808d22a0fe` |

ZIP/EXE、两个校验文件及安装器清单共5文件以拒绝覆盖方式复制到 `dist/`，
本版未生成普通包或带ai后缀的新文件，历史归档未删除。

正式包的真实broker探针验证上述“那里→哪里”、其余两项金标与正确句不改，30次热请求通过；
冷IPC1001.93ms，热P50 26.32ms、P95 32.28ms，峰值工作集344686592字节（约329MiB）。
自有broker退出已观察，stderr为空。探针使用5秒期限和.NET管道客户端，不证明生产1秒期限
或真实TSF端到端；冷加载仍可能使首次建议丢失，后续真实输入才重新尝试。
真实桌面/多屏、安装卸载、Rust1.75和签名发行仍未覆盖。未安装、注册、启用、
修改真实词典/已有ACL/默认输入法、全局注入按键或关闭用户应用，未执行Git写操作。

## 0.4.6：可选离线 AI 纠错实验版

沿用 `cf0c191410b7043ea88eec16a25b4397ac617276` 上未提交的0.4.5改动，
未回滚原有工作。契约见 `design/offline-ai-correction.md`：默认关闭，原候选先显示，
停顿后可增加第2项 `[AI]` 建议；只在用户选择时提交，不自动改正文、不学习AI选词，
不读取周边正文。密码、私密、未知或不能确认安全的 InputScope 均拒绝处理。
发出与发布前分别在只读编辑会话中检查安全范围，过期、失焦和源身份变化均拒绝旧结果。

### 源码与模型证据

- 引擎AI候选3项、CLI3项、设置10项、IPC公开2项及模块10项通过；
  推理纯逻辑4项通过，固定真实模型的显式单例1项通过，没有把 ignored 当成运行成功。
- TSF首次过期焦点测试暴露无回包时未主动清除pending，已修复；
  返修后3项原生AI测试通过，根集中 `native_` 8项通过。
  隔离STA测试不触碰真实文档，不等于真实桌面宿主端到端验收。
- 候选窗23、公共逻辑6、router5、paging2、sentence17、pinyin22项通过；
  严格全目标Clippy及格式检查通过。历史LNK4104 PRIVATE导出警告仍存在。
  IPC、模型加载、TSF和分发分别完成限定范围独立静态审查。
- 固定MacBERT ONNX INT8模型103126077字节，ORT 1.20.0 CPU；
  九文件资产115170041字节。原生release推理实测冷加载923.6ms，
  30次热推理P50 22.55ms、P95 31.22ms，峰值工作集约326MiB，
  环境为i7-10700、intra2/inter1；不是TSF或IPC整体延迟。
- 24个正确句与24个同音错字句的人工诊断中，固定0.98置信度/4 margin
  仅接受3个错句纠正且均命中金标，正确句接受改动0个。
  阈值不为演示降低；这支持保守低召回实验定位，不代表泛化准确率。
  转换仓库无独立LICENSE、训练数据权利未逐一审核，限制说明随两包README分发。

### 两变体实际构建与只读核验

原打包器不识别新依赖的ISC、无标题MIT正文及旧Cargo双许可表达式，真实构建曾被门禁阻止。
已按实际本地完整正文增加窄识别、保留原始分发字节，未知/缺失许可仍拒绝；
许可定向9项通过，并对ISC与MIT/旧表达式分别增量独审通过。
没有下载补造许可证、跳过门禁或以根项目MIT替代依赖许可。

随后两变体真实MSVC ZIP及Inno Setup安装器均构建成功。
普通包120个payload，AI包129个payload；包内外摘要、variant/AI记录、安装器源ZIP关联、
README限制说明、固定九文件资产与源码信任清单、原始ISC全文、词库许可与DLL内嵌、
两个帮助入口、Unicode和非法参数均核验通过。普通包不含AI资产，两包三个程序逐字节一致，
TSF DLL静态import无onnxruntime。0.4.4和0.4.5既有ZIP/EXE哈希不变。
三个载荷PE的27张图标与源ICO一致，两个安装器版本资源为0.4.6，均未签名。
载荷PE沿用仅图标资源，没有FileVersion；最初错误地要求所有PE含0.4.6.0的验证脚本停止，
随后对照 `assets/flower.rc` 和实际资源确认现有构建行为，未将空版本冒称版本核验通过，
也未为一次验证扩大修改资源和构建范围。
两变体ZIP/EXE、各自校验文件和安装器构建清单共10文件以拒绝覆盖方式复制到 `dist/`，
保留旧版制品。它们是未签名实验测试包，不标为已完成发行或桌面验收。

| 文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `flower-0.4.6-windows-x64.zip` | 3,484,473 | `091019586c82d4753537d2124774d1da7bc2b8fa2164d8cb5cc145c0dd00bc29` |
| `flower-0.4.6-windows-x64-setup.exe` | 3,503,814 | `483b0896750f6962a5455c9c9968d3ca67c345ab4b3bd944a6ac951cca6717a9` |
| `flower-0.4.6-windows-x64-ai.zip` | 67,479,495 | `a40850c41e945eb4a7524ce009df86b893479ca3982c9ba9aa043134295b2da7` |
| `flower-0.4.6-windows-x64-ai-setup.exe` | 64,105,391 | `ea2bdfcefab4734f9a58a2fb2b335e3a8cca74f48def0c83f98975e0b3353cd2` |

### 正式AI包的真实broker探针

从已验证的AI ZIP解包程序启动自有 `--ai-server` 子进程，经.NET命名管道客户端传输，
实际运行包内ORT和固定模型：三个既定金标纠错及一个正确句不改均通过，
后续30次热请求均命中同一金标。冷启动至首个响应939.88ms，
热IPC P50 26.85ms、P95 35.71ms，broker峰值工作集349241344字节（约333MiB）。
测试finally只终止自己持有的broker，并确认退出，stderr为空。

此探针使用5秒连接/读取期限，不是生产AiClient的1000ms期限验收，也不包括250ms去抖、
真实TSF宿主和候选窗显示。生产传输另有真实pipe定向测试，生产TSF接线另由隔离STA覆盖；
不可将两者拼称真实桌面端到端通过。普通包不承担模型磁盘体积，AI包也不能宣称低内存模型。

本轮未执行真实安装、注册、启用、有效启动入口、全局按键注入或真实用户词典操作，
未修改已有ACL、关闭用户应用、注销或更改默认输入法，未执行Git写操作。
Rust 1.75实际编译、干净虚拟机安装/卸载、真实宿主/多屏、签名发行仍未覆盖。

## 0.4.5：高亮留白与圆角

基线 `cf0c191410b7043ea88eec16a25b4397ac617276`。本轮只调整候选背景绘制、
补丁版本和说明，未修改分页、点击范围、词库、Shift 或安装行为。
高亮按实际显示文字宽度加6逻辑像素末尾留白，4逻辑像素圆角半径，随DPI缩放；
限制在当前cell内，极小项按宽高限制圆角直径。零宽/测量失败不画背景，
背景创建或填充失败时使用普通文字色，避免在空背景上使用高亮反色。

绘制4项及候选窗23项通过，严格全目标Clippy和格式检查通过。
离屏GDI像素回归实际检查圆角处保留背景、内部填色以及cell外不被绘制，
覆盖96/144/192/480 DPI和单像素区域；几何测试另覆盖零DPI和异常大DPI。
初编译的Windows泛型句柄推断错误已改为直接传入具体句柄类型，未绕过检查。
region和brush不选入DC且在所有创建/填充路径释放；测试位图恢复原选项后释放。
复用0.4.4未受影响的输入、学习、词库与安装器证据，不重复全量功能测试。

真实MSVC/Inno Setup构建成功；87个payload、包内外哈希、README快照、
内嵌词库/许可、两个help、Unicode及非法启动参数、只读路径检查、
三个PE共27张图标核验通过，安装器版本0.4.5/NotSigned。
旧0.4.2/0.4.3/0.4.4 ZIP/EXE哈希未变，新制品以不覆盖方式复制到dist。

| 文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `flower-0.4.5-windows-x64.zip` | 3,249,794 | `e1a0dd763214a0dadf02be5ebaa0ecc722a3ad90d887d1b9239341ff464e477b` |
| `flower-0.4.5-windows-x64-setup.exe` | 3,399,679 | `0e75503035e55ef54488ab44a2e2b92fec0746f305cea32d4787fbba5e015bec` |

实际桌面、多屏外观及用户审美反馈仍待复测，离屏像素证据不等于宿主截图。
未执行真实安装、启用、注册、全局键注入、用户词典或已有ACL操作，
未关闭应用、注销、更改默认输入法或执行Git写操作。

## 0.4.4：紧凑候选、Shift 切换和常用短语

基线为用户已提交的 `aa7380e00744ca562789ff278fd1850ae429a50e`（含此前0.4.3），
根未执行 Git 写操作。当前契约见 `design/compact-candidates-and-shift.md`，
固定 Program Files、安全路径和默认本地相邻调序仍保留。

### 实现与验证

- 移除候选页脚、`-`/`+`、页码及全部对应点击区，96 DPI正常高度由68降为46。
  真实分页及键盘翻页保留。背景按当前选入字体的 GDI 实测显示文本收紧到词尾，
  省略与高亮同源并裁剪到 cell，整项点击仍有效。候选几何23项、真实内存DC字宽及
  保守失败2项通过，独立限定审查批准。不把离屏度量当成实际宿主截图验收。
- 用户明确选择单独 Shift 原拼音提交并切换中英文。原始 confirmed.raw 与剩余 raw
  恢复，不把未最终提交的中文保留下来、不产生学习/排名事件，已提交文字不改。
  原始转换2项通过；原生完整提交、英文直通、组合键、试探无副作用、无效client失败恢复、
  stale epoch/generation写前拒绝、失焦、context往返及重复回调回归通过。
- 独立只读核查发现预按字母误切及repeat刷新旧generation问题，均已修复：
  线程键盘快照查询失败拒绝，预按普通键/控制键/双Shift不切；订阅真实
  ITfThreadMgrEventSink 的独立generation覆盖context切走再返回，只有新手势记录代次。
  测试确实Push/Pop真实Context，再插入repeat后松Shift验证不切换。
  sink不持有服务，有线程与卸载计数保护，RAII解除；解除失败不宣称资源已必然释放。
  两项纯手势/键盘矩阵通过；最终只读补核无剩余确定缺陷，非正式reviewer批准。
- 完成页启动只以普通原用户 enable 后退出，不打开设置；无参GUI入口仍保留。
  不改默认输入法、不自动创建设置，不把启用等同当前焦点已切换。CLI3通过；
  Python安装器22项通过。首次集成因新增数据未进入installer固定白名单失败，
  补齐两个明确路径后重验通过，不放宽任意文件入口。
- 项目人工短语155条，权重100为人工权重、独立MIT，core重合20净增135；
  base/core/proper原字节不变，新增TSV用 `-text` 锁定换行。
  全部155条真实全拼lookup、首字母session翻页选择提交及代表项canonical身份验证通过，
  common6、lexicon9通过。`wan` 全拼候选仍在前，“我爱你”可翻页到，不宣称首屏。
  包manifest独立记录数量/hash/来源/许可；package25项中24通过、1项符号链接环境跳过，
  增补数量损坏单例通过，未重新执行未改的上游转换。
- 集中消费者检查native5（4 TSF + 1原生安全描述符）、adaptive1/router5/
  paging2/句子17/拼音22/原拼音2全通过，settings3如上。
  严格全目标Clippy首次仅报新绘制测试模块在生产项前，
  将该模块原样移到同一模块末尾后通过，最终格式检查通过；
  复用未受影响的UI/数据限定审查和功能证据，不重复全量。
  历史 LNK4104 PRIVATE 导出链接告警仍在。

### 固定开发负载

未修改 `lexicon_probe`：冷加载414.890ms，暖lookup P95 0.4166ms，
空router clone均值110ns，逐键P95 21.6322ms、最大36.2129ms。
与0.4.3两次约21–22ms处于相近范围，仍高于更早约8ms历史记录；
不是严格统计等价证明，也不是实际TSF/绘制端到端时延。

### 0.4.4 制品

真实 MSVC、Inno Setup 6.7.3 构建成功，版本资源0.4.4，仍为NotSigned。
87个payload（含SHA256SUMS）、内外哈希、源ZIP关联、README快照、原词库与新增人工表
精确DLL嵌入、独立MIT记录/完整许可、两个help、Unicode输出与非法拒绝、
非法启动参数拒绝、只读路径安全检查及三个PE共27张图标均核验。
有效启动未运行；“不打开设置”由静态接线、CLI测试及只读复核证明，非实际启用验收。
旧0.4.2/0.4.3 ZIP/EXE哈希未变，新5件制品不覆盖复制到dist。

| 文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `flower-0.4.4-windows-x64.zip` | 3,250,854 | `affe2929095e61727c16d11193131ce8671d5dd785621932d3cd904c29c7f9e3` |
| `flower-0.4.4-windows-x64-setup.exe` | 3,399,488 | `1943baf5a5f16398cd9de5f2b503548af19c37068abc4ad3e9b86e641d4f7bd7` |

### 未覆盖

未运行真实安装器、有效启动/enable、prepare/register、真实用户词典命令或全局注入；
未改默认输入法、已有ACL，未关闭应用或注销。实际安装后启用、真实键盘事件和候选外观、
不同宿主/多屏/DPI仍待用户复测。纯OnTest且没有任何真实回调的不可观测序列不改变状态；
不承诺故障宿主丢失所有真实事件时仍能重建完整手势。
TSF部分写入后失败仍只能恢复引擎快照，不能承诺宿主文档回滚。
本版为未签名测试包，不代表签名发行、CI或全部桌面场景验收通过。

## 0.4.3：固定 Program Files、混输与宿主学习修复

以 `665ca3c5dc5cea62340bdba7aa7136ec01586f7e` 上未提交的 0.4.2 工作区为基线，
保留已有差异。最新契约为 `design/mixed-input-and-installation.md`。
用户最终取消自定义目录，EXE 固定 `{commonpf64}\Flower`，不是继续修复 D 盘自选安装。

### 实现及已有验证

- anywork 固定提交取证确认它采用非提升的当前用户普通应用安装；这不等价于机器 TSF。
  本版隐藏目录页并拒绝 `/DIR` 异根，继续严格目录安全检查，不修改已有 owner/ACL。
- 完成页默认勾选“启动 Flower”，仅在成功安装、注册及安全/hash 检查后以原始普通
  用户运行。严格启动参数先拒绝提升 token，再 enable 并打开设置；不改默认输入法。
  nowait 启动错误增加固定 MessageBox，保留 stderr 和失败退出。独立最新绑定补审批准；
  Python installer 22 项通过。此证据不等于实际完成页或消息框已展示。
- 混输采用共享规范音节 trie，保留真实 consumed、规范读音和本地调序作用域。
  每起点一次收集 prefix，整次 decode 共享 16384 状态预算，单查询最多 4096；
  exact/initial 独立保留。真实内置 `shenmeys` 首屏回归发现“意思”词边被 top4 裁掉，
  将既有词纳入人工日常层后通过，未造整句词条、改频率或扩 beam。
- 学习真实断点为应用范围读取：`GetProperty` 文档属性返回 E_FAIL，而
  `GetAppProperty` 同编辑会话内返回 S_OK 并调用 owner。原生 fixture 必须额外
  `ITfSource::AdviseSink(ITfContextOwner)`；已正确解除 sink。
  安全 0/57/58 通过生产按键、选择第二项“映射”、成功提交、激活内前移、
  下一次默认提交和 worker drain/隔离 Store 重开证明持久化。
  password/private/混合敏感/未知/空/VT_EMPTY/owner 失败可提交但不学习。
  新增固定诊断阶段仅 HRESULT，不记录输入。原生 3 项、诊断 2 项通过且独立审查批准。
- 首次集中检查库 63 项通过、5 项历史专用 I/O 忽略；settings CLI 3、
  adaptive 1、候选 23 通过。该命令随后因上述 mixed 首屏失败中止，不能描述为全套通过。
  返修后 common 3、句子 17、质量 5、decoder 预算 3、mixed 索引 2 项通过。
  未改 Store/进程持久化接口，复用 0.4.2 其有效证据；后续消费者检查另记。
- 最终引擎版本集中补验 settings 3、router 5、翻页 2、拼音会话 22、注册 25 全通过；
  `--lib native_` 实际命中 4 项通过（3 项 TSF + 1 项原生安全描述符）。
  严格全目标 Clippy 通过，旧 LNK4104 PRIVATE 导出链接告警仍在。
  格式检查发现新增 settings 断言及原生 fixture 排版，按 rustfmt 机械整理后通过，
  不改变行为；`git diff --check` 通过。

### 混输性能与独审返修

独审发现每个 prefix 重新启动 mixed 会重复使用 4096 配额，实际每键成本被放大；
已改为整次共享预算和每起点一次遍历，并用跨起点计数/强制耗尽测试验证。
进一步仅做等价优化：图首字母前四项在构造 Choice 前截取、每起点只克隆一次路径束、
满四边的结束位置提前跳过。新增等价测试及十组完整候选快照相同，不减少合法整词候选。

同机未修改的 `cargo run --release --example lexicon_probe` 固定负载包含126字节密集输入：
最初重复 mixed 查询逐键 P95 77.027 ms，预算修复后32.990 ms；
本轮局部优化前30.101 ms，优化后两次20.886/21.982 ms，
最大值25.950/42.751 ms有波动。两次P95比本轮前下降约27%–31%，不能声称最大值稳定下降。
历史0.4.0记录P95约8.313 ms，不能宣称新混输没有额外开销；
这些不是相对0.4.2的严格对照，也不是 TSF/绘制端到端时延保证。

最终新冻结混输审查批准，覆盖共享预算闭环、引号边界、完整身份、索引快照和等价优化。
安装启动与学习的有效限定审查仍保留，未因不相关排版或文案更新重复构建测试。

### 0.4.3 制品核验

真实 MSVC 和 Inno Setup 6.7.3 构建成功。安装器版本资源为 0.4.3，
签名状态 NotSigned，构建标识 `0.4.3-47f587e1fcae`。
版本字符串含 Inno 填充空白，核验取 Trim 后值；不是版本错误或重新构建。

| 文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `flower-0.4.3-windows-x64.zip` | 3,237,601 | `47f587e1fcaec3eae436f228a387f967114fb2c7c7ed3e5b5b06cadedc944881` |
| `flower-0.4.3-windows-x64-setup.exe` | 3,392,741 | `1a6072d250a8e2dbd7e9f50d38ba0426d044136ce070aef53c993b2a3167cc3d` |

85 个 payload（含 SHA256SUMS）、全部内外哈希、源 ZIP 关联、完整许可、
README 快照、DLL 精确嵌入 base/core 且不含 optional、两个 help、
Unicode 输出/非法标量拒绝、三个 PE 共 27 张图标均核验。
help 包含启动入口；非法附加参数拒绝，未运行有效启动命令。
机器路径 helper 只读接受本机 Program Files 下新目录并拒绝卷根/网络/Windows 系统树，
未创建目标；它不证明 EXE 接受自选目录。固定目录/异根拒绝由模板测试及审查覆盖。
旧 0.3.0、0.4.0、0.4.1、0.4.2 ZIP/EXE 哈希保持不变；
新包及两个校验文件、安装器 manifest 以不覆盖方式复制到 `dist/`。

### 未覆盖

不运行真实安装、prepare/register、有效启动入口或真实用户词典命令；不关闭应用、
注销、改默认输入法、已有 ACL 或 Git 状态。真实安装/卸载、另一账户提权、
用户现场“映射”排名、实际混输与候选窗口、多屏/DPI 仍待复测。
完全不声明 scope 的普通宿主仍不学习，不能宣称已解决所有应用中的前移故障。
签名发行和远端 CI 未验收；本版仍为离线未签名测试包。

## 0.4.2：完整所选目录、严格单行与持久相邻调序

基线 `665ca3c5dc5cea62340bdba7aa7136ec01586f7e`。用户明确选择：
全部程序放所选目录、保留安全限制且不改已有父权限；选词顺序本地保存并跨重启保留。
权威契约见 `design/adaptive-candidates.md`，本轮仍只递增补丁版本。

### 实现

- 安装器恢复真实目录页，载荷、注册、公共入口、卸载器均使用所选 `{app}` 根，
  无另一份固定 Program Files 载荷，不再部署用户副本。默认 Program Files 不等于强制。
  父目录不安全仍拒绝，未以目录深度为理由；系统注册表/快捷方式/用户配置不是程序载荷。
- 宽预算与候选数量共同确定连续 `page_ranges`，数字键、鼠标、Enter、页码同源；
  单行宽封顶560逻辑像素、默认内容预算544，最多九项，长词减少数量，超长单项独页。
  单项估算由 engine 与布局共享，所有候选可翻页，不隐藏尾部或截断实际提交。
- 保存显式候选顺序而非增加512权重；完整候选在成功安全提交后仅与直接前驱交换，
  第一位不动，部分选择/试探/失败/失焦/敏感及未知范围不提升。激活内下一次新输入
  即时同步，正在组词的列表不偷偷换位置；一次性claim防重复完成推进。
- schema2增加默认true的自适应开关及顺序字段，schema1只读迁移、不在load时重写，
  下次合法更新才写schema2。旧计数保留但不再作为TSF权重叠加。
  关/清空、generation、防过期批次、有界队列、锁内最新状态合并与原子发布均保留。
  设置窗口与CLI提供关闭/清空，旧二进制不识别schema2，降级须备份。

### 实际验证与返修

首次 `cargo test --locked --all-targets`：库56通过、5个历史专用I/O测试忽略，CLI3通过；
随后候选几何一项失败。原因是测试用9项各61像素（总549）断言不应压缩，但内容预算544。
修正为8项验证精确估算、9项验证整页压缩，并改进不足预算时的整数余数分配。
修复后候选23项通过，未删除候选或放宽无遗漏断言。

后续分批执行并复用未受影响证据：

- 映射/Store/新会话集成1项通过：明确第二位fixture选择“映射”，保存后用新Store加载，
  在真实内置词典的新会话中成为首项并可提交；不依赖上游频率恰好将它列第二。
- 常用排序2、router5、质量5、翻页2、句子15、拼音22、注册25全部通过。
  含第五项只前移一位、交错顺序、预算变化保留绝对高亮、真实页范围无遗漏、
  局部索引与只读预演、完整组合身份及partial不记无解后缀。
- 用户词典30通过、1个显式子进程helper忽略；进程套件5通过、1个专用helper忽略。
  覆盖schema1不落盘迁移、schema2重放、开关/清空/代次、非法批次原样保留、
  两Store与独立进程最新顺序合并、占用/只读/异常退出及原子失败保护。
  进程组中的辅助测试由实际并发回归显式启动。
- Python installer21项通过；不重复运行未改的数据转换与package单元套件。
- 严格全目标Clippy、格式检查通过。旧LNK4104 PRIVATE导出链接告警仍在。

独立审查发现发布前宽预算可能使用旧显示器DPI。修正为同屏读实时窗口DPI，
跨屏创建独立隐藏STATIC探针，验证monitor及awareness context相同后读目标DPI，
失败默认预算，不用旧屏值伪装成功。所有路径销毁，不移动实际popup、
不改宿主或线程DPI awareness，不在OnTest预演创建资源。
目标96/192DPI预算定向测试1项通过，生产路径新冻结补审批准。
持久化及TSF消费者独立静态审查通过；已有其他有效审查范围未因局部返修清零。
以上不是一次全套命令全过，也不是多屏或真实宿主验收。

### 0.4.2 制品

真实MSVC和Inno Setup6.7.3构建成功，版本0.4.2，仍为NotSigned。

| 文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `flower-0.4.2-windows-x64.zip` | 3,202,259 | `479d2998d9492dcabc987a1c47ef37cb25b352d5f45bd3de441704495958112a` |
| `flower-0.4.2-windows-x64-setup.exe` | 3,369,102 | `ac170c5aae6163b1ab743e313f363fb33c71a0c5b180a63a217adc76775a57a7` |

85个payload（含SHA256SUMS）、包内外哈希、源ZIP关联、完整许可、README快照、
DLL精确内嵌本次base/core且不嵌optional、两个help、Unicode输出/非法拒绝及三个PE的
27张图标均核验。旧0.3.0、0.4.0、0.4.1 ZIP/EXE哈希未变。
新包真实机器路径只读检查接受本机D盘根下及Program Files下的新目录；本机
不安全D:\software祖先仍拒绝，检查未创建目录、未改权限。

### 未覆盖与升级

未运行真实安装器、prepare/register、真实用户词典命令，未改默认输入法、已有ACL、
关闭应用或注销；未Git add/commit/reset。完整安装/卸载、另一台机器输入scope与本地调序、
真实多屏/DPI及Edge等宿主仍需用户复测，远端CI与签名发行门禁仍未通过。
升级前正常卸载0.4.1并释放旧宿主；旧用户副本/未知残留不由本版擅自删除。

## 0.4.1：深层目录、横排候选与输入兼容改进

用户确认 0.4.0 可在 `D:\Flower` 安装，但已有 `D:\software` 下拒绝；记事本显示
候选，Edge/其他软件未显示。此轮只递增补丁版本 0.4.1；以后无明确要求不升级大版本。
基线 `d6839a76b3d48b3bb07b56c739e955b8bad5d6a7`，未执行 Git 写操作。

### 改动与决策

- 深层路径不是层数限制：已有父目录可能由普通用户拥有，并允许删除/替换。
  用户将推荐方案交由根选择，采用分组件布局。DLL、注册工具、卸载器及公共入口
  固定在 Program Files 的安全位置；用户文件目录可选正常本地盘深层路径。
  用户副本由 `ExecAsOriginalUser` 调用经核对的系统 helper 部署，提升令牌拒绝，
  无管理员写入用户可替换目录的兜底，不修改已有父 ACL/owner。
- `+`/`=`/小键盘加号下一页，`-`/小键盘减号上一页；Shift+- 不吞下划线，
  Ctrl/Alt/Win 和非组词直通。保留既有 PageUp/PageDown 和候选导航。
- 候选按行从左至右排列、空间不足换行；不绘制拼音头部及读音注释，文档预编辑仍在。
  移除 32 项静默截断，覆盖页大小 1–99；极小空间整页退化，键盘操作继续有效。
- 布局查询失败/无效时尝试与 view 关联的 GUI caret，再以有效 viewport 边缘作粗锚；
  clipped 与无效视图仍隐藏。仅在编辑会话查询，保留焦点、激活、revision 门禁。
  显示提升普通 Z 序，不设永久置顶、不抢焦点。这是已知缺口修正，未复现用户 Edge 现场。
- 用户选择日常词整体优化：135 个项目维护词中 132 个匹配已有真实词条，使用独立
  日常优先层，不改数据 weight、不造读音。全拼、整词简拼、组合、部分前缀依次显示；
  真实内置 `nh/wm/sm/ky/zg/xx` 的目标词均在默认九项首屏并可正确提交。
  该层不是语料频率，不是无偏准确率基准；同层仍按原词频稳定排序。

### 自动验证

- 集中 Rust 150 项通过：库54（含几何、SDDL及原生TSF编辑），CLI3、候选22、
  常用排序2、router5、质量5、翻页2、句子15、拼音17、注册25。
- 后续将固定用户文件复制抽为私有函数，真实入口仍保留非提升、可信源与目标 guard。
  显式运行默认忽略的五项隔离 I/O 检查：深层创建及内容一致、拒绝覆盖、后续源缺失
  回滚、文件竞争、目录竞争，5 passed（0.35 s）；重解析属性纯内存检查另1项通过。
  仅操作当前 Thread scratch 下自有 fixture，假 EXE 不执行，提升进程会在 I/O 前失败。
- 严格全目标 Clippy、格式检查通过。Python installer 21 项通过；未改数据转换或
  package 逻辑，不重复执行无关全套。旧 LNK4104 PRIVATE 导出链接告警仍在。
- 横排/翻页/定位独立静态审查通过；分组件初版审查与最终私有复制增量补审通过。
  旧冻结批准没有外推为新版本补验通过。

主要入口：

```powershell
cargo test --locked --lib --bin flower-register --bin flower-settings --test candidate_popup --test common_ranking --test engine_router --test lexicon_quality --test pinyin_sentence --test pinyin_session --test paging_keys --test registration
# FLOWER_INSTALL_PATH_TEST_SCRATCH 须指向当前 Thread 的 scratch
cargo test --locked --lib isolated_user_copy_ -- --ignored
cargo test --locked --lib user_directory_reparse_attributes_are_rejected_without_creating_links
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --all -- --check
python -m unittest scripts.test_installer -v
```

### 0.4.1 制品核验

真实 MSVC、Inno Setup 6.7.3 构建成功，版本资源 0.4.1，仍为 NotSigned。

| 文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `flower-0.4.1-windows-x64.zip` | 3,176,172 | `e787702afcb771eb46af576c2a0f9c387b43097e265d696510779c0bd1523209` |
| `flower-0.4.1-windows-x64-setup.exe` | 3,355,568 | `f380a62c4624a1913c4b8125284337f29dfd92b9cb13a58eefb7ed1a77287b42` |

85 个 payload（含 SHA256SUMS）、内外哈希、源ZIP关联、许可、README快照、
DLL内嵌本次base/core且不嵌optional、两个help、Unicode输出与非法标量拒绝、
三个PE共27张图标均核验。旧0.3.0、0.4.0 ZIP/EXE哈希保持不变。

真实新包的 `check-user-install-path` 接受
`D:\software\Flower-0.4.1-readonly-check\deep\more`，检查前后目标均不存在。
机器路径检查仍正确拒绝卷根、UNC和Windows系统树。
未运行安装器、prepare、register或真实用户词典命令。

### 尚未覆盖

另一台机器的完整安装/卸载、另一账户提升的原始用户部署、实际 Edge 和其他宿主的候选
显示、字体/主题/DPI、真实 scope/学习与远端 CI 均未验收；分组件方案的系统DLL实际位于
Program Files，不能将深层用户副本目录描述为DLL安装位置。没有关闭用户应用、注销、
改默认输入法、已有ACL、注册或真实用户数据。保留后续实机反馈门槛，不宣称正式发行通过。

## 以下为 0.4.0 历史记录

## 用户反馈与本轮范围

用户已在另一台 Windows 机器确认 0.3.0 能输入大部分常用字。本轮针对：
自定义安装目录误拒绝、仓库 README 过度展开实现、常用字排序、整词首字母输入。
功能契约见 `design/input-and-installation.md`，使用与管理入口见 `docs/distribution.md`。
基线为 `2b9355632e4040261112a827156c7f3d23ba38e8` 上的工作区差异，未提交 Git。

## 实现与自动验证

- 新建自定义目录在创建时直接使用受保护 DACL，已有目录不修改权限。
  缺失目标的现有组件只按祖先检查；卷根 DELETE 不等于删除子项，仅已验证本地固定
  卷根祖先忽略该位，普通祖先仍拒绝 DELETE，所有路径继续拒绝子项删除及改 ACL/owner。
  4 项目录策略/原生内存 SDDL 检查通过，不改文件系统 ACL；注册解析与边界 24 项通过。
- 单字频率复用固定 jieba MIT 快照，只按精确文字匹配；11,579 个字命中频率。
  保留优先读音、其他基线读音、扩展读音的严格三档和所有 52,841 条映射。
  离线转换 12 项通过，生成及 `--check` 通过。真实 lookup 验证
  `de/yi/shi/wo/ni` 首项为“的、一、是、我、你”，不将 `yi→也` 次读音推到首位。
- 整词简拼预建共享索引，overlay/学习快照同步；comment 和学习使用完整规范读音。
  质量 4 项、句子/简拼状态 15 项、额外真实常用字与简拼 2 项通过。
  `nh` 含“你好”，按真实词频排序，可翻页；不声称必定第一候选。
- 库原 48 项、候选 18 项、router 5 项、CLI 3 项通过。
  拼音会话原 17 项中 16 项通过，1 项因 `xyz` 新增简拼可匹配“信用证”而不再是无解输入；
  改用明确的小词典验证原样提交后该单例通过，未取消无解原文契约。
- 在原生 STA/TSF 隔离 Context 回归增加 `NH` 预编辑、空格提交“你好”，真实编辑读回通过。
  该测试不全局注入，不写用户文档，不证明真实宿主激活或候选绘制。
- Python package 24 项中 23 通过、1 项符号链接权限跳过；installer 20 项通过。
  严格全目标 Clippy、格式检查通过；格式首次失败只涉及新代码换行，机械修正后通过。
  上述为分批证据复用，不是一次全套命令通过；旧 LNK4104 PRIVATE 导出警告仍存在。
- 目录/安装器独立审查及卷根例外补审通过；简拼、数据排序及消费者独立静态审查通过。
  审查不代替测试，不外推管理员目录创建或安装卸载结果。

主要命令：

```powershell
cargo test --locked --lib --bin flower-register --bin flower-settings --test candidate_popup --test common_ranking --test engine_router --test lexicon_quality --test pinyin_sentence --test pinyin_session --test registration
cargo test --locked --test pinyin_session space_commits_raw_pinyin_when_no_candidate_exists -- --exact
cargo test --locked --test registration
cargo test --locked --lib native_context_accepts_pinyin_in_write_edit_session
cargo test --locked --lib platform::install_path::tests
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --all -- --check
```

## 性能

固定 release 开发负载（包含 126 字节密集输入）：
冷加载 98.897 ms；精确 lookup P95 0.4108 ms；引擎逐键 P95 8.3129 ms，
最大 10.8951 ms；空 router clone 均值 53 ns。
这不是 TSF/绘制端到端时延，也不是多宿主内存或通用硬件保证。

## 制品

真实 MSVC、Inno Setup 6.7.3 编译成功，仍为未签名测试包。

| 文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `flower-0.4.0-windows-x64.zip` | 3,166,241 | `ca2c72b38fdca4767ddf7c5a2ac44ef384c56350273ee92f790330e28f7b15b7` |
| `flower-0.4.0-windows-x64-setup.exe` | 3,348,086 | `8f0fa805b3da09c03ba9e9fb8302b5a975cf8f8a9d8f51f0e3b055d16d6664a0` |

85 个 payload（含 SHA256SUMS）、全部包内外哈希、源 ZIP 关联、词组分区与完整许可、
源 README 与打包快照、DLL 内嵌本次单字/core 数据且不嵌 optional 数据均核验。
两个 EXE 的 `--help`、显式 Unicode 输出及非法标量拒绝通过；三个 PE 共 27 张图标
匹配源 ICO。0.3.0 ZIP/EXE 重新核对哈希保持不变。

使用新包中的真实 `check-install-path`，本机
`D:\Flower-0.4.0-readonly-check` 和 Program Files 下的缺失目标均通过；
检查后目标仍不存在。卷根、UNC、Windows 系统树目标正确拒绝。
未运行 `prepare-install-path`、register、任何真实用户词典命令或安装器。

## 未覆盖与另一台机器复测

- 管理员新建受保护目录及实际安装/卸载（特别是 D 盘、空格/中文路径）；
- 不同宿主的简拼候选、全拼/简拼切换、连续选择、取消及 GUI/DPI；
- 真实宿主的 input scope 与可选本地学习；
- 远端 CI、签名发行、真实磁盘满、写入中途崩溃/系统掉电耐久性。

本轮未关闭用户应用、注销、修改已有目录 ACL、机器注册、默认输入法或真实用户配置。
下一次实机反馈须记录版本、目录和宿主，不能把此处自动检查当成桌面已验收。
