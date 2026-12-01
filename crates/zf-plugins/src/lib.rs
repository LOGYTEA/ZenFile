#![allow(dead_code)]
//! ZenFile plugin host component (zenfile_plugins.dll).
//!
//! Narrow C ABI for the M4 Extism/WASM lane. The host keeps descriptors only -
//! no wasmtime Store is instantiated until a plugin is actually invoked, and
//! idle descriptors are evicted so the runtime tax drops back to zero.

mod archive;
mod index;
mod export;
mod office;
mod openwith;
mod reader;
mod recovery;
#[cfg(windows)]
mod shell_integration;

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// v3 增加扩展点清单 / 贡献点 / 设置 / 压缩包操作的 C ABI。
pub const PLUGINS_API_VERSION: u32 = 3;

struct Descriptor {
    id: String,
    kind: i32,
    last_used: Instant,
    memory_limit: usize,
}

static REGISTRY: Mutex<Vec<Descriptor>> = Mutex::new(Vec::new());
static MEMORY_QUOTA: usize = 64 * 1024 * 1024;

#[no_mangle]
pub extern "C" fn zf_plugins_api_version() -> u32 { PLUGINS_API_VERSION }

/// # Safety
///
/// `id` 必须指向连续、已初始化且可读的 `id_len` 个字节；这些字节应为
/// UTF-8 插件 ID，不需要以 NUL 结尾，并且必须在本次调用期间保持有效且不被修改。
/// 输入缓冲区只读，不得与同一调用的其他输入/输出缓冲区重叠。函数会复制 ID，
/// 不保存指针，也不接受插件句柄或回调；注册表由内部互斥锁保护，可并发调用。
#[no_mangle]
pub unsafe extern "C" fn zf_plugins_register(
    id: *const u8, id_len: usize, kind: i32, memory_limit: usize,
) -> i32 {
    if id.is_null() || id_len == 0 || id_len > 256 { return -1; }
    let Ok(s) = std::str::from_utf8(std::slice::from_raw_parts(id, id_len)) else { return -1; };
    let Ok(mut g) = REGISTRY.lock() else { return -2; };
    if g.iter().any(|d| d.id == s) { return -3; }
    let quota = memory_limit.min(MEMORY_QUOTA);
    g.push(Descriptor { id: s.to_owned(), kind, last_used: Instant::now(), memory_limit: quota });
    0
}

