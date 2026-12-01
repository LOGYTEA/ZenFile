//! Extension -> icon classification for ZenFile.
//!
//! `MAP` is a locally maintained, alphabetically sorted list of file
//! extensions. `SHORT` names the categories those extensions fall into, and
//! `KEYS` maps each category to a glyph in `assets/fluent-color/`.
//!
//! This is the FALLBACK taxonomy: `format_icons.rs` resolves every extension
//! that has a dedicated per-format glyph first. Anything left over lands here
//! and resolves to a general Fluent UI colour glyph (MIT, Microsoft
//! Corporation) from `assets/fluent-color/`. See the SOURCES.txt files in
//! both asset directories for provenance.

use crate::coloricons::ColorIcon;

/// Category names; the index is stored in `ColorIcon::FileType`.
pub const SHORT: &[&str] = &[
    "accdb", "archive", "audio", "calendar", "classifier", "clipchamp",
    "code", "contact", "csv", "designer", "desktopfolder", "docset",
    "documentsfolder", "docx", "dotx", "email", "exe", "favoritesfolder",
    "folder", "font", "form", "genericfile", "html", "ipynb",
    "link", "linkedfolder", "listitem", "loop", "loopworkspace", "model",
    "mpp", "mpt", "multiple", "officescript", "one", "onetoc",
    "pbiapp", "pdf", "photo", "photo360", "picturesfolder", "playlist",
    "potx", "powerbi", "ppsx", "pptx", "presentation", "pub",
    "rtf", "sharedfolder", "splist", "spo", "sponews", "spreadsheet",
    "sway", "sysfile", "txt", "vaultclosed", "vaultopen", "vector",
    "video", "video360", "vsdx", "vssx", "vstx", "whiteboard",
    "xlsx", "xltx", "xml", "xsn", "zip",
];

/// On-disk asset keys: `assets/fluent-color/<key>.svg`, one per `SHORT`
/// category. Every value is a name from the SINGLE general Fluent UI colour
/// set. A regression test below forbids any product-specific key from
/// creeping back in.
pub const KEYS: &[&str] = &[
    "database", "archive", "audio", "calendar", "document", "video",
    "code", "mail", "table", "app", "folder", "document",
    "document", "document", "document", "mail", "app", "folder",
    "folder", "font", "document", "document", "code", "code",
    "link", "folder", "document", "video", "video", "app",
    "document", "document", "archive", "code", "document", "document",
    "app", "pdf", "image", "image", "image", "audio",
    "document", "app", "document", "document", "document", "document",
    "document", "folder", "document", "cloud", "document", "table",
    "document", "app", "text", "shield", "shield", "image",
    "video", "video", "document", "document", "document", "document",
    "table", "table", "code", "document", "archive",
];

pub const GENERIC: u16 = 21;

