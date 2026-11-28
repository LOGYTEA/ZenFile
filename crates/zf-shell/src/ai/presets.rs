//! 内置的模型提供商目录：用户点一下就得到正确的接口地址，不必翻各家文档。
//!
//! 分成四类：
//! - `Api`：厂商直连 API（DeepSeek / Kimi / 通义 / 智谱 …）
//! - `Cloud`：云厂商聚合（阿里云百炼 / 腾讯云 / 火山方舟 / 百度千帆 …）
//! - `Relay`：第三方中转与聚合（OpenRouter / SiliconFlow / Groq …）
//! - `Local`：本地推理（Ollama / LM Studio / vLLM …）
//!
//! 地址一律写成 **OpenAI 兼容的 `/chat/completions` 或 `/v1` 基址**；
//! `base` 是基址，`path` 是可选的补全部分，最终端点由 [`Preset::endpoint`]
//! 拼出。`models_path` 指向该服务的模型列表（OpenAI 兼容的 `/models`）。

/// 预设分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PresetKind {
    Api,
    Cloud,
    Relay,
    Local,
}

impl PresetKind {
    pub fn label(self) -> &'static str {
        match self {
            PresetKind::Api => "厂商直连",
            PresetKind::Cloud => "云平台",
            PresetKind::Relay => "中转 / 聚合",
            PresetKind::Local => "本地模型",
        }
    }
    pub const ALL: [PresetKind; 4] =
        [PresetKind::Api, PresetKind::Cloud, PresetKind::Relay, PresetKind::Local];
}

/// 一个内置模板。只是「表单预填」，保存后成为用户自己的 [`super::Provider`]。
#[derive(Clone, Copy, Debug)]
pub struct Preset {
    /// 稳定 id，用于图标与去重。
    pub id: &'static str,
    pub name: &'static str,
    pub kind: PresetKind,
    /// OpenAI 兼容基址（不含 `/chat/completions`）。
    pub base: &'static str,
    /// 在基址后追加的路径；空表示 `base` 本身已是完整端点。
    pub path: &'static str,
    /// 是否需要密钥。
    pub needs_key: bool,
    /// 申请密钥的页面（「获取密钥」按钮用）。
    pub key_url: &'static str,
    /// 模型列表路径（相对基址）；空表示不支持探测。
    pub models_path: &'static str,
    /// 内置的默认模型（探测不可用时的兜底）。
    pub models: &'static [&'static str],
    /// 一句话说明。
    pub note: &'static str,
}

impl Preset {
    /// 完整的 Chat Completions 端点。
    pub fn endpoint(&self) -> String {
        if self.path.is_empty() { self.base.to_owned() }
        else { format!("{}{}", self.base.trim_end_matches('/'), self.path) }
    }
    pub fn models_url(&self) -> String {
        if self.models_path.is_empty() { String::new() }
        else { format!("{}{}", self.base.trim_end_matches('/'), self.models_path) }
    }
    /// 计费方式标签。API 密钥两种账户通用，这里只做提示。
    pub fn billing(&self) -> &'static str {
        if !self.needs_key { "本地 · 免费" }
        else if self.kind == PresetKind::Local { "自建 · 免费" }
        else { "按量 / 套餐" }
    }
}

macro_rules! p {
    ($id:literal, $name:literal, $kind:ident, $base:literal, $path:literal,
     $key:literal, $key_url:literal, $murl:literal, $models:expr, $note:literal) => {
        Preset {
            id: $id, name: $name, kind: PresetKind::$kind, base: $base, path: $path,
            needs_key: $key, key_url: $key_url, models_path: $murl,
            models: &$models, note: $note,
        }
    };
}

