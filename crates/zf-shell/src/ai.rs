//! AI 助手（窗口内抽屉）。全部 UI 用 egui 自绘，配色取自主程序主题，
//! 不再另开 OS 窗口——用户要求「全部改成内部展示」。
//!
//! 数据模型：
//! - [`Provider`]：一个 OpenAI 兼容端点（地址 / 密钥 / 模型清单 / 思考强度 /
//!   上下文长度）。可以有多家，可增删改。
//! - [`AiState`]：面板开关、会话消息、输入框、附件、语音、下拉菜单等全部
//!   运行时状态。持久化交给宿主（见 host 模块之外导出的 [`AiPersist`]）。
//!
//! 网络请求仍在后台线程里跑，UI 只轮询 [`AiState::poll_reply`]。

pub mod presets;

use presets::Preset;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};


/// 抽屉宽度（逻辑点）。
pub const PANEL_W: f32 = 404.0;
/// 抽屉与内容区之间的分隔条宽度。
pub const PANEL_GAP: f32 = 1.0;

// ---------------------------------------------------------------------------
// 数据模型
// ---------------------------------------------------------------------------

/// 一条对话消息。
#[derive(Clone, Debug)]
pub struct Message {
    /// 0 = 用户, 1 = 助手, 2 = 错误。
    pub role: u8,
    pub text: String,
    pub born: Instant,
    /// 这一条附带的文件名（用户消息才可能有）。
    pub files: Vec<String>,
}

/// 单个模型的参数。每个模型一套，互不影响。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModelCfg {
    /// 模型 id（发给接口的那个名字）。
    pub id: String,
    /// 用户备注，显示在列表里。
    #[serde(default)]
    pub note: String,
    /// 思考强度：off / low / medium / high。
    #[serde(default = "default_effort")]
    pub effort: String,
    /// 上下文窗口（token）。0 表示跟随上游默认。
    #[serde(default = "default_context")]
    pub context: u32,
    /// 是否支持图片理解（会显示在能力标签里）。
    #[serde(default)]
    pub vision: bool,
    /// 是否启用工具调用。
    #[serde(default)]
    pub tools: bool,
    /// 是否启用深度思考（reasoning / thinking 字段）。
    #[serde(default)]
    pub reasoning: bool,
}

fn default_effort() -> String { "medium".into() }
fn default_context() -> u32 { 128_000 }

impl ModelCfg {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(), note: String::new(), effort: default_effort(),
            context: default_context(), vision: false, tools: true, reasoning: false,
        }
    }
}

/// 一个模型提供方。凭据按 provider 各自保存，互不影响。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Provider {
    pub id: String,
    /// 显示名，例如「DeepSeek」「本地 Ollama」。
    pub name: String,
    /// 预设 id（图标与「获取密钥」按钮用），空表示手填。
    #[serde(default)]
    pub preset: String,
    /// Chat Completions 完整 URL。
    pub endpoint: String,
    pub api_key: String,
    /// 该提供商下的模型，每个模型独立参数。
    pub models: Vec<ModelCfg>,
    /// 当前模型 id（必须属于 `models`）。
    pub model: String,
    /// 系统提示词。
    #[serde(default)]
    pub system_prompt: String,
    /// 探测到的上游模型数量（0 = 尚未探测）。
    #[serde(default)]
    pub detected: usize,
}

impl Provider {
    pub fn blank(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: String::new(),
            preset: String::new(),
            endpoint: "https://api.openai.com/v1/chat/completions".into(),
            api_key: String::new(),
            models: vec![ModelCfg::new("gpt-4o-mini"), ModelCfg::new("gpt-4o")],
            model: "gpt-4o-mini".into(),
            system_prompt: "你是 ZenFile 文件管理器里的 AI 助手。回答简洁、中文优先。".into(),
            detected: 0,
        }
    }

    /// 按预设生成一个已填好地址与常用模型的提供商。
    pub fn from_preset(p: &Preset, id: impl Into<String>) -> Self {
        let models: Vec<ModelCfg> = p.models.iter().map(|m| ModelCfg::new(*m)).collect();
        let first = p.models.first().copied().unwrap_or("").to_owned();
        Self {
            id: id.into(),
            name: p.name.to_owned(),
            preset: p.id.to_owned(),
            endpoint: p.endpoint(),
            api_key: String::new(),
            models,
            model: first,
            system_prompt: "你是 ZenFile 文件管理器里的 AI 助手。回答简洁、中文优先。".into(),
            detected: 0,
        }
    }

    pub fn model_cfg(&self, id: &str) -> Option<&ModelCfg> {
        self.models.iter().find(|m| m.id == id)
    }
    pub fn model_cfg_mut(&mut self, id: &str) -> Option<&mut ModelCfg> {
        self.models.iter_mut().find(|m| m.id == id)
    }
    pub fn current(&self) -> Option<&ModelCfg> {
        self.model_cfg(&self.model).or_else(|| self.models.first())
    }

    pub fn configured(&self) -> bool {
        !self.endpoint.trim().is_empty() && !self.model.trim().is_empty()
            // 本地端点（localhost）不强制要求密钥。
            && (!self.api_key.trim().is_empty() || is_local_endpoint(&self.endpoint))
    }

    /// 给界面用的短标签，例如「DeepSeek · 高」。
    pub fn short(&self) -> String {
        let name = if self.name.trim().is_empty() { &self.model } else { &self.name };
        let e = self.current().map(|m| m.effort.as_str()).unwrap_or("medium");
        format!("{} · {}", name, effort_label(e))
    }

    /// 用探测到的模型 id 列表更新清单：保留已有模型的用户设置，
    /// 新增的用默认值，已经在上游消失的也保留（用户可能手动记下过）。
    pub fn merge_models(&mut self, ids: &[String]) {
        self.detected = ids.len();
        for id in ids {
            if !self.models.iter().any(|m| &m.id == id) {
                self.models.push(ModelCfg::new(id.clone()));
            }
        }
        if self.model.trim().is_empty() {
            self.model = self.models.first().map(|m| m.id.clone()).unwrap_or_default();
        }
    }
}

pub fn is_local_endpoint(url: &str) -> bool {
    let u = url.to_ascii_lowercase();
    u.contains("localhost") || u.contains("127.0.0.1") || u.contains("://[::1]")
}

/// 思考强度 → (键, 中文标签)。
pub const EFFORTS: &[(&str, &str)] = &[("off", "关闭"), ("low", "低"), ("medium", "中"), ("high", "高")];
/// 可选上下文长度。
pub const CONTEXTS: &[u32] = &[8_192, 32_768, 128_000, 200_000, 1_000_000];

pub fn effort_label(key: &str) -> &'static str {
    EFFORTS.iter().find(|(k, _)| *k == key).map(|(_, l)| *l).unwrap_or("中")
}

pub fn context_label(n: u32) -> String {
    if n >= 1_000_000 { format!("{}M", n / 1_000_000) }
    else if n >= 1000 { format!("{}K", n / 1000) }
    else { n.to_string() }
}

/// 需要落盘的完整 AI 配置。宿主在每个变更点调用 `save`。
/// 完整配置的序列化形式：`providers` 是一个 JSON 数组字符串，`active` 是 id。
pub fn load_config(providers_json: &str, active: &str) -> (Vec<Provider>, Option<String>) {
    let list: Vec<Provider> = serde_json::from_str(providers_json).unwrap_or_default();
    let active = if list.iter().any(|p| p.id == active) && !active.is_empty() {
        Some(active.to_owned())
    } else { list.first().map(|p| p.id.clone()) };
    (list, active)
}

pub fn save_config(providers: &[Provider], active: Option<&str>) -> (String, String) {
    (serde_json::to_string(providers).unwrap_or_else(|_| "[]".into()),
     active.unwrap_or("").to_owned())
}

