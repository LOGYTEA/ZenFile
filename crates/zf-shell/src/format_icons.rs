//! Per-format file icons: the Fluent Color set supplied for ZenFile.
//!
//! A SECOND, product-specific icon source (assets/filetypes/), kept separate
//! from the general shell/navigation glyphs in assets/fluent-color. Every
//! extension with a dedicated format icon resolves here first; anything this
//! set does not cover (images, plain text, links, disc images, folders) falls
//! back to the general glyph set.
//!
//! Product rules:
//!   * ALL audio extensions use ft-wav.svg - the mp3/flac/aac/midi/au
//!     variants are deliberately not shipped.
//!   * ALL archive extensions use ft-zip.svg - rar/7z/tar/arc variants are
//!     deliberately not shipped.

/// Assets shipped in `assets/filetypes/<key>.svg`.
#[cfg_attr(not(test), allow(dead_code))]
pub const KEYS: &[&str] = &[
    "ft-android", "ft-bat", "ft-bin", "ft-c", "ft-cpp", "ft-cs",
    "ft-css", "ft-dart", "ft-dl", "ft-dll", "ft-doc", "ft-font",
    "ft-go", "ft-harmony", "ft-h", "ft-hpp", "ft-html", "ft-java", "ft-js",
    "ft-json", "ft-jsx", "ft-kt", "ft-less", "ft-linux", "ft-log", "ft-lua", "ft-mac",
    "ft-net", "ft-php", "ft-props", "ft-ps1", "ft-py", "ft-react", "ft-recycle",
    "ft-reg", "ft-rs", "ft-rst", "ft-rtf", "ft-ruby",
    "ft-scss", "ft-sdb", "ft-sh", "ft-sheet", "ft-slides", "ft-sql", "ft-svg",
    "ft-swift", "ft-tex", "ft-toml", "ft-tor", "ft-ts", "ft-tsx",
    "ft-video", "ft-vue", "ft-wav", "ft-web", "ft-win",
    "ft-word", "ft-xml", "ft-yaml", "ft-zip",
];

/// The Recycle Bin virtual page has its own glyph in the same set.
pub const RECYCLE: &str = "ft-recycle";

