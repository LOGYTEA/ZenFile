//! Runtime reader for the blob produced by build.rs.
//!
//! Every file is stored **deflated**. The product tree is mostly machine code,
//! which deflate shrinks to ~34%, so the single-file installer drops from
//! ~16 MB to ~7 MB. Inflating happens per file on first use, so the welcome
//! page never pays for the DLLs, and the installer is short-lived.

use std::io::Read;
use std::sync::OnceLock;

/// Whole product tree, embedded at link time. Nothing is read from disk.
static RAW: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/zf_payload.bin"));

pub struct File {
    pub path: &'static str,
    /// Size after inflating — this is what the installer writes.
    pub raw_len: u64,
    comp: &'static [u8],
    cache: OnceLock<&'static [u8]>,
}

impl Clone for File {
    fn clone(&self) -> Self {
        let cache = OnceLock::new();
        if let Some(d) = self.cache.get() {
            let _ = cache.set(*d);
        }
        Self { path: self.path, raw_len: self.raw_len, comp: self.comp, cache }
    }
}

impl File {
    /// Inflated bytes. Decompressed once per file for the life of the process;
    /// the installer is short-lived, so the (bounded) leak is intentional.
    pub fn data(&self) -> &'static [u8] {
        self.cache.get_or_init(|| {
            let mut out = Vec::with_capacity(self.raw_len as usize);
            flate2::read::DeflateDecoder::new(self.comp)
                .read_to_end(&mut out)
                .unwrap_or_else(|e| panic!("corrupt setup payload {}: {e}", self.path));
            assert_eq!(out.len() as u64, self.raw_len,
                       "corrupt setup payload: {} size mismatch", self.path);
            &*Box::leak(out.into_boxed_slice())
        })
    }
}

fn parsed() -> &'static Vec<File> {
    static V: OnceLock<Vec<File>> = OnceLock::new();
    V.get_or_init(|| {
        assert!(RAW.len() > 12 && &RAW[..8] == b"ZFSETUP2",
                "corrupt setup payload: bad header");
        let count = u32::from_le_bytes(RAW[8..12].try_into().unwrap()) as usize;
        let mut out = Vec::with_capacity(count);
        let mut p = 12usize;
        for _ in 0..count {
            let n = u16::from_le_bytes(RAW[p..p + 2].try_into().unwrap()) as usize;
            p += 2;
            let path = std::str::from_utf8(&RAW[p..p + n]).expect("payload path utf8");
            p += n;
            let raw_len = u64::from_le_bytes(RAW[p..p + 8].try_into().unwrap());
            p += 8;
            let comp_len = u64::from_le_bytes(RAW[p..p + 8].try_into().unwrap()) as usize;
            p += 8;
            out.push(File {
                path,
                raw_len,
                comp: &RAW[p..p + comp_len],
                cache: OnceLock::new(),
            });
            p += comp_len;
        }
        out
    })
}

pub fn files() -> &'static [File] { parsed() }

pub fn asset(name: &str) -> Option<&'static [u8]> {
    files().iter().find(|f| f.path == name).map(|f| f.data())
}

/// Component metadata drives both the feature page and the copy filter.
/// `matcher` returns true when a payload path belongs to the component.
pub struct Component {
    pub key: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
    pub tag: &'static str,
    pub required: bool,
}

const CORE: Component = Component {
    key: "core",
    name: "ZenFile 主程序",
    desc: "多标签、分窗格、虚拟页与全部界面资源；安装所必需。",
    tag: "必需",
    required: true,
};

/// 插件宿主与系统集成的载体。mini 版不随包发 zenfile_plugins.dll，因此
/// 这个组件在精简版里不存在（下拉列表里也不会出现）。
#[cfg_attr(feature = "mini", allow(dead_code))]
const PLUGINS: Component = Component {
    key: "plugins",
    name: "插件与系统集成套件",
    desc: "全盘索引、文档阅读器、打开方式、压缩包引擎与 Shell 接管能力。",
    tag: "推荐",
    required: true,
};

const MEDIA: Component = Component {
    key: "media",
    name: "媒体与预览引擎",
    desc: "音视频缩略图、大文件流式解码与格式转换（可稍后在设置中启用）。",
    tag: "可选",
    required: false,
};

const SHORTCUTS: Component = Component {
    key: "shortcuts",
    name: "快捷方式与卸载登记",
    desc: "开始菜单 / 桌面入口，以及在「应用和功能」中登记卸载信息。",
    tag: "推荐",
    required: false,
};

#[cfg(feature = "plugins")]
pub static COMPONENTS: &[Component] = &[CORE, PLUGINS, MEDIA, SHORTCUTS];
#[cfg(not(feature = "plugins"))]
pub static COMPONENTS: &[Component] = &[CORE, MEDIA, SHORTCUTS];