fn next_id(providers: &[Provider]) -> String {
    let mut n = providers.len() + 1;
    loop {
        let id = format!("p{n}");
        if !providers.iter().any(|p| p.id == id) { return id; }
        n += 1;
    }
}

// ---------------------------------------------------------------------------
// 运行状态
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct ReplySlot {
    pub id: u64,
    pub done: bool,
    pub text: Option<String>,
}

/// 附件：只记路径，真正读取发生在发送时（避免拖入大文件就卡界面）。
#[derive(Clone, Debug)]
pub struct Attachment {
    pub path: std::path::PathBuf,
    pub size: u64,
    pub is_dir: bool,
}

/// 语音录制的运行时状态。
#[derive(Clone, Debug, Default)]
pub struct Voice {
    pub recording: bool,
    pub started: Option<Instant>,
    /// 最近若干帧的电平（0..1），用来画波形。
    pub levels: Vec<f32>,
    /// 录音结果（若配置了转写端点）。
    pub last_text: Option<String>,
    pub error: Option<String>,
}

pub struct AiState {
    pub open: bool,
    pub open_at: Instant,
    pub close_at: Option<Instant>,
    /// 抽屉展开进度缓存（0..1），供宿主判断是否需要继续逐帧绘制。
    pub input: String,
    pub messages: Vec<Message>,
    pub busy: bool,
    pub request_id: u64,
    pub reply: Arc<Mutex<ReplySlot>>,

    /// 已配置的提供方与当前选中项。
    pub providers: Vec<Provider>,
    pub active: Option<String>,

    pub scroll: f32,
    pub stick: bool,
    pub attachments: Vec<Attachment>,

    /// 当前打开的下拉：None / "model" / "effort" / "context"。
    pub menu: Option<String>,
    /// 下拉打开时刻：只在开场的一小段时间里逐帧推进，之后靠输入事件唤醒。
    pub menu_at: Option<Instant>,
    /// 提供商编辑器：None = 关闭；Some(id) = 正在编辑该家（空串 = 新建）。
    pub editing: Option<String>,
    /// 编辑器里的草稿。
    pub draft: Option<Provider>,
    pub want_pick_files: bool,
    pub want_settings: bool,
    /// 等宿主写入插件设置的条目。
    pub pending: Vec<(String, String)>,
    pub voice: Voice,
    /// 抽屉入场动画起点。
    pub anim_at: Option<Instant>,
    /// 空状态下的示例提示是否被点过一次。
    pub onboarding_dismissed: bool,
    /// 提供商配置有改动，等宿主落盘。
    pub dirty: bool,
    /// 设置弹窗当前步骤：0 选模板 / 1 填凭据 / 2 配模型。
    pub edit_step: u8,
    /// 弹窗正在收起（等淡出结束才真正清掉 editing）。
    pub modal_closing: bool,
    /// 预设分类筛选。
    pub preset_kind: Option<presets::PresetKind>,
    /// 正在拉取模型列表（后台线程的槽位）。
    pub fetch: Option<Arc<Mutex<FetchSlot>>>,
    /// 上次拉取的提示：成功条数或失败原因，显示在模型区头下面。
    pub fetch_note: Option<String>,
    /// 编辑器里当前正在编辑的模型 id。
    pub edit_model: Option<String>,
    /// 模型编辑行是否展开。
    pub model_row_open: Option<String>,
    /// 下拉里的模型搜索串。
    pub model_query: String,
    /// 预设列表的滚动偏移。
    pub preset_scroll: f32,
    /// 宿主每帧写入的当前目录快照。发送时直接用它，UI 不必知道树结构。
    pub dir_ctx: DirContext,
    /// 模型提议、等待宿主执行的本地文件操作。
    pub out_ops: Vec<zenfile_core::model::AiFileOp>,
    /// 允许 AI 改文件（新建 / 重命名 / 删除）。默认关闭：只看不改。
    pub allow_ops: bool,
}

/// 模型列表拉取结果。
#[derive(Clone, Debug, Default)]
pub struct FetchSlot {
    pub done: bool,
    pub models: Vec<String>,
    pub error: Option<String>,
}

impl Default for AiState {
    fn default() -> Self {
        Self {
            open: false,
            open_at: Instant::now(),
            close_at: None,
            input: String::new(),
            messages: Vec::new(),
            busy: false,
            request_id: 0,
            reply: Arc::new(Mutex::new(ReplySlot::default())),
            providers: Vec::new(),
            active: None,
            scroll: 0.0,
            stick: true,
            attachments: Vec::new(),
            menu: None,
            menu_at: None,
            editing: None,
            draft: None,
            want_pick_files: false,
            want_settings: false,
            pending: Vec::new(),
            voice: Voice::default(),
            anim_at: None,
            onboarding_dismissed: false,
            dirty: false,
            edit_step: 0,
            modal_closing: false,
            preset_kind: None,
            fetch: None,
            fetch_note: None,
            edit_model: None,
            model_row_open: None,
            model_query: String::new(),
            preset_scroll: 0.0,
            dir_ctx: DirContext::default(),
            out_ops: Vec::new(),
            allow_ops: false,
        }
    }
}

impl AiState {
    pub fn toggle(&mut self) {
        if self.open {
            self.close_at = Some(Instant::now());
            self.open = false;
            self.close_menu();
        } else {
            self.open = true;
            self.close_at = None;
            self.open_at = Instant::now();
            self.anim_at = None;
            self.stick = true;
        }
    }

    pub fn active_provider(&self) -> Option<&Provider> {
        let id = self.active.as_deref()?;
        self.providers.iter().find(|p| p.id == id)
            .or_else(|| self.providers.first())
    }

    pub fn active_provider_mut(&mut self) -> Option<&mut Provider> {
        let id = match self.active.clone() {
            Some(id) => id,
            None => self.providers.first()?.id.clone(),
        };
        self.providers.iter_mut().find(|p| p.id == id)
    }

    /// 任何一家可用即视为「已配置」。没有可用提供方时面板显示添加引导。
    pub fn ready(&self) -> bool {
        self.active_provider().map(|p| p.configured()).unwrap_or(false)
    }

    pub fn poll_reply(&mut self) {
        let mut slot = match self.reply.lock() { Ok(s) => s, Err(_) => return };
        if !slot.done || slot.id != self.request_id { return; }
        let text = slot.text.take().unwrap_or_else(|| "请求失败".into());
        slot.done = false;
        drop(slot);
        let is_err = text.starts_with("错误：");
        // 回复里的操作块被摘掉，正文照常显示；操作交给宿主排队执行。
        let (shown, ops) = if is_err { (text.clone(), Vec::new()) } else { parse_ops(&text) };
        self.out_ops.extend(ops);
        self.messages.push(Message {
            role: if is_err { 2 } else { 1 },
            text: shown,
            born: Instant::now(),
            files: Vec::new(),
        });
        self.busy = false;
    }