/// Sorted extension -> library icon index. 546 entries.
const MAP: &[(&str, u16)] = &[
    ("3ds", 29), ("3g2", 60), ("3gp", 60), ("3gp2", 60),
    ("3gpp", 60), ("3mf", 29), ("7z", 1), ("aab", 16),
    ("aac", 2), ("abap", 6), ("accdb", 0), ("ace", 1),
    ("ada", 6), ("adp", 6), ("ahk", 6), ("ai", 59),
    ("aif", 2), ("aiff", 2), ("ait", 59), ("alac", 2),
    ("amr", 2), ("ape", 2), ("apk", 16), ("apks", 16),
    ("app", 1), ("appimage", 70), ("application", 16), ("appref-ms", 16),
    ("appx", 16), ("appxbundle", 16), ("arc", 1), ("arj", 1),
    ("arw", 38), ("as", 6), ("as3", 6), ("asc", 6),
    ("ascx", 6), ("asf", 60), ("asm", 6), ("asp", 6),
    ("aspx", 51), ("au", 2), ("avi", 60), ("awb", 2),
    ("awk", 6), ("bak", 55), ("bash", 6), ("bash_login", 6),
    ("bash_logout", 6), ("bash_profile", 6), ("bashrc", 6), ("bat", 6),
    ("bib", 6), ("bin", 55), ("blend", 29), ("bmp", 38),
    ("bsh", 6), ("build", 6), ("builder", 6), ("bz2", 1),
    ("c", 6), ("c++", 6), ("cab", 55), ("cache", 55),
    ("capfile", 6), ("cat", 55), ("cbl", 6), ("cc", 6),
    ("cdr", 1), ("cer", 55), ("cfc", 6), ("cfm", 6),
    ("cfml", 6), ("cl", 6), ("class", 55), ("classifier", 4),
    ("clipchamp", 5), ("clj", 6), ("clpx", 5), ("cls", 6),
    ("cmake", 6), ("cmd", 6), ("coffee", 6), ("config", 6),
    ("cool", 29), ("cpp", 6), ("cpt", 6), ("cpy", 6),
    ("cr2", 38), ("crw", 38), ("cs", 6), ("cshtml", 6),
    ("cson", 6), ("csproj", 6), ("css", 6), ("csv", 8),
    ("ctp", 6), ("cvs", 59), ("cxx", 6), ("d", 6),
    ("dae", 29), ("dat", 55), ("db", 55), ("dbg", 55),
    ("dcm", 38), ("dcm30", 38), ("dcr", 38), ("dct", 2),
    ("ddl", 6), ("dds", 38), ("deb", 70), ("design", 9),
    ("df", 29), ("dgn", 59), ("di", 6), ("dib", 38),
    ("dic", 38), ("dicm", 38), ("dif", 56), ("diff", 56),
    ("disco", 6), ("dl_", 55), ("dll", 55), ("dmg", 1),
    ("dml", 6), ("dng", 38), ("doc", 13), ("docb", 13),
    ("docm", 13), ("docx", 13), ("dot", 14), ("dotm", 14),
    ("dotx", 14), ("dps", 45), ("dpt", 45), ("dss", 2),
    ("dtd", 6), ("dtml", 6), ("dvf", 2), ("dvr-ms", 60),
    ("dwfx", 29), ("dwg", 29), ("dxf", 29), ("ebuild", 70),
    ("el", 6), ("emakefile", 6), ("emf", 59), ("eml", 15),
    ("eps", 59), ("epub", 48), ("erb", 6), ("erf", 38),
    ("erl", 6), ("et", 66), ("ett", 66), ("exe", 16),
    ("f", 6), ("f90", 6), ("f95", 6), ("fbx", 29),
    ("fig", 59), ("flac", 2), ("flatpak", 70), ("flatpakref", 70),
    ("fluid", 27), ("flv", 60), ("fs", 6), ("fsi", 6),
    ("fsscript", 6), ("fsx", 6), ("gdoc", 48), ("gdraw", 59),
    ("gemfile", 6), ("gemspec", 6), ("gif", 38), ("gitconfig", 6),
    ("glb", 29), ("gltf", 29), ("go", 6), ("groovy", 6),
    ("gsheet", 53), ("gslides", 46), ("gsm", 2), ("gvy", 6),
    ("gz", 1), ("h", 6), ("h++", 6), ("haml", 6),
    ("handlebars", 6), ("hbs", 6), ("hcp", 6), ("heic", 38),
    ("heif", 38), ("hh", 6), ("holo", 29), ("hpp", 6),
    ("hrl", 6), ("hs", 6), ("htc", 6), ("htm", 22),
    ("html", 22), ("hxx", 6), ("ical", 3), ("icalendar", 3),
    ("ico", 38), ("ics", 3), ("idl", 6), ("ifb", 3),
    ("iim", 6), ("inc", 6), ("ind", 59), ("indb", 59),
    ("indd", 59), ("indl", 59), ("indt", 59), ("inf", 6),
    ("ini", 6), ("inl", 6), ("ipa", 1), ("ipp", 6),
    ("ipynb", 23), ("irbrc", 6), ("iso", 1), ("ithmb", 55),
    ("jade", 6), ("jar", 55), ("jav", 6), ("java", 6),
    ("jfi", 38), ("jfif", 38), ("jif", 38), ("jpe", 38),
    ("jpeg", 38), ("jpg", 38), ("js", 6), ("json", 6),
    ("jsp", 6), ("jsproj", 6), ("jsx", 6), ("jxr", 38),
    ("kb", 55), ("kdc", 38), ("key", 46), ("l", 6),
    ("layer", 29), ("layout", 29), ("ldt", 55), ("less", 6),
    ("lhs", 6), ("link", 24), ("lisp", 6), ("lnk", 24),
    ("log", 6), ("loop", 27), ("lrprev", 55), ("lst", 6),
    ("ltx", 6), ("lua", 6), ("lzh", 1), ("m", 6),
    ("m1v", 60), ("m4a", 2), ("m4p", 2), ("m4v", 60),
    ("mak", 6), ("make", 6), ("manifest", 6), ("master", 6),
    ("max", 29), ("mdb", 0), ("mht", 22), ("mhtml", 22),
    ("mid", 2), ("mkv", 60), ("ml", 6), ("mli", 6),
    ("mll", 6), ("mly", 6), ("mm", 6), ("mm4p", 60),
    ("mmf", 2), ("mod", 60), ("mov", 60), ("mp2", 60),
    ("mp2v", 60), ("mp3", 2), ("mp4", 60), ("mp4v", 60),
    ("mpa", 60), ("mpe", 60), ("mpeg", 60), ("mpg", 60),
    ("mpkg", 1), ("mpp", 30), ("mpt", 31), ("mpv", 60),
    ("mpv2", 60), ("mrw", 38), ("ms-one-stub", 35), ("msg", 15),
    ("msi", 16), ("msix", 16), ("msp", 16), ("mst", 16),
    ("msu", 16), ("mtl", 29), ("mts", 60), ("mud", 6),
    ("nef", 38), ("nfo", 6), ("nnb", 23), ("note", 27),
    ("numbers", 53), ("obj", 29), ("odc", 53), ("odp", 46),
    ("ods", 53), ("odt", 48), ("off", 29), ("oft", 15),
    ("oga", 2), ("ogg", 60), ("one", 34), ("onepart", 34),
    ("onepkg", 35), ("onetoc", 35), ("onetoc2", 35), ("opml", 6),
    ("orf", 38), ("osascript", 6), ("ost", 15), ("osts", 33),
    ("otf", 19), ("ott", 48), ("out", 56), ("oxps", 59),
    ("p", 6), ("pacman", 70), ("pages", 48), ("pas", 6),
    ("patch", 6), ("pbids", 43), ("pbix", 43), ("pct", 38),
    ("pd", 59), ("pdb", 55), ("pdf", 37), ("php", 6),
    ("php2", 6), ("php3", 6), ("php4", 6), ("php5", 6),
    ("phtml", 6), ("pict", 38), ("pkg", 1), ("pkpass", 55),
    ("pl", 6), ("plist", 56), ("ply", 29), ("pm", 6),
    ("png", 38), ("pns", 38), ("pod", 6), ("pot", 42),
    ("potm", 42), ("potx", 42), ("pp", 6), ("ppa", 55),
    ("ppam", 55), ("pps", 44), ("ppsm", 44), ("ppsx", 44),
    ("ppt", 45), ("pptm", 45), ("pptx", 45), ("profile", 6),
    ("properties", 56), ("ps", 59), ("ps1", 6), ("ps1xml", 6),
    ("psb", 38), ("psd", 38), ("psd1", 6), ("psm1", 6),
    ("pss", 6), ("pst", 15), ("pt", 6), ("pub", 47),
    ("py", 6), ("pyw", 6), ("qt", 60), ("r", 6),
    ("ra", 2), ("rake", 6), ("rar", 1), ("raw", 38),
    ("rb", 6), ("rbx", 6), ("rc", 6), ("rdf", 6),
    ("re", 6), ("readme", 56), ("reg", 6), ("rest", 6),
    ("resw", 6), ("resx", 6), ("rhtml", 6), ("rjs", 6),
    ("rm", 2), ("rom", 55), ("rpm", 70), ("rprofile", 6),
    ("rpy", 6), ("rss", 6), ("rst", 6), ("rtf", 48),
    ("ruby", 6), ("rxml", 6), ("s", 6), ("sass", 6),
    ("scala", 6), ("scm", 6), ("sconscript", 6), ("sconstruct", 6),
    ("script", 6), ("scss", 6), ("sgml", 6), ("sh", 6),
    ("shtml", 6), ("sit", 1), ("sketch", 59), ("skp", 29),
    ("sldm", 45), ("sldx", 45), ("sml", 6), ("snap", 70),
    ("sparseimage", 1), ("sql", 6), ("stl", 29), ("stp", 29),
    ("sty", 6), ("svg", 59), ("svgz", 59), ("svn-base", 6),
    ("swf", 60), ("swift", 6), ("t", 29), ("tar", 1),
    ("tcl", 6), ("tex", 6), ("text", 56), ("textile", 6),
    ("tga", 38), ("tgz", 1), ("thl", 29), ("thm", 55),
    ("thmx", 55), ("tif", 38), ("tiff", 38), ("tld", 6),
    ("tli", 6), ("tmpl", 6), ("toast", 1), ("tpl", 6),
    ("ts", 60), ("tsv", 53), ("ttf", 19), ("txt", 56),
    ("udeb", 70), ("url", 24), ("vb", 6), ("vcf", 7),
    ("vcs", 3), ("vdw", 62), ("vdx", 62), ("vi", 6),
    ("vim", 6), ("vmg", 6), ("vob", 60), ("vsd", 62),
    ("vsdm", 62), ("vsdx", 62), ("vsl", 55), ("vss", 63),
    ("vssm", 63), ("vssx", 63), ("vst", 64), ("vstm", 64),
    ("vstx", 64), ("vsw", 62), ("vsx", 64), ("wav", 2),
    ("wbtx", 65), ("wdp", 38), ("webloc", 24), ("webm", 60),
    ("webpart", 6), ("website", 24), ("whiteboard", 65), ("wlmp", 60),
    ("wm", 60), ("wma", 2), ("wmf", 59), ("wmv", 60),
    ("wmx", 60), ("woff", 19), ("wps", 13), ("wpt", 13),
    ("wri", 48), ("wsdl", 6), ("wsp", 6), ("wv", 2),
    ("x", 29), ("xaml", 68), ("xap", 16), ("xapk", 16),
    ("xd", 59), ("xhtml", 6), ("xla", 55), ("xlam", 55),
    ("xlb", 55), ("xlc", 66), ("xll", 55), ("xls", 66),
    ("xlsb", 66), ("xlsm", 66), ("xlsx", 66), ("xlt", 67),
    ("xltm", 67), ("xltx", 67), ("xlw", 66), ("xml", 68),
    ("xoml", 6), ("xps", 59), ("xsd", 6), ("xsl", 68),
    ("xslt", 6), ("xsn", 69), ("xz", 1), ("yaml", 6),
    ("yaws", 6), ("yml", 6), ("z", 1), ("zip", 70),
    ("zsh", 6), ("zst", 1),
];

