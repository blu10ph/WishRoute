//! 核心领域模型：接口、目标规则、变更计划、执行报告。
//!
//! 本模块是核心层的“唯一逻辑真相来源”所使用的纯数据类型，
//! 不含任何平台 `cfg`、UI 字符串或 I/O。

use std::fmt;
use std::net::IpAddr;

use ipnet::IpNet;
use serde::{Deserialize, Serialize};

/// 接口标识。核心层使用平台无关的接口名，平台适配层负责名称与
/// 平台原生索引（例如 Windows 的 InterfaceIndex）之间的映射。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct InterfaceId(pub String);

impl InterfaceId {
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for InterfaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// 规则标识：用于移除目标规则。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RuleId(pub String);

impl RuleId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RuleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// 目标地址类型（与 `Capabilities::supported_target_types` 对应）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TargetType {
    /// 单个 IP 地址。
    Ip,
    /// CIDR 网段。
    Cidr,
}

/// 目标：单个 IP 或 CIDR 网段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Target {
    Ip(IpAddr),
    Cidr(IpNet),
}

impl Target {
    /// 解析用户输入的 "10.0.0.5" / "10.0.0.0/8"。
    pub fn parse(input: &str) -> Result<Self, TargetParseError> {
        let input = input.trim();
        if input.is_empty() {
            return Err(TargetParseError::Empty);
        }
        if input.contains('/') {
            let net = input
                .parse::<IpNet>()
                .map_err(|e| TargetParseError::InvalidCidr(e.to_string()))?;
            Ok(Target::Cidr(net))
        } else {
            let ip = input
                .parse::<IpAddr>()
                .map_err(|e| TargetParseError::InvalidIp(e.to_string()))?;
            Ok(Target::Ip(ip))
        }
    }

    pub fn target_type(&self) -> TargetType {
        match self {
            Target::Ip(_) => TargetType::Ip,
            Target::Cidr(_) => TargetType::Cidr,
        }
    }

    /// 规范化的字符串形式，CLI / JSON 输出统一使用。
    pub fn to_canonical_string(&self) -> String {
        match self {
            Target::Ip(ip) => ip.to_string(),
            Target::Cidr(net) => net.to_string(),
        }
    }

    /// 确定性规则 ID：`w-<dest>-<prefix>`（如 `w-198.51.100.0-24`）。
    ///
    /// 与平台后端的写路径约定一致：不依赖进程内映射，
    /// 任何进程实例都能按 ID 定位并移除同一路由。
    /// 单 IP 目标按其主机段（/32 或 /128）编码。
    pub fn rule_id(&self) -> RuleId {
        // 与平台写路径的编码严格一致：`w-<dest>-<prefix>`，横线分隔。
        let canonical = match self {
            Target::Ip(IpAddr::V4(ip)) => format!("w-{ip}-32"),
            Target::Ip(IpAddr::V6(ip)) => format!("w-{ip}-128"),
            Target::Cidr(IpNet::V4(net)) => format!("w-{}-{}", net.network(), net.prefix_len()),
            Target::Cidr(IpNet::V6(net)) => format!("w-{}-{}", net.network(), net.prefix_len()),
        };
        RuleId::new(canonical)
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_canonical_string())
    }
}

/// 目标解析失败。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetParseError {
    Empty,
    InvalidIp(String),
    InvalidCidr(String),
}

impl fmt::Display for TargetParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TargetParseError::Empty => write!(f, "target is empty"),
            TargetParseError::InvalidIp(e) => write!(f, "invalid IP address: {e}"),
            TargetParseError::InvalidCidr(e) => write!(f, "invalid CIDR: {e}"),
        }
    }
}

impl std::error::Error for TargetParseError {}

/// 目标规则：把某个目标地址段的流量固定到指定出口接口。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetRule {
    pub rule_id: RuleId,
    pub target: Target,
    pub interface: InterfaceId,
    pub metric: Option<u32>,
    /// 规则是否启用。停用的规则保留在配置中但不参与路由表。
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_enabled() -> bool {
    true
}

/// 网络接口信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceInfo {
    pub id: InterfaceId,
    pub name: String,
    /// 接口类型：wifi / ethernet / loopback / tunnel / virtual / cellular / modem / other ...
    pub kind: String,
    pub addresses: Vec<String>,
    pub is_default: bool,
    pub is_up: bool,
    /// 链路处于“就绪中”（Windows 的 `IfOperStatusDormant`：已连接但尚未
    /// 完成认证 / DHCP，马上就会可用）。用于区分“真断开”与“正在起来”。
    #[serde(default)]
    pub is_dormant: bool,
    /// 网络名称（Wi-Fi 的 SSID / 配置文件名，或有线网络的连接后缀）。
    /// 这是用户在系统托盘里看到的名字，与 `name`（适配器友好名）不同。
    #[serde(default)]
    pub network_name: Option<String>,
    /// 适配器硬件描述（如 “Intel(R) Wi-Fi 6E AX211 160MHz”），用于区分同名网卡。
    #[serde(default)]
    pub description: Option<String>,
    /// 链路速率（Mbps）；未知或无线时可能为 0 / None。
    #[serde(default)]
    pub link_speed_mbps: Option<u64>,
    /// 平台原生接口索引（如 Windows 的 ifIndex）；仅平台适配层使用，
    /// CLI / GUI 展示不需要它。
    #[serde(default)]
    pub index: u32,
    /// 接口网关（首个 IPv4 网关），写路由时用作 NextHop；on-link 时为 None。
    #[serde(default)]
    pub gateway: Option<String>,
}