/// Resolve an extension (lowercase, no leading dot) to an asset key.
pub fn lookup(ext: &str) -> Option<&'static str> {
    match ext {
        "doc" | "docb" | "docm" | "docx" | "dot" | "dotm" | "dotx" | "wps" | "wpt" => Some("ft-word"),
        "csv" | "et" | "ett" | "gsheet" | "numbers" | "odc" | "ods" | "tsv" | "xlc" | "xls" | "xlsb" | "xlsm" |
        "xlsx" | "xlt" | "xltm" | "xltx" | "xlw" => Some("ft-sheet"),
        "dps" | "dpt" | "gslides" | "key" | "odp" | "pot" | "potm" | "potx" | "pps" | "ppsm" | "ppsx" | "ppt" |
        "pptm" | "pptx" | "sldm" | "sldx" => Some("ft-slides"),
        "aspx" | "classifier" | "design" | "eml" | "epub" | "fluid" | "gdoc" | "ical" | "icalendar" | "ics" |
        "ifb" | "loop" | "mpp" | "mpt" | "ms-one-stub" | "msg" | "note" | "odt" | "oft" | "one" |
        "onepart" | "onepkg" | "onetoc" | "onetoc2" | "ost" | "ott" | "pages" | "pdf" | "ps" | "pst" |
        "pub" | "vcf" | "vcs" | "vdw" | "vdx" | "vsd" | "vsdm" | "vsdx" | "vss" | "vssm"
        | "vssx" | "vst" | "vstm" | "vstx" | "vsw" | "vsx" | "wbtx" | "whiteboard" | "wri" | "xsn" =>
        Some("ft-doc"),
        "c" => Some("ft-c"),
        "h" => Some("ft-h"),
        "c++" | "cc" | "cp" | "cpp" | "cxx" | "inl" | "ipp" => Some("ft-cpp"),
        "hh" | "hpp" | "hxx" => Some("ft-hpp"),
        "cs" | "csx" => Some("ft-cs"),
        "ipynb" | "nnb" | "py" | "pyi" | "pyw" | "pyx" => Some("ft-py"),
        "rs" => Some("ft-rs"),
        "class" | "jav" | "java" | "jsp" => Some("ft-java"),
        "go" => Some("ft-go"),
        "csproj" | "fs" | "fsproj" | "fsx" | "net" | "sln" | "vb" | "vbproj" | "vbs" => Some("ft-net"),
        "kt" | "kts" => Some("ft-kt"),
        "php" | "php3" | "php4" | "php5" | "phps" | "phtml" => Some("ft-php"),
        "lua" => Some("ft-lua"),
        "swift" => Some("ft-swift"),
        "htm" | "html" | "xhtml" => Some("ft-html"),
        "mht" | "mhtml" | "shtml" => Some("ft-web"),
        "css" | "styl" => Some("ft-css"),
        "less" => Some("ft-less"),
        "sass" | "scss" => Some("ft-scss"),
        "cjs" | "js" | "mjs" | "osts" => Some("ft-js"),
        "cts" | "ts" => Some("ft-ts"),
        "jsx" => Some("ft-jsx"),
        "tsx" => Some("ft-tsx"),
        "dart" => Some("ft-dart"),
        "vue" => Some("ft-vue"),
        "geojson" | "json" | "json5" | "jsonc" | "jsonl" => Some("ft-json"),
        "atom" | "plist" | "rss" | "xaml" | "xml" | "xsd" | "xsl" | "xslt" => Some("ft-xml"),
        "err" | "log" | "out" => Some("ft-log"),
        "bin" | "dat" => Some("ft-bin"),
        "bak" | "cache" | "cat" | "cer" | "dbg" | "dl_" | "dll" | "drv" | "ithmb" | "kb" | "ldt" | "lrprev" |
        "ocx" | "pdb" | "pkpass" | "ppa" | "ppam" | "rom" | "sys" | "thm" | "thmx" | "vsl" | "vxd" |
        "xla" | "xlam" | "xlb" | "xll" => Some("ft-dll"),
        "accdb" | "db" | "db3" | "mdb" | "pbids" | "pbix" | "sdb" | "sqlite" | "sqlite3" => Some("ft-sdb"),
        "application" | "appref-ms" | "appx" | "appxbundle" | "com" | "exe" | "msi" | "msix" | "msp" | "mst" |
        "msu" | "pif" | "scr" | "xap" => Some("ft-win"),
        "app" | "cdr" | "dmg" | "ipa" | "mpkg" | "pkg" | "sparseimage" | "toast" => Some("ft-mac"),
        "appimage" | "deb" | "ebuild" | "flatpak" | "flatpakref" | "pacman" | "rpm" | "snap" | "udeb" =>
        Some("ft-linux"),
        "aab" | "apk" | "apks" | "xapk" => Some("ft-android"),
        "hap" | "hsp" => Some("ft-harmony"),
        "3g2" | "3gp" | "3gp2" | "3gpp" | "asf" | "avi" | "clipchamp" | "clpx" | "dvr-ms" | "flv" | "m1v" |
        "m2ts" | "m4v" | "mkv" | "mm4p" | "mod" | "mov" | "mp2" | "mp2v" | "mp4" | "mp4v" | "mpa" |
        "mpe" | "mpeg" | "mpg" | "mpv" | "mpv2" | "mts" | "ogv" | "qt" | "swf" | "vob" | "webm" | "wlmp"
        | "wm" | "wmv" | "wmx" => Some("ft-video"),
        "aac" | "ac3" | "aif" | "aifc" | "aiff" | "alac" | "amr" | "ape" | "au" | "awb" | "caf" | "dct" | "dss"
        | "dts" | "dvf" | "flac" | "gsm" | "m4a" | "m4b" | "m4p" | "m4r" | "mid" | "midi" | "mmf" |
        "mp3" | "oga" | "ogg" | "opus" | "pcm" | "ra" | "ram" | "rm" | "wav" | "wma" | "wv" =>
        Some("ft-wav"),
        "7z" | "ace" | "arc" | "arj" | "bz2" | "cab" | "ear" | "gz" | "jar" | "lha" | "lz" | "lzh" | "lzma" |
        "rar" | "sit" | "tar" | "tbz" | "tbz2" | "tgz" | "txz" | "war" | "xz" | "z" | "zip" | "zoo" |
        "zst" | "zstd" => Some("ft-zip"),
        "bat" | "cmd" => Some("ft-bat"),
        "ps1" | "psm1" | "psd1" => Some("ft-ps1"),
        "sh" | "bash" | "zsh" | "ksh" | "fish" => Some("ft-sh"),
        "crdownload" | "download" | "part" | "partial" => Some("ft-dl"),
        "torrent" => Some("ft-tor"),
        "eot" | "fon" | "otf" | "pfb" | "ttc" | "ttf" | "woff" | "woff2" => Some("ft-font"),
        // 专项格式（2026-11-23 一批，各自独立图标）
        "rtf" => Some("ft-rtf"),
        "tex" | "latex" | "ltx" | "sty" | "cls" => Some("ft-tex"),
        "toml" => Some("ft-toml"),
        "yml" | "yaml" => Some("ft-yaml"),
        "rst" | "rest" => Some("ft-rst"),
        "rb" | "ruby" | "erb" | "rake" | "gemspec" => Some("ft-ruby"),
        "sql" => Some("ft-sql"),
        "svg" => Some("ft-svg"),
        "reg" => Some("ft-reg"),
        "properties" | "props" => Some("ft-props"),
        _ => None,
    }
}