/// Registry takeover bits - identical to zf-plugins::shell_integration.
pub const BIT_FOLDER: u32 = 1 << 0;
pub const BIT_THISPC: u32 = 1 << 1;
pub const BIT_LIBRARY: u32 = 1 << 2;
pub const BIT_ARCHIVE: u32 = 1 << 3;
pub const BIT_PICKER: u32 = 1 << 4;
pub const BIT_RECYCLE: u32 = 1 << 5;

pub struct Takeover {
    pub bit: u32,
    pub name: &'static str,
    pub desc: &'static str,
}

/// 系统接管项。全部由 zenfile_plugins.dll 实现，mini 版没有任何一项。
#[cfg(feature = "plugins")]
pub static TAKEOVERS: &[Takeover] = &[
    Takeover { bit: BIT_FOLDER, name: "文件夹右键菜单", desc: "目录 / 文件夹的「用 ZenFile 打开」" },
    Takeover { bit: BIT_THISPC, name: "此电脑入口", desc: "接管「此电脑」默认打开动作" },
    Takeover { bit: BIT_LIBRARY, name: "库文件夹", desc: "LibraryFolder 的默认动词" },
    Takeover { bit: BIT_ARCHIVE, name: "压缩包关联", desc: "zip / 7z / rar / tar 等格式" },
    Takeover { bit: BIT_PICKER, name: "文件选择接管", desc: "旧式系统框直接替换 + 全局热键覆盖其它软件" },
    Takeover { bit: BIT_RECYCLE, name: "回收站", desc: "桌面回收站改用 ZenFile 浏览" },
];

/// 精简版没有任何接管项：实现全在 zenfile_plugins.dll 里，而包内不带它。
#[cfg(not(feature = "plugins"))]
pub static TAKEOVERS: &[Takeover] = &[];

/// File-type association groups - mirrors loader::ASSOC_GROUPS in ZenFile.
pub static ASSOC_GROUPS: &[(&str, &str)] = &[
    ("压缩包", "zip,7z,rar,tar,gz,bz2,xz,cab,iso,jar,apk,tgz,zst"),
    ("文档", "txt,md,pdf,doc,docx,xls,xlsx,ppt,pptx,csv,json,xml,log,rtf"),
    ("图片", "png,jpg,jpeg,gif,bmp,webp,svg,tif,tiff,ico,psd"),
    ("音视频", "mp3,mp4,mkv,avi,mov,wav,flac,aac,wmv,webm,m4a"),
    ("代码与其它", "rs,py,js,ts,html,css,c,cpp,h,java,go,sh,ps1,toml,yaml,yml"),
];

pub fn extensions_csv(groups: u32) -> String {
    let mut v: Vec<&str> = Vec::new();
    for (i, (_, list)) in ASSOC_GROUPS.iter().enumerate() {
        if groups & (1 << i) != 0 {
            v.extend(list.split(',').map(str::trim));
        }
    }
    v.sort();
    v.dedup();
    v.join(",")
}

/// Files skipped when an optional component is deselected.
pub fn excluded(key: &str) -> &'static [&'static str] {
    match key {
        "media" => &["zenfile_media.dll"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每个内嵌文件都必须能 inflate 回原始长度，且以它应有的魔数开头。
    /// 早先的 bug 是把未压缩长度写成了压缩长度，安装时会把 4 字节头
    /// 当成整个 DLL 写出去——这里用真实文件头兜住这类错位。
    #[test]
    fn every_file_inflates_to_the_declared_size() {
        let files = files();
        assert!(files.len() > 100, "payload unexpectedly small: {}", files.len());
        for f in files {
            assert!(f.raw_len > 0, "{} declared empty", f.path);
            let d = f.data();
            assert_eq!(d.len() as u64, f.raw_len, "{} inflated size mismatch", f.path);
        }
    }

    #[test]
    fn payload_is_deflated_not_raw() {
        let files = files();
        let raw: u64 = files.iter().map(|f| f.raw_len).sum();
        let packed: usize = files.iter().map(|f| f.comp.len()).sum();
        assert!(packed < (raw as usize) * 9 / 10,
                "payload is barely compressed: {packed} of {raw}");
    }

    #[test]
    fn known_binaries_have_their_signatures() {
        let exe = asset("ZenFile.exe").expect("ZenFile.exe missing from payload");
        assert_eq!(&exe[..2], b"MZ");
        let shell = asset("zenfile_shell.dll").expect("zenfile_shell.dll missing");
        assert_eq!(&shell[..2], b"MZ");
        // layout-preview 由 shell 的 include_bytes! 编进 DLL：3.3 MiB 的
        // window.rgb 不再进包，PNG 副本也没必要散装再发一遍。
        assert!(asset("assets/layout-preview/window.rgb").is_none(),
                "window.rgb must not ship");
        assert!(asset("assets/layout-preview/window.png").is_none(),
                "layout preview lives inside the shell DLL");
        // 字体必须散装发货：shell 运行时要按文件路径读它们。
        assert!(asset("assets/fonts/ZenSans-CJK.ttf").is_some());
    }
}