impl InterfaceInfo {
    /// 该接口是否有资格承接默认出口：链路就绪（含正在起来）且有 IPv4 网关。
    ///
    /// 入口层（GUI / CLI）与后端写路径必须共用这一判定，否则会出现
    /// “按钮可点但注定失败”或“注定可用却被置灰”。
    pub fn can_host_default(&self) -> bool {
        (self.is_up || self.is_dormant) && self.gateway.is_some()
    }

    /// 不具备资格时的原因码（入口层据此查 i18n 表生成文案，核心层不含 UI 字符串）。
    pub fn default_block_reason(&self) -> Option<&'static str> {
        if self.can_host_default() {
            None
        } else if !(self.is_up || self.is_dormant) {
            Some("down")
        } else {
            Some("no-gateway")
        }
    }

    /// 是否是 NDIS 过滤器绑定（驱动挂在物理网卡上的过滤层，不是可操作网卡）。
    /// 入口层默认把它们从列表里收起来，但仍保留在数据中供排查。
    pub fn is_filter_binding(&self) -> bool {
        self.kind == "binding"
    }
}

/// 系统网络状态快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkSnapshot {    pub interfaces: Vec<InterfaceInfo>,
    pub default_interface: Option<InterfaceId>,
    pub rules: Vec<TargetRule>,
}

impl NetworkSnapshot {
    pub fn interface(&self, id: &InterfaceId) -> Option<&InterfaceInfo> {
        self.interfaces.iter().find(|i| &i.id == id)
    }

    pub fn rule(&self, id: &RuleId) -> Option<&TargetRule> {
        self.rules.iter().find(|r| &r.rule_id == id)
    }
}

/// 平台能力声明。遵循 “Query, don't assume”：不支持的请求以类型化错误失败。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub can_set_default_route: bool,
    pub can_add_target_route: bool,
    /// 是否支持类似 Linux `ip rule` 的独立策略规则表。
    /// Windows / macOS 为 false，核心层据此调整入口措辞与错误码。
    pub can_use_policy_rule: bool,
    pub supported_target_types: Vec<TargetType>,
    /// 平台名称，用于 CLI / GUI 展示。
    pub platform: String,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            can_set_default_route: false,
            can_add_target_route: false,
            can_use_policy_rule: false,
            supported_target_types: vec![TargetType::Ip, TargetType::Cidr],
            platform: "unknown".into(),
        }
    }
}

impl Capabilities {
    pub fn supports_target(&self, target: &Target) -> bool {
        self.supported_target_types.contains(&target.target_type())
    }
}

/// 一个可检查的变更步骤。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MutationStep {
    /// 切换默认路由到指定接口。
    SetDefaultInterface { interface: InterfaceId },
    /// 为目标地址/网段添加一条绑定到指定接口的路由。
    AddTargetRoute {
        target: Target,
        interface: InterfaceId,
        metric: Option<u32>,
    },
    /// 移除一条已存在的目标规则。
    RemoveTargetRoute { rule_id: RuleId },
}

impl MutationStep {
    /// 步骤的简述，用于报告与日志。
    pub fn describe(&self) -> String {
        match self {
            MutationStep::SetDefaultInterface { interface } => {
                format!("set default interface -> {interface}")
            }
            MutationStep::AddTargetRoute {
                target,
                interface,
                metric,
            } => match metric {
                Some(m) => format!("add route {target} -> {interface} (metric {m})"),
                None => format!("add route {target} -> {interface}"),
            },
            MutationStep::RemoveTargetRoute { rule_id } => format!("remove rule {rule_id}"),
        }
    }

    /// 反向步骤，用于失败后的补偿。
    ///
    /// 仅默认接口切换有精确逆操作；添加/删除路由的补偿由后端
    /// 使用执行前快照整体恢复，因此这里返回 `None`。
    pub fn inverse(&self, previous_default: Option<&InterfaceId>) -> Option<MutationStep> {
        match self {
            MutationStep::SetDefaultInterface { .. } => previous_default.map(|iface| {
                MutationStep::SetDefaultInterface {
                    interface: iface.clone(),
                }
            }),
            _ => None,
        }
    }
}

/// 变更计划：一组有序、可检查的步骤。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MutationPlan {
    pub steps: Vec<MutationStep>,
}

impl MutationPlan {
    pub fn new(steps: Vec<MutationStep>) -> Self {
        Self { steps }
    }