    /// 发送当前输入。`provider` 为空时退化成「未配置」的本地回显。
    /// 目录快照由宿主每帧写进 `dir_ctx`，所以模型看到的永远是最新目录。
    pub fn send(&mut self, provider: Option<Provider>) {
        let text = self.input.trim().to_owned();
        if (text.is_empty() && self.attachments.is_empty()) || self.busy { return; }
        let files: Vec<String> = self.attachments.iter()
            .map(|a| a.path.to_string_lossy().into_owned()).collect();
        let shown = if text.is_empty() {
            format!("（发送了 {} 个附件）", files.len())
        } else { text.clone() };
        self.input.clear();
        self.attachments.clear();
        self.messages.push(Message {
            role: 0, text: shown.clone(), born: Instant::now(), files,
        });
        self.busy = true;
        self.stick = true;
        self.request_id = self.request_id.wrapping_add(1).max(1);
        let id = self.request_id;
        let history: Vec<(u8, String)> = self.messages.iter()
            .filter(|m| m.role != 2)
            .map(|m| (m.role, m.text.clone())).collect();
        let out = self.reply.clone();
        let dir = self.dir_ctx.clone();
        let allow_ops = self.allow_ops;
        std::thread::spawn(move || {
            let result = match provider {
                None => Ok(format!(
                    "已收到：{shown}\n\n还没有配置模型提供商。点面板上的「添加提供商」\
                     填入接口地址、密钥并选模型后，这里会显示真实回答。")),
                Some(p) if !p.configured() => Ok(format!(
                    "已收到：{shown}\n\n提供商「{}」还缺密钥或地址，补齐后即可对话。",
                    p.name)),
                Some(p) => request_chat(&p, &history, &dir, allow_ops),
            };
            let text = match result {
                Ok(s) => s,
                Err(e) => format!("错误：{e}"),
            };
            if let Ok(mut s) = out.lock() {
                s.id = id;
                s.text = Some(text);
                s.done = true;
            }
        });
    }
}

// ---------------------------------------------------------------------------
// 网络
// ---------------------------------------------------------------------------

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// 随每条 user 消息一起注入的「文件操作协议」。模型只能通过这个代码块
/// 提议动作，ZenFile 自己解析并执行，绝不经过命令行。
const OPS_PROTOCOL: &str = "

【能力】你可以操作当前目录里的文件。需要操作时，在回复末尾输出一个 zenfile 代码块，每行一个 JSON，例如：
```zenfile
{\"op\":\"new_folder\",\"name\":\"备份\"}
{\"op\":\"rename\",\"from\":\"旧名.txt\",\"to\":\"新名.txt\"}
{\"op\":\"trash\",\"paths\":[\"a.txt\"]}
{\"op\":\"navigate\",\"path\":\"子目录\"}
```
规则：只能用当前目录里的名字或它的子路径；删除一律是移入回收站（可还原）；不确定就先用文字问清楚，不要猜路径。";

fn body_json(p: &Provider, history: &[(u8, String)], dir: &DirContext, allow_ops: bool) -> String {
    let mut msgs = Vec::new();
    let protocol = if allow_ops {
        OPS_PROTOCOL
    } else {
        "

【能力】你目前只能读取当前目录，不能修改文件。需要改动时，用文字说明你建议的操作步骤，让用户自己在界面上执行。"
    };
    let sys = format!("{}{}{}",
                      p.system_prompt.trim(), dir.as_prompt(), protocol);
    if !p.system_prompt.trim().is_empty() || !dir.path.as_os_str().is_empty() {
        msgs.push(format!("{{\"role\":\"system\",\"content\":\"{}\"}}",
                          json_escape(&sys)));
    }
    for (role, text) in history {
        let r = if *role == 0 { "user" } else { "assistant" };
        msgs.push(format!("{{\"role\":\"{r}\",\"content\":\"{}\"}}", json_escape(text)));
    }
    // 单模型参数：思考强度 → temperature / reasoning_effort；
    // 只有用户为这个模型打开「深度思考」时才发送推理字段，避免对不支持的
    // 上游报 400。
    let cur = p.current();
    let effort = cur.map(|m| m.effort.as_str()).unwrap_or("medium");
    let reasoning_on = cur.map(|m| m.reasoning).unwrap_or(false);
    let temp = match effort {
        "off" => ",\"temperature\":0.9",
        "low" => ",\"temperature\":0.7",
        "medium" => ",\"temperature\":0.4",
        _ => ",\"temperature\":0.2",
    };
    let effort_field = if !reasoning_on || effort == "off" {
        String::new()
    } else {
        let lvl = if effort == "high" { "high" } else if effort == "low" { "low" } else { "medium" };
        format!(",\"reasoning_effort\":\"{lvl}\"")
    };
    // 工具调用：声明一个占位能力，让上游按工具模式返回（这里不发 tools 数组）。
    let model = cur.map(|m| m.id.clone()).unwrap_or_else(|| p.model.clone());
    format!("{{\"model\":\"{}\",\"messages\":[{}]{temp}{effort_field}}}",
            json_escape(&model), msgs.join(","))
}

fn json_string_field(text: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\":\"");
    let start = text.find(&pat)? + pat.len();
    let mut out = String::new();
    let mut chars = text[start..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next() {
                Some('n') => out.push('\n'), Some('r') => out.push('\r'),
                Some('t') => out.push('\t'), Some('"') => out.push('"'),
                Some('\\') => out.push('\\'), Some('/') => out.push('/'),
                Some('u') => {
                    let hex: String = chars.by_ref().take(4).collect();
                    if let Ok(v) = u32::from_str_radix(&hex, 16) {
                        if let Some(ch) = char::from_u32(v) { out.push(ch); }
                    }
                }
                Some(x) => out.push(x), None => break,
            },
            c => out.push(c),
        }
    }
    Some(out)
}

fn parse_reply(text: &str) -> Result<String, String> {
    // 先走真正的 JSON 解析：字段间允许任意空白、`\uXXXX` 转义与代理对
    // 都能正确处理。之前按 `"content":"` 硬匹配，遇到 `"content": "`（冒号后
    // 有空格，很多服务端都这么输出）就直接报「响应格式无法识别」，中文回复
    // 更会因为 \u 转义全变成乱码。
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
        let content = v.pointer("/choices/0/message/content")
            .and_then(|c| c.as_str())
            .or_else(|| v.pointer("/choices/0/delta/content").and_then(|c| c.as_str()))
            .or_else(|| v.pointer("/message/content").and_then(|c| c.as_str()));
        if let Some(c) = content {
            if !c.trim().is_empty() { return Ok(c.to_owned()); }
        }
        if let Some(msg) = v.pointer("/error/message").and_then(|m| m.as_str()) {
            return Err(msg.to_owned());
        }
        if let Some(msg) = v.get("message").and_then(|m| m.as_str()) {
            return Err(msg.to_owned());
        }
        if let Some(f) = v.pointer("/choices/0/finish_reason").and_then(|f| f.as_str()) {
            return Ok(format!("（上游没有返回文本，结束原因：{f}）"));
        }
    }
    // 非 JSON（某些中转站返回纯文本）：原样当回答。
    let trimmed = text.trim();
    if !trimmed.is_empty() && !trimmed.starts_with('{') && !trimmed.starts_with('[') {
        return Ok(trimmed.to_owned());
    }
    Err(format!("响应格式无法识别（前 120 字节：{}）",
                text.chars().take(120).collect::<String>()))
}

