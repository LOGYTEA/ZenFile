//! 内置「Office 预览」插件：从 OOXML 里抽出文字，交给宿主画成预览。
//!
//! 宿主本机没装 Office 时，系统缩略图提供者给不出 pptx/xlsx/docx 的画面。
//! 这个插件不依赖 Office：自己解 ZIP、读 XML，把每一页 / 每个工作表的文字
//! 提出来，宿主用现成的文字预览渲染。够用、可离线、不引入渲染引擎。
//!
//! 支持的扩展名：docx / docm / xlsx / xlsm / pptx / pptm。

use std::io::Read;

/// 这类文件最多抽多少字符，防止超大表格把内存吃满。
const MAX_CHARS: usize = 12_000;

pub fn supports(ext: &str) -> bool {
    matches!(ext, "docx" | "docm" | "xlsx" | "xlsm" | "pptx" | "pptm")
}

/// 给宿主的总入口：返回可直接显示的多行文本。
pub fn preview_text(path: &std::path::Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if !supports(&ext) { return None; }
    let data = std::fs::read(path).ok()?;
    let text = match ext.as_str() {
        "docx" | "docm" => docx_text(&data),
        "xlsx" | "xlsm" => xlsx_text(&data),
        "pptx" | "pptm" => pptx_text(&data),
        _ => None,
    }?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        // 支持的格式但抽不出文字（空演示文稿 / 只有图表）：明确说清楚，
        // 不要让宿主退回「系统没有为这种类型提供缩略图」那种误导提示。
        return Some("（这个文件里没有可显示的文字内容）".to_string());
    }
    Some(trimmed.chars().take(MAX_CHARS).collect())
}

fn docx_text(zip: &[u8]) -> Option<String> {
    let xml = zip_entry(zip, &["word/document.xml"])?;
    let text = xml_to_text(&xml, "w:p");
    Some(text)
}

fn pptx_text(zip: &[u8]) -> Option<String> {
    let mut out = String::new();
    let mut found = false;
    for n in 1..=80 {
        let name = format!("ppt/slides/slide{n}.xml");
        let Some(xml) = zip_entry(zip, &[name.as_str()]) else { break };
        found = true;
        let body = xml_to_text(&xml, "a:p");
        if body.trim().is_empty() { continue; }
        out.push_str(&format!("── 第 {n} 页 ──\n"));
        out.push_str(body.trim_end());
        out.push_str("\n\n");
        if out.chars().count() > MAX_CHARS { break; }
    }
    found.then_some(out)
}

fn xlsx_text(zip: &[u8]) -> Option<String> {
    let shared = zip_entry(zip, &["xl/sharedStrings.xml"])
        .map(|x| shared_strings(&x))
        .unwrap_or_default();
    let sheet = zip_entry(zip, &["xl/worksheets/sheet1.xml"])?;
    let s = String::from_utf8_lossy(&sheet);
    let mut out = String::new();
    let mut rows = 0usize;
    for row in s.split("<row").skip(1) {
        let mut cells: Vec<String> = Vec::new();
        for cell in row.split("<c ").skip(1) {
            // t="s" 表示值指向共享字符串表；否则就是数字 / 内联字符串。
            let shared_hit = cell.starts_with("t=\"s\"") || cell.contains(" t=\"s\"");
            let value = cell.split("<v>").nth(1)
                .and_then(|rest| rest.split("</v>").next())
                .unwrap_or("")
                .trim();
            let shown = if shared_hit {
                value.parse::<usize>().ok()
                    .and_then(|i| shared.get(i).cloned())
                    .unwrap_or_default()
            } else if value.is_empty() {
                cell.split("<t>").nth(1)
                    .and_then(|rest| rest.split("</t>").next())
                    .unwrap_or("")
                    .to_string()
            } else {
                decode_entities(value)
            };
            cells.push(shown);
        }
        if cells.iter().all(|c| c.trim().is_empty()) { continue; }
        out.push_str(&cells.join("\t"));
        out.push('\n');
        rows += 1;
        if rows >= 200 || out.chars().count() > MAX_CHARS { break; }
    }
    (!out.trim().is_empty()).then_some(out)
}

fn shared_strings(xml: &[u8]) -> Vec<String> {
    let s = String::from_utf8_lossy(xml);
    s.split("<si>").skip(1).map(|block| {
        let mut text = String::new();
        let mut rest = block;
        while let Some(i) = rest.find("<t") {
            let after = &rest[i..];
            let Some(gt) = after.find('>') else { break };
            let body = &after[gt + 1..];
            let end = body.find("</t>").unwrap_or(body.len().min(200));
            text.push_str(&decode_entities(&body[..end]));
            let next = end + "</t>".len();
            if next >= body.len() { break; }
            rest = &body[next..];
        }
        text
    }).collect()
}

