# Linux / IBus

Flower 在 Linux 上是 IBus 的简体中文拼音引擎。它与 Windows 版本使用同一套
离线 Rust 引擎和内置词库。预编辑和候选窗通过 IBus 显示，不注册全局键盘钩子，
也不会替换桌面当前的默认输入源。

## 在 Ubuntu 桌面安装

Ubuntu 的 GNOME 桌面可通过 IBus 把 Flower 添加为输入源。Flower 不是独立窗口，
安装后从系统的输入源菜单切换。若已下载匹配 CPU 架构的 `flower-ibus` `.deb`，
在下载目录运行：

```sh
sudo apt install ./flower-ibus_0.5.25_amd64.deb
```

`amd64` 对应 Intel/AMD 64 位。安装完成后注销并重新登录，再打开
「设置 → 键盘 → 输入源 → ＋」，选择「中文（简体）→ Flower Pinyin」。
可以在添加窗口搜索 `Flower`；若没直接显示，先展开「其他」或中文分类。
用 `Super+Space` 切换，在文本编辑器里输入 `nihao` 并按空格，应得到 `你好`。
其他 IBus 桌面可用 `ibus-setup` 添加；使用 Fcitx5 的桌面需先切换到 IBus。
不需要在 GNOME 会话中手工运行 `flower-ibus` 或全局设置 `GTK_IM_MODULE`。

卸载前可先从系统输入源列表移除 Flower，然后运行 `sudo apt remove flower-ibus`。
安装包不会修改默认输入源、不会重启用户的 IBus 会话，也不会删除用户设置。

## 在 Ubuntu 上构建安装包

建议在需要支持的最老 Ubuntu 版本上构建，例如 Ubuntu 22.04 LTS（IBus 1.5.26）。
在 Flower 仓库根目录、使用普通用户和 Rust stable 执行：

```sh
sudo apt install build-essential pkg-config libibus-1.0-dev dpkg-dev python3
rustup component add rust-docs
python3 scripts/package-ubuntu.py
```

输出到 `dist/flower-ibus_<版本>_<架构>.deb`，可用 `--output-dir` 改路径。
脚本原生构建 `flower-ibus`、检测 ELF 运行依赖，并附带 Rust 依赖及标准库许可正文。
当前版本内置词库的部分新增数据尚未核定公开再分发条件，生成的包仅供本地测试；
详见 [词库分发说明](distribution.md) 和包内 `THIRD-PARTY-NOTICES.md`。
在较新的 Ubuntu 上构建时，生成的包可能依赖较新的系统库，不能据此承诺向下兼容。
不要混用 `.deb` 与下面的手动安装方式；若曾使用 `sudo make install-ibus`，
请在安装 `.deb` 前先用相同 `PREFIX` 手动卸载一次。

## 从源码手动安装

需要 Rust stable、C 编译器、`make`、`pkg-config`、IBus 1.5.26 或更新版本及其开发头文件。
例如在 Debian / Ubuntu 上：

```sh
sudo apt install build-essential pkg-config ibus libibus-1.0-dev
make ibus
sudo make install-ibus
```

以上命令从 Flower 仓库根目录运行。构建也可用
`cargo build --locked --release --features linux-ibus --bin flower-ibus`；
不启用该 feature 时，普通 `cargo test` 和 Windows 构建不依赖 IBus。

默认安装到 `/usr/libexec/flower-ibus` 和 `/usr/share/ibus/component/flower.xml`。
打包时可用 `make install-ibus DESTDIR=/path/to/staging`，在不修改本机的情况下写入
暂存目录。`PREFIX` 可以覆盖 `/usr`；使用非默认前缀时，需让 IBus 扫描对应的
`share/ibus/component` 目录。

安装后按上面的桌面步骤添加输入源。用 `sudo make uninstall-ibus` 可移除上述
两个文件，不会删除用户设置。

## 输入与设置

输入 `nihao` 后，可用数字键选词、空格或 Enter 提交高亮候选、方向键移动高亮，
并用 PageUp/PageDown、减号和等号或小键盘减号和加号翻页。小键盘数字也可选词。
需要用 Shift 输入数字的键盘布局也能直接选词。Shift 加小键盘加减号由应用处理。
开启 Caps Lock 后英文字母保持键盘布局给出的大小写。组词中输入这类字母时，
会先提交原始拼音，再追加英文字母，且不学习。组词时输入逗号等标点可将候选和中文标点一起上屏。未组词时，句点、冒号和斜线等
仍由应用处理，方便输入小数和时间。也可在 IBus 候选面板点击候选。Ctrl、Alt、Super 等组合键直通应用。

Escape 或退格至空可取消当前组词，同一输入框内的引号仍然配对。输入框失焦、应用重置输入、
停用输入法或进入密码及 PIN 栏时，会丢弃未提交的组词，清除临时上下文。下一个输入框的单引号从左引号开始。
在 IBus 标记为密码或 PIN 的字段不启动组词。

设置文件为 `$XDG_CONFIG_HOME/flower/settings.json`；未设置有效的绝对
`XDG_CONFIG_HOME` 时使用 `~/.config/flower/settings.json`。可按需创建：

```json
{
  "candidate_page_size": 5,
  "enter_literal": false,
  "arrows_edit": false,
  "emoji_candidates": true
}
```

将 `enter_literal` 设为 true 可用 Enter 提交原始输入，将 `arrows_edit` 设为 true
可用左右键编辑拼音，将 `emoji_candidates` 设为 false 可关闭颜文字候选。

IBus 会话使用与 Windows 新用户相同的内置词频和整句排序，也支持简拼和离线拼写纠错。
例如输入 `womenxuanzainalijianmian` 可用空格提交“我们选在哪里见面”。
这些排序规则在本地运行，IBus 适配器不读写个人学习记录，也不启动 AI 服务。

默认每页 7 项。Linux 上页大小最多为 9 项，保证每项都有数字键，超过 9 的有效
值按 9 项处理，配置不存在或无效时使用默认值。设置在引擎实例创建时读取；
修改后可重启 IBus 以确保生效。主题由 IBus 面板或桌面控制，`theme` 字段不
影响 Linux 界面；`flower-settings` 图形程序仍仅支持 Windows。

## 验证

`cargo test --locked --features linux-ibus` 验证适配器和共享引擎；
`make test-ibus` 使用隔离的 D-Bus/IBus 会话验证组件发现、按键、预编辑、
候选和提交，不改动当前输入源。安装包可用
`sh scripts/test-ubuntu-desktop.sh path/to/flower-ibus.deb` 在独立的 Xvfb
显示上测试 GTK 3 输入（需要 `ibus ibus-gtk3 libglib2.0-bin dbus xvfb xauth xdotool yad`）。
真实 GNOME 会话仍应检查输入源列表、Wayland 下的应用输入，以及候选面板外观及位置。