#[no_mangle]
pub extern "C" fn zf_plugins_count() -> u32 {
    REGISTRY.lock().map(|g| g.len() as u32).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn zf_plugins_memory_quota() -> usize { MEMORY_QUOTA }

/// Evict descriptors idle for longer than `timeout_ms`; returns the count removed.
#[no_mangle]
pub extern "C" fn zf_plugins_unload_idle(timeout_ms: u64) -> u32 {
    let Ok(mut g) = REGISTRY.lock() else { return 0; };
    let now = Instant::now();
    let before = g.len();
    g.retain(|d| now.duration_since(d.last_used) < Duration::from_millis(timeout_ms));
    (before - g.len()) as u32
}

/// # Safety
///
/// `out` 必须指向至少 `cap` 个字节、可写且不与任何其他活跃分配重叠的缓冲区，
/// 并在调用期间保持有效；`cap` 不得超过实际分配大小。该缓冲区仅作为输出，
/// 函数不读取其中的旧内容，也不追加 NUL；成功返回值才是有效 UTF-8 字节数。
#[no_mangle]
pub unsafe extern "C" fn zf_plugins_probe(out: *mut u8, cap: usize) -> i32 {
    let text = format!(
        "zenfile-plugins/{} count={} quota={}MiB",
        env!("CARGO_PKG_VERSION"),
        zf_plugins_count(),
        MEMORY_QUOTA / (1024 * 1024),
    );
    let b = text.as_bytes();
    if out.is_null() || b.len() > cap { return -1; }
    std::ptr::copy_nonoverlapping(b.as_ptr(), out, b.len());
    b.len() as i32
}

#[allow(dead_code)]
fn descriptor_kind_names() -> [&'static str; 3] {
    ["preview", "context_menu", "command"]
}

// ---------------------------------------------------------------------------
// 扩展点与内置插件（数据面）
//
// 宿主只认识两类数据结构：`PluginManifest`（插件清单 + 可编辑设置）与
// `Contribution`（往某个扩展点注入的条目）。这里以 JSON 字符串跨 ABI 传递，
// 避免为每种结构定义一套 C struct。内置压缩包插件在此登记为
// builtin=true / removable=false，因此设置页不会提供卸载入口。
// ---------------------------------------------------------------------------

// r##"..."##：JSON 里含 "#RRGGBB 这样的字面量，单井号会被误判为结束符。
const MANIFESTS_JSON: &str = r##"[
 {"id":"zenfile.archive","name":"压缩包","version":"1.0.0",
  "description":"原生打开、压缩、解压与创建压缩包，覆盖 60+ 种格式及分卷卷组。",
  "builtin":true,"removable":false,"enabled":true,
  "settings":[
   {"key":"extract_to_subfolder","label":"解压到同名子文件夹","kind":"bool","value":"1","options":[],"hint":"关闭时直接解压到当前目录"},
   {"key":"delete_after_extract","label":"解压后删除原文件","kind":"bool","value":"0","options":[],"hint":"解压成功后删除原压缩包及全部分卷"},
   {"key":"delete_after_compress","label":"压缩后删除原文件","kind":"bool","value":"0","options":[],"hint":"压缩成功后删除参与压缩的文件与文件夹"},
   {"key":"overwrite","label":"覆盖已存在文件","kind":"bool","value":"0","options":[],"hint":"解压时是否允许覆盖目标目录中的同名文件"},
   {"key":"compression_level","label":"压缩等级","kind":"choice","value":"5","options":["0","1","3","5","7","9"],"hint":"0 为仅打包，9 为极限压缩"},
   {"key":"default_format","label":"默认压缩格式","kind":"choice","value":"zip","options":["zip","7z","tar.gz","tar","gz","xz","zstd"],"hint":"右键「压缩为」时预选的格式"},
   {"key":"sevenzip_path","label":"7-Zip 路径","kind":"path","value":"","options":[],"hint":"留空自动探测；用于支持 rar/alz/egg/ace 等私有格式"},
   {"key":"password","label":"默认密码","kind":"text","value":"","options":[],"hint":"留空表示不加密；仅对支持加密的格式生效"},
   {"key":"show_in_context_menu","label":"在右键菜单显示","kind":"bool","value":"1","options":[],"hint":"关闭后仍可通过命令与设置调用"},
   {"key":"plugin_accent","label":"主题强调色","kind":"text","value":"","options":[],"hint":"#RRGGBB；留空使用系统主题"},
   {"key":"plugin_background","label":"窗口背景图","kind":"path","value":"","options":[],"hint":"图片绝对路径；留空使用原背景"}
  ]},
 {"id":"zenfile.reader","name":"文档阅读器","version":"1.3.0",
  "description":"在 ZenFile 内打开 txt / md / 代码等文本；排版渲染、源码高亮、实时保存编辑、Markdown 图片、原生 LaTeX、关键词补全与符号配对。通过 host_chrome 扩展点接管宿主外壳。",
  "builtin":true,"removable":true,"enabled":true,
  "settings":[
   {"key":"default_encoding","label":"默认编码","kind":"choice","value":"auto","options":["auto","utf-8","gbk","gb18030","big5","shift_jis","utf-16le","utf-16be","windows-1252"],"hint":"自动检测失败时可手动指定"},
   {"key":"default_view","label":"Markdown 默认视图","kind":"choice","value":"render","options":["render","source"],"hint":"排版预览 / 可直接编辑的源码预览"},
   {"key":"font_size","label":"正文字号","kind":"choice","value":"15","options":["13","15","17","19","22"],"hint":"阅读器正文与源码视图共用"},
   {"key":"math_enabled","label":"渲染 LaTeX 公式","kind":"bool","value":"1","options":[],"hint":"$...$ 行内与 $$...$$ 块级公式"},
   {"key":"word_wrap","label":"自动换行","kind":"bool","value":"1","options":[],"hint":"关闭后长行横向滚动"},
   {"key":"auto_save","label":"编辑实时保存","kind":"bool","value":"1","options":[],"hint":"停止输入 400ms 后自动写回原文件，保留原编码"},
   {"key":"syntax_highlight","label":"语法高亮","kind":"bool","value":"1","options":[],"hint":"注释 / 关键词 / 字符串 / 数字 / Markdown 标记分色"},
   {"key":"auto_pair","label":"符号自动配对","kind":"bool","value":"1","options":[],"hint":"括号、引号、星号、美元符号自动补齐"},
   {"key":"completion","label":"关键词补全","kind":"bool","value":"1","options":[],"hint":"Markdown 结构与代码关键字候选，Tab 接受"}
  ]},
 {"id":"zenfile.index","name":"全盘索引搜索","version":"1.1.0",
  "description":"后台扫描本地与外接磁盘建立文件名索引并持久化快照；可按设备类型包含 U 盘、移动硬盘、光驱、软盘与网络盘。搜索框切到「全盘」后，输入即用 bigram 倒排在内存中秒搜任意文件，双击直达。",
  "builtin":true,"removable":true,"enabled":true,
  "settings":[
   {"key":"enabled","label":"启用索引搜索","kind":"bool","value":"1","options":[],"hint":"关闭后不扫描、不加载快照、全盘模式不可用"},
   {"key":"roots","label":"索引根目录","kind":"text","value":"","options":[],"hint":"分号分隔；每项可以是目录，也可以是单个文件；留空按下方的设备开关自动发现（固定盘、U 盘、移动硬盘、光驱、软盘、网络盘）"},
   {"key":"max_depth","label":"最大扫描深度","kind":"choice","value":"8","options":["4","6","8","12","0"],"hint":"0 表示不限制层数；越深索引越大、扫描越久"},
   {"key":"exclude_dirs","label":"排除目录名","kind":"text","value":"Windows;Program Files;Program Files (x86);ProgramData;$Recycle.Bin;System Volume Information;node_modules;.git;AppData;Temp;Cache;Recovery;PerfLogs;target","options":[],"hint":"分号分隔；命中即跳过整个子树"},
   {"key":"include_hidden","label":"包含隐藏与系统文件","kind":"bool","value":"0","options":[],"hint":"默认跳过隐藏、系统与点开头的文件"},
   {"key":"index_dirs","label":"同时索引文件夹名","kind":"bool","value":"1","options":[],"hint":"关闭后只索引文件，索引更小"},
   {"key":"match_mode","label":"匹配方式","kind":"choice","value":"contains","options":["contains","prefix"],"hint":"contains 为名称任意位置子串；prefix 仅匹配开头"},
   {"key":"search_path","label":"也匹配完整路径","kind":"bool","value":"0","options":[],"hint":"开启后可用目录名检索；首次查询构建路径倒排（关闭即释放，超大索引自动回退全表扫描）"},
   {"key":"max_results","label":"最多返回条数","kind":"choice","value":"200","options":["50","100","200","500","1000"],"hint":"按前缀命中、名称长度、路径深度、修改时间排序"},
   {"key":"max_entries","label":"索引条目上限","kind":"choice","value":"500000","options":["100000","300000","500000","1000000","0"],"hint":"控制内存与扫描耗时；0 表示不限制"},
   {"key":"auto_rebuild","label":"启动时自动刷新","kind":"bool","value":"1","options":[],"hint":"启动时加载快照，并按下面的间隔在后台重建"},
   {"key":"rebuild_interval_min","label":"自动重建间隔（分钟）","kind":"choice","value":"60","options":["0","15","30","60","180","360"],"hint":"0 表示仅手动重建；0 之外按间隔定期刷新"},
   {"key":"auto_idle","label":"空闲时自动索引","kind":"bool","value":"1","options":[],"hint":"输入空闲达到下面的时长后由宿主触发重建；插件只保存这个开关，判断空闲与调用重建都由宿主负责"},
   {"key":"idle_minutes","label":"空闲判定时长（分钟）","kind":"choice","value":"5","options":["1","3","5","10","30"],"hint":"1–120；超出范围按 1 / 120 处理，非数字回落 5"},
   {"key":"auto_schedule","label":"仅在指定时间段索引","kind":"bool","value":"0","options":[],"hint":"只在下面的时间窗内自动重建，避免上班时段被扫描占满磁盘"},
   {"key":"schedule_start","label":"时间段开始","kind":"text","value":"02:00","options":[],"hint":"HH:MM；非法值保留上一次的有效值"},
   {"key":"schedule_end","label":"时间段结束","kind":"text","value":"06:00","options":[],"hint":"HH:MM；可跨夜（如 23:00–06:00），是否在窗内由宿主判断"},
   {"key":"default_global","label":"搜索框默认全盘模式","kind":"bool","value":"0","options":[],"hint":"开启后每次启动搜索框默认走索引搜索"},
   {"key":"include_removable","label":"索引 U 盘 / 可移动存储","kind":"bool","value":"1","options":[],"hint":"U 盘、存储卡、软盘、RAM 盘；USB-C / HDMI 扩展坞上挂载的存储会被识别为 USB 存储并纳入。USB 移动硬盘若被识别为固定盘本就会索引"},
   {"key":"include_optical","label":"索引光盘驱动器","kind":"bool","value":"1","options":[],"hint":"CD / DVD / 蓝光；无介质时自动跳过，读盘期间可能较慢"},
   {"key":"include_network","label":"索引网络驱动器","kind":"bool","value":"0","options":[],"hint":"映射的网络盘；默认关闭，避免全盘扫描远程目录造成长时间占用"}
  ]},
 {"id":"zenfile.recovery","name":"已删除文件恢复","version":"1.0.0",
  "description":"直接只读扫描本地 NTFS 卷的空闲 MFT 记录，找回从回收站清空或 Shift+Delete 彻底删除的文件；按数据运行表恢复到你指定的新目录，不修改原卷。需要管理员权限，成功率取决于数据是否已被覆盖。",
  "builtin":true,"removable":true,"enabled":true,
  "settings":[
   {"key":"max_records","label":"扫描 MFT 记录上限","kind":"choice","value":"50000","options":["10000","50000","100000","200000"],"hint":"越大越可能找到旧记录，但扫描更久；只扫空闲文件记录"},
   {"key":"max_file_mb","label":"可恢复文件最大体积","kind":"choice","value":"200","options":["50","200","512","2048"],"hint":"超过该体积的删除项不列出，避免误恢复大块残留数据"},
   {"key":"skip_system","label":"跳过系统保留记录","kind":"bool","value":"1","options":[],"hint":"跳过 MFT 前 16 条系统记录，防止恢复出损坏的系统元数据"},
   {"key":"default_dest","label":"默认恢复目录","kind":"path","value":"","options":[],"hint":"留空时打开系统目录选择器；恢复绝不写回原路径"}
  ]},
 {"id":"zenfile.ooxml","name":"Office 预览","version":"1.0.0",
  "description":"没有 Office 也能预览 pptx / xlsx / docx：插件自己解 OOXML（ZIP + deflate），抽出每页、每个工作表、每段文字交给宿主排版。通过 preview_provider 扩展点接在预览功能后面。",
  "builtin":true,"removable":false,"enabled":true,
  "settings":[]},
 {"id":"zenfile.tasks","name":"任务管理器","version":"1.0.0",
  "description":"进程、硬件详情、系统服务与自启动项监控面板。通过 ui_inject 向「+」菜单注入入口，通过 ui_customize 接管任务管理器页面的宿主外壳。",
  "builtin":true,"removable":false,"enabled":true,
  "settings":[
   {"key":"show_charts","label":"显示 CPU / 内存历史曲线","kind":"bool","value":"1","options":[],"hint":"关闭后进程标签只保留汇总卡片与进程列表"}
  ]},
 {"id":"zenfile.ai","name":"AI 助手","version":"1.0.0",
  "description":"文件操作栏最右侧的 AI 按钮；普通窗口贴在主窗口右侧的独立跟随面板，最大化时在窗口内展开。可接入任意 OpenAI 兼容 Chat Completions 服务。",
  "builtin":true,"removable":true,"enabled":true,
  "settings":[
   {"key":"endpoint","label":"接口地址","kind":"text","value":"https://api.openai.com/v1/chat/completions","options":[],"hint":"OpenAI 兼容的 Chat Completions 完整 URL"},
   {"key":"api_key","label":"API Key","kind":"text","value":"","options":[],"hint":"留空则只本地演示；填写后由后台线程发起请求，不阻塞界面"},
   {"key":"model","label":"模型","kind":"text","value":"gpt-4o-mini","options":[],"hint":"模型名称，如 gpt-4o-mini / deepseek-chat / qwen-plus"},
   {"key":"system_prompt","label":"系统提示词","kind":"text","value":"你是 ZenFile 文件管理器里的 AI 助手。回答简洁、中文优先。","options":[],"hint":"发送给接口的 system 角色内容"},
   {"key":"temperature","label":"温度","kind":"text","value":"0.7","options":[],"hint":"0~2 之间的数字；留空使用服务端默认值"},
   {"key":"models","label":"模型清单","kind":"text","value":"gpt-4o-mini\ngpt-4o\ndeepseek-chat\nqwen-plus","options":[],"hint":"AI 面板顶部下拉的候选模型，每行一个；也可在面板里直接添加"},
   {"key":"providers","label":"提供商列表","kind":"text","value":"[]","options":[],"hint":"由 AI 面板维护的提供商 JSON；一般不需要手改"},
   {"key":"active","label":"当前提供商","kind":"text","value":"","options":[],"hint":"由 AI 面板维护；当前选中的提供商 id"},
   {"key":"allow_ops","label":"允许 AI 改文件","kind":"text","value":"0","options":[],"hint":"1 = 允许模型提议新建/重命名/删除（仍走 ZenFile 自己的操作队列，删进回收站）"}
  ]}
]"##;