pub fn index(short: &str) -> u16 {
    SHORT.binary_search(&short).map(|i| i as u16).unwrap_or(GENERIC)
}

pub fn lookup(ext: &str) -> Option<ColorIcon> {
    MAP.binary_search_by_key(&ext, |&(e, _)| e)
        .ok().map(|i| ColorIcon::FileType(MAP[i].1))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn map_is_sorted_and_all_keys_exist() {
        assert!(MAP.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(SHORT.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(KEYS.len(), SHORT.len());
        for (_, i) in MAP { assert!((*i as usize) < SHORT.len()); }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fluent-color");
        for k in KEYS { assert!(root.join(format!("{k}.svg")).exists(), "missing {k}"); }
    }
    #[test]
    fn installer_and_office_types_are_distinct() {
        let g = |e: &str| lookup(e).unwrap();
        assert_eq!(g("docx"), g("doc")); assert_ne!(g("docx"), g("xlsx"));
        assert_ne!(g("xlsx"), g("pptx")); assert_ne!(g("pptx"), g("pdf"));
        assert_eq!(g("msi"), g("exe")); assert_ne!(g("dmg"), g("exe"));
        assert_ne!(g("deb"), g("dmg")); assert_eq!(g("rpm"), g("deb"));
        assert_eq!(g("apk"), g("exe"));
        assert_eq!(g("dll"), g("cab"));
        assert_eq!(g("dll"), g("dl_"));
        assert_ne!(g("dll"), g("exe"));
        // Every category resolves into the single general colour set.
        assert!(KEYS.iter().all(|k| {
            let f = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/fluent-color").join(format!("{k}.svg"));
            f.exists()
        }), "a category points at a non-existent glyph");
        assert_eq!(KEYS[index("sysfile") as usize], "app");
        assert_eq!(KEYS[index("docx") as usize], "document");
        assert_eq!(KEYS[index("xlsx") as usize], "table");
        assert_eq!(KEYS[index("zip") as usize], "archive");
    }
}