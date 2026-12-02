# 0.5.23：Shift 切换的线程消息观察

0.5.24 的 [直接 TSF 兼容决定](shift-tsf-direct-routing-0.5.24.md) 覆盖下方仅保留一条观察来源、
以及预测 TRUE 必然吞键的旧判断。WH_GETMESSAGE 通路继续保留，并与实际 TSF 回调按事件身份去重。

用户报告 0.5.22 单独按 Shift 无法切换英文。本次恢复既有交互：左右 Shift 单独按下松开切换中英文；中文组词时先完整提交原始拼音且不学习；Shift 组合、Caps Lock 覆盖、失焦或上下文改变不得误切换。取消安装目录 ACL 准入的 0.5.22 决定保持。

## 调查与验证边界

旧实现只有 ITfKeyTraceEventSink 会推进物理手势，OnTest/OnKey 对 Shift 都返回 FALSE。旧回归测试直接调用 Trace，再调用预测回调，不能证明操作系统会投递 Trace。

自建线程管理器成功订阅 Trace 后，隔离探针通过 ITfKeystrokeMgr 查询和取出本线程队列中的 Shift 消息，未获得 Trace 通知。该探针未注册真实 TIP，不能外推为所有宿主或故障机的硬件投递结论。新增原生回归从 PostThreadMessageW/PeekMessageW 进入生产观察器，检查消息未取出时不推进、取出后可以完成切换；它证明消息队列接线，不冒充真实桌面硬件验收。

直接把 Shift 预测改为 TRUE 会把本应透传的修饰键宣称为接管；在预测中改模式或提交文档会让重复查询产生行为。本次保持预测无副作用，以当前线程的消息观察覆盖该接线缺口。

## 当前机制

- 将生产 Trace 订阅替换为 WH_GETMESSAGE，仅绑定激活所在线程；不设置全局或低层键盘钩子，不注入键盘输入。
- 只处理 HC_ACTION、PM_REMOVE 的 WM_KEYDOWN/WM_KEYUP/WM_SYSKEYDOWN/WM_SYSKEYUP。PM_NOREMOVE、非键盘消息及错误代码不推进状态。
- 不修改 MSG、不返回消费结果，始终 CallNextHookEx；应用仍收到完整按下/松开。OnTest/OnKey 保持原有消费语义。
- 每个线程共用一个钩子，弱引用各激活观察器。回调取得强引用快照后释放注册表借用，再做 COM 查询及行为，避免重入借用冲突。
- 观察器仍检查 owner thread、activation token、processing、foreground、当前焦点 context，以及既有 epoch/generation、键盘快照和 Caps 状态。陈旧激活不能触发操作。
- 只保留一条生产物理观察通路，避免队列与 Trace 同时推进导致同一按下取消手势。现有直接驱动观察器的测试只保护状态机，不作为系统投递证据。
- 激活失败或停用时由 RAII 移除对应观察器；最后一个观察器释放钩子。回调持有对象存活登记，不记录按键文字或用户文档。

## 验收

真实本线程消息队列验证左右 Shift 双向切换、PM_NOREMOVE 无副作用、重复预测不改模式、英文和控制组合透传、组词还原不学习、重复/双 Shift/Caps/焦点与上下文失效，以及订阅释放和陈旧 token。复用已有原生大写、符号、快捷键和引擎回归，补足队列入口而不重复模拟生产算法。

按默认交付规则验证后构建 0.5.23 完整 Windows x64 ZIP 与 EXE，保留旧包。未经另行授权，不安装、注册、改用户配置或发布；隔离验证通过不等于故障机桌面验收通过。