// 贡献点只声明「宿主确实会消费」的接口，未用到的扩展点一律不注册。
// 宿主消费清单：theme_color / background_image（app.rs 主题覆盖）、
// property_page（dialogs.rs 属性窗口）、desktop_dock（ui.rs 桌面栏）、
// host_chrome（ui.rs 外壳接管）、ui_inject（ui.rs 菜单注入）、
// ui_customize（ui.rs 外壳自定义 / app.rs 语义色覆盖）。
// context_menu / file_operation / menu_patch / settings_page / ui_overlay
// 的对应功能由宿主内置实现，插件无需伪造贡献。
const CONTRIBUTIONS_JSON: &str = r##"[
 {"plugin_id":"zenfile.archive","point":"theme_color","id":"accent_override","label":"主题色覆盖","enabled":true,"priority":10,"payload":"theme_color"},
 {"plugin_id":"zenfile.archive","point":"background_image","id":"background_override","label":"背景图覆盖","enabled":true,"priority":10,"payload":"background_image"},
 {"plugin_id":"zenfile.archive","point":"property_page","id":"archive_info","label":"压缩包信息","enabled":true,"priority":10,"payload":"archive_info"},
 {"plugin_id":"zenfile.archive","point":"desktop_dock","id":"quick_dock","label":"快速 Dock 栏","enabled":false,"priority":10,"payload":"desktop_dock"},
 {"plugin_id":"zenfile.reader","point":"host_chrome","id":"reader_chrome","label":"阅读器页面隐藏宿主外壳","enabled":true,"priority":10,"payload":"{\"page\":\"::{ZENFILE-READER}\",\"hide\":[\"command_bar\",\"status_counts\",\"status_view_controls\",\"preview_pane\"]}"},
 {"plugin_id":"zenfile.tasks","point":"ui_inject","id":"tasks_menu_entry","label":"「+」菜单中的任务管理器入口","enabled":true,"priority":20,"payload":"{\"menu\":\"tab_bar\",\"label\":\"任务管理器\",\"icon\":\"chart\",\"command\":\"open:tasks\"}"},
 {"plugin_id":"zenfile.tasks","point":"ui_customize","id":"tasks_chrome","label":"任务管理器页面外壳自定义","enabled":true,"priority":20,"payload":"{\"page\":\"::{ZENFILE-TASKS}\",\"hide\":[\"status_counts\",\"status_view_controls\",\"preview_pane\"]}"},
 {"plugin_id":"zenfile.ooxml","point":"preview_provider","id":"office_text_preview","label":"Office 文档文字预览","enabled":true,"priority":30,"payload":"{\"extensions\":[\"docx\",\"docm\",\"xlsx\",\"xlsm\",\"pptx\",\"pptm\"]}"},
 {"plugin_id":"zenfile.ai","point":"command_bar_button","id":"ai_toggle","label":"AI 助手按钮","enabled":true,"priority":40,"payload":"{\"label\":\"AI\",\"icon\":\"spark\",\"command\":\"ai:toggle\"}"},
 {"plugin_id":"zenfile.recovery","point":"ui_inject","id":"recovery_menu_entry","label":"「+」菜单中的已删除文件恢复入口","enabled":true,"priority":25,"payload":"{\"menu\":\"tab_bar\",\"label\":\"已删除文件恢复\",\"icon\":\"history\",\"command\":\"recovery:open\"}"}
]"##;

/// 把字节串写入调用方缓冲区，返回长度；空间不足返回 -1。
unsafe fn write_out(out: *mut u8, cap: usize, bytes: &[u8]) -> i32 {
    if out.is_null() || bytes.len() > cap { return -1; }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    bytes.len() as i32
}

unsafe fn str_arg(p: *const u8, n: usize) -> Option<String> {
    if p.is_null() || n == 0 || n > 65536 { return None; }
    std::str::from_utf8(std::slice::from_raw_parts(p, n))
        .ok().map(|s| s.to_owned())
}

unsafe fn write_err(err: *mut u8, cap: usize, msg: &str) {
    if !err.is_null() && cap > 0 {
        let _ = write_out(err, cap, msg.as_bytes());
    }
}

/// # Safety
///
/// `out` 必须指向至少 `cap` 个字节、可写且不与任何其他活跃分配重叠的缓冲区，
/// 并在调用期间保持有效；`cap` 不得超过实际分配大小。该缓冲区仅作为 JSON
/// 输出，函数不读取旧内容，也不追加 NUL；成功返回值才是有效 UTF-8 字节数。
#[no_mangle]
pub unsafe extern "C" fn zf_plugins_manifests_json(out: *mut u8, cap: usize) -> i32 {
    write_out(out, cap, MANIFESTS_JSON.as_bytes())
}

/// # Safety
///
/// `out` 必须指向至少 `cap` 个字节、可写且不与任何其他活跃分配重叠的缓冲区，
/// 并在调用期间保持有效；`cap` 不得超过实际分配大小。该缓冲区仅作为 JSON
/// 输出，函数不读取旧内容，也不追加 NUL；成功返回值才是有效 UTF-8 字节数。
#[no_mangle]
pub unsafe extern "C" fn zf_plugins_contributions_json(out: *mut u8, cap: usize) -> i32 {
    write_out(out, cap, CONTRIBUTIONS_JSON.as_bytes())
}

// ---------------------------------------------------------------------------
// 压缩包操作（实现面）
// ---------------------------------------------------------------------------

fn parse_options(json: &str) -> archive::Options {
    let mut o = archive::Options::default();
    let has = |k: &str| {
        let pat = format!("\"{k}\":true");
        let pat2 = format!("\"{k}\":1");
        json.contains(&pat) || json.contains(&pat2)
    };
    o.delete_after = has("delete_after");
    o.overwrite = has("overwrite");
    if let Some(i) = json.find("\"level\":") {
        let tail = &json[i + 8..];
        o.level = tail.trim_start().chars().next()
            .and_then(|c| c.to_digit(10)).unwrap_or(5) as u8;
    }
    if let Some(i) = json.find("\"password\":\"") {
        let rest = &json[i + 12..];
        if let Some(end) = rest.find('"') {
            if end > 0 { o.password = Some(rest[..end].to_owned()); }
        }
    }
    o
}

/// 插件提供的预览文本（Office 预览插件）：成功返回写入字节数，不支持返回 -2。
///
/// # Safety
///
/// `path` 必须指向连续、已初始化且可读的 `path_len` 个字节，内容应为 UTF-8
/// 路径且无需 NUL 结尾；`path_len` 不得超过实际可读范围。`out` 必须指向至少
/// `cap` 个可写字节且不与 `path` 重叠，`cap` 不得超过其分配大小。`path` 是
/// 只读输入，`out` 是纯输出；两者都必须在调用期间保持有效且不被并发修改。
#[no_mangle]
pub unsafe extern "C" fn zf_plugins_preview_text(
    path: *const u8, path_len: usize, out: *mut u8, cap: usize,
) -> i32 {
    let Some(p) = str_arg(path, path_len) else { return -1; };
    match office::preview_text(std::path::Path::new(&p)) {
        Some(text) => write_out(out, cap, text.as_bytes()),
        None => -2,
    }
}

/// 设置自定义 7z.exe 路径（空字符串表示恢复自动探测）。
///
/// # Safety
///
/// 当 `path` 非空时，它必须指向连续、已初始化且可读的 `len` 个字节，内容应为
/// UTF-8 路径且无需 NUL 结尾，`len` 不得超过实际可读范围。`path` 是只读输入，
/// 必须在调用期间保持有效且不被并发修改；允许传入空指针且 `len == 0` 来恢复
/// 自动探测。函数会复制路径，不保存指针；内部配置由互斥锁保护。
#[no_mangle]
pub unsafe extern "C" fn zf_archive_set_sevenzip(path: *const u8, len: usize) -> i32 {
    let s = str_arg(path, len).unwrap_or_default();
    archive::set_sevenzip(if s.is_empty() {
        None
    } else {
        Some(std::path::PathBuf::from(s))
    });
    0
}

/// # Safety
///
/// `out` 必须指向至少 `cap` 个字节、可写且不与任何其他活跃分配重叠的缓冲区，
/// 并在调用期间保持有效；`cap` 不得超过实际分配大小。该缓冲区仅作为 JSON
/// 输出，函数不读取旧内容，也不追加 NUL；成功返回值才是有效 UTF-8 字节数。
#[no_mangle]
pub unsafe extern "C" fn zf_archive_capabilities_json(out: *mut u8, cap: usize) -> i32 {
    write_out(out, cap, archive::capabilities_json().as_bytes())
}