/// 从 `GET models_url` 拉取上游模型 id 列表。不需要密钥的端点（本地）也能用。
///
/// 返回 `[]` 表示成功但没有模型；`Err` 表示网络或鉴权失败。调用方在后台
/// 线程里跑它，UI 不阻塞。
#[cfg(windows)]
pub fn fetch_models(base: &str, api_key: &str) -> Result<Vec<String>, String> {
    use std::ffi::c_void;
    use windows_sys::Win32::Networking::WinHttp::*;
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (host, port, path, secure) = split_url(base)?;
    unsafe {
        let agent = wide("ZenFile AI/1.0");
        let session = WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                                  std::ptr::null(), std::ptr::null(), 0);
        if session.is_null() { return Err("WinHttpOpen 失败".into()); }
        WinHttpSetTimeouts(session, 6000, 8000, 8000, 15000);
        let host_w = wide(&host);
        let connect = WinHttpConnect(session, host_w.as_ptr(), port, 0);
        if connect.is_null() { WinHttpCloseHandle(session); return Err("连接服务器失败".into()); }
        let verb = wide("GET");
        let path_w = wide(&path);
        let flags = if secure { WINHTTP_FLAG_SECURE } else { 0 };
        let req = WinHttpOpenRequest(connect, verb.as_ptr(), path_w.as_ptr(),
                                     std::ptr::null(), std::ptr::null(),
                                     std::ptr::null(), flags);
        if req.is_null() {
            WinHttpCloseHandle(connect); WinHttpCloseHandle(session);
            return Err("创建请求失败".into());
        }
        let mut headers = String::from("Accept: application/json\r\n");
        if !api_key.trim().is_empty() {
            headers.push_str("Authorization: Bearer ");
            headers.push_str(api_key.trim());
            headers.push_str("\r\n");
        }
        let hw = wide(&headers);
        if WinHttpSendRequest(req, hw.as_ptr(), u32::MAX,
                              std::ptr::null(), 0, 0, 0) == 0
            || WinHttpReceiveResponse(req, std::ptr::null_mut()) == 0 {
            WinHttpCloseHandle(req); WinHttpCloseHandle(connect); WinHttpCloseHandle(session);
            return Err("请求模型列表失败".into());
        }
        let mut status: u32 = 0;
        let mut slen = 4u32;
        WinHttpQueryHeaders(req, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                            std::ptr::null(), &mut status as *mut _ as *mut c_void,
                            &mut slen, std::ptr::null_mut());
        let mut raw = Vec::new();
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(req, &mut avail) == 0 || avail == 0 { break; }
            let mut buf = vec![0u8; avail as usize];
            let mut read: u32 = 0;
            if WinHttpReadData(req, buf.as_mut_ptr() as *mut c_void, avail, &mut read) == 0 { break; }
            buf.truncate(read as usize);
            raw.extend_from_slice(&buf);
            if raw.len() > 4 * 1024 * 1024 { break; }
        }
        WinHttpCloseHandle(req); WinHttpCloseHandle(connect); WinHttpCloseHandle(session);
        if status == 401 || status == 403 {
            return Err("鉴权失败：请检查密钥".into());
        }
        if !(200..300).contains(&status) {
            return Err(format!("HTTP {status}"));
        }
        Ok(parse_model_ids(&String::from_utf8_lossy(&raw)))
    }
}

#[cfg(not(windows))]
pub fn fetch_models(_base: &str, _api_key: &str) -> Result<Vec<String>, String> {
    Err("当前平台不支持网络请求".into())
}

/// 解析 `{"data":[{"id":"..."}, ...]}`。OpenRouter 等还带 `name`，只取 id。
pub fn parse_model_ids(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = body;
    // 只认 "data": [ ... ] 之后的对象，避免把别的字段误当模型。
    if let Some(i) = rest.find("\"data\"") { rest = &rest[i..]; }
    while let Some(i) = rest.find("\"id\"") {
        rest = &rest[i + 4..];
        // 跳过冒号与空白
        let mut chars = rest.char_indices();
        let mut seen_colon = false;
        let mut start = None;
        for (idx, c) in chars.by_ref() {
            if !seen_colon {
                if c == ':' { seen_colon = true; }
                continue;
            }
            if c == '"' { start = Some(idx + 1); break; }
            if !c.is_whitespace() { break; }
        }
        let Some(st) = start else { continue };
        let tail = &rest[st..];
        let Some(end) = tail.find('"') else { break };
        let id = &tail[..end];
        if !id.is_empty() && !out.iter().any(|m| m == id) { out.push(id.to_owned()); }
        rest = &tail[end..];
    }
    out.sort();
    out
}

#[cfg(windows)]
fn request_chat(p: &Provider, history: &[(u8, String)], dir: &DirContext, allow_ops: bool)
    -> Result<String, String> {
    use std::ffi::c_void;

    use windows_sys::Win32::Networking::WinHttp::*;
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (host, port, path, secure) = split_url(&p.endpoint)?;
    let body = body_json(p, history, dir, allow_ops);
    unsafe {
        let agent = wide("ZenFile AI/1.0");
        let session = WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                                 std::ptr::null(), std::ptr::null(), 0);
        if session.is_null() { return Err("WinHttpOpen 失败".into()); }
        WinHttpSetTimeouts(session, 8000, 12000, 12000, 60000);
        let host_w = wide(&host);
        let connect = WinHttpConnect(session, host_w.as_ptr(), port, 0);
        if connect.is_null() { WinHttpCloseHandle(session); return Err("连接服务器失败".into()); }
        let verb = wide("POST");
        let path_w = wide(&path);
        let flags = if secure { WINHTTP_FLAG_SECURE } else { 0 };
        let request = WinHttpOpenRequest(connect, verb.as_ptr(), path_w.as_ptr(),
                                         std::ptr::null(), std::ptr::null(),
                                         std::ptr::null(), flags);
        if request.is_null() {
            WinHttpCloseHandle(connect); WinHttpCloseHandle(session);
            return Err("创建请求失败".into());
        }
        let mut headers = String::from("Content-Type: application/json\r\nAccept: application/json\r\n");
        if !p.api_key.trim().is_empty() {
            headers.push_str("Authorization: Bearer ");
            headers.push_str(p.api_key.trim());
            headers.push_str("\r\n");
        }
        let headers_w = wide(&headers);
        let bytes = body.as_bytes();
        let ok = WinHttpSendRequest(request, headers_w.as_ptr(), u32::MAX,
                                    bytes.as_ptr() as *const c_void, bytes.len() as u32,
                                    bytes.len() as u32, 0);
        if ok == 0 {
            WinHttpCloseHandle(request); WinHttpCloseHandle(connect); WinHttpCloseHandle(session);
            return Err(format!("发送请求失败（Win32 {}）", get_last_error()));
        }
        if WinHttpReceiveResponse(request, std::ptr::null_mut()) == 0 {
            WinHttpCloseHandle(request); WinHttpCloseHandle(connect); WinHttpCloseHandle(session);
            return Err(format!("接收响应失败（Win32 {}）", get_last_error()));
        }
        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(request, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                            std::ptr::null(), &mut status as *mut _ as *mut c_void,
                            &mut status_len, std::ptr::null_mut());
        let mut raw = Vec::new();
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(request, &mut avail) == 0 || avail == 0 { break; }
            let mut buf = vec![0u8; avail as usize];
            let mut read: u32 = 0;
            if WinHttpReadData(request, buf.as_mut_ptr() as *mut c_void, avail, &mut read) == 0 { break; }
            buf.truncate(read as usize);
            raw.extend_from_slice(&buf);
            if raw.len() > 8 * 1024 * 1024 { break; }
        }
        WinHttpCloseHandle(request); WinHttpCloseHandle(connect); WinHttpCloseHandle(session);
        let text = String::from_utf8_lossy(&raw).into_owned();
        if !(200..300).contains(&status) {
            return Err(format!("HTTP {}；{}", status, text.chars().take(300).collect::<String>()));
        }
        parse_reply(&text)
    }
}

#[cfg(not(windows))]
fn request_chat(_p: &Provider, _history: &[(u8, String)], _dir: &DirContext, _allow_ops: bool)
    -> Result<String, String> {
    Err("当前平台不支持 AI 网络请求".into())
}

fn split_url(url: &str) -> Result<(String, u16, String, bool), String> {
    let rest = url.strip_prefix("https://").map(|r| (r, true, 443))
        .or_else(|| url.strip_prefix("http://").map(|r| (r, false, 80)))
        .ok_or_else(|| "接口地址必须以 http:// 或 https:// 开头".to_owned())?;
    let (authority, path) = match rest.0.find('/') {
        Some(i) => (&rest.0[..i], &rest.0[i..]),
        None => (rest.0, "/"),
    };
    let mut it = authority.rsplitn(2, ':');
    let maybe_port = it.next().unwrap_or("");
    let host_port = if let Some(host) = it.next() {
        if let Ok(port) = maybe_port.parse::<u16>() { (host.to_owned(), port) }
        else { return Err("接口地址端口无效".into()); } 
    } else { (authority.to_owned(), rest.2) };
    Ok((host_port.0, host_port.1, path.to_owned(), rest.1))
}

