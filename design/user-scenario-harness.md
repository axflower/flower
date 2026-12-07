# 用户场景测试框架（quality/）

## 目标与非目标

目标：用真实用户的输入习惯驱动输入法，量化"用户为了得到想要的字要付出多少代价"，
并在 CI 里守住这条线。

非目标：

- 不替代 `src/` 与 `tests/` 里的单元/集成测试，也不需要真实 Windows 桌面、TSF 注册或真实按键。
- 不修改产品代码；场景暴露的产品问题用 `known_issue` 记录并上报，不在框架里"修好"或放宽断言。
- 不进入产品构建与发行包（见下节）。

## 隔离契约

框架是**树外 crate**：`quality/Cargo.toml` 自带 `[workspace]`，因此仓库根的
`cargo build` / `cargo test` / `cargo clippy` 不会编译它；产物落在 `quality/target`。
`scripts/package.py` 与 `scripts/installer.py` 不引用它，发行 ZIP/安装器不可能带上场景文件。

这些约束由 `flower-sim guard`（以及 `quality/tests/isolation.rs`）静态校验：
根 `Cargo.toml`、`build.rs`、打包/安装脚本、`src/**`、`tests/**` 中不得出现
`flower-quality` / `flower-sim` / `quality/corpora` / `quality/src`；
`quality/Cargo.toml` 必须保留自己的 `[workspace]`；`.gitignore` 必须忽略 `/quality/target/`。
CI 另用 `cargo metadata --no-deps` 复核产品工作区里没有该包。

## 结构

```
quality/
  src/model.rs     场景数据模型（profile / seed / step / expect）
  src/host.rs      模拟宿主 + 一个输入会话（平台链路的忠实复刻）
  src/runner.rs    执行场景并断言"用户看到什么"
  src/metrics.rs   套件指标、阈值、基线回归
  src/corpus.rs    语料加载与严格字段校验（未知字段直接报错）
  src/report.rs    JSON / Markdown 报告
  src/fuzz.rs      带种子的随机输入与不变量检查
  src/perf.rs      逐键延迟（含冷启动首键）
  src/guard.rs     隔离守卫
  src/bin/flower-sim.rs  CLI：run / list / guard / fuzz / perf / all
  corpora/         场景语料（JSONL，按套件分目录）
  thresholds.json  各套件最低体验门槛
  baseline.json    已接受的体验基线（回归门禁）
  tests/           cargo test 入口：场景、阈值、基线、隔离、随机输入、延迟
```

## 模拟器如何复刻平台链路

`Host` 按平台层的真实顺序工作，而不是直接调用内部函数：

1. 按键进入会话（`PinyinSession::process_key`）。
2. 引擎返回错误时，**恢复上一个会话状态并把按键交给应用**（平台在
   `apply_engine_key` 里恢复旧上下文并返回 `FALSE`）。可打印字符因此进入模拟文档，
   `rejected_keys` / `last_error_contains` 可断言。
3. 英文模式下不消耗任何按键，字符、空格、回车、退格按最小编辑器语义作用于文档。
4. 有提交且宿主编辑成功时，把 `pending_promotions` / `pending_phrase_learning` /
   `pending_learning` 通过 `DictionaryStore::commit_selection_if_generation` 落盘，
   再把 `rankings` / `ranking_snapshot()` / 自动词组词典回灌给会话。
5. 宿主编辑被拒绝（`host_edit_succeeds: false`）时不落盘，文档也不变。
6. 词典拒绝某批学习（如单个排序订单超过 4096 个候选）时**不致命**：记录
   `dictionary_rejected` 与诊断信息，输入继续。
7. `restart` 用磁盘上的个人词典重建会话，模拟重启或换窗口。

个人词典永远写在 `FLOWER_QUALITY_SCRATCH`（默认系统临时目录）下，绝不打开真实用户词典。

## 指标、阈值与基线

每个 `probe` 记录"想要的词"出现在哪里：首选命中率 `top1_rate`、首屏可达率
`first_page_rate`、平均/95 分位排名、每字击键数 `mean_keystrokes_per_char`。
`probe` 可声明 `missing_ok`（故意测错误输入，目标词本就不该出现）与 `chars`
（混输时覆盖分母），`mark` 可重置击键计数。

阈值按套件语义分别标定（`quality/thresholds.json`）：

- 日常文本套件（`daily_chat`、`office_writing`、`punctuation`、`numbers_symbols`、
  `script_conversion`、`mixed_cn_en`）用高门槛，因为它们就是用户每天的输入。
- 机制类套件（`candidates_paging`）故意探测难找的同音字，排名门槛关闭，只靠基线防回归。
- 纠错与 AI 套件（`typos_correction`、`ai_assist`、`habits_learning`、`shift_english`、
  `editing_keys`）的首选率天然偏低或击键数天然偏高，门槛按"恢复代价"设定。
- `limits_privacy` 不做排名探测，只断言边界与隐私行为。

真正的回归防线是 `quality/baseline.json`：任何套件的指标比基线差（失败数增加、
目标词缺失增加、首选/首屏下降、平均排名或每字击键上升超过容差）都会让 CI 变红。
有意改进后用 `flower-sim run --update-baseline` 刷新。

## 已知产品限制

场景暴露的产品问题以 `known_issue` 保留：断言照常执行并出现在报告的
"Known product limitations" 段，但不判失败、不计入体验指标、也不影响退出码。
当前记录见本轮交付报告（`quality-report.md` / `quality-report.json`）。

## CI

`.github/workflows/user-scenarios.yml` 独立于打包 workflow，不改动产品构建与打包：

1. `cargo metadata` 复核产品工作区不含框架；
2. `flower-sim guard` 隔离守卫；
3. `cargo clippy --all-targets -- -D warnings`；
4. `flower-sim run`（全量场景 + 阈值 + 基线，产出 JSON/Markdown 报告并上传）；
5. `flower-sim fuzz`（随机输入）；
6. `flower-sim perf --release`（逐键延迟）；
7. `cargo test`（同一批检查的测试入口）。

## 覆盖边界

已覆盖：引擎与个人词典层面的真实使用链路，包括标点、翻页、选词、编辑键、
Shift/英文直通、中英混输、数字符号、简繁、AI 候选、学习与自适应、重启、
长度上限、页大小极值、宿主拒绝提交、词典拒绝学习。

未覆盖（需要平台级手段，不在本框架内）：真实 Windows 按键与键盘布局映射、
TSF 宿主差异（如开始菜单输入框）、候选窗真实布局/截断/DPI、真实 AI 的异步竞态、
应用是否真的执行了透传的快捷键。