/// # Safety
///
/// `out` 必须指向至少 `cap` 个字节、可写且不与任何其他活跃分配重叠的缓冲区，
/// 并在调用期间保持有效；`cap` 不得超过实际分配大小。该缓冲区仅作为 JSON
/// 输出，函数不读取旧内容，也不追加 NUL；成功返回值才是有效 UTF-8 字节数。
#[no_mangle]
pub unsafe extern "C" fn zf_archive_formats_json(out: *mut u8, cap: usize) -> i32 {
    write_out(out, cap, archive::formats_json().as_bytes())
}

/// 返回 0=非压缩包 / 1=单卷 / 2=分卷首卷 / 3=分卷非首卷；格式名写入 out。
///
/// # Safety
///
/// `path` 必须指向连续、已初始化且可读的 `path_len` 个字节，内容应为 UTF-8
/// 路径且无需 NUL 结尾，`path_len` 不得超过实际可读范围。`out` 必须指向至少
/// `cap` 个可写字节且不与 `path` 重叠，`cap` 不得超过其分配大小。`path` 是
/// 只读输入，`out` 仅输出格式名且不追加 NUL；两者在调用期间都必须有效且不被修改。
#[no_mangle]
pub unsafe extern "C" fn zf_archive_classify(
    path: *const u8, path_len: usize, out: *mut u8, cap: usize,
) -> i32 {
    let Some(p) = str_arg(path, path_len) else { return 0 };
    match archive::classify(&p) {
        archive::ArchiveClass::NotArchive => 0,
        archive::ArchiveClass::Single(fmt) => {
            let _ = write_out(out, cap, fmt.as_bytes());
            1
        }
        archive::ArchiveClass::VolumePart { index, format, .. } => {
            let _ = write_out(out, cap, format.as_bytes());
            if index <= 1 { 2 } else { 3 }
        }
    }
}

/// 返回解压出的条目数；失败返回 -1，错误消息写入 err。
///
/// # Safety
///
/// `src`、`dst` 和 `opts` 分别指向连续、已初始化且可读的 `sl`、`dl`、`ol`
/// 个字节，内容应为 UTF-8 路径/JSON 且无需 NUL 结尾，长度不得超过各自可读范围；
/// 可选的 `opts` 允许为空指针且 `ol == 0`。`err` 若非空，必须另外指向至少
/// `ec` 个不与任何输入重叠的可写字节，`ec` 不得超过实际分配大小；`err` 是
/// 纯输出，允许空指针搭配零容量。所有缓冲区在调用期间必须有效且不被并发修改，
/// 调用方还须同步对源文件和目标路径的其他文件操作。
#[no_mangle]
pub unsafe extern "C" fn zf_archive_extract(
    src: *const u8, sl: usize, dst: *const u8, dl: usize,
    opts: *const u8, ol: usize, err: *mut u8, ec: usize,
) -> i32 {
    let (Some(s), Some(d)) = (str_arg(src, sl), str_arg(dst, dl)) else {
        write_err(err, ec, "路径参数无效");
        return -1;
    };
    let o = parse_options(str_arg(opts, ol).as_deref().unwrap_or("{}"));
    match archive::extract(std::path::Path::new(&s), std::path::Path::new(&d), &o) {
        Ok(n) => n as i32,
        Err(e) => { write_err(err, ec, &e); -1 }
    }
}

/// items 为 UTF-8 JSON 数组（路径字符串）。返回加入的条目数；失败 -1。
///
/// # Safety
///
/// `items`、`dst`、`fmt` 和 `opts` 分别指向连续、已初始化且可读的 `il`、`dl`、
/// `fl`、`ol` 个字节，内容应为 UTF-8 JSON/路径/格式名且无需 NUL 结尾，长度不得
/// 超过各自可读范围；可选的 `opts` 允许为空指针且 `ol == 0`。`err` 若非空，
/// 必须另外指向至少 `ec` 个不与任何输入重叠的可写字节，`ec` 不得超过实际分配
/// 大小；它是纯输出，允许空指针搭配零容量。所有缓冲区在调用期间必须有效且不被
/// 并发修改，调用方还须同步对源条目和目标路径的其他文件操作。
#[no_mangle]
pub unsafe extern "C" fn zf_archive_compress(
    items: *const u8, il: usize, dst: *const u8, dl: usize,
    fmt: *const u8, fl: usize, opts: *const u8, ol: usize,
    err: *mut u8, ec: usize,
) -> i32 {
    let (Some(raw), Some(d), Some(f)) =
        (str_arg(items, il), str_arg(dst, dl), str_arg(fmt, fl)) else {
        write_err(err, ec, "参数无效");
        return -1;
    };
    // 极简 JSON 字符串数组解析：只取引号之间、且上一字符不是转义符的片段。
    let mut paths: Vec<std::path::PathBuf> = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let start = i + 1;
            let mut j = start;
            while j < bytes.len() {
                if bytes[j] == b'\\' { j += 2; continue; }
                if bytes[j] == b'"' { break; }
                j += 1;
            }
            if j <= bytes.len() {
                let seg = &raw[start..j.min(bytes.len())];
                paths.push(std::path::PathBuf::from(seg.replace("\\\\", "\\")));
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    let o = parse_options(str_arg(opts, ol).as_deref().unwrap_or("{}"));
    match archive::compress(&paths, std::path::Path::new(&d), &f, &o) {
        Ok(n) => n as i32,
        Err(e) => { write_err(err, ec, &e); -1 }
    }
}

/// 把压缩包内条目列表以 JSON 数组写入 out；失败返回 -1。
///
/// # Safety
///
/// `src` 必须指向连续、已初始化且可读的 `sl` 个字节，内容应为 UTF-8 路径且
/// 无需 NUL 结尾，`sl` 不得超过实际可读范围。`out` 必须指向至少 `cap` 个可写
/// 字节且不与 `src` 重叠，`cap` 不得超过实际分配大小。`src` 是只读输入，
/// `out` 仅输出 JSON 且不追加 NUL；两者在调用期间都必须有效且不被并发修改。
#[no_mangle]
pub unsafe extern "C" fn zf_archive_list(
    src: *const u8, sl: usize, out: *mut u8, cap: usize,
) -> i32 {
    let Some(s) = str_arg(src, sl) else { return -1 };
    match archive::list(std::path::Path::new(&s)) {
        Ok(items) => {
            let parts: Vec<String> = items.iter().map(|x| {
                format!("\"{}\"", x.replace('\\', "\\\\").replace('"', "\\\""))
            }).collect();
            let json = format!("[{}]", parts.join(","));
            // 缓冲区不足时返回负数「需要的字节数」，让宿主按实际大小重试，
            // 而不是把大包误判成「读取失败」并渲染成空白目录。
            if json.len() > cap { return -(json.len() as i32); }
            write_out(out, cap, json.as_bytes())
        }
        Err(_) => -1,
    }
}

// ---------------------------------------------------------------------------
// 「打开方式」：注册表候选发现、原生浏览对话框、启动。全部留在 DLL 内，
// 宿主只透过这批窄 C ABI 拿 JSON，不把 Win32 代码链进主程序。
// ---------------------------------------------------------------------------

/// 写入 UTF-8；缓冲不足返回 -(所需字节数)，宿主按该值扩容重试。
unsafe fn put_sized(out: *mut u8, cap: usize, s: &str) -> i32 {
    let b = s.as_bytes();
    if b.len() > cap { return -(b.len() as i32); }
    write_out(out, cap, b)
}

/// 二进制载荷（图标 RGBA）同样遵守「缓冲不足返回 -(所需字节数)」约定。
unsafe fn put_bytes_sized(out: *mut u8, cap: usize, b: &[u8]) -> i32 {
    if b.len() > cap { return -(b.len() as i32); }
    write_out(out, cap, b)
}

/// # Safety
///
/// `path` 必须指向连续、已初始化且可读的 `pl` 个字节，内容应为 UTF-8 路径且
/// 无需 NUL 结尾，`pl` 不得超过实际可读范围。`out` 必须指向至少 `cap` 个可写
/// 字节且不与 `path` 重叠，`cap` 不得超过实际分配大小。`path` 是只读输入，
/// `out` 仅输出 JSON；两者在调用期间必须有效且不被并发修改。
#[no_mangle]
pub unsafe extern "C" fn zf_openwith_choices(
    path: *const u8, pl: usize, out: *mut u8, cap: usize,
) -> i32 {
    let Some(s) = str_arg(path, pl) else { return -1 };
    put_sized(out, cap, &openwith::choices_json(std::path::Path::new(&s)))
}

/// # Safety
///
/// `out` 必须指向至少 `cap` 个字节、可写且不与任何其他活跃分配重叠的缓冲区，
/// 并在调用期间保持有效；`cap` 不得超过实际分配大小。该缓冲区仅作为 JSON
/// 输出，函数不读取旧内容，也不追加 NUL。Windows 上函数会使用调用线程的
/// 前台窗口并打开系统对话框，调用方须从具备相应 GUI/COM 初始化和消息循环的
/// UI 线程调用，且不得在对话框关闭前释放或修改输出缓冲区。
#[no_mangle]
pub unsafe extern "C" fn zf_openwith_browse(out: *mut u8, cap: usize) -> i32 {
    put_sized(out, cap, &openwith::browse_json())
}

/// # Safety
///
/// `exe` 必须指向连续、已初始化且可读的 `el` 个字节，内容应为 UTF-8 可执行
/// 文件路径且无需 NUL 结尾，`el` 不得超过实际可读范围。`out` 必须指向至少
/// `cap` 个可写字节且不与 `exe` 重叠，`cap` 不得超过实际分配大小。`exe` 是
/// 只读输入，`out` 仅输出 JSON；两者在调用期间必须有效且不被并发修改。
#[no_mangle]
pub unsafe extern "C" fn zf_openwith_describe(
    exe: *const u8, el: usize, out: *mut u8, cap: usize,
) -> i32 {
    let Some(s) = str_arg(exe, el) else { return -1 };
    put_sized(out, cap, &openwith::describe_json(&s))
}

/// # Safety
///
/// `exe` 和 `file` 必须分别指向连续、已初始化且可读的 `el`、`fl` 个字节，
/// 内容应为 UTF-8 可执行文件路径和目标文件路径且无需 NUL 结尾，长度不得超过
/// 各自可读范围。`err` 若非空，必须另外指向至少 `err_cap` 个不与输入重叠的
/// 可写字节，`err_cap` 不得超过实际分配大小；它是纯输出，允许空指针搭配零容量。
/// 输入在调用期间必须有效且不被修改；函数会复制路径并启动进程，不保存调用方
/// 指针、回调或句柄，进程句柄由 Rust 内部管理。调用方须只启动可信程序。
#[no_mangle]
pub unsafe extern "C" fn zf_openwith_launch(
    exe: *const u8, el: usize, file: *const u8, fl: usize,
    err: *mut u8, err_cap: usize,
) -> i32 {
    let (Some(e), Some(f)) = (str_arg(exe, el), str_arg(file, fl)) else { return -1 };
    match openwith::launch(&e, &f) {
        Ok(()) => 0,
        Err(m) => { write_err(err, err_cap, &m); -1 }
    }
}

/// 取出 exe 的真实应用图标：u32 宽 + u32 高 + RGBA 像素。失败返回 -1。
///
/// # Safety
///
/// `exe` 必须指向连续、已初始化且可读的 `el` 个字节，内容应为 UTF-8 可执行
/// 文件路径且无需 NUL 结尾，`el` 不得超过实际可读范围。`out` 必须指向至少
/// `cap` 个可写字节且不与 `exe` 重叠，`cap` 不得超过实际分配大小。`exe` 是
/// 只读输入，`out` 仅输出二进制图标载荷；两者在调用期间必须有效且不被并发修改。
#[no_mangle]
pub unsafe extern "C" fn zf_openwith_icon(
    exe: *const u8, el: usize, out: *mut u8, cap: usize,
) -> i32 {
    let Some(s) = str_arg(exe, el) else { return -1 };
    match openwith::icon_bytes(&s) {
        Some(b) => put_bytes_sized(out, cap, &b),
        None => -1,
    }
}

// ---------------------------------------------------------------------------
// 内置「文档阅读器」插件：编码探测/转码与 Markdown 结构解析都在本 DLL，
// 宿主只拿 JSON 绘制。禁用或卸载该插件后主程序完全不依赖它。
// ---------------------------------------------------------------------------

/// 可选编码列表 [{"k":key,"n":显示名}]。
///
/// # Safety
///
/// `out` 必须指向至少 `cap` 个字节、可写且不与任何其他活跃分配重叠的缓冲区，
/// 并在调用期间保持有效；`cap` 不得超过实际分配大小。该缓冲区仅作为 JSON
/// 输出，函数不读取旧内容，也不追加 NUL；成功返回值才是有效 UTF-8 字节数。
#[no_mangle]
pub unsafe extern "C" fn zf_reader_encodings(out: *mut u8, cap: usize) -> i32 {
    put_sized(out, cap, &reader::encodings_json())
}

/// 该文件是否被阅读器接管，返回 "markdown" / "text" / ""。
///
/// # Safety
///
/// `path` 必须指向连续、已初始化且可读的 `len` 个字节，内容应为 UTF-8 路径且
/// 无需 NUL 结尾，`len` 不得超过实际可读范围。`out` 必须指向至少 `cap` 个可写
/// 字节且不与 `path` 重叠，`cap` 不得超过实际分配大小。`path` 是只读输入，
/// `out` 仅输出字符串且不追加 NUL；两者在调用期间必须有效且不被并发修改。
#[no_mangle]
pub unsafe extern "C" fn zf_reader_kind(
    path: *const u8, len: usize, out: *mut u8, cap: usize,
) -> i32 {
    let Some(s) = str_arg(path, len) else { return -1 };
    put_sized(out, cap, reader::kind(std::path::Path::new(&s)))
}

/// 阅读器是文本预览，不是大文件查看器。限制单次读取字节数，避免几百 MB
/// 的日志/转储文件被整个读进内存后再复制成一份 JSON 字符串（压缩包枚举
/// 已经采用同样的流式内存约束）。
pub const READER_MAX_BYTES: u64 = 4 * 1024 * 1024;

fn read_bounded(path: &str, max: u64) -> std::io::Result<(Vec<u8>, bool)> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if len > max {
        let mut buf = Vec::with_capacity(max as usize);
        f.take(max).read_to_end(&mut buf)?;
        Ok((buf, true))
    } else {
        let mut buf = Vec::with_capacity(len as usize + 1);
        f.read_to_end(&mut buf)?;
        Ok((buf, false))
    }
}

