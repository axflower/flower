# GitHub词库接入

## 可选的跨架构索引复用

默认构建会完整生成词库。构建两个 Windows 目标时，可在第一次构建前将环境变量 `FLOWER_INDEX_SHA256` 设为 `record`。成功生成并校验索引后，构建日志会给出 SHA-256 和输出目录 `OUT_DIR`。后续构建把这次可信日志中的摘要设置为 `FLOWER_INDEX_SHA256`，把该目录的绝对路径设置为 `FLOWER_INDEX_DIR`。不要从未核实的缓存目录本身获取摘要。

复用前会核对生成器代码、锁文件和构建清单（略去 Flower 自身的版本行）、实际字词表和分类数据、拼写种子、搭配表及索引等五份输出。任何不匹配均回到完整生成。图标及清单资源仍按目标编译。关闭复用时清除这两个环境变量。

## 当前接入状态

词库已更名为`flower-dict 0.2.0`，仓库为`https://github.com/axflower/flower-dict.git`。Flower已通过正常Cargo解析更新锁文件，固定实际Git提交`fd8ff39720e99dd8ff36f89d14352459d44afe82`。保留完整词库，不拆分多个crate，不再要求先发布到crates.io。

```toml
flower-dict = { git = "https://github.com/axflower/flower-dict.git", branch = "main", version = "=0.2.0" }
```

Rust引用使用`flower_dict`。Cargo.toml限定包版本和分支，Cargo.lock绑定实际提交；正常构建没有本地path或patch覆盖。主程序与 quality 的锁文件使用同一提交。独立更新包中的实用词快照与依赖默认表逐字节比对，打包时另校验目录与覆盖统计文件的大小和摘要。

真实Git依赖下已通过`cargo check --locked --offline --all-targets`和新增词条消费测试：“人工智能与大数据”可通过全拼、首字母简拼和混拼选词提交。Python资产解析器也已使用实际Cargo metadata验证来源。此前完整本地预检在相同源码/数据下有效，来源切换后补上述集成检查，不重复执行无关模型或桌面验收。

## 完整数据与消费者边界

独立词库维护数据、来源通知、覆盖报告及离线生成器，保持零第三方Rust运行依赖。本次锁定的 0.2.0 共有 22 张公开拼音表、20 张默认表、2,112,695 个默认拼音词对和 2,168,715 个不同词目。默认表 `practical` 提供 120 个实用词。自动读音与既有读音、非拼音文本及待补项分别标记；消费者不应把完整词目收录当作全部可靠拼音标注。此前已接入项目人工表`recent`（MIT，1,288个词对，覆盖近年网络与日常高频词组）和rime-ice来源表（GPL-3.0-only）；两者都不改变既有`NOASSERTION`数据的权利状态。

Flower读取`DEFAULT_TSV`等静态接口，负责索引、全拼/简拼/混拼解码、候选排序、学习及TSF。Python验包器通过Cargo metadata中Flower根manifest与直接依赖package ID定位`flower-dict 0.2.0`，支持依赖别名，拒绝缺失、歧义、错误版本或错误根身份。它不猜兄弟目录、不扫描Cargo缓存、不读取真实用户词典。

## rime-ice 权重带来的排序变化

rime-ice 来源表把大量词对的权重提升到真实语料尺度（项目上限8192），Flower的排序随之变化。用3528个拼音输入对比升级前后的首选：347个首选发生变化，绝大多数是改善（例如`健康吗`→`健康码`、`王虹`→`网红`、`太苦啦`→`泰裤辣`）。

两处是行为变化而不是单纯改善，已按新词库实测重新校准相关测试并记录在此：

- 个人选词仍然有效，但一次选择不再足以压过来源权重差距较大的同音词。`靠后`（203）与`考后`（21）需要重复选择多次才能翻盘；引擎的个人加分上限没有改动。
- 个别错字输入的组合结果改变，例如`…shangbann`由`上班嗯`变为`上把嗯嗯`，错字修复目标随之调整。

如需恢复“一次选择即可翻盘”，需要单独调整引擎个人加分或词库权重尺度，不属于本次词库接入范围。

## 远端同步及验证

1. 在GitHub将原词库仓库更名为`flower-dict`，并同步更改后的包名、示例和测试。不得仅修改仓库URL而保留旧Cargo包名。
2. 在Flower根目录正常运行Cargo解析，更新Cargo.lock；确认元数据中的包名为`flower-dict`、版本为`0.2.0`，source来自目标GitHub仓库并包含实际提交。
3. 运行受影响的构建、词典/引擎测试和Python消费者检查，确认没有本地覆盖。依赖已经获取后再用`--locked --offline`复验。
4. 只有实际远端内容与lock来源验证后，才报告GitHub接入完成。提交与推送由维护者核对最终差异后执行，不自动改用户Git索引或读取凭据。

```powershell
cargo metadata --format-version 1
cargo check --locked --all-targets
cargo test --locked --lib
python -m unittest scripts.test_package.DictionaryResolutionTests
```

GitHub依赖不经过crates.io的10MiB单包上传通道；完整数据的下载量、编译产物和索引内存仍需按实际规模评估。无需额外运行时下载数据。

## 历史接入与分发

0.1.0以旧名`flower-dictionary`发布于crates.io；当时registry校验值为`2b7e0eed72e32737ed72ddc83d57b69128f141d71d932edd210d4d9e6b9fc634`，默认词对201,109。该历史证据不证明本轮Git迁移已经完成，也不作为当前包名或来源要求。

数据和代码仍遵守各自现有通知，具体许可状态见词库NOTICE及完整正文。改名和使用Git不会改变数据权利或原有分发门禁。Windows发行ZIP及安装器需要独立验收，本次源码接入不隐含已交付新的安装包。