#[cfg(windows)]
fn get_last_error() -> u32 {
    use windows_sys::Win32::Foundation::GetLastError;
    unsafe { GetLastError() }
}

// ---------------------------------------------------------------------------
// 录音（winmm waveIn）
// ---------------------------------------------------------------------------

/// 录音会话句柄。Drop 时自动停止并释放设备。
#[cfg(windows)]
pub struct Recorder {
    inner: Arc<Mutex<RecState>>,
}

#[cfg(windows)]
struct RecState {
    hwi: isize,
    headers: Vec<Box<[u8]>>,
    level: f32,
    stop: bool,
    total: u64,
}

#[cfg(windows)]
unsafe impl Send for RecState {}

#[cfg(windows)]
impl Recorder {
    /// 以 16kHz / 单声道 / 16bit 打开默认录音设备。
    pub fn start() -> Result<Self, String> {
        use windows_sys::Win32::Media::Audio::*;
        unsafe {
            let mut fmt: WAVEFORMATEX = std::mem::zeroed();
            fmt.wFormatTag = WAVE_FORMAT_PCM as u16;
            fmt.nChannels = 1;
            fmt.nSamplesPerSec = 16_000;
            fmt.wBitsPerSample = 16;
            fmt.nBlockAlign = (fmt.nChannels * fmt.wBitsPerSample / 8) as u16;
            fmt.nAvgBytesPerSec = fmt.nSamplesPerSec * fmt.nBlockAlign as u32;
            fmt.cbSize = 0;
            let mut hwi: HWAVEIN = std::ptr::null_mut();
            let rc = waveInOpen(&mut hwi, WAVE_MAPPER, &fmt, 0, 0, CALLBACK_NULL);
            if rc != 0 || hwi.is_null() {
                return Err(format!("无法打开麦克风（winmm {rc}）"));
            }
            let mut headers: Vec<Box<[u8]>> = Vec::new();
            // 4 个 100ms 缓冲轮转。
            for _ in 0..4 {
                let mut chunk = vec![0u8; 3200].into_boxed_slice();
                let mut hdr: WAVEHDR = std::mem::zeroed();
                hdr.lpData = chunk.as_mut_ptr();
                hdr.dwBufferLength = chunk.len() as u32;
                if waveInPrepareHeader(hwi, &mut hdr, std::mem::size_of::<WAVEHDR>() as u32) != 0 {
                    waveInClose(hwi);
                    return Err("准备录音缓冲失败".into());
                }
                let _ = waveInAddBuffer(hwi, &mut hdr, std::mem::size_of::<WAVEHDR>() as u32);
                headers.push(chunk);
            }
            if waveInStart(hwi) != 0 {
                waveInClose(hwi);
                return Err("启动录音失败".into());
            }
            let inner = Arc::new(Mutex::new(RecState {
                hwi: hwi as isize, headers, level: 0.0, stop: false, total: 0,
            }));
            Ok(Self { inner })
        }
    }

    /// 采样当前电平（0..1），喂给波形动画。
    pub fn level(&self) -> f32 {
        self.inner.lock().map(|g| g.level).unwrap_or(0.0)
    }

    pub fn elapsed(&self) -> f32 {
        self.inner.lock().map(|g| g.total as f32 / 32_000.0).unwrap_or(0.0)
    }

    pub fn stop(&mut self) {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Media::Audio::*;
            if let Ok(mut g) = self.inner.lock() {
                if g.hwi != 0 {
                    unsafe {
                        waveInStop(g.hwi as HWAVEIN);
                        waveInReset(g.hwi as HWAVEIN);
                        waveInClose(g.hwi as HWAVEIN);
                    }
                    g.hwi = 0;
                }
            }
        }
    }
}

#[cfg(windows)]
impl Drop for Recorder {
    fn drop(&mut self) { self.stop(); }
}

#[cfg(not(windows))]
pub struct Recorder;
#[cfg(not(windows))]
impl Recorder {
    pub fn start() -> Result<Self, String> { Err("当前平台不支持录音".into()) }
    pub fn level(&self) -> f32 { 0.0 }
    pub fn elapsed(&self) -> f32 { 0.0 }
    pub fn stop(&mut self) {}
}

// ---------------------------------------------------------------------------
// 动画进度
// ---------------------------------------------------------------------------

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub fn progress(state: &AiState) -> f32 {
    if state.open {
        smoothstep(state.anim_at.unwrap_or(state.open_at).elapsed().as_secs_f32() / 0.24)
    } else if let Some(close) = state.close_at {
        1.0 - smoothstep(close.elapsed().as_secs_f32() / 0.18)
    } else { 0.0 }
}

pub fn active(state: &AiState) -> bool {
    state.open || state.close_at
        .map(|t| t.elapsed() < Duration::from_millis(200)).unwrap_or(false)
}

/// 面板是否还需要逐帧推进（动画 / 请求 / 录音 / 拉取）。
pub fn animating(state: &AiState, p: f32) -> bool {
    let settling = p > 0.0005 && p < 0.9995;
    let fresh = state.messages.iter()
        .any(|m| m.born.elapsed() < Duration::from_millis(300));
    // 下拉只在开场动画那 0.4s 内需要逐帧；之后悬停淡入淡出由 anim::fade
    // 自己请求重绘，常驻 60fps 会把面板开着时的 CPU 吃满（实测 ~100%）。
    let menu_settling = state.menu.is_some()
        && state.menu_at.map(|t| t.elapsed() < Duration::from_millis(400)).unwrap_or(false);
    settling || state.busy || fresh || state.voice.recording || menu_settling
        || state.fetch.is_some()
}

/// 抽屉主体当前显示的是哪一页：0 会话 / 1 引导。
/// 设置弹窗是独立浮层，不参与这里的页切换。
pub fn page(state: &AiState) -> u8 {
    if state.ready() { 0 } else { 1 }
}

// ---------------------------------------------------------------------------
// 界面用的小数据：下拉选项、录音电平
// ---------------------------------------------------------------------------

impl AiState {
    /// 打开/收起某个下拉（None 关闭）。
    pub fn toggle_menu(&mut self, which: &str) {
        self.menu = if self.menu.as_deref() == Some(which) { None }
                    else { Some(which.to_owned()) };
        self.menu_at = self.menu.as_ref().map(|_| Instant::now());
    }

    pub fn close_menu(&mut self) {
        self.menu = None;
        self.menu_at = None;
    }

    /// 新建一家提供商并直接进入编辑。
    pub fn start_new_provider(&mut self) {
        let id = next_id(&self.providers);
        self.draft = Some(Provider::blank(id.clone()));
        self.editing = Some(id);
        self.close_menu();
        // 先给模板网格：28 家现成的比让用户手填地址快得多。
        self.edit_step = 0;
        self.modal_closing = false;
        self.preset_scroll = 0.0;
        self.model_row_open = None;
    }

    /// 跳过目录，直接进空白表单。
    pub fn start_blank_provider(&mut self) {
        let id = next_id(&self.providers);
        self.draft = Some(Provider::blank(id.clone()));
        self.editing = Some(id);
        self.close_menu();
        self.edit_step = 1;
        self.modal_closing = false;
        self.fetch_note = None;
    }

    /// 编辑当前提供方。
    pub fn edit_active(&mut self) {
        if let Some(pr) = self.active_provider().cloned() {
            self.draft = Some(pr.clone());
            self.editing = Some(pr.id);
            self.close_menu();
            self.edit_step = 1;
            self.modal_closing = false;
            self.model_row_open = None;
        } else {
            self.start_new_provider();
        }
    }