/// 读取并解码文件，返回 {"text":"...","enc":"..."}。
///
/// # Safety
///
/// `path` 必须指向连续、已初始化且可读的 `plen` 个字节，内容应为 UTF-8 路径；
/// 可选的 `enc` 若非空，也必须指向可读的 `elen` 个已初始化 UTF-8 字节，允许
/// 空指针搭配零长度。两者均无需 NUL 结尾，长度不得超过各自可读范围。`out`
/// 必须指向至少 `cap` 个可写字节且不与输入重叠，`cap` 不得超过实际分配大小。
/// 输入只读，`out` 仅输出 JSON；所有缓冲区在调用期间必须有效且不被并发修改。
#[no_mangle]
pub unsafe extern "C" fn zf_reader_decode(
    path: *const u8, plen: usize, enc: *const u8, elen: usize,
    out: *mut u8, cap: usize,
) -> i32 {
    let Some(p) = str_arg(path, plen) else { return -1 };
    let e = str_arg(enc, elen).unwrap_or_default();
    let (bytes, truncated) = match read_bounded(&p, READER_MAX_BYTES) {
        Ok(v) => v,
        Err(err) => {
            return put_sized(out, cap,
                &format!("{{\"error\":\"{}\"}}", err.to_string().replace('\\', "\\\\")
                    .replace('"', "\\\"")));
        }
    };
    let (mut text, used) = reader::decode(&bytes, &e);
    if truncated {
        // 放在开头：正文只绘制前 4000 行，尾部提示可能永远滚不到。
        text.insert_str(0, "[已截断：仅显示前 4 MiB；完整内容请用系统程序打开]\n\n");
    }
    let mut q = String::with_capacity(text.len() + 64);
    q.push_str("{\"text\":\"");
    for c in text.chars() {
        match c {
            '"' => q.push_str("\\\""),
            '\\' => q.push_str("\\\\"),
            '\n' => q.push_str("\\n"),
            '\r' => q.push_str("\\r"),
            '\t' => q.push_str("\\t"),
            c if (c as u32) < 0x20 => q.push_str(&format!("\\u{:04x}", c as u32)),
            c => q.push(c),
        }
    }
    q.push_str("\",\"enc\":\"");
    q.push_str(&used);
    q.push_str("\"}");
    put_sized(out, cap, &q)
}

/// 导出阅读器文档：pdf / html / md / txt。
/// 返回 {"ok":true,"bytes":N} 或 {"error":"..."}。
///
/// # Safety
///
/// `text`、`fmt`、`out_path` 和 `doc_dir` 必须分别指向连续、已初始化且可读的
/// `tlen`、`flen`、`olen`、`dlen` 个字节，内容应为 UTF-8 文本/格式/路径且无需
/// NUL 结尾，长度不得超过各自可读范围；可选的 `doc_dir` 允许为空指针搭配零长度。
/// `out` 必须指向至少 `cap` 个可写字节且不与输入重叠，`cap` 不得超过实际分配
/// 大小。输入只读，`out` 仅输出 JSON；所有缓冲区在调用期间必须有效且不被并发
/// 修改，调用方还须同步对导出路径的其他文件操作。
#[no_mangle]
pub unsafe extern "C" fn zf_reader_export(
    text: *const u8, tlen: usize,
    fmt: *const u8, flen: usize,
    out_path: *const u8, olen: usize,
    doc_dir: *const u8, dlen: usize,
    out: *mut u8, cap: usize,
) -> i32 {
    let Some(t) = str_arg(text, tlen) else { return -1 };
    let Some(f) = str_arg(fmt, flen) else { return -1 };
    let Some(o) = str_arg(out_path, olen) else { return -1 };
    let d = str_arg(doc_dir, dlen).unwrap_or_else(|| ".".to_owned());
    let json = match export::write_export(&t, &f, std::path::Path::new(&o),
                                          std::path::Path::new(&d)) {
        Ok(n) => format!("{{\"ok\":true,\"bytes\":{n}}}"),
        Err(e) => format!("{{\"error\":\"{}\"}}",
                          e.replace('\\', "\\\\").replace('"', "\\\"")),
    };
    put_sized(out, cap, &json)
}