/// 扩展名 → 「类型」列显示的名字。
///
/// 只看扩展名，不看 `FileKind` 那种粗颗粒度分类：.pptx 归到 `Document` 之后
/// 显示「文档」是错的，用户新建的是 PowerPoint 就该写 PowerPoint。表里没有
/// 的扩展名返回 `None`，由调用方退回 `FileKind` 的说法。
pub fn type_name(ext: &str) -> Option<&'static str> {
    let e = ext.trim_start_matches('.').to_ascii_lowercase();
    let s = match e.as_str() {
        // Office / 文档
        "doc" | "docx" | "docm" | "dot" | "dotx" | "dotm" => "Word 文档",
        "xls" | "xlsx" | "xlsm" | "xlsb" | "xlt" | "xltx" | "xltm" => "Excel 工作表",
        "ppt" | "pptx" | "pptm" | "pps" | "ppsx" | "pot" | "potx" => "PowerPoint 演示文稿",
        "wps" | "wpt" => "WPS 文字文档",
        "et" | "ett" => "WPS 表格",
        "dps" | "dpt" => "WPS 演示文稿",
        "pdf" => "PDF 文档",
        "odt" => "OpenDocument 文本",
        "ods" => "OpenDocument 表格",
        "odp" => "OpenDocument 演示文稿",
        "epub" => "EPUB 电子书",
        // 文本
        "txt" => "文本文档",
        "md" | "markdown" => "Markdown 文档",
        "rtf" => "RTF 文档",
        "log" => "日志文件",
        "ini" | "cfg" | "conf" | "properties" => "配置文件",
        "toml" => "TOML 文件",
        "tex" => "LaTeX 文档",
        "rst" => "reST 文档",
        // 数据
        "csv" => "CSV 文件",
        "tsv" => "TSV 文件",
        "json" => "JSON 文件",
        "xml" => "XML 文件",
        "yml" | "yaml" => "YAML 文件",
        "sql" => "SQL 脚本",
        "db" | "sqlite" => "数据库文件",
        // 网页 / 前端
        "html" | "htm" | "xhtml" => "HTML 文档",
        "css" => "CSS 样式表",
        "scss" => "SCSS 样式表",
        "less" => "Less 样式表",
        "js" => "JavaScript 文件",
        "ts" => "TypeScript 文件",
        "jsx" => "React JSX 文件",
        "tsx" => "React TSX 文件",
        "vue" => "Vue 组件",
        // 编程
        "py" => "Python 文件",
        "pyw" => "Python 文件",
        "rs" => "Rust 文件",
        "c" => "C 源文件",
        "cpp" | "cc" | "cxx" => "C++ 源文件",
        "h" => "C 头文件",
        "hpp" | "hxx" => "C++ 头文件",
        "cs" => "C# 源文件",
        "java" => "Java 文件",
        "kt" | "kts" => "Kotlin 文件",
        "go" => "Go 文件",
        "php" => "PHP 文件",
        "rb" => "Ruby 文件",
        "lua" => "Lua 文件",
        "swift" => "Swift 文件",
        "dart" => "Dart 文件",
        "asm" | "s" => "汇编源文件",
        // 脚本 / 系统
        "bat" => "Windows 批处理文件",
        "cmd" => "Windows 命令脚本",
        "ps1" => "PowerShell 脚本",
        "sh" => "Shell 脚本",
        "vbs" => "VBScript 脚本",
        "reg" => "注册表项",
        "exe" => "应用程序",
        "dll" => "应用程序扩展",
        "msi" => "Windows 安装包",
        "lnk" => "快捷方式",
        "url" => "Internet 快捷方式",
        // 压缩 / 映像
        "zip" => "压缩文件夹",
        "rar" => "RAR 压缩文件",
        "7z" => "7z 压缩文件",
        "tar" => "TAR 压缩文件",
        "gz" => "gzip 压缩文件",
        "iso" => "光盘映像文件",
        // 媒体
        "png" => "PNG 图像",
        "jpg" | "jpeg" => "JPEG 图像",
        "gif" => "GIF 图像",
        "bmp" => "BMP 图像",
        "webp" => "WebP 图像",
        "svg" => "SVG 图形",
        "ico" => "图标",
        "psd" => "Photoshop 图像",
        "mp4" => "MP4 视频",
        "mkv" => "MKV 视频",
        "avi" => "AVI 视频",
        "mov" => "QuickTime 视频",
        "mp3" => "MP3 音频",
        "wav" => "WAV 音频",
        "flac" => "FLAC 音频",
        "ttf" | "otf" | "woff" | "woff2" => "字体文件",
        _ => return None,
    };
    Some(s)
}