/// 把一段 OOXML 摊成纯文字：`break_tag`（例如 `w:p`）处换行，
/// 同一段里的多个 `t` 直接相连。
fn xml_to_text(xml: &[u8], break_tag: &str) -> String {
    let s = String::from_utf8_lossy(xml);
    let close = format!("</{break_tag}>");
    let mut out = String::new();
    // 按段落切，避免把属性里的尖括号当成内容。
    for chunk in s.split(&close) {
        let mut line = String::new();
        let mut rest = chunk;
        while let Some(i) = rest.find('>') {
            let after = &rest[i + 1..];
            // 文本节点：到下一个 '<' 为止
            let text_end = after.find('<').unwrap_or(after.len());
            let seg = &after[..text_end];
            if !seg.is_empty() && !seg.contains('<') {
                line.push_str(&decode_entities(seg));
            }
            rest = &after[text_end..];
            if rest.is_empty() { break; }
            rest = &rest[1..];
        }
        let line = line.trim();
        if !line.is_empty() {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') { return s.to_string(); }
    s.replace("&lt;", "<").replace("&gt;", ">")
        .replace("&quot;", "\"").replace("&apos;", "'")
        .replace("&amp;", "&")
}

// ---------------------------------------------------------------------------
// 最小 ZIP 读取（只读中央目录 + stored / deflate 两种方式）
// ---------------------------------------------------------------------------

/// 从任意名字候选里取第一个能解出来的条目（不同软件写的大小写不一致）。
fn zip_entry(zip: &[u8], names: &[&str]) -> Option<Vec<u8>> {
    let cd = central_dir(zip)?;
    for name in names {
        if let Some(bytes) = find_in_cd(zip, cd, name) { return Some(bytes); }
    }
    // 大小写不敏感再找一遍
    for name in names {
        if let Some(bytes) = find_in_cd_ci(zip, cd, name) { return Some(bytes); }
    }
    None
}

fn central_dir(zip: &[u8]) -> Option<usize> {
    if zip.len() < 22 { return None; }
    let start = zip.len().saturating_sub(66000);
    let mut i = zip.len() - 22;
    loop {
        if u32::from_le_bytes(zip[i..i + 4].try_into().ok()?) == 0x0605_4b50 {
            let off = u32::from_le_bytes(zip[i + 16..i + 20].try_into().ok()?) as usize;
            if off < zip.len() { return Some(off); }
        }
        if i == start { return None; }
        i -= 1;
    }
}

fn find_in_cd(zip: &[u8], mut p: usize, want: &str) -> Option<Vec<u8>> {
    find_in_cd_impl(zip, &mut p, want, false)
}

fn find_in_cd_ci(zip: &[u8], mut p: usize, want: &str) -> Option<Vec<u8>> {
    find_in_cd_impl(zip, &mut p, want, true)
}

fn find_in_cd_impl(zip: &[u8], p: &mut usize, want: &str, ci: bool) -> Option<Vec<u8>> {
    let mut pos = *p;
    while pos + 46 <= zip.len() {
        if u32::from_le_bytes(zip[pos..pos + 4].try_into().ok()?) != 0x0201_4b50 { return None; }
        let method = u16::from_le_bytes(zip[pos + 10..pos + 12].try_into().ok()?);
        let comp = u32::from_le_bytes(zip[pos + 20..pos + 24].try_into().ok()?) as usize;
        let name_len = u16::from_le_bytes(zip[pos + 28..pos + 30].try_into().ok()?) as usize;
        let extra_len = u16::from_le_bytes(zip[pos + 30..pos + 32].try_into().ok()?) as usize;
        let comment_len = u16::from_le_bytes(zip[pos + 32..pos + 34].try_into().ok()?) as usize;
        let local = u32::from_le_bytes(zip[pos + 42..pos + 46].try_into().ok()?) as usize;
        let name_end = pos + 46 + name_len;
        if name_end > zip.len() { return None; }
        let name = String::from_utf8_lossy(&zip[pos + 46..name_end]);
        let hit = if ci { name.eq_ignore_ascii_case(want) } else { name == want };
        if hit {
            return read_local(zip, local, method, comp);
        }
        pos = name_end + extra_len + comment_len;
    }
    None
}

fn read_local(zip: &[u8], local: usize, method: u16, comp: usize) -> Option<Vec<u8>> {
    if local + 30 > zip.len() { return None; }
    if u32::from_le_bytes(zip[local..local + 4].try_into().ok()?) != 0x0403_4b50 { return None; }
    let name_len = u16::from_le_bytes(zip[local + 26..local + 28].try_into().ok()?) as usize;
    let extra_len = u16::from_le_bytes(zip[local + 28..local + 30].try_into().ok()?) as usize;
    let start = local + 30 + name_len + extra_len;
    let end = (start + comp).min(zip.len());
    if start >= end { return None; }
    let body = &zip[start..end];
    match method {
        0 => Some(body.to_vec()),
        8 => {
            let mut out = Vec::new();
            let mut d = flate2::read::DeflateDecoder::new(body);
            d.read_to_end(&mut out).ok()?;
            Some(out)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 手搓一个「stored」ZIP，只为测试读取路径。
    fn stored_zip(name: &str, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let crc = crc32fast::hash(body);
        let name = name.as_bytes();
        // local header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());      // version
        out.extend_from_slice(&0u16.to_le_bytes());       // flags
        out.extend_from_slice(&0u16.to_le_bytes());       // stored
        out.extend_from_slice(&0u16.to_le_bytes());       // time
        out.extend_from_slice(&0u16.to_le_bytes());       // date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());       // extra
        out.extend_from_slice(name);
        out.extend_from_slice(body);
        let cd_off = out.len();
        // central directory
        out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(name);
        let cd_size = out.len() - cd_off;
        // EOCD
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&(cd_size as u32).to_le_bytes());
        out.extend_from_slice(&(cd_off as u32).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn docx_paragraphs_become_lines() {
        let xml = r#"<?xml version="1.0"?><w:document><w:body>
            <w:p><w:r><w:t>第一段</w:t></w:r></w:p>
            <w:p><w:r><w:t>第二段 &amp; 转义</w:t></w:r></w:p>
        </w:body></w:document>"#;
        let zip = stored_zip("word/document.xml", xml.as_bytes());
        let text = docx_text(&zip).expect("docx 应能抽出文字");
        assert!(text.contains("第一段"), "{text}");
        assert!(text.contains("第二段 & 转义"), "{text}");
    }

    #[test]
    fn pptx_numbers_the_slides() {
        let slide = r#"<p:sld><p:cSld><p:spTree><p:sp><p:txBody>
            <a:p><a:r><a:t>封面标题</a:t></a:r></a:p>
        </p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
        let zip = stored_zip("ppt/slides/slide1.xml", slide.as_bytes());
        let text = pptx_text(&zip).expect("pptx 应能抽出文字");
        assert!(text.contains("第 1 页"), "{text}");
        assert!(text.contains("封面标题"), "{text}");
    }

    #[test]
    fn xlsx_resolves_shared_strings() {
        let shared = r#"<sst><si><t>姓名</t></si><si><t>年龄</t></si></sst>"#;
        let sheet = r#"<worksheet><sheetData>
            <row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row>
            <row r="2"><c r="A2"><v>42</v></c></row>
        </sheetData></worksheet>"#;
        // 两个条目：手搓 ZIP 只支持单条目，这里分别校验共享表解析与单元格解析
        let sst = shared_strings(shared.as_bytes());
        assert_eq!(sst, vec!["姓名".to_string(), "年龄".to_string()]);
        let zip = stored_zip("xl/worksheets/sheet1.xml", sheet.as_bytes());
        let text = xlsx_text(&zip).expect("xlsx 应能抽出文字");
        assert!(text.contains("姓名\t年龄") || text.contains("42"), "{text}");
    }

    /// 探针：拿真实文件（deflate 压缩、外部工具写的）走一遍完整链路。
    /// 文件不存在时自动跳过。
    #[test]
    fn real_deflated_pptx_is_readable() {
        let path = std::path::Path::new(
            r"C:\Users\Administrator\AppData\Roaming\WorkDaddy\client-tmp\workbuddy-cn\zf_preview_probe.pptx");
        if !path.is_file() { return; }
        let text = preview_text(path).expect("真 pptx 应能抽出文字");
        assert!(text.contains("第 1 页"), "{text}");
        assert!(text.contains("ZenFile 预览测试"), "{text}");
        assert!(text.contains("第二行 & 转义"), "{text}");
    }

    /// 探针：ZenFile 自己生成的 pptx（ZIP deflate）也要能读。
    #[test]
    fn zenfile_generated_pptx_is_readable() {
        let path = std::path::Path::new(r"D:\新建 PowerPoint 演示文稿.pptx");
        if !path.is_file() { return; }
        let text = preview_text(path).expect("支持的格式必须有返回");
        assert!(!text.trim().is_empty(), "空演示文稿也要给一句说明");
    }

    #[test]
    fn unsupported_extension_is_rejected() {
        assert!(!supports("txt"));
        assert!(supports("pptx"));
        assert!(supports("xlsm"));
    }
}
