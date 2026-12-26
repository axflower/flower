<p align="center">
  <img src="assets/flower.png" width="128" alt="Flower 樱花图标">
</p>

<h1 align="center">Flower</h1>

<p align="center">适用于 Windows（TSF）和 Linux（IBus）的离线拼音输入法。</p>

## 输入与选词

- 支持全拼、简拼、混拼和连续组句。可以用单引号明确分音，例如 `xi'an`。
- 按空格提交首选，按数字选择候选，也可以分段选词。按 Esc 取消当前输入。
- 一次组词最多输入 128 个拼音字母和分隔符，包含已分段选词的原拼音。达到上限后，可以退格修改或先提交再继续。
- 结合上下文和本地选词记录调整候选，支持个人词典、专业词库和简繁转换。
- 在 Windows 设置窗口中可以调整候选数量、主题和皮肤，管理词典、学习记录与快捷键。
- 录制 AI 扩写或特殊符号快捷键时，单按 Backspace 或 Delete 可停用该快捷键，按 Esc 可取消录制。修改或恢复默认后请点击“保存”。

## 离线与在线功能

日常拼音输入无需联网。Windows 完整安装包附带本地纠错模型。个人词典和学习记录保存在本机。

Windows 还提供可选的在线帮写、润色和扩写，默认关闭。启用后，写作请求会将输入的要求或所选文字发送给你配置的模型服务。请勿提交敏感信息。

## 安装与使用

从 [GitHub Releases](https://github.com/axflower/flower/releases/latest) 下载 Windows 安装包。安装后从开始菜单运行“启动 Flower”，按 `Win + Space` 切换输入法。打开“Flower 设置”可管理配置和检查更新。

Windows 安装、升级、卸载和构建方法见[分发说明](docs/distribution.md)。项目实现与行为约定见[设计文档](design/)。

## 许可

程序代码采用 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 许可证。字词数据和模型各有独立的许可与归属说明，详见分发包。