/// UTF-8 Markdown 文本 -> 块结构 JSON。
///
/// # Safety
///
/// `text` 必须指向连续、已初始化且可读的 `len` 个字节，内容应为 UTF-8 且无需
/// NUL 结尾，`len` 不得超过实际可读范围。`out` 必须指向至少 `cap` 个可写字节
/// 且不与 `text` 重叠，`cap` 不得超过实际分配大小。`text` 是只读输入，`out`
/// 仅输出 JSON；两者在调用期间必须有效且不被并发修改。
#[no_mangle]
pub unsafe extern "C" fn zf_reader_markdown(
    text: *const u8, len: usize, out: *mut u8, cap: usize,
) -> i32 {
    let Some(s) = str_arg(text, len) else { return -1 };
    put_sized(out, cap, &reader::markdown_json(&s))
}

/// 实时保存：把编辑后的 UTF-8 文本按原编码写回。
/// 返回 {"ok":true,"enc":"实际编码"} 或 {"error":"..."}。
///
/// # Safety
///
/// `path` 和 `text` 必须分别指向连续、已初始化且可读的 `plen`、`tlen` 个字节，
/// 内容应为 UTF-8 路径/文本且无需 NUL 结尾；可选的 `enc` 若非空，也必须指向
/// 可读的 `elen` 个已初始化 UTF-8 字节，允许空指针搭配零长度。所有长度都不得
/// 超过实际可读范围。`out` 必须指向至少 `cap` 个可写字节且不与输入重叠，
/// `cap` 不得超过实际分配大小。输入只读，`out` 仅输出 JSON；所有缓冲区在调用
/// 期间必须有效且不被并发修改，调用方还须同步对目标文件的其他读写操作。
#[no_mangle]
pub unsafe extern "C" fn zf_reader_save(
    path: *const u8, plen: usize,
    text: *const u8, tlen: usize,
    enc: *const u8, elen: usize,
    out: *mut u8, cap: usize,
) -> i32 {
    let Some(p) = str_arg(path, plen) else { return -1 };
    let Some(t) = str_arg(text, tlen) else { return -1 };
    let e = str_arg(enc, elen).unwrap_or_else(|| "utf-8".to_owned());
    let json = match reader::save(std::path::Path::new(&p), &t, &e) {
        Ok(used) => format!("{{\"ok\":true,\"enc\":\"{}\"}}",
                            used.replace('\\', "\\\\").replace('"', "\\\"")),
        Err(err) => format!("{{\"error\":\"{}\"}}",
                            err.replace('\\', "\\\\").replace('"', "\\\"")),
    };
    put_sized(out, cap, &json)
}

// ---------------------------------------------------------------------------
// Windows Shell 接管：只写 HKCU，备份可还原。宿主传位掩码 + 扩展名列表。
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[no_mangle]
pub extern "C" fn zf_shellint_status() -> u32 {
    shell_integration::status()
}

/// # Safety
///
/// `exts`、`exe` 和 `icon` 分别指向连续、已初始化且可读的 `exts_len`、`exe_len`、
/// `icon_len` 个字节，内容应为 UTF-8 扩展名列表/可执行文件路径/图标路径且无需
/// NUL 结尾；`exts` 允许为空指针搭配零长度，其余长度不得超过各自可读范围。
/// `err` 若非空，必须另外指向至少 `err_cap` 个不与输入重叠的可写字节，
/// `err_cap` 不得超过实际分配大小；它是纯输出，允许空指针搭配零容量。所有缓冲
/// 区在调用期间必须有效且不被并发修改。调用方须授权修改当前用户的 HKCU 注册表，
/// 并将本调用与 `zf_shellint_restore` 及其他 ZenFile Shell 接管变更串行化；
/// 注册表句柄仅由实现内部打开和关闭，本 API 不接收调用方句柄或回调。
#[cfg(windows)]
#[no_mangle]
pub unsafe extern "C" fn zf_shellint_apply(
    mask: u32, icon_scope: u32,
    exts: *const u8, exts_len: usize,
    exe: *const u8, exe_len: usize,
    icon: *const u8, icon_len: usize,
    err: *mut u8, err_cap: usize,
) -> i32 {
    let ext_s = str_arg(exts, exts_len).unwrap_or_default();
    let exe_s = str_arg(exe, exe_len).unwrap_or_default();
    let icon_s = str_arg(icon, icon_len).unwrap_or_default();
    if exe_s.is_empty() || icon_s.is_empty() {
        write_err(err, err_cap, "缺少可执行文件或图标路径");
        return -1;
    }
    let list: Vec<&str> = ext_s.split(',')
        .map(str::trim).filter(|s| !s.is_empty()).collect();
    match shell_integration::apply(mask, icon_scope as u8, &list, &exe_s, &icon_s) {
        Ok(n) => n as i32,
        Err(e) => { write_err(err, err_cap, &e); -1 }
    }
}

/// # Safety
///
/// `err` 若非空，必须指向至少 `err_cap` 个可写字节且不与任何其他活跃分配重叠，
/// `err_cap` 不得超过实际分配大小，并且缓冲区必须在调用期间保持有效；`err`
/// 是纯输出，允许空指针搭配零容量。调用方须授权删除/恢复当前用户 HKCU 中的
/// ZenFile Shell 接管配置，并将本调用与 `zf_shellint_apply` 及其他 ZenFile Shell
/// 接管变更串行化。注册表句柄仅由实现内部管理，本 API 不接收调用方句柄或回调。
#[cfg(windows)]
#[no_mangle]
pub unsafe extern "C" fn zf_shellint_restore(err: *mut u8, err_cap: usize) -> i32 {
    match shell_integration::restore_all() {
        Ok(_) => 0,
        Err(e) => { write_err(err, err_cap, &e); -1 }
    }
}

#[cfg(test)]
mod ext_tests {
    use super::*;

    /// JSON string literals must not contain raw newlines: multi-line lists are
    /// written with an escape sequence. One stray newline makes the whole
    /// manifest fail to parse, which silently removes every plugin button in
    /// the UI, so it is worth a dedicated guard. (Written with byte codes so
    /// the test itself contains no escapes.)
    #[test]
    fn manifest_strings_have_no_raw_newlines() {
        const QUOTE: u32 = 0x22;
        const BACKSLASH: u32 = 0x5C;
        const LF: u32 = 0x0A;
        const CR: u32 = 0x0D;
        for (name, doc) in [("MANIFESTS_JSON", MANIFESTS_JSON),
                            ("CONTRIBUTIONS_JSON", CONTRIBUTIONS_JSON)] {
            let mut in_str = false;
            let mut esc = false;
            for (i, ch) in doc.char_indices() {
                let c = ch as u32;
                if in_str {
                    if esc { esc = false; continue; }
                    if c == BACKSLASH { esc = true; }
                    else if c == QUOTE { in_str = false; }
                    else if c == LF || c == CR {
                        panic!("{name} has a raw newline at byte {i}");
                    }
                } else if c == QUOTE {
                    in_str = true;
                }
            }
        }
    }

    #[test]
    fn builtin_manifests_are_valid_json_shaped_and_not_removable() {
        assert!(MANIFESTS_JSON.contains("\"id\":\"zenfile.archive\""));
        assert!(MANIFESTS_JSON.contains("\"builtin\":true"));
        assert!(MANIFESTS_JSON.contains("\"removable\":false"));
        assert!(MANIFESTS_JSON.contains("delete_after_extract"));
        assert!(MANIFESTS_JSON.contains("delete_after_compress"));
        assert!(MANIFESTS_JSON.contains("\"id\":\"zenfile.recovery\""));
        assert!(MANIFESTS_JSON.contains("max_file_mb"));
    }

