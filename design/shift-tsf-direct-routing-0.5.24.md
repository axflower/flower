# 0.5.24：开始菜单的直接 TSF 按键兼容

用户实测 0.5.23 在 Edge 可用，Windows 开始菜单搜索框仍不能用 Shift 切换。只读模块查询确认本机 SearchHost 和 Edge 都加载 `0.5.23-cb8b23dce473/flower.dll`，当前 COM 路径也一致，不能再归因旧 DLL。0.5.23 的线程消息队列回归只证明 WM_KEY 通路，不覆盖不经这条通路的 TSF 按键投递。

## 决定

保留已在 Edge 实测有效的 WH_GETMESSAGE，同时为直接调用 ITfKeyEventSink 的宿主补兼容通路。两路共用实际观察函数，在同一个激活、context、focus epoch、context generation、按键身份、方向和 repeat 身份下去重。取消 0.5.23 设计中“只能有一条生产观察来源”和“预测 TRUE 就一定吞键”的绝对表述。

微软 ITfKeystrokeMgr::TestKeyDown/TestKeyUp 的宿主示例先看预测是否需要调用实际 KeyDown/KeyUp，再看实际返回值决定是否交给应用。兼容通路只请求必要的实际回调；返回 TRUE 的预测仍不改手势、模式或文档，实际回调在处理后返回 FALSE，让修饰键及原生组合继续到应用。文档：https://learn.microsoft.com/en-us/windows/win32/api/msctf/nf-msctf-itfkeystrokemgr-testkeydown 和同接口 testkeyup。

- 队列已经观察过同一事件时不额外请求 TSF 回调；实际回调即使到达也不重复推进。
- 没有队列观察时，对 Shift/修饰键、Caps，以及已有待释放手势需要观察的取消键，请求真实回调。
- 真正的 OnKeyDown/OnKeyUp 才更新历史或切模式；预测可以重复调用且无副作用。
- 待释放的英文 Shift 后接字母、控制键或其它组合，也须获得实际取消回调，不能只接 Shift 自身。
- 焦点、context、激活或世代改变后，旧观察记录不再匹配。repeat 仍不能在失焦后重新建立手势。
- 不新增全局键盘钩子、按键注入或权限放宽。线程键态查询仍按原规则保守处理，不把查询失败当作单独 Shift。
- 既有完整拼音提交、不学习、Caps 覆盖与实际事件消费规则保持。

## 验证

先补完全不投递 WM_KEY 的两阶段 TSF 回归，证明旧版预测不请求实际 Shift 导致模式不切；再修复。覆盖左右 Shift 双向切换、预测重复、英文 Shift+字母、Ctrl 组合、原始拼音提交、失焦/repeat，以及队列与 TSF 同一事件的双路去重。复用 0.5.23 的消息队列回归保护 Edge。

这证明两条原生接口通路，不冒充开始菜单真实硬件验收。实际 SearchHost 路径须由安装后现场复测确认。用户已授权修改完成后直接构建完整 x64 ZIP/EXE，但本轮不自动安装、注册、重启或结束 SearchHost，不改用户配置、不发布。