/// 类型列前面那个小色块的颜色：同一个大类共用一个色，扫一眼就能分堆。
pub fn badge_color(ext: &str) -> egui::Color32 {
    let e = ext.trim_start_matches('.').to_ascii_lowercase();
    let c = match e.as_str() {
        "doc" | "docx" | "docm" | "dot" | "dotx" | "dotm" | "wps" | "wpt" =>
            (0x4f, 0x8c, 0xf5),
        "xls" | "xlsx" | "xlsm" | "xlsb" | "xlt" | "xltx" | "xltm" | "et" | "ett"
        | "csv" | "tsv" | "ods" => (0x3f, 0xa8, 0x5f),
        "ppt" | "pptx" | "pptm" | "pps" | "ppsx" | "pot" | "potx" | "dps" | "dpt"
        | "odp" => (0xe0, 0x6a, 0x3a),
        "pdf" => (0xe0, 0x4f, 0x5f),
        "py" | "rs" | "c" | "h" | "cpp" | "cc" | "cxx" | "hpp" | "cs" | "java"
        | "kt" | "kts" | "go" | "php" | "rb" | "lua" | "swift" | "dart"
        | "js" | "ts" | "jsx" | "tsx" | "vue" | "asm" | "s" | "sql" => (0x9b, 0x7c, 0xd8),
        "html" | "htm" | "xhtml" | "css" | "scss" | "less" => (0x2f, 0xa9, 0xa0),
        "json" | "xml" | "yml" | "yaml" | "toml" | "ini" | "cfg" | "conf"
        | "properties" => (0xc9, 0xa2, 0x3c),
        "bat" | "cmd" | "ps1" | "sh" | "vbs" | "reg" => (0x8a, 0x8f, 0x98),
        "zip" | "rar" | "7z" | "tar" | "gz" => (0xd8, 0x9b, 0x3a),
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" | "psd" =>
            (0x4c, 0xb0, 0x7a),
        "mp4" | "mkv" | "avi" | "mov" | "mp3" | "wav" | "flac" => (0xd0, 0x5f, 0x9b),
        "txt" | "md" | "markdown" | "rtf" | "log" | "tex" | "rst" => (0x8a, 0x93, 0xa6),
        _ => (0x7a, 0x82, 0x8e),
    };
    egui::Color32::from_rgb(c.0, c.1, c.2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/filetypes")
    }

    #[test]
    fn every_shipped_key_has_an_svg() {
        let dir = asset_dir();
        for k in KEYS {
            assert!(dir.join(format!("{k}.svg")).exists(), "missing {k}");
        }
        assert!(dir.join(format!("{RECYCLE}.svg")).exists());
        let shipped: Vec<String> = std::fs::read_dir(dir).unwrap().flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".svg"))
            .map(|n| n.trim_end_matches(".svg").to_owned())
            .collect();
        assert_eq!(shipped.len(), KEYS.len(), "unexpected extra icons");
        assert!(KEYS.iter().all(|k| shipped.contains(&(*k).to_owned())));
    }

    #[test]
    fn all_audio_formats_share_the_wav_icon() {
        for e in ["mp3", "wav", "flac", "ogg", "m4a", "aac", "wma", "opus",
                  "aif", "aiff", "alac", "amr", "ape", "au", "mid", "midi",
                  "m4b", "ra", "ac3", "dts"] {
            assert_eq!(lookup(e), Some("ft-wav"), "{e}");
        }
        for gone in ["ft-mp3", "ft-flac", "ft-aac", "ft-midi", "ft-au"] {
            assert!(!KEYS.contains(&gone), "{gone} must not be shipped");
        }
    }

    #[test]
    fn all_archive_formats_share_the_zip_icon() {
        for e in ["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "zst",
                  "tgz", "tbz", "cab", "jar", "lzh", "ace", "arj"] {
            assert_eq!(lookup(e), Some("ft-zip"), "{e}");
        }
        for gone in ["ft-rar", "ft-sz", "ft-tgz", "ft-arc"] {
            assert!(!KEYS.contains(&gone), "{gone} must not be shipped");
        }
    }

    #[test]
    fn format_families_resolve_to_their_own_glyphs() {
        assert_eq!(lookup("docx"), Some("ft-word"));
        assert_eq!(lookup("xlsx"), Some("ft-sheet"));
        assert_eq!(lookup("pptx"), Some("ft-slides"));
        assert_eq!(lookup("py"), Some("ft-py"));
        assert_eq!(lookup("rs"), Some("ft-rs"));
        assert_eq!(lookup("json"), Some("ft-json"));
        assert_eq!(lookup("exe"), Some("ft-win"));
        assert_eq!(lookup("apk"), Some("ft-android"));
        assert_eq!(lookup("deb"), Some("ft-linux"));
        assert_eq!(lookup("ttf"), Some("ft-font"));
        assert_eq!(lookup("torrent"), Some("ft-tor"));
        // JSX / TSX / Dart 各有专用图标，不再共用 React 原子标志。
        assert_eq!(lookup("jsx"), Some("ft-jsx"));
        assert_eq!(lookup("tsx"), Some("ft-tsx"));
        assert_eq!(lookup("dart"), Some("ft-dart"));
        // 脚本类各有专用图标（用户给的稿）：批处理是命令行窗口，PowerShell 是
        // 斜切蓝块，Shell 是绿底 #!。
        assert_eq!(lookup("bat"), Some("ft-bat"));
        assert_eq!(lookup("cmd"), Some("ft-bat"));
        assert_eq!(lookup("ps1"), Some("ft-ps1"));
        assert_eq!(lookup("sh"), Some("ft-sh"));
        assert_eq!(lookup("bash"), Some("ft-sh"));
        // Formats absent from this set intentionally fall through.
        assert_eq!(lookup("png"), None);
        assert_eq!(lookup("lnk"), None);
    }
}
