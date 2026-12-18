## WishRoute CLI / GUI 共享消息资源（zh-CN）
## 位置约定：teksilo 的 tr! 宏在编译期读取 <manifest>/locales/en-US/ 目录做键校验。

app-title = 随心路由 · 网络接口策略管理器

error-permission-denied = 权限不足：需要提权后才能修改网络设置
error-unsupported-operation = 不支持的操作：{ $detail }
error-interface-not-found = 接口不存在：{ $detail }
error-invalid-target = 无效目标：{ $detail }
error-rule-not-found = 规则不存在：{ $detail }
error-execution-failed = 执行失败：{ $detail }
error-non-convergent = 状态未收敛：{ $detail }
error-plugin-load-failed = 插件加载失败：{ $detail }
error-abi-mismatch = ABI 版本不匹配：{ $detail }
error-config-error = 配置错误：{ $detail }
error-elevation-cancelled = 已取消 UAC 确认，操作未执行。
error-elevation-failed = 提权失败：{ $detail }
error-unknown = 未知错误：{ $detail }

cmd-list-header = 网络接口列表
cmd-list-default = 默认
cmd-list-up = 已启用
cmd-list-down = 已断开
cmd-list-empty = 未找到网络接口。
cmd-list-hidden-bindings = （已收起 { $count } 条驱动过滤器绑定，用 --verbose 查看全部）

cmd-status-default = 默认接口
cmd-status-default-none = （无）
cmd-status-rules = 目标规则
cmd-status-no-rules = （暂无目标规则）

cmd-set-default-applied = 默认接口已切换为 { $interface }。
cmd-rule-add-applied = 规则已添加：{ $target } → { $interface }
cmd-rule-remove-applied = 规则已删除：{ $rule }
cmd-rule-enable-applied = 规则已启用：{ $target }
cmd-rule-disable-applied = 规则已停用：{ $target }（配置中保留定义）
cmd-rule-apply-none = 所有启用的规则都已在系统中生效，无需重新下发。
cmd-rule-apply-applied = 已重新下发 { $count } 条规则。
cmd-rule-persist-applied = 规则已保存到配置：{ $target } → { $interface }
cmd-rule-list-header = 持久化规则
cmd-rule-list-empty = （暂无持久化规则）
cmd-rule-state-active = 生效中
cmd-rule-state-disabled = 已停用
cmd-rule-state-stale = 已失效（系统中不存在）
cmd-report-header = 执行报告
cmd-report-applied = 已应用
cmd-report-failed = 失败：{ $reason }
cmd-report-rejected = 已拒绝：{ $reason }
cmd-report-non-convergent = 未收敛：{ $reason }
cmd-compensation-succeeded = 已补偿：系统恢复到执行前状态。
cmd-compensation-failed = 补偿失败：{ $reason }
cmd-compensation-not-needed = 无需补偿。

cmd-gui-pending = 图形界面已接入 Teksilo 窗口。

cli-elevation-sudo = 需要管理员权限，请使用 sudo 重新运行此命令。
gui-elevation-required = 需要管理员权限，将弹出图形授权对话框。

gui-app-title = 随心路由 · 网络接口策略管理器
gui-interfaces = 网络接口
gui-default-interface = 默认网络接口
gui-set-default = 设为默认
gui-rule-target = 目标 IP / 网段
gui-rule-interface = 出口接口
gui-rule-metric = Metric
gui-rule-id = 规则 ID
gui-add-rule = 添加规则
gui-remove-rule = 删除规则
gui-rules = 目标规则
gui-refresh = 刷新
gui-language = 语言
gui-status-need-elevation = 需要管理员权限才能修改网络设置。
gui-status-rule-added = 规则已添加：{ $target } → { $interface }
gui-status-rule-removed = 规则已删除：{ $rule }
gui-status-default-changed = 默认接口已切换为 { $interface }
gui-status-idle = 就绪。
gui-status-refreshed = 接口列表已刷新。
gui-unsupported-policy-rule = 当前平台没有独立的策略规则表，将使用静态路由实现。

## ---- UI 重设计（方案 A）：导航 / 总览 / 接口 / 规则 / 设置 ----
gui-nav-overview = 总览
gui-nav-interfaces = 网络接口
gui-nav-rules = 路由规则
gui-nav-settings = 设置
gui-overview-sub = 当前网络状态与策略摘要
gui-overview-card-default = 当前默认出口
gui-overview-card-rules = 目标规则
gui-overview-card-backend = 后端
gui-overview-none = （未设置默认出口）
gui-overview-rules-summary = { $total } 条 · { $active } 条生效中
gui-overview-recent = 最近操作
gui-overview-quick = 快捷操作
gui-overview-refresh-all = 刷新全部
gui-overview-manage-rules = 管理规则
gui-hist-success = 成功
gui-hist-failure = 失败
gui-hist-info = 信息
gui-interfaces-sub = 点击行尾「设为默认」切换全局默认出口
gui-iface-count = { $count } 个接口
gui-iface-current-default = 当前默认
gui-rules-sub = 目标 IP / 网段 → 指定出口接口的策略路由
gui-rules-col-enabled = 启用
gui-rules-col-system = 系统状态
gui-rules-col-action = 操作
gui-metric-none = —
gui-add-rule-hint = 为目标 IP / 网段绑定出口接口；Metric 留空使用系统默认。
gui-rule-target-placeholder = 例如 1.1.1.0/24 或 8.8.8.8
gui-rule-metric-placeholder = 留空使用系统默认
gui-cancel = 取消
gui-confirm-add = 添加
gui-confirm-delete = 删除
gui-delete-rule-title = 删除规则
gui-delete-rule-text = 确定删除规则 { $target } → { $interface } 吗？将同时从系统路由表中移除。
gui-error-no-interface = 请选择出口接口
gui-settings-sub = 界面语言与后端信息
gui-settings-backend = 后端
gui-settings-language-desc = 切换后立即生效并持久化到配置文件
gui-settings-version = 版本
gui-app-version = wishroute { $version }

## ---- 网卡可辨识性 / 可用性判定 / 自动刷新 ----
gui-iface-kind-wifi = Wi-Fi
gui-iface-kind-ethernet = 有线
gui-iface-kind-loopback = 回环
gui-iface-kind-tunnel = 隧道
gui-iface-kind-virtual = 虚拟网卡
gui-iface-kind-cellular = 蜂窝
gui-iface-kind-dialup = 拨号
gui-iface-kind-other = 其它
gui-iface-kind-binding = 驱动绑定
gui-iface-count-hidden = { $count } 个接口（已收起 { $hidden } 条驱动绑定）
gui-iface-dormant = 就绪中
gui-iface-network = 网络
gui-iface-gateway = 网关
gui-iface-blocked-down = 链路未就绪
gui-iface-blocked-no-gateway = 无 IPv4 网关
gui-iface-blocked-other = 当前不可设为默认
gui-iface-refresh-failed = 刷新失败：{ $detail }（下方列表可能是过期数据）
gui-status-waiting-uac = 正在等待 UAC 授权，请稍候……
gui-rules-reapply = 重新下发失效规则
gui-rules-reapply-none = 没有需要重新下发的规则。
gui-status-rules-reapplied = 已重新下发 { $count } 条规则。
gui-settings-refresh = 状态刷新
gui-settings-auto-refresh = 自动刷新
gui-settings-auto-refresh-desc = 每 5 秒重新读取网卡与路由，插拔网线 / 重连 Wi-Fi 后无需手动点刷新
gui-status-auto-refresh = 自动刷新已{ $enabled }。
gui-auto-refresh-on = 开启
gui-auto-refresh-off = 关闭