    /// 提交编辑器草稿。
    pub fn commit_draft(&mut self) {
        let Some(mut d) = self.draft.clone() else { return; };
        if d.name.trim().is_empty() {
            d.name = d.endpoint.split("//").nth(1)
                .and_then(|s| s.split('/').next())
                .filter(|s| !s.is_empty())
                .unwrap_or("提供商").to_owned();
        }
        if d.models.is_empty() { d.models.push(ModelCfg::new(d.model.clone())); }
        if !d.models.iter().any(|m| m.id == d.model) {
            d.model = d.models.first().map(|m| m.id.clone()).unwrap_or_default();
        }
        let id = d.id.clone();
        if let Some(slot) = self.providers.iter_mut().find(|p| p.id == id) {
            *slot = d;
        } else {
            self.providers.push(d);
        }
        self.active = Some(id);
        self.editing = None;
        self.draft = None;
        self.dirty = true;
        self.messages.clear();
    }

    pub fn delete_provider(&mut self, id: &str) {
        self.providers.retain(|p| p.id != id);
        if self.active.as_deref() == Some(id) || self.active.is_none() {
            self.active = self.providers.first().map(|p| p.id.clone());
        }
        self.editing = None;
        self.draft = None;
        self.dirty = true;
    }

    /// 从预设新建提供商（签名：地址、模型都填好，用户只需补密钥）。
    #[allow(clippy::wrong_self_convention)]
    pub fn from_preset(&mut self, p: &Preset) {
        let id = next_id(&self.providers);
        self.draft = Some(Provider::from_preset(p, id.clone()));
        self.editing = Some(id);
        self.close_menu();
        self.edit_step = 1;
        self.modal_closing = false;
        self.fetch_note = None;
        self.scroll = 0.0;
        self.model_row_open = None;
    }

    /// 后台拉取当前编辑中提供商的模型清单。
    pub fn start_fetch(&mut self) {
        let Some(d) = self.draft.as_ref() else { return; };
        let url = {
            let pr = presets::find(&d.preset);
            match pr {
                Some(p) if !p.models_path.is_empty() => p.models_url(),
                Some(_) => String::new(),
                None => {
                    let mut base = d.endpoint.clone();
                    for suf in ["/chat/completions", "/completions"] {
                        if let Some(i) = base.find(suf) { base.truncate(i); break; }
                    }
                    format!("{}/models", base.trim_end_matches('/'))
                }
            }
        };
        if url.is_empty() { return; }
        self.fetch_note = None;
        let key = d.api_key.clone();
        let slot = Arc::new(Mutex::new(FetchSlot::default()));
        let out = slot.clone();
        self.fetch = Some(slot);
        std::thread::spawn(move || {
            let r = fetch_models(&url, &key);
            if let Ok(mut g) = out.lock() {
                g.done = true;
                match r { Ok(v) => g.models = v, Err(e) => g.error = Some(e) }
            }
        });
    }

    /// 把拉取结果并入草稿。
    pub fn poll_fetch(&mut self) {
        let Some(slot) = self.fetch.clone() else { return; };
        let Ok(g) = slot.lock() else { return; };
        if !g.done { return; }
        let (models, err) = (g.models.clone(), g.error.clone());
        drop(g);
        self.fetch = None;
        if let Some(d) = self.draft.as_mut() {
            if !models.is_empty() {
                let before = d.models.len();
                d.merge_models(&models);
                if d.model.is_empty() {
                    d.model = models[0].clone();
                }
                let added = d.models.len().saturating_sub(before);
                self.fetch_note = Some(if added == 0 {
                    format!("上游 {} 个模型，已全部在列表里", models.len())
                } else {
                    format!("已获取 {} 个，新增 {added} 个", models.len())
                });
            } else if let Some(e) = err {
                self.fetch_note = Some(e);
            } else {
                self.fetch_note = Some("上游没有返回模型".into());
            }
        }
        self.dirty = true;
    }

    pub fn attach(&mut self, path: std::path::PathBuf) {
        if self.attachments.iter().any(|a| a.path == path) { return; }
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let is_dir = path.is_dir();
        self.attachments.push(Attachment { path, size, is_dir });
    }

    pub fn start_voice(&mut self) {
        self.voice.recording = true;
        self.voice.started = Some(Instant::now());
        self.voice.last_text = None;
        self.voice.error = None;
        self.voice.levels.clear();
    }

    pub fn stop_voice(&mut self) {
        self.voice.recording = false;
        self.voice.started = None;
        self.voice.last_text = Some("[录音已保存，转写需配置语音服务]".into());
    }
}

// ---------------------------------------------------------------------------
// 目录上下文 + 结构化文件操作
// ---------------------------------------------------------------------------

/// 一次请求的目录上下文：当前目录、里面的条目、以及当前选中的项。
///
/// 每次发消息都重新抓一份（而不是打开面板时抓一次），这样用户在会话中途
/// 跳了目录、选了别的文件，模型看到的也永远是最新的。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DirContext {
    pub path: std::path::PathBuf,
    /// (名字, 是否目录, 字节数, 修改时间秒)。
    pub entries: Vec<(String, bool, u64, i64)>,
    /// 当前选中的条目名（不是完整路径，给模型看更省 token）。
    pub selected: Vec<String>,
}

impl DirContext {
    /// 目录不可用（回收站、便携设备、空路径）时返回空上下文。
    pub fn collect(path: &std::path::Path, selected: &[std::path::PathBuf]) -> Self {
        let mut ctx = DirContext { path: path.to_path_buf(), ..Default::default() };
        ctx.selected = selected.iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        let Ok(rd) = std::fs::read_dir(path) else { return ctx };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            let md = e.metadata().ok();
            let name = e.file_name().to_string_lossy().into_owned();
            if name == "." || name == ".." { continue; }
            let size = md.as_ref().map(|m| m.len()).unwrap_or(0);
            let modified = md.as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            ctx.entries.push((name, ft.is_dir(), size, modified));
        }
        ctx.entries.sort_by_key(|a| a.0.to_lowercase());
        ctx
    }

    /// 拼成注入系统提示的一段文本。条目上限 200：再多模型也读不完，
    /// 只会挤掉对话本身。
    pub fn as_prompt(&self) -> String {
        let mut s = String::new();
        s.push_str("\n\n【当前目录】\n");
        s.push_str(&format!("路径：{}\n", self.path.display()));
        if self.entries.is_empty() {
            s.push_str("（这个位置无法列举，可能是回收站或便携设备）\n");
        } else {
            s.push_str("内容：\n");
            for (name, is_dir, size, _) in self.entries.iter().take(200) {
                if *is_dir {
                    s.push_str(&format!("  [目录] {name}\n"));
                } else {
                    s.push_str(&format!("  [文件] {name} ({})\n", human_size(*size)));
                }
            }
            if self.entries.len() > 200 {
                s.push_str(&format!("  ……另有 {} 项未列出\n", self.entries.len() - 200));
            }
        }
        if !self.selected.is_empty() {
            s.push_str(&format!("当前选中：{}\n", self.selected.join("、")));
        }
        s
    }
}

fn human_size(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i + 1 < UNITS.len() { v /= 1024.0; i += 1; }
    if i == 0 { format!("{n} B") } else { format!("{v:.1} {}", UNITS[i]) }
}