    #[test]
    fn contributions_only_declare_points_the_host_consumes() {
        // 宿主真正消费的扩展点才允许出现在清单里。
        let consumed = ["theme_color", "background_image", "property_page",
                        "desktop_dock", "host_chrome", "ui_inject", "ui_customize",
                        "preview_provider", "command_bar_button"];
        let entries: Vec<&str> = CONTRIBUTIONS_JSON.lines()
            .filter(|l| l.contains("\"plugin_id\"")).collect();
        assert_eq!(entries.len(), 10, "未使用的接口不应注册成贡献：{CONTRIBUTIONS_JSON}");
        for e in &entries {
            assert!(consumed.iter().any(|p| e.contains(&format!("\"point\":\"{p}\""))),
                    "多余贡献点：{e}");
            assert!(e.contains("\"id\":\"") && e.contains("\"enabled\":"), "{e}");
        }
        for dead in ["context_menu", "file_operation", "menu_patch",
                     "settings_page", "ui_overlay"] {
            assert!(!CONTRIBUTIONS_JSON.contains(&format!("\"point\":\"{dead}\"")),
                    "未消费的 {dead} 不应注册");
        }
    }

    #[test]
    fn index_manifest_is_registered_with_settings() {
        assert!(MANIFESTS_JSON.contains("\"id\":\"zenfile.index\""));
        assert!(MANIFESTS_JSON.contains("\"key\":\"roots\""));
        assert!(MANIFESTS_JSON.contains("\"key\":\"max_entries\""));
        // 空闲 / 时间段自动索引：设置页按 key 读，插件 `index::set` 必须认它们
        // （`idle_and_schedule_settings_are_validated` 覆盖校验逻辑）。
        for k in ["auto_idle", "idle_minutes", "auto_schedule",
                  "schedule_start", "schedule_end"] {
            assert!(MANIFESTS_JSON.contains(&format!("\"key\":\"{k}\"")),
                    "清单缺少设置项 {k}");
        }
        assert!(MANIFESTS_JSON.contains("\"value\":\"5\""));
        assert!(MANIFESTS_JSON.contains("\"value\":\"02:00\""));
        assert!(MANIFESTS_JSON.contains("\"value\":\"06:00\""));
        // 宿主当前消费 9 类接口（含 ui_inject / ui_customize / preview_provider /
        // command_bar_button）；zenfile.recovery 复用已消费的 ui_inject。
        assert_eq!(CONTRIBUTIONS_JSON.matches("\"plugin_id\"").count(), 10);
        assert!(MANIFESTS_JSON.contains("\"id\":\"zenfile.tasks\""));
    }

    #[test]
    fn option_parser_reads_flags_level_and_password() {
        let o = parse_options(r#"{"delete_after":true,"overwrite":true,"level":9,"password":"abc"}"#);
        assert!(o.delete_after && o.overwrite);
        assert_eq!(o.level, 9);
        assert_eq!(o.password.as_deref(), Some("abc"));
        let d = parse_options("{}");
        assert!(!d.delete_after && !d.overwrite);
    }
}

#[cfg(test)]
mod reader_bound_tests {
    use super::*;

