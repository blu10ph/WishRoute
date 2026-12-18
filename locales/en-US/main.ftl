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
cmd-list-hidden-bindings = ({ $count } NDIS filter bindings hidden; use --verbose to show all)

cmd-status-default = Default interface
cmd-status-default-none = (none)
cmd-status-rules = Target rules
cmd-status-no-rules = (no target rules)

cmd-set-default-applied = Default interface is now { $interface }.
cmd-rule-add-applied = Rule added: { $target } → { $interface }
cmd-rule-remove-applied = Rule removed: { $rule }
cmd-rule-enable-applied = Rule enabled: { $target }
cmd-rule-disable-applied = Rule disabled: { $target } (kept in config)
cmd-rule-apply-none = Every enabled rule is already present in the system table.
cmd-rule-apply-applied = Re-applied { $count } rule(s).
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

## ---- UI redesign (Plan A): navigation / overview / interfaces / rules / settings ----
gui-nav-overview = Overview
gui-nav-interfaces = Interfaces
gui-nav-rules = Rules
gui-nav-settings = Settings
gui-overview-sub = Current network state and policy summary
gui-overview-card-default = Current default egress
gui-overview-card-rules = Target rules
gui-overview-card-backend = Backend
gui-overview-none = (no default egress set)
gui-overview-rules-summary = { $total } total · { $active } active
gui-overview-recent = Recent activity
gui-overview-quick = Quick actions
gui-overview-refresh-all = Refresh all
gui-overview-manage-rules = Manage rules
gui-hist-success = OK
gui-hist-failure = FAIL
gui-hist-info = INFO
gui-interfaces-sub = Click "Set as default" on a row to switch the global default egress
gui-iface-count = { $count } interface(s)
gui-iface-current-default = Current default
gui-rules-sub = Policy routes binding a target IP/CIDR to an egress interface
gui-rules-col-enabled = Enabled
gui-rules-col-system = System state
gui-rules-col-action = Actions
gui-metric-none = —
gui-add-rule-hint = Bind an egress interface to a target IP/CIDR; leave metric empty for the system default.
gui-rule-target-placeholder = e.g. 1.1.1.0/24 or 8.8.8.8
gui-rule-metric-placeholder = empty = system default
gui-cancel = Cancel
gui-confirm-add = Add
gui-confirm-delete = Delete
gui-delete-rule-title = Remove rule
gui-delete-rule-text = Remove rule { $target } → { $interface }? It will also be removed from the system routing table.
gui-error-no-interface = Please select an egress interface
gui-settings-sub = UI language and backend information
gui-settings-backend = Backend
gui-settings-language-desc = Takes effect immediately and persists to the config file
gui-settings-version = Version
gui-app-version = wishroute { $version }

## ---- NIC readability / eligibility / auto refresh ----
gui-iface-kind-wifi = Wi-Fi
gui-iface-kind-ethernet = Wired
gui-iface-kind-loopback = Loopback
gui-iface-kind-tunnel = Tunnel
gui-iface-kind-virtual = Virtual NIC
gui-iface-kind-cellular = Cellular
gui-iface-kind-dialup = Dial-up
gui-iface-kind-other = Other
gui-iface-kind-binding = Driver binding
gui-iface-count-hidden = { $count } interface(s) ({ $hidden } driver bindings hidden)
gui-iface-dormant = Ready...
gui-iface-network = Network
gui-iface-gateway = Gateway
gui-iface-blocked-down = link not ready
gui-iface-blocked-no-gateway = no IPv4 gateway
gui-iface-blocked-other = cannot host the default route right now
gui-iface-refresh-failed = Refresh failed: { $detail } (the list below may be stale)
gui-status-waiting-uac = Waiting for UAC approval...
gui-rules-reapply = Re-apply stale rules
gui-rules-reapply-none = No rule needs re-applying.
gui-status-rules-reapplied = Re-applied { $count } rule(s).
gui-settings-refresh = State refresh
gui-settings-auto-refresh = Auto refresh
gui-settings-auto-refresh-desc = Re-read NICs and routes every 5 seconds, so plugging in or reconnecting needs no manual refresh
gui-status-auto-refresh = Auto refresh { $enabled }.
gui-auto-refresh-on = enabled
gui-auto-refresh-off = disabled
