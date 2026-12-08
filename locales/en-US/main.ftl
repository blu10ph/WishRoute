## WishRoute CLI / GUI 共享消息资源（en-US）
## 位置约定：teksilo 的 tr! 宏在编译期读取 <manifest>/locales/en-US/ 目录做键校验。

app-title = Network Interface Policy Manager

error-permission-denied = Permission denied: elevation required to modify network settings
error-unsupported-operation = Unsupported operation: { $detail }
error-interface-not-found = Interface not found: { $detail }
error-invalid-target = Invalid target: { $detail }
error-rule-not-found = Rule not found: { $detail }
error-execution-failed = Execution failed: { $detail }
error-non-convergent = State did not converge: { $detail }
error-plugin-load-failed = Plugin load failed: { $detail }
error-abi-mismatch = ABI version mismatch: { $detail }
error-config-error = Configuration error: { $detail }
error-elevation-cancelled = UAC confirmation was cancelled; the operation was not executed.
error-elevation-failed = Elevation failed: { $detail }
error-unknown = Unknown error: { $detail }

cmd-list-header = Network interfaces
cmd-list-default = default
cmd-list-up = up
cmd-list-down = down
cmd-list-empty = No network interface found.

cmd-status-default = Default interface
cmd-status-default-none = (none)
cmd-status-rules = Target rules
cmd-status-no-rules = (no target rules)

cmd-set-default-applied = Default interface is now { $interface }.
cmd-rule-add-applied = Rule added: { $target } → { $interface }
cmd-rule-remove-applied = Rule removed: { $rule }
cmd-rule-enable-applied = Rule enabled: { $target }
cmd-rule-disable-applied = Rule disabled: { $target } (kept in config)
cmd-rule-persist-applied = Rule saved to config: { $target } → { $interface }
cmd-rule-list-header = Persisted rules
cmd-rule-list-empty = (no persisted rules)
cmd-rule-state-active = active
cmd-rule-state-disabled = disabled
cmd-rule-state-stale = stale (missing from system)
cmd-report-header = Execution report
cmd-report-applied = applied
cmd-report-failed = failed: { $reason }
cmd-report-rejected = rejected: { $reason }
cmd-report-non-convergent = not converged: { $reason }
cmd-compensation-succeeded = Compensated: previous state restored.
cmd-compensation-failed = Compensation failed: { $reason }
cmd-compensation-not-needed = No compensation needed.

cmd-gui-pending = The GUI is not wired up yet; it will arrive with the Teksilo integration.

cli-elevation-sudo = Administrator privileges are required. Please re-run this command with sudo.
gui-elevation-required = Administrator privileges are required; a graphical authorization prompt will appear.

gui-app-title = Network Interface Policy Manager
gui-interfaces = Interfaces
gui-default-interface = Default network interface
gui-set-default = Set as default
gui-rule-target = Target IP / CIDR
gui-rule-interface = Egress interface
gui-rule-metric = Metric
gui-rule-id = Rule ID
gui-add-rule = Add rule
gui-remove-rule = Remove rule
gui-rules = Target rules
gui-refresh = Refresh
gui-language = Language
gui-status-need-elevation = Administrator privileges are required to change network settings.
gui-status-rule-added = Rule added: { $target } → { $interface }
gui-status-rule-removed = Rule removed: { $rule }
gui-status-default-changed = Default interface changed to { $interface }
gui-status-idle = Ready.
gui-status-refreshed = Interface list refreshed.
gui-unsupported-policy-rule = This platform has no policy rule table; static routes are used instead.