/// 内置目录。顺序即界面顺序：先常用直连，再云平台、中转、本地。
pub const PRESETS: &[Preset] = &[
    // ---------------- 厂商直连 ----------------
    p!("openai", "OpenAI", Api, "https://api.openai.com/v1", "/chat/completions",
      true, "https://platform.openai.com/api-keys", "/models",
      ["gpt-4o", "gpt-4o-mini", "o3-mini"], "官方接口，需要海外网络与密钥"),
    p!("deepseek", "DeepSeek", Api, "https://api.deepseek.com", "/chat/completions",
      true, "https://platform.deepseek.com/api_keys", "/models",
      ["deepseek-chat", "deepseek-reasoner"], "性价比高，reasoner 支持深度思考"),
    p!("moonshot", "Kimi（月之暗面）", Api, "https://api.moonshot.cn/v1", "/chat/completions",
      true, "https://platform.moonshot.cn/console/api-keys", "/models",
      ["moonshot-v1-128k", "kimi-latest"], "长上下文见长"),
    p!("dashscope", "通义千问（阿里云百炼）", Api,
      "https://dashscope.aliyuncs.com/compatible-mode/v1", "/chat/completions",
      true, "https://bailian.console.aliyun.com/", "/models",
      ["qwen-max", "qwen-plus", "qwen-turbo"], "阿里云百炼 OpenAI 兼容模式"),
    p!("zhipu", "智谱 GLM", Api, "https://open.bigmodel.cn/api/paas/v4", "/chat/completions",
      true, "https://open.bigmodel.cn/usercenter/apikeys", "/models",
      ["glm-4-plus", "glm-4-air", "glm-4-flash"], "GLM 系列，flash 免费额度"),
    p!("minimax", "MiniMax", Api, "https://api.minimax.chat/v1", "/text/chatcompletion_v2",
      true, "https://platform.minimaxi.com/user-center/basic-information", "",
      ["abab6.5s-chat"], "需在控制台开启 OpenAI 兼容"),
    p!("baichuan", "百川智能", Api, "https://api.baichuan-ai.com/v1", "/chat/completions",
      true, "https://platform.baichuan-ai.com/console/apikey", "/models",
      ["Baichuan4", "Baichuan3-Turbo"], "国内直连"),
    p!("stepfun", "阶跃星辰 Step", Api, "https://api.stepfun.com/v1", "/chat/completions",
      true, "https://platform.stepfun.com/interface-key", "/models",
      ["step-2-16k", "step-1-8k"], "多模态与语音"),
    p!("lingyi", "零一万物 Yi", Api, "https://api.lingyiwanwu.com/v1", "/chat/completions",
      true, "https://platform.lingyiwanwu.com/apikeys", "/models",
      ["yi-large", "yi-lightning"], "国内直连"),
    p!("mistral", "Mistral AI", Api, "https://api.mistral.ai/v1", "/chat/completions",
      true, "https://console.mistral.ai/api-keys/", "/models",
      ["mistral-large-latest", "codestral-latest"], "欧洲厂商，代码模型强"),
    p!("anthropic", "Anthropic（Claude）", Api,
      "https://api.anthropic.com/v1", "/chat/completions",
      true, "https://console.anthropic.com/settings/keys", "/models",
      ["claude-sonnet-4-5", "claude-haiku-4-5"], "官方 OpenAI 兼容端点"),
    p!("google", "Google Gemini", Api,
      "https://generativelanguage.googleapis.com/v1beta/openai", "/chat/completions",
      true, "https://aistudio.google.com/apikey", "/models",
      ["gemini-2.5-pro", "gemini-2.5-flash"], "AI Studio 免费额度，OpenAI 兼容"),
    p!("xai", "xAI（Grok）", Api, "https://api.x.ai/v1", "/chat/completions",
      true, "https://console.x.ai/", "/models",
      ["grok-4", "grok-3-mini"], "Grok 系列"),

    // ---------------- 云平台 ----------------
    p!("tencent", "腾讯云（混元 / LKE）", Cloud,
      "https://api.hunyuan.cloud.tencent.com/v1", "/chat/completions",
      true, "https://console.cloud.tencent.com/hunyuan/api-key", "/models",
      ["hunyuan-turbos-latest", "hunyuan-large"], "腾讯混元 OpenAI 兼容接口"),
    p!("volcengine", "火山方舟（豆包）", Cloud,
      "https://ark.cn-beijing.volces.com/api/v3", "/chat/completions",
      true, "https://console.volcengine.com/ark", "/models",
      ["doubao-pro-32k", "doubao-lite-32k"], "需先在方舟创建推理接入点"),
    p!("qianfan", "百度千帆", Cloud,
      "https://qianfan.baidubce.com/v2", "/chat/completions",
      true, "https://console.bce.baidu.com/iam/#/iam/apikey/list", "/models",
      ["ernie-4.5-8k-preview", "ernie-speed-128k"], "文心系列"),
    p!("azure", "Azure OpenAI", Cloud, "", "/chat/completions",
      true, "https://portal.azure.com/", "",
      ["gpt-4o"], "地址填你自己的资源名，如 https://xxx.openai.azure.com/openai/deployments/yyy"),
    p!("hunyuan", "腾讯混元（旧版专用）", Cloud,
      "https://hunyuan.tencentcloudapi.com", "/v1/chat/completions",
      true, "https://console.cloud.tencent.com/hunyuan", "",
      ["hunyuan-lite"], "如账号只开通了旧版混元接口"),

    // ---------------- 中转 / 聚合 ----------------
    p!("openrouter", "OpenRouter", Relay, "https://openrouter.ai/api/v1", "/chat/completions",
      true, "https://openrouter.ai/keys", "/models",
      ["openai/gpt-4o", "anthropic/claude-3.7-sonnet"], "聚合数百个模型，一条密钥通用"),
    p!("siliconflow", "硅基流动 SiliconFlow", Relay,
      "https://api.siliconflow.cn/v1", "/chat/completions",
      true, "https://cloud.siliconflow.cn/account/ak", "/models",
      ["deepseek-ai/DeepSeek-V3", "Qwen/Qwen2.5-72B-Instruct"], "国内中转，模型多且便宜"),
    p!("oneapi", "One API / New API 中转", Relay, "", "/v1/chat/completions",
      true, "", "/v1/models",
      [], "自建或第三方 One API：把地址填成中转站域名即可"),
    p!("groq", "Groq", Relay, "https://api.groq.com/openai/v1", "/chat/completions",
      true, "https://console.groq.com/keys", "/models",
      ["llama-3.3-70b-versatile"], "极快的推理速度"),
    p!("together", "Together AI", Relay, "https://api.together.xyz/v1", "/chat/completions",
      true, "https://api.together.ai/settings/api-keys", "/models",
      ["meta-llama/Llama-3.3-70B-Instruct-Turbo"], "开源模型托管"),
    p!("deepinfra", "DeepInfra", Relay, "https://api.deepinfra.com/v1/openai", "/chat/completions",
      true, "https://deepinfra.com/dash/api_keys", "/models",
      ["meta-llama/Llama-3.3-70B-Instruct"], "按量计费，价格低"),
    p!("modelscope", "魔搭 ModelScope", Relay,
      "https://api-inference.modelscope.cn/v1", "/chat/completions",
      true, "https://modelscope.cn/my/myaccesstoken", "/models",
      ["Qwen/Qwen3-235B-A22B", "deepseek-ai/DeepSeek-V3"], "阿里达摩院开源社区，有免费额度"),

    // ---------------- 本地模型 ----------------
    p!("ollama", "Ollama（本地）", Local, "http://127.0.0.1:11434/v1", "/chat/completions",
      false, "https://ollama.com/download", "/models",
      ["llama3.3", "qwen2.5", "deepseek-r1"], "本机推理，默认 11434 端口，免密钥"),
    p!("lmstudio", "LM Studio（本地）", Local, "http://127.0.0.1:1234/v1", "/chat/completions",
      false, "https://lmstudio.ai/", "/models",
      ["local-model"], "桌面端加载 GGUF，默认 1234 端口"),
    p!("vllm", "vLLM（本地）", Local, "http://127.0.0.1:8000/v1", "/chat/completions",
      false, "https://docs.vllm.ai/", "/models",
      [], "自建推理服务，OpenAI 兼容"),
];