/// 模型可以在回复里用 ```zenfile 代码块提出文件操作请求。
/// 这里解析出操作列表，并同时返回去掉这些代码块后的展示文本。
pub fn parse_ops(reply: &str) -> (String, Vec<zenfile_core::model::AiFileOp>) {
    const FENCE: &str = "```zenfile";
    let mut ops = Vec::new();
    let mut shown = String::with_capacity(reply.len());
    let mut rest = reply;
    while let Some(i) = rest.find(FENCE) {
        shown.push_str(&rest[..i]);
        let after = &rest[i + FENCE.len()..];
        let Some(end) = after.find("```") else {
            // 没闭合（流式截断）：整段按正文显示，不执行任何操作。
            shown.push_str(TAG_OPEN);
            shown.push_str(after);
            return (shown, ops);
        };
        let body = &after[..end];
        // 只认一行一个 JSON 的形式；非法行直接忽略，绝不猜。
        for line in body.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with("//") { continue; }
            if let Some(op) = op_from_json(line) { ops.push(op); }
        }
        rest = &after[end + 3..];
    }
    shown.push_str(rest);
    (shown.trim().to_string(), ops)
}

const TAG_OPEN: &str = "\n```zenfile\n";

/// 解析一行操作 JSON。支持：
/// {"op":"new_folder","name":"备份"}
/// {"op":"rename","from":"a.txt","to":"b.txt"}
/// {"op":"trash","paths":["a.txt","b/"]}
/// {"op":"navigate","path":"C:\\Windows"}
///
/// 只接受相对名字（不带盘符/分隔符）或已存在的绝对路径，避免模型幻觉出
/// 目录外的路径。
fn op_from_json(line: &str) -> Option<zenfile_core::model::AiFileOp> {
    use zenfile_core::model::AiFileOp;
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    match v.get("op")?.as_str()? {
        "new_folder" => {
            let name = v.get("name")?.as_str()?.trim().to_owned();
            if !safe_name(&name) { return None; }
            Some(AiFileOp::NewFolder { dir: Default::default(), name })
        }
        "rename" => {
            let from = v.get("from")?.as_str()?.trim().to_owned();
            let to = v.get("to")?.as_str()?.trim().to_owned();
            if from.is_empty() || !safe_name(&to) { return None; }
            Some(AiFileOp::Rename { from: from.into(), to: to.into() })
        }
        "trash" => {
            let paths = v.get("paths")?.as_array()?
                .iter().filter_map(|p| p.as_str())
                .map(|s| s.trim()).filter(|s| !s.is_empty())
                .map(std::path::PathBuf::from).collect::<Vec<_>>();
            if paths.is_empty() { return None; }
            Some(AiFileOp::Trash { paths })
        }
        "navigate" => {
            let p = v.get("path")?.as_str()?.trim().to_owned();
            if p.is_empty() { return None; }
            Some(AiFileOp::Navigate { path: p.into() })
        }
        _ => None,
    }
}

/// 文件名合法性：与 ZenFile 自己的重命名校验一致，且不允许路径分隔符 ——
/// 模型给出的「名字」必须是当前目录里的一个名字，不能夹带路径。
fn safe_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars().count() <= 255
        && !s.ends_with('.')
        && !s.chars().any(|c| c.is_control())
        && !s.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
}

/// 把模型给出的相对名字/路径，按当前目录解析成绝对路径；指向目录之外的
/// 请求一律拒绝（返回 None），交给调用方报告「已忽略」。
pub fn resolve_target(dir: &std::path::Path, raw: &std::path::Path)
    -> Option<std::path::PathBuf>
{
    let p = if raw.is_absolute() { raw.to_path_buf() } else { dir.join(raw) };
    // 统一去掉 `.` / `..` 后再比较前缀，避免 `..\..\Windows` 钻出当前目录。
    let mut norm = std::path::PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => { norm.pop(); }
            other => norm.push(other.as_os_str()),
        }
    }
    let base = crate::ai::normalized(dir);
    if norm.starts_with(&base) { Some(norm) } else { None }
}

/// 去掉 `.` / `..` 的等价路径，供前缀比较使用。
pub fn normalized(p: &std::path::Path) -> std::path::PathBuf {
    let mut out = std::path::PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => { out.pop(); }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// 读「允许 AI 改文件」开关。与提供商配置一起在打开面板时恢复，
/// 避免默认值把用户上次的选择覆盖掉。
pub fn settings_allow_ops(reg: &zenfile_core::plugins::PluginRegistry) -> bool {
    use zenfile_core::plugins::PluginHost;
    reg.setting("zenfile.ai", "allow_ops").map(|v| v == "1").unwrap_or(false)
}

/// 从插件注册表读回已保存的配置。`providers`/`active` 两个键是新版格式。
pub fn settings(reg: &zenfile_core::plugins::PluginRegistry) -> (Vec<Provider>, Option<String>) {
    use zenfile_core::plugins::PluginHost;
    let get = |k: &str| reg.setting("zenfile.ai", k).unwrap_or_default();
    let raw = get("providers");
    let (list, active) = load_config(&raw, &get("active"));
    if list.is_empty() {
        // 兼容旧版：只有 endpoint/model/api_key 单条配置。
        let ep = get("endpoint");
        if ep.trim().is_empty() { return (Vec::new(), None); }
        let model = get("model");
        let mut one = Provider::blank("p1");
        one.endpoint = ep;
        one.api_key = get("api_key");
        if !model.trim().is_empty() { one.models = vec![ModelCfg::new(model.clone())]; one.model = model; }
        one.name = one.endpoint.split("//").nth(1)
            .and_then(|s| s.split('/').next()).unwrap_or("提供商").to_owned();
        let sp = get("system_prompt");
        if !sp.trim().is_empty() { one.system_prompt = sp; }
        // 旧版没存过密钥时不要把默认地址当成「已配置」：面板应引导用户设置。
        if one.api_key.trim().is_empty() {
            return (Vec::new(), None);
        }
        return (vec![one], Some("p1".into()));
    }
    (list, active)
}

/// 弹出系统「打开」对话框，多选文件作为附件。取消则返回空。
pub fn pick_attachments() -> Vec<std::path::PathBuf> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::Controls::Dialogs::{
            GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST,
            OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
        };
        // 8K 字符缓冲：多选时先是目录，随后一串以 \0 分隔的文件名，末尾双 \0。
        let mut buf = vec![0u16; 8192];
        let filter: Vec<u16> = "所有文件\0*.*\0\0".encode_utf16().collect();
        let title: Vec<u16> = "选择要发给 AI 的文件\0".encode_utf16().collect();
        let mut ofn: OPENFILENAMEW = std::mem::zeroed();
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = std::ptr::null_mut();
        ofn.lpstrFilter = filter.as_ptr();
        ofn.lpstrFile = buf.as_mut_ptr();
        ofn.nMaxFile = buf.len() as u32;
        ofn.lpstrTitle = title.as_ptr();
        ofn.Flags = OFN_EXPLORER | OFN_ALLOWMULTISELECT | OFN_FILEMUSTEXIST
            | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR;
        if GetOpenFileNameW(&mut ofn) == 0 { return Vec::new(); }
        // 解析：第一段是目录；随后若有内容则是各文件名。
        let mut parts: Vec<String> = Vec::new();
        let mut cur = Vec::new();
        for &c in buf.iter() {
            if c == 0 {
                if cur.is_empty() { break; }
                parts.push(String::from_utf16_lossy(&cur));
                cur.clear();
            } else { cur.push(c); }
        }
        if parts.is_empty() { return Vec::new(); }
        if parts.len() == 1 {
            return vec![std::path::PathBuf::from(&parts[0])];
        }
        let dir = std::path::PathBuf::from(&parts[0]);
        parts.into_iter().skip(1).map(|n| dir.join(n)).collect()
    }
    #[cfg(not(windows))]
    Vec::new()
}

