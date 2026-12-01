//! 「新建」菜单的全部条目与创建逻辑。
//!
//! 内置一组常用文件类型（带最小可用内容模板），再合并 Windows 注册表
//! `HKCR\.ext\ShellNew` 里系统已注册的类型 —— 与资源管理器「新建」子菜单
//! 同源，因此装有 Office / WPS 时 Word、Excel、PPT、日记本等会自动出现。
//! 所有条目最终都走同一个 `create()`，创建后由 App 统一选中并进入重命名。

use crate::coloricons::ColorIcon;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// 用户在「编辑菜单」里维护的一条。菜单顺序就是这个数组的顺序。
///
/// `key` 指向 `all()` 里的某个 `NewSpec`（不存在的 key 直接跳过，例如某天
/// 卸载了 Office 之后残留的 `ext:.docx`）；`label` 非空时覆盖内置显示名，
/// 同时也会成为新建文件的默认名主体——用户改的名字就是他点下去要得到的东西。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuEntry {
    pub key: String,
    #[serde(default)]
    pub label: String,
    /// 用户把这个类型**拖进了别的分组**时记下的组名（`Group::caption`）。
    /// 为 `None` 时按扩展名自动归类——所以老配置不需要迁移。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

/// 默认菜单：只放常用的十来种格式。其余（yaml / xml / ini / toml / sql /
/// reg / log / rtf / 网址）不是没有，而是需要时用「编辑菜单 → 添加类型」
/// 加回来，默认不占位置。
pub const DEFAULT_KEYS: [&str; 19] = [
    "txt", "docx", "xlsx", "pptx", "md", "csv", "json", "html", "css", "py", "js", "ts", "cpp",
    "rs", "bat", "ps1", "sh", "zip", "bmp",
];

/// 首次运行时的菜单：常用内置类型 + 注册表 ShellNew 发现的系统类型
/// （装了 Office 才有 Word / Excel / PPT，没有就不出现）。
pub fn default_menu() -> Vec<MenuEntry> {
    let all = all();
    let mut v: Vec<MenuEntry> = Vec::new();
    for k in DEFAULT_KEYS {
        if all.iter().any(|s| s.key == k) {
            v.push(MenuEntry { key: k.into(), ..Default::default() });
        }
    }
    for s in all {
        if s.key.starts_with("ext:") {
            v.push(MenuEntry { key: s.key.clone(), ..Default::default() });
        }
    }
    v
}

/// 菜单条目 → 可用的 `NewSpec`（包上用户自定义的显示名）。条目指向的类型
/// 已经不存在时返回 `None`，由渲染层静默跳过。
pub fn entry_spec(e: &MenuEntry) -> Option<NewSpec> {
    let mut s = all().iter().find(|s| s.key == e.key)?.clone();
    let custom = e.label.trim();
    if !custom.is_empty() { s.label = custom.to_string(); }
    Some(s)
}

/// 上移 / 下移一位。越界就什么都不做（按钮置灰是另一层保险）。
pub fn move_entry(items: &mut [MenuEntry], idx: usize, delta: i32) -> bool {
    let to = idx as i32 + delta;
    if idx >= items.len() || to < 0 || to as usize >= items.len() { return false; }
    items.swap(idx, to as usize);
    true
}

/// 拖到指定位置。与逐位移动不同，这是跨多行的落位：取出再插入，
/// 其余元素的相对顺序保持不变。
pub fn move_entry_to(items: &mut Vec<MenuEntry>, from: usize, to: usize) -> bool {
    if from >= items.len() || to >= items.len() || from == to { return false; }
    let e = items.remove(from);
    items.insert(to, e);
    true
}

/// 把「插入到 at」夹到组边界：菜单是按「相邻两条同组」分段的，若把一个
/// 类型硬插到另一组中间，那一组会被切成「文本 / 编程 / 文本」三段标题。
///
/// 规则：目标组和落点所在组的组序（`Group::ALL`）谁在前，就贴到那一段的
/// 头或尾。同组落点不动，仍按指针位置精确插入。
pub fn insert_pos_for_group(items: &[MenuEntry], key: &str, at: usize) -> usize {
    let Some(spec) = all().iter().find(|s| s.key == key) else {
        return at.min(items.len());
    };
    let want = group_of(spec);
    if items.is_empty() { return 0; }
    let at = at.min(items.len() - 1);
    let groups: Vec<Option<Group>> = items.iter()
        .map(|e| entry_spec(e).map(|s| group_of(&s)))
        .collect();
    let Some(Some(target)) = groups.get(at).copied() else { return at };
    if target == want { return at; }
    let mut start = at;
    while start > 0 && groups.get(start - 1).copied().flatten() == Some(target) {
        start -= 1;
    }
    let mut end = at;
    while end + 1 < groups.len() && groups.get(end + 1).copied().flatten() == Some(target) {
        end += 1;
    }
    let order = |g: Group| Group::ALL.iter().position(|x| *x == g).unwrap_or(usize::MAX);
    if order(want) < order(target) { start } else { end + 1 }
}

/// 移除一项。编辑器的 × 走这里，和「添加」互为逆操作。
pub fn remove_entry(items: &mut Vec<MenuEntry>, idx: usize) -> bool {
    if idx >= items.len() { return false; }
    items.remove(idx);
    true
}

/// 追加一个类型到菜单末尾。已经在菜单里的 key 不重复添加；key 不存在于
/// 目录时直接拒绝。
pub fn push_entry(items: &mut Vec<MenuEntry>, key: &str) -> bool {
    if items.iter().any(|e| e.key == key) { return false; }
    if !all().iter().any(|s| s.key == key) { return false; }
    items.push(MenuEntry { key: key.to_string(), ..Default::default() });
    true
}

/// 还没出现在菜单里的类型，供编辑器「添加」列出。
pub fn missing_specs(entries: &[MenuEntry]) -> Vec<NewSpec> {
    let used: std::collections::HashSet<&str> = entries.iter().map(|e| e.key.as_str()).collect();
    all().iter()
        .filter(|s| !s.is_dir && !s.wizard && s.key != "blank"
                && !used.contains(s.key.as_str()))
        .cloned()
        .collect()
}


#[derive(Clone, Debug)]
pub struct NewSpec {
    /// 菜单动作的键；注册表项使用 `ext:<扩展名>`。
    pub key: String,
    /// 菜单显示名，也是新建文件的默认名主体。
    pub label: String,
    /// 扩展名（含点）；文件夹为空。
    pub ext: String,
    /// 菜单右侧副标题。只给「文件夹 / 快捷方式 / 其他类型」这种需要说明
    /// 的行用，文件类型一律留空——右侧再挂一列 `.TXT` 只是噪音。
    pub hint: String,
    pub is_dir: bool,
    /// 交给系统「创建快捷方式」向导，不直接写文件。
    pub wizard: bool,
    /// 内置模板内容。
    pub content: Option<Vec<u8>>,
    /// 注册表 ShellNew 的 FileName 模板（解析后的绝对路径）。
    pub template: Option<PathBuf>,
    /// 注册表 ShellNew 的 Data 原始字节已展开到 content。
    pub command: Option<String>,
}

fn txt(s: &str) -> Option<Vec<u8>> { Some(s.as_bytes().to_vec()) }