impl Preset {
    /// 卡片底色：优先用官方品牌色（与图标同源），没有的按 id 散列出稳定色。
    pub fn tint(&self) -> egui::Color32 {
        if let Some(hex) = brand_hex(self.id) {
            return egui::Color32::from_rgb(
                ((hex >> 16) & 0xFF) as u8, ((hex >> 8) & 0xFF) as u8, (hex & 0xFF) as u8);
        }
        let h = self.id.bytes().fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
        const PALETTE: [(u8, u8, u8); 10] = [
            (0x10, 0x6E, 0xB8), (0x2F, 0x86, 0x6B), (0xB4, 0x52, 0x1C),
            (0x6B, 0x4A, 0xC8), (0x1F, 0x7A, 0x8C), (0x9A, 0x3B, 0x6D),
            (0x4A, 0x5E, 0xC0), (0x2D, 0x7A, 0x3E), (0x8A, 0x5A, 0x10),
            (0x41, 0x52, 0x63),
        ];
        let (r, g, b) = PALETTE[(h as usize) % PALETTE.len()];
        egui::Color32::from_rgb(r, g, b)
    }
}

/// 官方品牌色，用于图标本身（不再铺底色）。
///
/// 官方识别色里有一批接近纯黑（OpenAI / Kimi / Ollama / LM Studio），
/// 直接画在深色主题上等于看不见。所以按主题做一次亮度约束：深色主题下
/// 亮度不足就朝白提亮，浅色主题下朝黑压暗，色相保持不变。
pub fn brand_color(id: &str, dark: bool) -> Option<egui::Color32> {
    let h = brand_hex(id)?;
    let (mut r, mut g, mut b) = (((h >> 16) & 0xFF) as f32, ((h >> 8) & 0xFF) as f32,
                                 (h & 0xFF) as f32);
    let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if dark {
        if lum < 150.0 {
            let k = ((150.0 - lum) / 150.0).min(1.0) * 0.78;
            r += (255.0 - r) * k; g += (255.0 - g) * k; b += (255.0 - b) * k;
        }
    } else if lum > 170.0 {
        let k = ((lum - 170.0) / 85.0).min(1.0) * 0.55;
        r -= r * k; g -= g * k; b -= b * k;
    }
    Some(egui::Color32::from_rgb(r as u8, g as u8, b as u8))
}