/// 把当前提供商配置写回插件设置（先转成 JSON，再由宿主落盘）。
pub fn persist_pairs(state: &AiState) -> Vec<(String, String)> {
    let (providers, active) = save_config(&state.providers, state.active.as_deref());
    vec![
        ("providers".to_owned(), providers),
        ("active".to_owned(), active),
        ("allow_ops".to_owned(), if state.allow_ops { "1" } else { "0" }.to_owned()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_config_round_trips_and_marks_incomplete_ones() {
        let mut a = Provider::blank("p1");
        a.name = "DeepSeek".into();
        a.endpoint = "https://api.deepseek.com/v1/chat/completions".into();
        a.model = "deepseek-chat".into();
        a.models = vec![ModelCfg::new("deepseek-chat")];
        assert!(!a.configured(), "没有密钥的远程端点不算配置完成");
        a.api_key = "sk-x".into();
        assert!(a.configured());

        let (json, active) = save_config(&[a.clone()], Some("p1"));
        let (list, act) = load_config(&json, &active);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "DeepSeek");
        assert_eq!(act.as_deref(), Some("p1"));
    }

    #[test]
    fn local_endpoints_do_not_require_a_key() {
        let mut a = Provider::blank("p1");
        a.endpoint = "http://127.0.0.1:11434/v1/chat/completions".into();
        a.api_key.clear();
        assert!(a.configured(), "本地端点应免密钥");
        assert!(is_local_endpoint(&a.endpoint));
    }

    #[test]
    fn committing_a_draft_fills_the_name_and_model() {
        let mut st = AiState::default();
        let mut d = Provider::blank("p1");
        d.name = String::new();
        d.endpoint = "https://api.example.com/v1/chat/completions".into();
        d.models.clear();
        d.model = "m1".into();
        st.draft = Some(d);
        st.commit_draft();
        assert_eq!(st.providers.len(), 1);
        let p = &st.providers[0];
        assert!(p.name.contains("api.example.com"), "名字应回落到主机名: {}", p.name);
        assert_eq!(p.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["m1"]);
        assert_eq!(st.active.as_deref(), Some("p1"));
        assert!(st.dirty);
    }

    #[test]
    fn deleting_the_active_provider_picks_another() {
        let mut st = AiState::default();
        for id in ["p1", "p2"] {
            let mut p = Provider::blank(id);
            p.name = id.into();
            p.api_key = "k".into();
            st.providers.push(p);
        }
        st.active = Some("p1".into());
        st.delete_provider("p1");
        assert_eq!(st.providers.len(), 1);
        assert_eq!(st.active.as_deref(), Some("p2"));
    }

    #[test]
    fn effort_and_context_labels_are_human_readable() {
        assert_eq!(effort_label("high"), "高");
        assert_eq!(effort_label("nope"), "中");
        assert_eq!(context_label(128_000), "128K");
        assert_eq!(context_label(1_000_000), "1M");
        assert_eq!(context_label(8_192), "8K");
    }

    #[test]
    fn reply_parsing_accepts_real_server_shapes() {
        // 冒号后带空格 + \u 转义（很多服务端就是这么输出的）
        let spaced = r#"{"choices": [{"message": {"role": "assistant", "content": "\u4f60\u597d"}}]}"#;
        assert_eq!(parse_reply(spaced).unwrap(), "你好");
        // 紧凑格式
        let tight = r#"{"choices":[{"message":{"content":"hi"}}]}"#;
        assert_eq!(parse_reply(tight).unwrap(), "hi");
        // 纯文本中转站
        assert_eq!(parse_reply("plain text").unwrap(), "plain text");
        // 错误体
        assert_eq!(parse_reply(r#"{"error":{"message":"bad key"}}"#).unwrap_err(), "bad key");
    }

    #[test]
    fn reply_parsing_handles_streaming_delta_and_empty_content() {
        assert_eq!(parse_reply(r#"{"choices":[{"delta":{"content":"片段"}}]}"#).unwrap(), "片段");
        let empty = parse_reply(r#"{"choices":[{"message":{"content":""},"finish_reason":"length"}]}"#);
        assert!(empty.unwrap().contains("length"), "没有文本时要说明结束原因");
    }

    fn sample_dir() -> std::path::PathBuf {
        std::path::PathBuf::from(if cfg!(windows) { r"C:\Users\me\Docs" } else { "/home/me/Docs" })
    }

    #[test]
    fn ops_block_is_parsed_and_hidden_from_the_bubble() {
        let reply = "好的，已经规划。\n```zenfile\n{\"op\":\"new_folder\",\"name\":\"备份\"}\n```\n完成后再告诉我。";
        let (shown, ops) = parse_ops(reply);
        assert_eq!(ops.len(), 1);
        assert!(!shown.contains("zenfile"), "操作块不该显示在气泡里: {shown}");
        assert!(shown.contains("已经规划") && shown.contains("完成后再告诉"));
    }

    #[test]
    fn malformed_or_unknown_ops_are_dropped_instead_of_guessed() {
        let reply = "```zenfile\nnot json\n{\"op\":\"format_disk\"}\n{\"op\":\"trash\"}\n```";
        let (_, ops) = parse_ops(reply);
        assert!(ops.is_empty(), "未知/缺字段的操作必须全部忽略");
    }

    #[test]
    fn unclosed_ops_block_is_shown_as_text_not_executed() {
        let reply = "你说的```zenfile\n{\"op\":\"new_folder\",\"name\":\"x\"}";
        let (shown, ops) = parse_ops(reply);
        assert!(ops.is_empty(), "未闭合的块不能执行（流式截断）");
        assert!(shown.contains("new_folder"), "未闭合的内容仍要显示出来");
    }

    #[test]
    fn names_with_separators_are_rejected() {
        let reply = concat!(
            "```zenfile\n",
            "{\"op\":\"new_folder\",\"name\":\"..\\\\..\\\\Windows\"}\n",
            "{\"op\":\"rename\",\"from\":\"a.txt\",\"to\":\"../b.txt\"}\n",
            "```");
        let (_, ops) = parse_ops(reply);
        assert!(ops.is_empty(), "带路径分隔符的名字必须拒绝: {ops:?}");
    }

    #[test]
    fn targets_outside_the_current_directory_are_refused() {
        let dir = sample_dir();
        assert!(resolve_target(&dir, std::path::Path::new("a.txt")).is_some());
        assert!(resolve_target(&dir, std::path::Path::new("sub/a.txt")).is_some());
        assert!(resolve_target(&dir, std::path::Path::new("..\\other\\a.txt")).is_none(),
                "跳出当前目录的路径必须拒绝");
        assert!(resolve_target(&dir, std::path::Path::new("C:\\Windows\\x")).is_none(),
                "绝对路径落在目录外时也必须拒绝");
    }

    #[test]
    fn dir_context_prompt_lists_entries_and_selection() {
        let mut ctx = DirContext { path: sample_dir(), ..Default::default() };
        ctx.entries.push(("a.txt".into(), false, 2048, 0));
        ctx.entries.push(("子目录".into(), true, 0, 0));
        ctx.selected.push("a.txt".into());
        let p = ctx.as_prompt();
        assert!(p.contains("当前目录"));
        assert!(p.contains("[文件] a.txt"));
        assert!(p.contains("[目录] 子目录"));
        assert!(p.contains("当前选中：a.txt"));
    }

    #[test]
    fn long_directories_are_capped_in_the_prompt() {
        let mut ctx = DirContext { path: sample_dir(), ..Default::default() };
        for i in 0..250 {
            ctx.entries.push((format!("f{i}.txt"), false, 1, 0));
        }
        let p = ctx.as_prompt();
        assert!(p.contains("另有 50 项未列出"), "超出上限要明确说明还有多少: {p}");
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn unconfigured_provider_still_answers_locally() {
        let mut st = AiState::default();
        st.input = "你好".into();
        st.send(None);
        for _ in 0..200 {
            st.poll_reply();
            if !st.busy { break; }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!st.busy);
        let last = st.messages.last().unwrap();
        assert_eq!(last.role, 1);
        assert!(last.text.contains("添加提供商") || last.text.contains("没有配置"),
                "未配置时应提示添加提供商: {}", last.text);
    }
}