    pub fn single(step: MutationStep) -> Self {
        Self { steps: vec![step] }
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }
}

/// 单个步骤的执行结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepResult {
    /// 已成功应用并通过读回验证。
    Applied,
    /// 平台调用失败。
    Failed { step_index: usize, reason: String },
    /// 平台不具备该能力，步骤被拒绝。
    Rejected { step_index: usize, reason: String },
    /// 原生调用已发出，但读回观测未收敛。
    NonConvergent { step_index: usize, reason: String },
}

impl StepResult {
    pub fn status(&self) -> StepStatus {
        match self {
            StepResult::Applied => StepStatus::Applied,
            StepResult::Failed { .. } => StepStatus::Failed,
            StepResult::Rejected { .. } => StepStatus::Rejected,
            StepResult::NonConvergent { .. } => StepStatus::NonConvergent,
        }
    }

    pub fn step_index(&self) -> usize {
        match self {
            StepResult::Applied => 0,
            StepResult::Failed { step_index, .. }
            | StepResult::Rejected { step_index, .. }
            | StepResult::NonConvergent { step_index, .. } => *step_index,
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            StepResult::Applied => None,
            StepResult::Failed { reason, .. }
            | StepResult::Rejected { reason, .. }
            | StepResult::NonConvergent { reason, .. } => Some(reason),
        }
    }
}

/// 步骤结果状态，便于 CLI / GUI 统一映射。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepStatus {
    Applied,
    Failed,
    Rejected,
    NonConvergent,
}

impl StepStatus {
    pub fn is_success(&self) -> bool {
        matches!(self, StepStatus::Applied)
    }

    /// 用于 CLI 退出码：0 成功，其余非零。
    pub fn exit_code(&self) -> i32 {
        match self {
            StepStatus::Applied => 0,
            StepStatus::Rejected => 3,
            StepStatus::NonConvergent => 4,
            StepStatus::Failed => 5,
        }
    }
}

/// 补偿执行结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompensationStatus {
    /// 无需补偿（全部成功）。
    NotNeeded,
    /// 补偿成功，系统已恢复到执行前状态。
    Succeeded,
    /// 补偿失败，系统处于部分应用状态，必须由用户处理。
    Failed { reason: String },
}

/// 执行报告：逐项记录每个步骤的结果，并附带补偿信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionReport {
    pub results: Vec<StepResult>,
    pub compensation: CompensationStatus,
}

impl ExecutionReport {
    pub fn new(results: Vec<StepResult>) -> Self {
        Self {
            results,
            compensation: CompensationStatus::NotNeeded,
        }
    }

    /// 整体是否成功：所有步骤均为 Applied，且没有失败的补偿。
    pub fn is_success(&self) -> bool {
        self.results.iter().all(|r| r.status().is_success())
            && matches!(self.compensation, CompensationStatus::NotNeeded | CompensationStatus::Succeeded)
    }

    /// 首个失败步骤的退出码。
    pub fn exit_code(&self) -> i32 {
        for result in &self.results {
            if !result.status().is_success() {
                return result.status().exit_code();
            }
        }
        match &self.compensation {
            CompensationStatus::Failed { .. } => 6,
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iface(is_up: bool, is_dormant: bool, gateway: Option<&str>) -> InterfaceInfo {
        InterfaceInfo {
            id: InterfaceId::new("X"),
            name: "X".into(),
            kind: "wifi".into(),
            addresses: vec!["192.168.1.5/24".into()],
            is_default: false,
            is_up,
            is_dormant,
            network_name: None,
            description: None,
            link_speed_mbps: None,
            index: 7,
            gateway: gateway.map(str::to_string),
        }
    }

    #[test]
    fn default_eligibility_requires_link_and_gateway() {
        // 链路就绪 + 有网关 → 可承接默认出口。
        assert!(iface(true, false, Some("192.168.1.1")).can_host_default());
        // Dormant（正在起来）也算就绪中：马上会有路由，不该被当作断开。
        assert!(iface(false, true, Some("192.168.1.1")).can_host_default());
        // 没有 IPv4 网关：写默认路由注定失败，必须提前拦住。
        assert_eq!(
            iface(true, false, None).default_block_reason(),
            Some("no-gateway")
        );
        // 真断开。
        assert_eq!(
            iface(false, false, Some("192.168.1.1")).default_block_reason(),
            Some("down")
        );
        assert_eq!(iface(true, false, Some("1.1.1.1")).default_block_reason(), None);
    }

    #[test]
    fn new_interface_fields_default_when_absent() {
        // 旧配置 / 旧 JSON 不带新字段时必须能反序列化（向后兼容）。
        let json = r#"{"id":"eth0","name":"eth0","kind":"ethernet","addresses":[],
            "is_default":false,"is_up":true}"#;
        let info: InterfaceInfo = serde_json::from_str(json).expect("deserialize legacy");
        assert!(!info.is_dormant);
        assert_eq!(info.network_name, None);
        assert_eq!(info.description, None);
        assert_eq!(info.link_speed_mbps, None);
    }
}