    #[test]
    fn small_file_is_read_in_full() {
        let p = std::env::temp_dir()
            .join(format!("zf_reader_small_{}.txt", std::process::id()));
        std::fs::write(&p, b"hello reader").unwrap();
        let (bytes, cut) = read_bounded(&p.to_string_lossy(), 16).unwrap();
        assert_eq!(bytes, b"hello reader");
        assert!(!cut);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn large_file_is_capped_and_flagged() {
        let p = std::env::temp_dir()
            .join(format!("zf_reader_large_{}.txt", std::process::id()));
        std::fs::write(&p, vec![b'x'; 64]).unwrap();
        let (bytes, cut) = read_bounded(&p.to_string_lossy(), 16).unwrap();
        assert_eq!(bytes.len(), 16);
        assert!(cut);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn missing_file_reports_an_error() {
        let p = std::env::temp_dir()
            .join(format!("zf_reader_missing_{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&p);
        assert!(read_bounded(&p.to_string_lossy(), 16).is_err());
    }
}

#[cfg(test)]
mod archive_abi_tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn archive_list_reports_required_size_and_retries() {
        // 大包的条目 JSON 可能超过宿主的初始缓冲。DLL 必须返回「需要的字节数」
        // 而不是 -1，否则主程序会把正常压缩包误判成读取失败并显示空白目录。
        let dir = std::env::temp_dir().join(format!("zf_abi_list_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let mut items = Vec::new();
        for i in 0..24 {
            let p: PathBuf = dir.join("src").join(format!("entry_{i:02}.txt"));
            std::fs::write(&p, b"payload").unwrap();
            items.push(p);
        }
        let zip = dir.join("list.zip");
        archive::compress(&items, &zip, "zip", &archive::Options::default()).unwrap();
        let s = zip.to_string_lossy().into_owned();
        let b = s.as_bytes();
        let mut tiny = vec![0u8; 16];
        let need = unsafe { zf_archive_list(b.as_ptr(), b.len(), tiny.as_mut_ptr(), tiny.len()) };
        assert!(need < -1, "空间不足时应返回所需字节数的负值，实际 {need}");
        let mut full = vec![0u8; (-need) as usize];
        let n = unsafe { zf_archive_list(b.as_ptr(), b.len(), full.as_mut_ptr(), full.len()) };
        assert!(n > 0, "按所需大小重试应成功，实际 {n}");
        let json = std::str::from_utf8(&full[..n as usize]).unwrap();
        assert!(json.starts_with('[') && json.contains("entry_23.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod index_dir_stats_abi_tests {
    use super::*;

    /// 空 / 无效路径必须回一个**合法**的
    /// `{"state":…,"complete":…,"truncated":false,"items":{}}`，并且遵守
    /// `put_sized` 的「缓冲不足返回 -(所需字节数)」约定。
    ///
    /// 只测空路径与必定不在索引里的路径：不写全局索引，因此与其它单测并发安全。
    #[test]
    fn dir_stats_abi_honours_the_buffer_contract() {
        let mut tiny = vec![0u8; 8];
        let need = unsafe {
            zf_index_dir_stats(std::ptr::null(), 0, tiny.as_mut_ptr(), tiny.len())
        };
        assert!(need < -1, "缓冲不足必须返回 -(所需字节数)，实际 {need}");
        let mut full = vec![0u8; (-need) as usize];
        let n = unsafe {
            zf_index_dir_stats(std::ptr::null(), 0, full.as_mut_ptr(), full.len())
        };
        assert_eq!(n, -need, "按所需大小重试必须成功");
        let js = std::str::from_utf8(&full[..n as usize]).expect("JSON 必须是 UTF-8");
        assert!(js.starts_with("{\"state\":\""), "{js}");
        assert!(js.contains("\"complete\":true") || js.contains("\"complete\":false"), "{js}");
        // 键序固定：complete → truncated → items，且空 items 永不被标截断。
        assert!(js.contains("\"truncated\":false"), "{js}");
        assert!(js.ends_with(",\"truncated\":false,\"items\":{}}"), "{js}");
        assert!(js.ends_with(",\"items\":{}}"), "空路径不应有子项: {js}");
        assert_eq!(js.matches("\"state\":").count(), 1);
        assert_eq!(js.matches("\"items\":").count(), 1);
        assert_eq!(js.matches("\"truncated\":").count(), 1);

        // 一定不在索引里的路径（本进程从未 load/rebuild）：同样是空 items。
        for p in ["C:\\极其不存在的路径\\xyz", "\\\\server\\share\\dir"] {
            let b = p.as_bytes();
            let mut buf = vec![0u8; 256];
            let n = unsafe { zf_index_dir_stats(b.as_ptr(), b.len(), buf.as_mut_ptr(), buf.len()) };
            assert!(n > 0, "路径 {p:?} 应返回 JSON，实际 {n}");
            let js = std::str::from_utf8(&buf[..n as usize]).expect("UTF-8");
            assert!(js.contains("\"items\":{}"), "路径 {p:?} 不该有子项: {js}");
        }
        // 非法 UTF-8 的输入降级成空路径，不 panic。
        let mut buf = vec![0u8; 256];
        let bad = [0xFFu8, 0xFE, 0x41];
        let n = unsafe { zf_index_dir_stats(bad.as_ptr(), bad.len(), buf.as_mut_ptr(), buf.len()) };
        assert!(n > 0, "非法 UTF-8 也必须给出 JSON，实际 {n}");
    }
}


// ---------------------------------------------------------------------------
// zenfile.index —— 全盘文件名索引（可选符号，旧组件缺失时宿主自动关闭功能）
//
// 变长结果一律走 put_sized 的「缓冲不足返回 -(所需字节数)」契约，宿主按
// 返回值扩容重试；绝不把大结果集误判成读取失败。
// ---------------------------------------------------------------------------

/// 逐项下发插件设置。0=已接受，-1=未知 key。
///
/// # Safety
///
/// `key` 和 `val` 若非空，必须分别指向连续、已初始化且可读的 `kl`、`vl` 个
/// UTF-8 字节，无需 NUL 结尾，长度不得超过各自可读范围；允许空指针搭配零长度
/// 表示空字符串。输入只读且必须在调用期间保持有效、不被并发修改。本函数不接收
/// 句柄或回调；配置由内部互斥锁保护，但调用方若需要重建使用固定配置，须将设置
/// 变更与 `zf_index_rebuild` 协调执行。
#[no_mangle]
pub unsafe extern "C" fn zf_index_set(
    key: *const u8, kl: usize, val: *const u8, vl: usize,
) -> i32 {
    let k = str_arg(key, kl).unwrap_or_default();
    let v = str_arg(val, vl).unwrap_or_default();
    if index::set(&k, &v) { 0 } else { -1 }
}

/// 载入磁盘快照；返回条目数，无快照 / 损坏返回 -1。
///
/// # Safety
///
/// 本函数没有原始指针参数，也不接收调用方句柄或回调。调用方须保证配置的数据
/// 目录可访问，并避免在读取期间由其他进程替换或修改快照；若要求确定的内存索引
/// 状态，须与 `zf_index_rebuild`、`zf_index_clear` 和 `zf_index_release` 串行执行。
/// 内部索引和进度状态由锁保护，但外部文件写入不受这些锁约束。
#[no_mangle]
pub unsafe extern "C" fn zf_index_load() -> i32 { index::load() }

/// 清空内存索引与磁盘快照。
///
/// # Safety
///
/// 本函数没有原始指针参数，也不接收调用方句柄或回调。调用方须授权删除配置
/// 数据目录中的索引快照，并避免其他进程同时读写该快照。内部状态由锁保护，
/// 但若要求返回后索引保持为空，须先调用 `zf_index_cancel`，等待当前重建结束，
/// 且期间不得再次调用 `zf_index_rebuild`、`zf_index_load` 或 `zf_index_release`。
#[no_mangle]
pub unsafe extern "C" fn zf_index_clear() -> i32 { index::clear(); 0 }

/// 停用插件时只释放内存索引，保留磁盘快照。
///
/// # Safety
///
/// 本函数没有原始指针参数，也不接收调用方句柄或回调。内部索引和进度状态由锁
/// 保护；若要求返回后内存索引保持释放状态，须先调用 `zf_index_cancel`，等待
/// 当前重建结束，且期间不得再次调用 `zf_index_rebuild` 或 `zf_index_load`。
/// 调用方还须确保停用期间没有代码继续使用此前查询返回的索引结果副本。
#[no_mangle]
pub unsafe extern "C" fn zf_index_release() -> i32 { index::release_memory(); 0 }

/// 启动后台重建。0=已启动，1=正在运行，-1=已禁用 / 启动失败。
///
/// # Safety
///
/// 本函数没有原始指针参数，也不接收调用方句柄或回调。调用方须确保配置的数据
/// 目录可写，并在启动前通过 `zf_index_set` 完成本次重建所需的根目录等设置；
/// 扫描期间应维持这些配置稳定。内部运行状态和索引由锁及原子量保护，重复启动
/// 会被拒绝；若调用方需要独占修改索引生命周期，须与查询、载入、清空和释放操作
/// 自行协调，外部文件操作不受内部锁保护。
#[no_mangle]
pub unsafe extern "C" fn zf_index_rebuild() -> i32 { index::rebuild() }

/// 请求取消当前扫描。
///
/// # Safety
///
/// 本函数没有原始指针参数，也不接收调用方句柄或回调。内部取消标志和运行状态
/// 使用原子量及锁保护，可与重建、查询及状态读取并发调用；但取消只是异步请求，
/// 若调用方需要确定扫描已结束，必须继续检查 `zf_index_status` 的 `running`
/// 状态并等待其变为 false。
#[no_mangle]
pub unsafe extern "C" fn zf_index_cancel() -> i32 { index::cancel(); 0 }

/// 状态 JSON：state / entries / scanned / dirs / built_ms / elapsed_ms /
/// error / dirty / running / enabled / interval_min / auto_rebuild /
/// default_global / max_results / db_path。
///
/// # Safety
///
/// `out` 必须指向至少 `cap` 个字节、可写且不与任何其他活跃分配重叠的缓冲区，
/// 并在调用期间保持有效；`cap` 不得超过实际分配大小。该缓冲区仅作为 JSON
/// 输出，函数不读取旧内容，也不追加 NUL；成功返回值才是有效 UTF-8 字节数。
/// 内部索引状态由锁保护，可与重建及查询并发调用。
#[no_mangle]
pub unsafe extern "C" fn zf_index_status(out: *mut u8, cap: usize) -> i32 {
    put_sized(out, cap, &index::status_json())
}

/// 查询。q 为 UTF-8 关键词，limit <= 0 时使用设置里的 max_results。
/// 输出 `[{p,n,d,s,m}, ...]`：路径 / 文件名 / 是否目录 / 字节数 / 修改时间。
///
/// # Safety
///
/// `q` 若非空，必须指向连续、已初始化且可读的 `ql` 个 UTF-8 字节，无需 NUL
/// 结尾，`ql` 不得超过实际可读范围；允许空指针搭配零长度表示空查询。`out`
/// 必须指向至少 `cap` 个可写字节且不与 `q` 重叠，`cap` 不得超过实际分配大小。
/// `q` 是只读输入，`out` 仅输出 JSON；两者在调用期间必须有效且不被并发修改。
/// 内部索引由锁保护，可与重建及状态读取并发调用。
#[no_mangle]
pub unsafe extern "C" fn zf_index_query(
    q: *const u8, ql: usize, limit: i32, out: *mut u8, cap: usize,
) -> i32 {
    let needle = str_arg(q, ql).unwrap_or_default();
    let n = if limit > 0 { limit as usize } else { 0 };
    put_sized(out, cap, &index::query_json(&needle, n))
}

/// 某个目录的子项状态 + 子树大小（宿主画「文件夹空间占用条」与「未索引用
/// 缓冲动画」用）。**可选符号**：宿主用 `sym(...).ok()` 解析，缺失即降级。
///
/// 输出 JSON（无 NUL，长度即返回值），键序固定为
/// `state` → `complete` → `truncated` → `items`：
/// ```json
/// {"state":"ready","complete":true,"truncated":false,
///  "items":{"报告.docx":{"s":12345,"k":0,"d":0},
///           "照片":{"s":99887766,"k":0,"d":1}}}
/// ```
/// * `state`：`ready|scanning|idle|error`，与 `zf_index_status` 的 `state` 同源；
/// * `complete`：索引是否已完整（= `state == "ready"`）。重建期间内存里仍是
///   上一次已提交的索引（新索引扫描完才整份替换），因此 `scanning` 时 `s` 是
///   旧索引的值、但这些条目**确实在索引里**，`k` 仍为 0 —— 旧快照的数据有效，
///   不能因为「正在重建」就把整页打成「索引中」；
///   `idle`（未构建 / 已释放）与 `error` 时 `items` 为空；
/// * `truncated`：`items` 是否被截断。上界 = 宿主单目录硬上限
///   `model::MAX_ENTRIES`（20,000 条），按子项 id 升序保留前缀，结果稳定
///   可复现；另有 3 MiB 字节兜底（255 字符级的长名字时先于条数生效），保证
///   任何输入都装得进本宿主 4 MiB 的缓冲，不会白序列化一整份再被丢弃。
///   截断只影响体积条的装饰，不影响文件列表本身；
/// * `items`：**只含索引里真实存在的子项**，key 是子项名（不是路径）。
///   `s` = 该子项自身大小（目录 = 整棵子树的文件字节和），`d` = 1/0，
///   `k` 恒为 0（= 在索引里）。**本符号不输出 1 / 2**：宿主枚举到、但
///   `items` 里没有的名字，由宿主按 `complete` / `state` 自己判 ——
///   `scanning` 且缺失 → 1 索引中（画扫光），`ready|idle|error` 且缺失 →
///   2 未收录。`items` 为空对象表示「该目录不在索引里」（或路径为空 / 无效）。
///
/// 首次建库时索引为空 → 空 `items` + `complete == false` → 宿主侧全部缺失，
/// 于是整页画扫光，这正是首次扫描想要的动画。
///
/// 路径为空、无效、目录不在索引里、索引为空时返回
/// `{"state":…,"complete":…,"truncated":false,"items":{}}`，绝不 panic。
/// 变长结果沿用 `put_sized` 的约定：缓冲不足返回 `-(所需字节数)`，宿主扩容重试。
///
/// # Safety
///
/// `path` 若非空，必须指向连续、已初始化且可读的 `plen` 个 UTF-8 字节，无需
/// NUL 结尾，`plen` 不得超过实际可读范围；允许空指针搭配零长度表示空路径。
/// `out` 必须指向至少 `cap` 个可写字节且不与 `path` 重叠，`cap` 不得超过实际
/// 分配大小。`path` 是只读输入，`out` 仅输出 JSON；两者在调用期间必须有效且
/// 不被并发修改。内部索引由锁保护，可与重建及查询并发调用。
#[no_mangle]
pub unsafe extern "C" fn zf_index_dir_stats(
    path: *const u8, plen: usize, out: *mut u8, cap: usize,
) -> i32 {
    let p = str_arg(path, plen).unwrap_or_default();
    put_sized(out, cap, &index::dir_stats_json(&p))
}