/// 官方品牌色（取自各厂商标识）。白字在这些色上都要可读，太浅的往下压。
fn brand_hex(id: &str) -> Option<u32> {
    Some(match id {
        "openai" => 0x0B0B0B,
        "deepseek" => 0x4D6BFE,
        "moonshot" => 0x1A1A1A,
        "dashscope" => 0x6950EF,
        "minimax" => 0xE73562,
        "mistral" => 0xFA520F,
        "anthropic" => 0xC15F3C,
        "google" => 0x8E75B2,
        "xai" => 0x1B1B1B,
        "tencent" | "hunyuan" => 0x0052D9,
        "volcengine" => 0x3C8CFF,
        "qianfan" => 0x2932E1,
        "azure" => 0x0078D4,
        "openrouter" => 0x646C78,
        "siliconflow" => 0x6E56CF,
        "modelscope" => 0x624AFF,
        "groq" => 0xF55036,
        "together" => 0x0F6FFF,
        "deepinfra" => 0x1F7A8C,
        "ollama" => 0x262626,
        "lmstudio" => 0x2E2E2E,
        "vllm" => 0x30A2FF,
        _ => return None,
    })
}

/// 有官方图标素材的预设 → 主程序内置图标。没有的回落为字母徽标。
///
/// 只用能确认为该品牌官方标志的素材（`assets/fluent-mono` 中已核对）。
/// 品牌图标宁缺毋滥：标错的徽标比字母徽标更糟。
pub fn brand_icon(id: &str) -> Option<&'static str> {
    match id {
        "openai" => Some("spark"),
        "deepseek" => Some("deepseek"),
        "ollama" => Some("ollama"),
        "openrouter" => Some("openrouter"),
        "anthropic" => Some("anthropic"),
        "dashscope" => Some("qwen"),
        "moonshot" => Some("kimi"),
        "minimax" => Some("minimax"),
        "mistral" => Some("mistralai"),
        "siliconflow" => None,
        "modelscope" => Some("modelscope"),
        "volcengine" => Some("bytedance"),
        "qianfan" => Some("baidu"),
        "tencent" | "hunyuan" => Some("tencenthy"),
        "google" => Some("googlegemini"),
        "lmstudio" => Some("lmstudio"),
        "vllm" => Some("vllm"),
        _ => None,
    }
}