/// 最小 1×1 24 位 BMP，创建后能被画图 / 资源管理器正常识别。
fn bmp_1x1() -> Vec<u8> {
    let mut b = vec![0u8; 58];
    b[0] = b'B'; b[1] = b'M';
    b[2..6].copy_from_slice(&58u32.to_le_bytes());
    b[10..14].copy_from_slice(&54u32.to_le_bytes());
    b[14..18].copy_from_slice(&40u32.to_le_bytes());
    b[18..22].copy_from_slice(&1i32.to_le_bytes());
    b[22..26].copy_from_slice(&1i32.to_le_bytes());
    b[26..28].copy_from_slice(&1u16.to_le_bytes());
    b[28..30].copy_from_slice(&24u16.to_le_bytes());
    b[34..38].copy_from_slice(&4u32.to_le_bytes());
    b
}

/// 空 ZIP：只有 EOCD 记录，双击可正常打开。
fn empty_zip() -> Vec<u8> {
    let mut b = vec![0u8; 22];
    b[0] = b'P'; b[1] = b'K'; b[2] = 5; b[3] = 6;
    b
}

// ---------------------------------------------------------------------------
// 最小 ZIP 打包（store，不压缩）：Office 文档本质就是 zip + XML
// ---------------------------------------------------------------------------

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// 用「存储」方式打包成 zip。Office 包很小，压缩省不了多少，反而多一处
/// 出错的地方；所有部件名都是 ASCII，不需要 UTF-8 标志位。
fn zip_store(files: &[(&str, &[u8])]) -> Vec<u8> {
    // 固定时间戳 2024-01-01 00:00，避免每次新建出来的字节都不一样。
    const TIME: u16 = 0;
    const DATE: u16 = 0x2821; // 2020-01-01
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for (name, data) in files {
        let crc = crc32(data);
        let offset = out.len() as u32;
        let name_bytes = name.as_bytes();
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method: store
        out.extend_from_slice(&TIME.to_le_bytes());
        out.extend_from_slice(&DATE.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&TIME.to_le_bytes());
        central.extend_from_slice(&DATE.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // int attr
        central.extend_from_slice(&0u32.to_le_bytes()); // ext attr
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // this disk
    out.extend_from_slice(&0u16.to_le_bytes()); // disk with cd
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out
}

/// 最小可打开的 Word 文档：一个空段落。
fn docx_blank() -> Vec<u8> {
    const CT: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#;
    const RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    const DOC: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p/><w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440"/></w:sectPr></w:body></w:document>"#;
    zip_store(&[
        ("[Content_Types].xml", CT.as_bytes()),
        ("_rels/.rels", RELS.as_bytes()),
        ("word/document.xml", DOC.as_bytes()),
    ])
}

/// 最小可打开的 PowerPoint 演示文稿：一页空白幻灯片 + 母版 / 版式 / 主题。
///
/// PowerPoint 对包结构比 Word/Excel 挑剔得多：缺主题或母版会直接弹「需要
/// 修复」。这里按 ECMA-376 必须的最小集合给出全部 11 个部件。
fn pptx_blank() -> Vec<u8> {
    const CT: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/><Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/><Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/><Override PartName="/ppt/slides/slide1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/><Override PartName="/ppt/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/></Types>"#;
    const RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/></Relationships>"#;
    const PRES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentation xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/></p:sldMasterIdLst><p:sldIdLst><p:sldId id="256" r:id="rId2"/></p:sldIdLst><p:sldSz cx="12192000" cy="6858000"/><p:notesSz cx="6858000" cy="9144000"/></p:presentation>"#;
    const PRES_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="slideMasters/slideMaster1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="theme/theme1.xml"/></Relationships>"#;
    const MASTER: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldMaster xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr></p:spTree></p:cSld><p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/><p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/></p:sldLayoutIdLst><p:txStyles><p:titleStyle/><p:bodyStyle/><p:otherStyle/></p:txStyles></p:sldMaster>"#;
    const MASTER_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="../theme/theme1.xml"/></Relationships>"#;
    const LAYOUT: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldLayout xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" type="blank" preserve="1"><p:cSld name="空白"><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr></p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>"#;
    const LAYOUT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="../slideMasters/slideMaster1.xml"/></Relationships>"#;
    const SLIDE: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr><p:sp><p:nvSpPr><p:cNvPr id="2" name="标题"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="838200" y="1825625"/><a:ext cx="10515600" cy="1325563"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr anchor="ctr"/><a:lstStyle/><a:p><a:pPr algn="ctr"/><a:r><a:rPr lang="zh-CN" altLang="en-US" sz="4000" b="1" dirty="0"/><a:t>单击此处添加标题</a:t></a:r></a:p></p:txBody></p:sp><p:sp><p:nvSpPr><p:cNvPr id="3" name="副标题"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="838200" y="3379613"/><a:ext cx="10515600" cy="889000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr anchor="ctr"/><a:lstStyle/><a:p><a:pPr algn="ctr"/><a:r><a:rPr lang="zh-CN" altLang="en-US" sz="2000" dirty="0"/><a:t>单击此处添加副标题</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"#;
    const SLIDE_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/></Relationships>"#;
    const THEME: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="Office"><a:themeElements><a:clrScheme name="Office"><a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1><a:lt1><a:sysClr val="window" lastClr="FFFFFF"/></a:lt1><a:dk2><a:srgbClr val="44546A"/></a:dk2><a:lt2><a:srgbClr val="E7E6E6"/></a:lt2><a:accent1><a:srgbClr val="4472C4"/></a:accent1><a:accent2><a:srgbClr val="ED7D31"/></a:accent2><a:accent3><a:srgbClr val="A5A5A5"/></a:accent3><a:accent4><a:srgbClr val="FFC000"/></a:accent4><a:accent5><a:srgbClr val="5B9BD5"/></a:accent5><a:accent6><a:srgbClr val="70AD47"/></a:accent6><a:hlink><a:srgbClr val="0563C1"/></a:hlink><a:folHlink><a:srgbClr val="954F72"/></a:folHlink></a:clrScheme><a:fontScheme name="Office"><a:majorFont><a:latin typeface="Calibri Light"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont><a:minorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont></a:fontScheme><a:fmtScheme name="Office"><a:fillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:fillStyleLst><a:lnStyleLst><a:ln w="6350" cap="flat" cmpd="sng" algn="ctr"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:prstDash val="solid"/></a:ln><a:ln w="12700" cap="flat" cmpd="sng" algn="ctr"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:prstDash val="solid"/></a:ln><a:ln w="19050" cap="flat" cmpd="sng" algn="ctr"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:prstDash val="solid"/></a:ln></a:lnStyleLst><a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst><a:bgFillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"#;
    zip_store(&[
        ("[Content_Types].xml", CT.as_bytes()),
        ("_rels/.rels", RELS.as_bytes()),
        ("ppt/presentation.xml", PRES.as_bytes()),
        ("ppt/_rels/presentation.xml.rels", PRES_RELS.as_bytes()),
        ("ppt/slideMasters/slideMaster1.xml", MASTER.as_bytes()),
        ("ppt/slideMasters/_rels/slideMaster1.xml.rels", MASTER_RELS.as_bytes()),
        ("ppt/slideLayouts/slideLayout1.xml", LAYOUT.as_bytes()),
        ("ppt/slideLayouts/_rels/slideLayout1.xml.rels", LAYOUT_RELS.as_bytes()),
        ("ppt/slides/slide1.xml", SLIDE.as_bytes()),
        ("ppt/slides/_rels/slide1.xml.rels", SLIDE_RELS.as_bytes()),
        ("ppt/theme/theme1.xml", THEME.as_bytes()),
    ])
}

/// 最小可打开的 Excel 工作簿：一个空工作表。
fn xlsx_blank() -> Vec<u8> {
    const CT: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#;
    const RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;
    const WB: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
    const WB_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;
    const SHEET: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData/></worksheet>"#;
    zip_store(&[
        ("[Content_Types].xml", CT.as_bytes()),
        ("_rels/.rels", RELS.as_bytes()),
        ("xl/workbook.xml", WB.as_bytes()),
        ("xl/_rels/workbook.xml.rels", WB_RELS.as_bytes()),
        ("xl/worksheets/sheet1.xml", SHEET.as_bytes()),
    ])
}

fn spec(key: &str, label: &str, ext: &str, content: Option<Vec<u8>>) -> NewSpec {
    NewSpec {
        key: key.into(), label: label.into(), ext: ext.into(),
        hint: String::new(),
        is_dir: false, wizard: false,
        content, template: None, command: None,
    }
}

#[allow(clippy::vec_init_then_push)]
fn builtin() -> Vec<NewSpec> {
    let mut v: Vec<NewSpec> = Vec::new();
    // 文件夹单列，确保始终是第一项。
    v.push(NewSpec {
        key: "folder".into(), label: "文件夹".into(), ext: String::new(),
        hint: "Ctrl+Shift+N".into(),
        is_dir: true, wizard: false, content: None, template: None, command: None,
    });
    v.push(NewSpec {
        key: "shortcut".into(), label: "快捷方式".into(), ext: ".lnk".into(),
        hint: "系统向导".into(),
        is_dir: false, wizard: true, content: None, template: None, command: None,
    });

    // 一级菜单只留最常用的七种文件类型；其余进「其他类型」。条目从 13 条
    // 降到 7 条，菜单高度不再撑满半屏。
    v.push(spec("txt", "文本文档", ".txt", txt("")));
    v.push(spec("docx", "Word 文档", ".docx", Some(docx_blank())));
    v.push(spec("xlsx", "Excel 工作表", ".xlsx", Some(xlsx_blank())));
    v.push(spec("pptx", "PowerPoint 演示文稿", ".pptx", Some(pptx_blank())));
    // .doc 是二进制旧格式，凭空只能造出坏文件；但 Word / WPS / LibreOffice
    // 都能直接打开 RTF 内容，所以这条用 RTF 承载——打开就是一张空白文档。
    // .xls / .ppt 没有这种「文本外壳」，只能等系统里装了 Office / WPS，
    // 由注册表 ShellNew 提供它们的真实模板。
    v.push(spec("doc", "Word 97-2003 文档", ".doc",
                txt(r"{\rtf1\ansi\deff0{\fonttbl{\f0 Calibri;}}\viewkind4\uc1\pard\f0\fs22\par}")));
    v.push(spec("md", "Markdown 文档", ".md",                 txt("# 标题\n\n")));
    v.push(spec("csv", "CSV 表格", ".csv",                 Some(vec![0xEF, 0xBB, 0xBF])));
    v.push(spec("json", "JSON 文件", ".json", txt("{}\n")));
    v.push(spec("html", "HTML 文档", ".html",                 txt("<!DOCTYPE html>\n<html lang=\"zh-CN\">\n<head>\n<meta charset=\"utf-8\">\n<title></title>\n</head>\n<body>\n\n</body>\n</html>\n")));
    v.push(spec("py", "Python 脚本", ".py",                 txt("# -*- coding: utf-8 -*-\n\n")));
    v.push(spec("bat", "Windows 批处理", ".bat",                 txt("@echo off\r\n")));
    v.push(spec("rtf", "富文本文档", ".rtf",                 txt(r"{\rtf1\ansi\deff0 {\fonttbl {\f0 Arial;}}\f0\fs24 \par}")));
    v.push(spec("ps1", "PowerShell 脚本", ".ps1",                 txt("# PowerShell 脚本\n")));
    v.push(spec("bmp", "位图图像", ".bmp", Some(bmp_1x1())));
    v.push(spec("zip", "ZIP 压缩包", ".zip", Some(empty_zip())));

    v.push(spec("yml", "YAML 文件", ".yml", txt("# YAML 配置
")));
    v.push(spec("xml", "XML 文件", ".xml",                 txt("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<root>\n</root>\n")));
    v.push(spec("css", "层叠样式表", ".css", txt("/* 样式表 */

")));
    v.push(spec("js", "JavaScript 文件", ".js", txt("\"use strict\";

")));
    v.push(spec("ts", "TypeScript 文件", ".ts", txt("export {};

")));
    v.push(spec("rs", "Rust 源文件", ".rs", txt("fn main() {
    println!(\"Hello, world!\");
}
")));
    v.push(spec("c", "C 源文件", ".c", txt("#include <stdio.h>

int main(void) {
    return 0;
}
")));
    v.push(spec("cpp", "C++ 源文件", ".cpp", txt("#include <iostream>

int main() {
    return 0;
}
")));
    v.push(spec("reg", "注册表脚本", ".reg",                 txt("Windows Registry Editor Version 5.00\r\n\r\n")));
    v.push(spec("ini", "INI 配置文件", ".ini", txt("[Section]
Key=Value
")));
    v.push(spec("log", "日志文件", ".log", txt("")));
    v.push(spec("sql", "SQL 脚本", ".sql", txt("-- 查询
SELECT 1;
")));
    v.push(spec("toml", "TOML 配置文件", ".toml", txt("# 配置
")));
    v.push(spec("url", "网址快捷方式", ".url",                 txt("[InternetShortcut]\r\nURL=\r\n")));
    v.push(spec("sh", "Shell 脚本", ".sh",                 txt("#!/bin/sh\n\n")));

    // 更多常用语言 / 配置：右栏「添加」里能捡的类型尽量齐，免得为了一个
    // .go 先去建个 txt 再改名。
    v.push(spec("go", "Go 源文件", ".go",                 txt("package main\n\nimport \"fmt\"\n\nfunc main() {\n    fmt.Println(\"Hello, world!\")\n}\n")));
    v.push(spec("java", "Java 源文件", ".java", txt("public class Main {
    public static void main(String[] args) {
    }
}
")));
    v.push(spec("kt", "Kotlin 源文件", ".kt", txt("fun main() {
}
")));
    v.push(spec("cs", "C# 源文件", ".cs", txt("using System;

class Program {
    static void Main() {
    }
}
")));
    v.push(spec("php", "PHP 脚本", ".php",                 txt("<?php\ndeclare(strict_types=1);\n\n")));
    v.push(spec("rb", "Ruby 脚本", ".rb", txt("# frozen_string_literal: true

")));
    v.push(spec("lua", "Lua 脚本", ".lua", txt("-- 脚本
")));
    v.push(spec("swift", "Swift 源文件", ".swift", txt("import Foundation

")));
    v.push(spec("dart", "Dart 源文件", ".dart", txt("void main() {
}
")));
    v.push(spec("vue", "Vue 组件", ".vue", txt("<template>
  <div></div>
</template>

<script setup lang=\"ts\">
</script>

<style scoped>
</style>
")));
    v.push(spec("jsx", "React JSX", ".jsx", txt("export default function App() {
  return null;
}
")));
    v.push(spec("tsx", "React TSX", ".tsx", txt("export default function App(): JSX.Element | null {
  return null;
}
")));
    v.push(spec("h", "C 头文件", ".h", txt("#pragma once

")));
    v.push(spec("hpp", "C++ 头文件", ".hpp", txt("#pragma once

")));
    v.push(spec("scss", "SCSS 样式", ".scss", txt("// 样式
")));
    v.push(spec("less", "Less 样式", ".less", txt("// 样式
")));
    v.push(spec("svg", "SVG 图形", ".svg",                 txt("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\"></svg>\n")));
    v.push(spec("tsv", "TSV 表格", ".tsv", txt("列1\t列2\n")));
    v.push(spec("tex", "LaTeX 文档", ".tex",
                txt("\\documentclass{article}\n\n\\begin{document}\n\n\\end{document}\n")));
    v.push(spec("rst", "reST 文档", ".rst", txt("标题\n====\n\n")));
    v.push(spec("vbs", "VBScript", ".vbs", txt("' 脚本\n")));
    v.push(spec("cmd", "命令脚本", ".cmd",                 txt("@echo off\r\n")));
    v.push(spec("properties", "Properties 配置", ".properties", txt("# 配置
")));
    // 空白文件：不带扩展名的空文件（0 字节），给「先建个壳再自己定」用。
    v.push(NewSpec {
        key: "blank".into(), label: "空白文件".into(), ext: String::new(),
        hint: String::new(),
        is_dir: false, wizard: false, content: Some(Vec::new()), template: None, command: None,
    });
    v
}

// ---------------------------------------------------------------------------
// Windows 注册表 ShellNew：与资源管理器「新建」同源
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod reg {
    use super::*;
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    unsafe fn from_wide(buf: &[u16]) -> String {
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..n])
    }
    fn bytes_to_wide(buf: &[u8]) -> String {
        let mut v = Vec::new();
        for c in buf.as_chunks::<2>().0 {
            let x = u16::from_le_bytes([c[0], c[1]]);
            if x == 0 { break; }
            v.push(x);
        }
        String::from_utf16_lossy(&v)
    }
    unsafe fn open(sub: &str) -> Option<HKEY> {
        let mut h: HKEY = std::ptr::null_mut();
        let w = wide(sub);
        (RegOpenKeyExW(HKEY_CLASSES_ROOT, w.as_ptr(), 0, KEY_READ, &mut h)
            == ERROR_SUCCESS && !h.is_null()).then_some(h)
    }
    unsafe fn value(h: HKEY, name: &str) -> Option<(u32, Vec<u8>)> {
        let n = wide(name);
        let mut len: u32 = 0;
        let mut ty: u32 = 0;
        if RegQueryValueExW(h, n.as_ptr(), std::ptr::null(), &mut ty,
                            std::ptr::null_mut(), &mut len) != ERROR_SUCCESS
            || len == 0 || len > 1024 * 1024 { return None; }
        let mut buf = vec![0u8; len as usize + 2];
        if RegQueryValueExW(h, n.as_ptr(), std::ptr::null(), &mut ty,
                            buf.as_mut_ptr(), &mut len) != ERROR_SUCCESS { return None; }
        buf.truncate(len as usize);
        Some((ty, buf))
    }
    /// 取 HKCR 键默认值（REG_SZ）。
    unsafe fn default_str(sub: &str) -> Option<String> {
        let h = open(sub)?;
        let v = value(h, "").map(|(_, b)| bytes_to_wide(&b));
        RegCloseKey(h);
        v.filter(|s| !s.trim().is_empty())
    }
    /// `.ext` -> ProgID -> 类型友好名。
    unsafe fn friendly(ext: &str) -> Option<String> {
        let prog = default_str(ext)?;
        default_str(&prog)
            .or_else(|| default_str(&format!("{prog}\\")))
            .or(Some(prog))
    }

    /// `.ext` 注册的图标来源（`HKCR\<ProgID>\DefaultIcon` 里的那个文件）。
    /// 返回 exe / dll / ico 的真实路径，图标由 Shell 提供，也就是「软件自己
    /// 注册的图标」——不再是我们的通用线稿。
    pub fn progid_icon(ext: &str) -> Option<PathBuf> {
        unsafe {
            let mut key = ext.to_string();
            if key.is_empty() { return None; }
            if !key.starts_with('.') { key.insert(0, '.'); }
            let prog = default_str(&key)?;
            let icon = default_str(&format!("{prog}\\DefaultIcon"))
                .or_else(|| default_str(&format!("{key}\\DefaultIcon")))?;
            let path = icon_path(&icon)?;
            path.exists().then_some(path)
        }
    }

    /// `"C:\...\app.exe",0` / `"C:\...\app.exe"` / `%SystemRoot%\...,-12`
    fn icon_path(spec: &str) -> Option<PathBuf> {
        let s = spec.trim();
        let s = match s.rfind(',') {
            Some(i) if !s[i..].trim_start_matches(',').trim().contains('\\') => &s[..i],
            _ => s,
        };
        let s = s.trim().trim_matches('"').trim();
        if s.is_empty() { return None; }
        Some(PathBuf::from(expand_env(s)))
    }

    fn expand_env(s: &str) -> String {
        let mut out = String::new();
        let mut rest = s;
        while let Some(start) = rest.find('%') {
            out.push_str(&rest[..start]);
            let tail = &rest[start + 1..];
            match tail.find('%') {
                Some(end) => {
                    let name = &tail[..end];
                    match std::env::var(name) {
                        Ok(v) => out.push_str(&v),
                        Err(_) => { out.push('%'); out.push_str(name); out.push('%'); }
                    }
                    rest = &tail[end + 1..];
                }
                None => { out.push('%'); rest = tail; }
            }
        }
        out.push_str(rest);
        out
    }
    /// ShellNew 的 FileName 通常是相对模板名，按资源管理器惯例逐目录查找。
    fn resolve_template(name: &str) -> Option<PathBuf> {
        let direct = PathBuf::from(name);
        if direct.is_absolute() && direct.is_file() { return Some(direct); }
        let windir = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("windir"))
            .map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let programdata = std::env::var_os("ProgramData").map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
        let mut dirs = vec![
            windir.join("ShellNew"),
            programdata.join("Microsoft").join("Windows").join("Templates"),
            windir.clone(),
        ];
        if let Some(a) = appdata {
            dirs.push(a.join("Microsoft").join("Templates"));
            dirs.push(a.join("Microsoft").join("Windows").join("Templates"));
        }
        for d in dirs {
            let p = d.join(name);
            if p.is_file() { return Some(p); }
        }
        None
    }
    /// Data 是 NUL 结尾的字节串；去掉尾部填充，保留真实内容。
    fn clean_data(mut b: Vec<u8>) -> Vec<u8> {
        while b.last() == Some(&0) { b.pop(); }
        b
    }

    pub fn discover() -> Vec<NewSpec> {
        let mut root: HKEY = std::ptr::null_mut();
        let ok = unsafe {
            RegOpenKeyExW(HKEY_CLASSES_ROOT, std::ptr::null(), 0, KEY_READ, &mut root)
        };
        if ok != ERROR_SUCCESS || root.is_null() { return Vec::new(); }
        let mut out: Vec<NewSpec> = Vec::new();
        // HKCR 按字典序枚举，'.' 开头的扩展名键全部排在字母键之前。
        for i in 0..6000u32 {
            let mut name = vec![0u16; 256];
            let mut nlen = name.len() as u32;
            let rc = unsafe {
                RegEnumKeyExW(root, i, name.as_mut_ptr(), &mut nlen,
                              std::ptr::null(), std::ptr::null_mut(),
                              std::ptr::null_mut(), std::ptr::null_mut())
            };
            if rc != ERROR_SUCCESS { break; }
            let ext = unsafe { from_wide(&name) };
            if !ext.starts_with('.') || ext.len() > 18 || ext.len() < 2 { continue; }
            let e = &ext[1..];
            if !e.bytes().all(|c| c.is_ascii_alphanumeric()) { continue; }
            let sub = format!("{ext}\\ShellNew");
            let Some(h) = (unsafe { open(&sub) }) else { continue };
            let null_file = unsafe { value(h, "NullFile") }.is_some();
            let data = unsafe { value(h, "Data") }.map(|(_, b)| clean_data(b));
            let file_name = unsafe { value(h, "FileName") }
                .map(|(_, b)| bytes_to_wide(&b))
                .filter(|s| !s.trim().is_empty());
            let command = unsafe { value(h, "Command") }
                .map(|(_, b)| bytes_to_wide(&b))
                .filter(|s| !s.trim().is_empty());
            unsafe { RegCloseKey(h); }
            if !null_file && data.is_none() && file_name.is_none() && command.is_none() {
                continue;
            }
            let label = unsafe { friendly(&ext) }
                .unwrap_or_else(|| format!("{} 文件", e.to_ascii_uppercase()));
            let template = file_name.as_deref().and_then(resolve_template);
            // 只有 Command 而没有模板/数据时，是系统向导型（如 .lnk），
            // 由内置「快捷方式」项处理，这里不再重复列一个坏条目。
            if command.is_some() && template.is_none() && data.is_none() && !null_file {
                continue;
            }
            let content = if data.is_some() { data } else if null_file { Some(Vec::new()) }
                          else { None };
            out.push(NewSpec {
                key: format!("ext:{ext}"), label, ext: ext.clone(),
                hint: String::new(),
                is_dir: false, wizard: false,
                content, template, command,
            });
        }
        unsafe { RegCloseKey(root); }
        out.sort_by(|a, b| a.label.cmp(&b.label));
        // 装了一堆软件时注册表类型可以很多，右栏是可滚动的，别过早截断。
        out.truncate(160);
        out
    }
}

#[cfg(not(windows))]
mod reg {
    use super::*;
    pub fn discover() -> Vec<NewSpec> { Vec::new() }
    pub fn progid_icon(_ext: &str) -> Option<PathBuf> { None }
}

static ALL: OnceLock<Vec<NewSpec>> = OnceLock::new();

/// 内置项 + 注册表 ShellNew 项，按扩展名去重（内置优先）。
pub fn all() -> &'static [NewSpec] {
    ALL.get_or_init(|| {
        let mut v = builtin();
        let known: std::collections::HashSet<String> =
            v.iter().map(|s| s.ext.to_ascii_lowercase()).collect();
        for s in reg::discover() {
            if known.contains(&s.ext.to_ascii_lowercase()) { continue; }
            v.push(s);
        }
        v
    })
}

/// 「新建」菜单里的分组。用户要的是「一行多个 + 按类分组」的类型面板，
/// 而不是一长串竖着的菜单行。
///
/// 组序就是菜单里的显示顺序：先文字类，再 Office，然后数据 / 网页 /
/// 编程 / 批处理，未知类型统一落到「其他」。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group { Text, Office, Data, Web, Code, Script, Other }

impl Group {
    pub const ALL: [Group; 7] = [
        Group::Text, Group::Office, Group::Data, Group::Web,
        Group::Code, Group::Script, Group::Other,
    ];

    pub fn caption(self) -> &'static str {
        match self {
            Group::Text => "文本",
            Group::Office => "Office",
            Group::Data => "数据",
            Group::Web => "网页",
            Group::Code => "编程",
            Group::Script => "批处理",
            Group::Other => "其他",
        }
    }
}

/// 按扩展名归类。判据只看扩展名，因此注册表 ShellNew 发现的类型（Word /
/// Excel / PPT）也会自动落进 Office 组，不需要额外维护一张表。
pub fn group_of(s: &NewSpec) -> Group {
    let ext = s.ext.trim_start_matches('.').to_ascii_lowercase();
    match ext.as_str() {
        "doc" | "docx" | "docm" | "dot" | "dotx" | "wps" | "wpt"
        | "xls" | "xlsx" | "xlsm" | "xlt" | "xltx" | "et" | "ett"
        | "ppt" | "pptx" | "pps" | "ppsx" | "dps" => Group::Office,
        "txt" | "md" | "markdown" | "rtf" | "log" | "ini" | "toml" | "cfg" | "conf"
        | "tex" | "rst" | "properties" => Group::Text,
        "csv" | "json" | "xml" | "yml" | "yaml" | "tsv" => Group::Data,
        "html" | "htm" | "xhtml" | "css" | "scss" | "less" | "svg" => Group::Web,
        "py" | "rs" | "c" | "h" | "cc" | "cpp" | "hpp" | "cs" | "java" | "kt"
        | "go" | "php" | "rb" | "js" | "jsx" | "ts" | "tsx" | "sql" | "lua"
        | "swift" | "dart" | "vue" => Group::Code,
        "bat" | "cmd" | "ps1" | "sh" | "bash" | "reg" | "vbs" => Group::Script,
        _ => Group::Other,
    }
}

/// 组名（就是 `Group::caption`）→ 枚举，用来读回用户拖动时记下的分组。
pub fn group_by_caption(s: &str) -> Option<Group> {
    Group::ALL.iter().copied().find(|g| g.caption() == s)
}

/// 这一条实际落在哪个分组：用户把它拖进别的组就以 `group` 为准，
/// 否则按扩展名自动归类。
pub fn resolved_group(e: &MenuEntry) -> Option<Group> {
    e.group.as_deref().and_then(group_by_caption)
        .or_else(|| entry_spec(e).map(|s| group_of(&s)))
}

/// 格子里的短名：一行四格，每格只有 ~60pt，全名（「Markdown 文档」这种）
/// 一定放不下。内置类型给一套人工短名，注册表类型退回大写扩展名——
/// 图标已经表达类型，格子里只需要能区分彼此。
pub fn tile_label(s: &NewSpec) -> String {
    let short = match s.key.as_str() {
        "folder" => "文件夹",
        "shortcut" => "快捷方式",
        "txt" => "文本",
        "docx" => "Word",
        "xlsx" => "Excel",
        "pptx" => "PPT",
        "md" => "Markdown",
        "rtf" => "RTF",
        "csv" => "CSV",
        "json" => "JSON",
        "html" => "HTML",
        "py" => "Python",
        "bat" => "BAT",
        "ps1" => "PS1",
        "bmp" => "位图",
        "zip" => "ZIP",
        "yml" => "YAML",
        "xml" => "XML",
        "css" => "CSS",
        "js" => "JS",
        "ts" => "TS",
        "rs" => "Rust",
        "c" => "C",
        "cpp" => "C++",
        "reg" => "REG",
        "ini" => "INI",
        "log" => "日志",
        "sql" => "SQL",
        "toml" => "TOML",
        "url" => "网址",
        "sh" => "SH",
        "go" => "Go",
        "java" => "Java",
        "kt" => "Kotlin",
        "cs" => "C#",
        "php" => "PHP",
        "rb" => "Ruby",
        "lua" => "Lua",
        "swift" => "Swift",
        "dart" => "Dart",
        "vue" => "Vue",
        "jsx" => "JSX",
        "tsx" => "TSX",
        "h" => "H",
        "hpp" => "HPP",
        "scss" => "SCSS",
        "less" => "Less",
        "svg" => "SVG",
        "tsv" => "TSV",
        "tex" => "TeX",
        "rst" => "reST",
        "vbs" => "VBS",
        "cmd" => "CMD",
        "properties" => "Props",
        _ => "",
    };
    if !short.is_empty() { return short.into(); }
    let ext = s.ext.trim_start_matches('.');
    if ext.is_empty() { s.label.clone() } else { ext.to_ascii_uppercase() }
}

/// 顶部「造容器」的几项：文件夹、快捷方式、空白文件。它们是命令而不是
/// 文件格式，不参与分组，固定占第一行。
pub fn containers() -> Vec<NewSpec> {
    all().iter()
        .filter(|s| s.is_dir || s.wizard || s.key == "blank")
        .cloned().collect()
}

pub fn find(key: &str) -> Option<NewSpec> {
    all().iter().find(|s| s.key == key).cloned()
}

/// 注册表为该扩展名登记的图标来源（`HKCR\<ProgID>\DefaultIcon`）。
///
/// 结果缓存：格子每帧都会问一次，注册表不能每帧读。
pub fn progid_icon(ext: &str) -> Option<PathBuf> {
    static CACHE: OnceLock<Mutex<std::collections::HashMap<String, Option<PathBuf>>>> =
        OnceLock::new();
    let key = ext.to_ascii_lowercase();
    let cache = CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    if let Ok(g) = cache.lock() {
        if let Some(v) = g.get(&key) { return v.clone(); }
    }
    let v = reg::progid_icon(&key);
    if let Ok(mut g) = cache.lock() { g.insert(key, v.clone()); }
    v
}

/// 菜单图标：复用文件列表那套彩色图标，让「新建」里每一项长得和它将要
/// 创建出来的文件一致（`assets/filetypes/ft-*.svg` + 通用彩色 glyph），
/// 不再用单色线性图标。
pub fn color_icon(spec: &NewSpec) -> ColorIcon {
    if spec.is_dir { return ColorIcon::Folder; }
    if spec.wizard { return ColorIcon::Link; }
    ColorIcon::for_extension(&spec.ext).unwrap_or(ColorIcon::Document)
}

/// 注册表里读来的类型名可能带 Windows 文件名非法字符，落盘前统一清洗。
fn safe_label(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
            | '\r' | '\n' | '\t') {
            out.push('_');
        } else {
            out.push(c);
        }
    }
    let trimmed: String = out.trim().trim_end_matches('.').chars().take(80).collect();
    if trimmed.is_empty() { "新建文件".into() } else { trimmed }
}

/// 已提交给后台 UAC、但文件还没真正落盘的目标。提权异步化之后用户可能在
/// UAC 未回答时连点两次，不占位的话两次会拿到同一个名字并互相覆盖。
fn reserved() -> &'static Mutex<Vec<PathBuf>> {
    static R: OnceLock<Mutex<Vec<PathBuf>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Vec::new()))
}

fn is_reserved(p: &Path) -> bool {
    reserved().lock().map(|g| g.iter().any(|x| x == p)).unwrap_or(false)
}

/// 生成一个未被占用的名字（"新建 文本文档.txt" / "新建 文本文档 (2).txt"）。
pub fn unique_path(dir: &Path, spec: &NewSpec) -> PathBuf {
    let base = if spec.is_dir { "新建文件夹".to_owned() }
               else if spec.key == "blank" { "新建文件".to_owned() }
               else { format!("新建 {}", safe_label(&spec.label)) };
    let make = |n: &str| dir.join(format!("{n}{}", spec.ext));
    let free = |p: &PathBuf| !p.exists() && !is_reserved(p);
    let first = make(&base);
    if free(&first) { return first; }
    for i in 2..1000 {
        let p = make(&format!("{base} ({i})"));
        if free(&p) { return p; }
    }
    make(&format!("{base} ({})", std::process::id()))
}

// ---- UAC 提权创建 ---------------------------------------------------------

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 文件模板内容（可能含二进制）不能塞进命令行，先落到临时文件，由提权
/// 实例读取后写入目标路径。
fn payload_path() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("ZenFileElevated");
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("无法创建临时目录：{e}"))?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos()).unwrap_or(0);
    Ok(dir.join(format!("{}_{}.bin", std::process::id(), nanos)))
}

/// 用 runas 重启同一个 exe 执行一次受限操作，并等待 UAC 结果。
/// mode = dir / file / trash。UAC 弹窗本身就是明确反馈；用户取消时返回
/// 可读错误，由上层 toast 显示。
#[cfg(windows)]
pub fn elevate(mode: &str, target: &Path, payload: Option<&Path>)
    -> Result<(), String>
{
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, PeekMessageW, MSG, PM_NOREMOVE,
    };

    let exe = std::env::current_exe()
        .map_err(|e| format!("无法定位程序：{e}"))?;
    let mut params = format!("--elevated-create {mode} \"{}\"",
                             target.to_string_lossy());
    if let Some(p) = payload {
        params.push_str(&format!(" \"{}\"", p.to_string_lossy()));
    }
    // 提权可能发生在后台线程；SEE_MASK_NOASYNC 下 ShellExecuteExW 需要
    // 一个消息队列来泵 UAC 相关消息。PeekMessageW 会惰性创建队列。
    unsafe {
        let mut dummy: MSG = std::mem::zeroed();
        let _ = PeekMessageW(&mut dummy, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
    }
    let verb = wide("runas");
    let file = wide(&exe.to_string_lossy());
    let parameters = wide(&params);
    let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    sei.lpVerb = verb.as_ptr();
    sei.lpFile = file.as_ptr();
    sei.lpParameters = parameters.as_ptr();
    sei.nShow = 0;                        // SW_HIDE，不闪窗口
    // 提权现在发生在后台线程。把当前前台窗口设为 UAC 的父窗口，否则安全
    // 桌面上的同意对话框容易落到别的窗口后面，看起来像「没反应」。
    sei.hwnd = unsafe { GetForegroundWindow() };
    let started = unsafe { ShellExecuteExW(&mut sei) };
    if started == 0 || sei.hProcess.is_null() {
        return Err("已取消管理员权限授权，操作未完成".into());
    }
    let h = sei.hProcess;
    let code = unsafe {
        WaitForSingleObject(h, 120_000);
        let mut c: u32 = 1;
        GetExitCodeProcess(h, &mut c);
        CloseHandle(h);
        c
    };
    if code != 0 {
        return Err(format!("以管理员权限执行失败（退出码 {code}）"));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn elevate(_mode: &str, _target: &Path, _payload: Option<&Path>)
    -> Result<(), String>
{
    Err("当前系统不支持提权操作".into())
}

/// 提权实例的执行体，由 `lib.rs::run` 在创建任何窗口之前调用，完成即退出。
#[cfg(windows)]
pub fn elevated_create(args: &[String]) -> i32 {
    use std::os::windows::process::CommandExt;
    if args.len() < 3 { return 2; }
    let target = PathBuf::from(&args[2]);
    let mode = args[1].as_str();
    let ok = match mode {
        "dir" => std::fs::create_dir_all(&target).is_ok() || target.is_dir(),
        "file" => {
            let bytes = if args.len() > 3 {
                std::fs::read(&args[3]).unwrap_or_default()
            } else { Vec::new() };
            std::fs::write(&target, bytes).is_ok()
        }
        // 删除到回收站：提权后仍走系统回收站，不做硬删除。
        "trash" => crate::recycle::trash_path(&target).is_ok(),
        // 批量删除：清单文件每行一个路径。一次 UAC 处理全部受限项，
        // 避免删 N 个文件弹 N 次提权框。
        "trash-batch" => {
            let mut all_ok = false;
            if let Ok(text) = std::fs::read_to_string(&target) {
                all_ok = true;
                for line in text.lines().filter(|l| !l.trim().is_empty()) {
                    if crate::recycle::trash_path(Path::new(line)).is_err() {
                        all_ok = false;
                    }
                }
            }
            all_ok
        }
        _ => false,
    };
    if !ok { return 3; }
    // 提权进程新建的对象 owner 是管理员组，标准用户默认改不了名。给
    // Users 组补一个完全控制，让后续内联重命名照常可用。trash 模式下
    // 目标已移入回收站，无需授权。
    if matches!(mode, "dir" | "file") {
        let _ = std::process::Command::new("icacls.exe")
            .arg(&target)
            .arg("/grant")
            .arg("*S-1-5-32-545:F")
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    if mode == "trash-batch" { let _ = std::fs::remove_file(&target); }
    else if args.len() > 3 { let _ = std::fs::remove_file(&args[3]); }
    0
}

#[cfg(not(windows))]
pub fn elevated_create(_args: &[String]) -> i32 { 2 }

/// 「新建」的两阶段结果：普通目录在 UI 线程直接落盘，保持点击即刻进入
/// 重命名的手感；受限目录只把提权请求交给后台线程。
pub enum CreateStep {
    Done(PathBuf),
    Elevate(ElevRequest),
}

/// 一次 UAC 提权创建所需的全部上下文（模板内容已落到临时文件）。
pub struct ElevRequest {
    pub target: PathBuf,
    pub mode: &'static str,
    pub payload: Option<PathBuf>,
}

/// 真正落盘。遇到「拒绝访问」不在这里等 UAC —— `ShellExecuteExW(runas)`
/// 会一直阻塞到用户在安全桌面上点完，放在 egui 的 update() 里会让主窗口
/// 完全失去响应。这里只准备好请求，由 `spawn_elevate` 在后台执行。
pub fn create_or_request(dir: &Path, spec: &NewSpec) -> Result<CreateStep, String> {
    if !dir.is_dir() {
        return Err("当前位置不是可用的文件夹".into());
    }
    let target = unique_path(dir, spec);
    let bytes: Vec<u8> = if spec.is_dir {
        Vec::new()
    } else if let Some(c) = &spec.content {
        c.clone()
    } else if let Some(t) = &spec.template {
        std::fs::read(t).map_err(|e| format!("读取模板失败：{e}"))?
    } else {
        Vec::new()
    };

    let attempt = if spec.is_dir {
        std::fs::create_dir(&target).map(|_| ())
    } else {
        std::fs::write(&target, &bytes)
    };
    match attempt {
        Ok(()) => Ok(CreateStep::Done(target)),
        Err(e) => {
            // ERROR_ACCESS_DENIED (5) / PermissionDenied：C:\ 根目录、
            // Program Files 等位置标准用户只有读取权限，必须提权。
            let denied = e.kind() == std::io::ErrorKind::PermissionDenied
                || e.raw_os_error() == Some(5);
            if !denied { return Err(format!("新建失败：{e}")); }
            let payload = if spec.is_dir {
                None
            } else {
                let p = payload_path()?;
                std::fs::write(&p, &bytes)
                    .map_err(|e| format!("准备提权内容失败：{e}"))?;
                Some(p)
            };
            if let Ok(mut g) = reserved().lock() { g.push(target.clone()); }
            Ok(CreateStep::Elevate(ElevRequest {
                target,
                mode: if spec.is_dir { "dir" } else { "file" },
                payload,
            }))
        }
    }
}

// ---- 后台提权任务 ---------------------------------------------------------

/// job id -> 创建结果。`take_result` 只在 UI 线程调用，非阻塞。
fn jobs() -> &'static Mutex<HashMap<u64, Result<PathBuf, String>>> {
    static J: OnceLock<Mutex<HashMap<u64, Result<PathBuf, String>>>> = OnceLock::new();
    J.get_or_init(|| Mutex::new(HashMap::new()))
}

static NEXT_JOB: AtomicU64 = AtomicU64::new(1);

fn put_result(id: u64, r: Result<PathBuf, String>) {
    if let Ok(mut g) = jobs().lock() { g.insert(id, r); }
}

/// 把 UAC 提权 + 等待提权助手的整个过程丢到独立线程，立即返回 job id。
pub fn spawn_elevate(req: ElevRequest) -> u64 {
    let id = NEXT_JOB.fetch_add(1, Ordering::Relaxed);
    let fail_target = req.target.clone();
    let spawned = std::thread::Builder::new()
        .name(format!("zenfile-elev-{id}"))
        .stack_size(256 * 1024)
        .spawn(move || {
            crate::notify::push(
                "当前目录需要管理员权限，正在请求授权…".into(), false);
            let target = req.target.clone();
            let r = match elevate(req.mode, &target, req.payload.as_deref()) {
                Ok(()) => Ok(target.clone()),
                Err(e) => Err(e),
            };
            if let Some(p) = &req.payload { let _ = std::fs::remove_file(p); }
            if let Ok(mut g) = reserved().lock() { g.retain(|x| x != &target); }
            if r.is_ok() {
                crate::notify::push("已以管理员权限创建".into(), false);
            }
            put_result(id, r);
        });
    // 线程都建不起来时也要留下可轮询的终态，并释放名字占位。
    if spawned.is_err() {
        if let Ok(mut g) = reserved().lock() {
            g.retain(|x| x != &fail_target);
        }
        put_result(id, Err("无法启动提权任务线程".into()));
    }
    id
}

/// 非阻塞取走结果；任务仍在执行时返回 None。
pub fn take_result(id: u64) -> Option<Result<PathBuf, String>> {
    jobs().lock().ok().and_then(|mut g| g.remove(&id))
}

/// 一批受限文件只申请一次 UAC：把路径清单交给提权实例逐个移入回收站。
pub fn elevate_trash_batch(paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() { return Ok(()); }
    let list = payload_path()?;
    let mut text = String::new();
    for p in paths {
        text.push_str(&p.to_string_lossy());
        text.push('\n');
    }
    std::fs::write(&list, text)
        .map_err(|e| format!("准备提权清单失败：{e}"))?;
    let r = elevate("trash-batch", &list, None);
    let _ = std::fs::remove_file(&list);
    r
}

#[cfg(test)]
mod group_tests {
    use super::*;

    fn spec_of(key: &str) -> NewSpec {
        find(key).unwrap_or_else(|| panic!("missing builtin {key}"))
    }

    /// 分组按扩展名判定，注册表来的 Office 类型也会落进 Office 组。
    #[test]
    fn groups_follow_extension() {
        assert_eq!(group_of(&spec_of("txt")), Group::Text);
        assert_eq!(group_of(&spec_of("py")), Group::Code);
        assert_eq!(group_of(&spec_of("bat")), Group::Script);
        assert_eq!(group_of(&spec_of("html")), Group::Web);
        assert_eq!(group_of(&spec_of("csv")), Group::Data);
        assert_eq!(group_of(&spec_of("docx")), Group::Office);
        assert_eq!(group_of(&spec_of("xlsx")), Group::Office);
        assert_eq!(group_of(&spec_of("pptx")), Group::Office);
        let mut docx = spec_of("txt");
        docx.ext = ".docx".into();
        assert_eq!(group_of(&docx), Group::Office);
    }

    /// Office 模板必须是结构正确、CRC 对得上的 zip，否则打开时会提示「文件
    /// 已损坏」。这里逐个本地文件头校验：魔数、压缩方式、CRC、长度、名字。
    #[test]
    fn office_templates_are_valid_zip_packages() {
        let cases: [(Vec<u8>, &[&str]); 3] = [
            (docx_blank(), &["[Content_Types].xml", "_rels/.rels", "word/document.xml"]),
            (xlsx_blank(), &["[Content_Types].xml", "_rels/.rels", "xl/workbook.xml",
                             "xl/_rels/workbook.xml.rels", "xl/worksheets/sheet1.xml"]),
            (pptx_blank(), &["[Content_Types].xml", "_rels/.rels", "ppt/presentation.xml",
                             "ppt/slideMasters/slideMaster1.xml", "ppt/slideLayouts/slideLayout1.xml",
                             "ppt/slides/slide1.xml", "ppt/theme/theme1.xml"]),
        ];
        for (bytes, required) in cases {
            let mut off = 0usize;
            let mut names: Vec<String> = Vec::new();
            while off + 4 <= bytes.len() && &bytes[off..off + 4] == b"PK\x03\x04" {
                let u16at = |o: usize| u16::from_le_bytes([bytes[o], bytes[o + 1]]) as usize;
                let u32at = |o: usize| u32::from_le_bytes(
                    [bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]) as usize;
                let method = u16at(off + 8);
                let crc = u32at(off + 14) as u32;
                let csize = u32at(off + 18);
                let usize_ = u32at(off + 22);
                let nlen = u16at(off + 26);
                let elen = u16at(off + 28);
                assert_eq!(method, 0, "只允许 store");
                assert_eq!(csize, usize_);
                let name = String::from_utf8(bytes[off + 30..off + 30 + nlen].to_vec()).unwrap();
                let data_start = off + 30 + nlen + elen;
                let data = &bytes[data_start..data_start + csize];
                assert_eq!(crc32(data), crc, "{name} 的 CRC 不一致");
                names.push(name);
                off = data_start + csize;
            }
            // 中央目录紧跟在最后一个本地头之后
            assert_eq!(&bytes[off..off + 4], b"PK\x01\x02");
            for r in required {
                assert!(names.iter().any(|n| n == r), "缺部件 {r}");
            }
            // EOCD 里的条目数必须与实际一致
            let eocd = bytes.windows(4).rposition(|w| w == b"PK\x05\x06").unwrap();
            let count = u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]]) as usize;
            assert_eq!(count, names.len(), "EOCD 条目数不对");
        }
    }

    /// 用户把一条拖进别的分组后，分组以条目自己记的为准，扩展名只是默认值。
    #[test]
    fn entry_group_override_wins_over_extension() {
        let moved = MenuEntry {
            key: "js".into(), label: String::new(), group: Some("网页".into()),
        };
        assert_eq!(resolved_group(&moved), Some(Group::Web));
        let plain = MenuEntry { key: "js".into(), ..Default::default() };
        assert_eq!(resolved_group(&plain), Some(Group::Code));
        // 组名读不懂（旧配置/手改）时退回扩展名，不整条丢掉。
        let junk = MenuEntry { key: "js".into(), group: Some("不存在".into()), ..Default::default() };
        assert_eq!(resolved_group(&junk), Some(Group::Code));
        assert!(group_by_caption("网页") == Some(Group::Web));
    }

    /// 默认菜单里的每个 key 都必须能在目录里找到，否则菜单会静默少一项；
    /// 也不允许重复（同一项出现两次，第一次点完就没了）。
    #[test]
    fn default_menu_resolves() {
        let d = default_menu();
        assert!(!d.is_empty());
        let mut seen = std::collections::HashSet::new();
        for e in &d {
            assert!(entry_spec(e).is_some(), "missing spec {}", e.key);
            assert!(seen.insert(e.key.clone()), "duplicate {}", e.key);
        }
        // 顶部是固定容器（文件夹 / 快捷方式 / 空白文件），不进编辑列表。
        assert_eq!(containers().len(), 3);
        assert!(d.iter().all(|e| e.key != "folder" && e.key != "shortcut"
                             && e.key != "blank"));
    }

    /// 用户改的名字要覆盖菜单显示名，也就会成为新建文件的默认名主体。
    #[test]
    fn custom_label_overrides_spec() {
        let e = MenuEntry { key: "txt".into(), label: "  笔记  ".into(), ..Default::default() };
        assert_eq!(entry_spec(&e).unwrap().label, "笔记");
        // 空名字表示用内置名。
        let e = MenuEntry { key: "txt".into(), label: "   ".into(), ..Default::default() };
        assert_eq!(entry_spec(&e).unwrap().label, spec_of("txt").label);
        // 指向已不存在的类型：安静跳过。
        let gone = MenuEntry { key: "ext:.nonexistent".into(), label: String::new(), ..Default::default() };
        assert!(entry_spec(&gone).is_none());
    }

    /// 格子里的短名要么有短名，要么退回大写扩展名，不能出现空标签。
    #[test]
    fn tile_labels_are_never_empty() {
        for s in all() {
            assert!(!tile_label(s).is_empty(), "empty tile label for {}", s.key);
        }
        let mut odd = spec_of("txt");
        odd.key = "ext:.xyz".into();
        odd.ext = ".xyz".into();
        assert_eq!(tile_label(&odd), "XYZ");
    }
    /// 编辑器的增删改语义：越界不动、不重复添加、删除后下标收敛。
    #[test]
    fn editor_ops_are_bounded() {
        let mut items = vec![
            MenuEntry { key: "txt".into(), label: String::new(), ..Default::default() },
            MenuEntry { key: "md".into(), label: String::new(), ..Default::default() },
            MenuEntry { key: "py".into(), label: String::new(), ..Default::default() },
        ];
        assert!(move_entry(&mut items, 2, -1));
        assert_eq!(items.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(),
                   vec!["txt", "py", "md"]);
        // 首位上移 / 末位下移 / 越界下标都不改内容。
        assert!(!move_entry(&mut items, 0, -1));
        assert!(!move_entry(&mut items, 2, 1));
        assert!(!move_entry(&mut items, 9, -1));
        assert_eq!(items.len(), 3);
        // 重复添加被拒绝，未知 key 也被拒绝。
        assert!(!push_entry(&mut items, "txt"));
        assert!(!push_entry(&mut items, "no-such-type"));
        assert!(push_entry(&mut items, "rs"));
        assert_eq!(items.len(), 4);
        assert!(remove_entry(&mut items, 0));
        assert_eq!(items[0].key, "py");
        assert!(!remove_entry(&mut items, 99));
    }

    /// 从右侧面板拖进网格时，插入位置要夹到组边界，避免把目标组切成几段。
    #[test]
    fn insert_pos_follows_group_boundary() {
        let keys = ["txt", "md", "csv", "json", "py", "rs"];
        let items: Vec<MenuEntry> = keys.iter()
            .map(|k| MenuEntry { key: (*k).into(), label: String::new(), ..Default::default() })
            .collect();
        // 「编程」组在 ALL 里排在「文本」之后：落到 md（文本组）中间 → 贴到
        // 该组末尾（txt/md 之后，csv 之前）。
        assert_eq!(insert_pos_for_group(&items, "py", 1), 2);
        // 落到 csv（数据组）中间，编程在数据之后 → 贴到数据组末尾（json 之后）。
        assert_eq!(insert_pos_for_group(&items, "py", 2), 4);
        // 同组落点保持精确位置。
        assert_eq!(insert_pos_for_group(&items, "rs", 4), 4);
        // 空菜单 / 未知 key 不 panic。
        assert_eq!(insert_pos_for_group(&[], "py", 0), 0);
        assert_eq!(insert_pos_for_group(&items, "no-such", 3), 3);
    }

    /// 拖动落到任意行：取出再插入，中间元素顺次前移，不能丢项。
    #[test]
    fn drag_reorder_keeps_every_entry() {
        let mut items: Vec<MenuEntry> = ["a", "b", "c", "d"]
            .iter().map(|k| MenuEntry { key: (*k).into(), label: String::new(), ..Default::default() }).collect();
        assert!(move_entry_to(&mut items, 0, 2));
        assert_eq!(items.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(),
                   vec!["b", "c", "a", "d"]);
        assert!(move_entry_to(&mut items, 3, 0));
        assert_eq!(items.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(),
                   vec!["d", "b", "c", "a"]);
        // 原地 / 越界都不改内容。
        assert!(!move_entry_to(&mut items, 1, 1));
        assert!(!move_entry_to(&mut items, 0, 9));
        assert_eq!(items.len(), 4);
    }

}