pub fn find(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

pub fn by_kind(kind: PresetKind) -> impl Iterator<Item = &'static Preset> {
    PRESETS.iter().filter(move |p| p.kind == kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preset_has_a_unique_id_and_sane_endpoint() {
        let mut seen = std::collections::HashSet::new();
        for p in PRESETS {
            assert!(seen.insert(p.id), "重复的预设 id: {}", p.id);
            let e = p.endpoint();
            if p.base.is_empty() {
                // Azure / One API 需要用户自己填域名。
                assert!(e.starts_with('/'), "{} 应只有路径", p.id);
            } else {
                assert!(e.starts_with("http"), "{} 端点不是 URL: {}", p.id, e);
            }
        }
    }

    #[test]
    fn catalog_covers_all_four_kinds_and_at_least_twenty_entries() {
        assert!(PRESETS.len() >= 20, "预设数量不足: {}", PRESETS.len());
        for k in PresetKind::ALL {
            assert!(by_kind(k).count() > 0, "{:?} 分类为空", k);
        }
    }

    #[test]
    fn models_path_builds_a_usable_url() {
        let ds = find("deepseek").unwrap();
        assert_eq!(ds.models_url(), "https://api.deepseek.com/models");
        assert_eq!(ds.endpoint(), "https://api.deepseek.com/chat/completions");
        assert_eq!(find("openai").unwrap().endpoint(),
                   "https://api.openai.com/v1/chat/completions");
    }

    #[test]
    fn local_presets_do_not_require_keys() {
        for p in by_kind(PresetKind::Local) {
            assert!(!p.needs_key, "{} 不应要求密钥", p.id);
        }
    }

    #[test]
    fn every_brand_icon_matches_an_existing_mono_asset() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/fluent-mono");
        for p in PRESETS {
            if let Some(key) = brand_icon(p.id) {
                let f = dir.join(format!("{key}.svg"));
                assert!(f.exists(), "{} 的图标 {key}.svg 不存在", p.id);
            }
        }
    }

    /// 深色主题下，所有品牌图标都必须亮到能看见；浅色主题下要压得住。
    #[test]
    fn brand_colours_stay_readable_on_both_themes() {
        let lum = |c: egui::Color32| 0.2126 * c.r() as f32 + 0.7152 * c.g() as f32
            + 0.0722 * c.b() as f32;
        for p in PRESETS {
            if let Some(c) = brand_color(p.id, true) {
                assert!(lum(c) >= 120.0, "{} 在深色主题下太暗: {:?}", p.id, c);
            }
            if let Some(c) = brand_color(p.id, false) {
                assert!(lum(c) <= 210.0, "{} 在浅色主题下太亮: {:?}", p.id, c);
            }
        }
    }

    #[test]
    fn billing_label_distinguishes_free_local_from_paid() {
        assert_eq!(find("ollama").unwrap().billing(), "本地 · 免费");
        assert_eq!(find("deepseek").unwrap().billing(), "按量 / 套餐");
    }
}
