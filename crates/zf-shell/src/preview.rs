//! Byte-budgeted preview layer (decoding delegated to zenfile_media.dll).
//!
//! Only the selected item is materialised; switching selection evicts. LRU
//! eviction is by BYTES, not item count. The heavy decoder stack is unloaded by
//! the media DLL idle timeout, so an idle explorer pays nothing for it.

use egui::{Color32, ColorImage, Context, TextureHandle, TextureOptions};
use std::collections::HashMap;
use std::path::PathBuf;

use zenfile_core::model::{Entry, FileKind};

pub const DEFAULT_BUDGET: usize = 8 * 1024 * 1024;

struct CacheItem {
    bytes: usize,
    last_used: u64,
    texture: Option<TextureHandle>,
    text: Option<String>,
    dims: Option<(u32, u32)>,
}

pub struct PreviewCache {
    pub budget: usize,
    used: usize,
    clock: u64,
    items: HashMap<PathBuf, CacheItem>,
}

impl Default for PreviewCache {
    fn default() -> Self { Self::new(DEFAULT_BUDGET) }
}

impl PreviewCache {
    pub fn new(budget: usize) -> Self {
        Self { budget, used: 0, clock: 0, items: HashMap::new() }
    }

    pub fn clear(&mut self) { self.items.clear(); self.used = 0; }

    fn evict_to_budget(&mut self, incoming: usize) {
        while self.used.saturating_add(incoming) > self.budget && !self.items.is_empty() {
            let victim = self.items.iter().min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone());
            if let Some(k) = victim {
                if let Some(it) = self.items.remove(&k) {
                    self.used = self.used.saturating_sub(it.bytes);
                }
            } else { break; }
        }
    }

    pub fn used_bytes(&self) -> usize { self.used }
    pub fn budget_bytes(&self) -> usize { self.budget }
    pub fn entries(&self) -> usize { self.items.len() }
}

pub struct PreviewData {
    pub texture: Option<TextureHandle>,
    pub text: Option<String>,
    pub dims: Option<(u32, u32)>,
    pub note: String,
}

pub fn preview_for(
    ctx: &Context,
    cache: &mut PreviewCache,
    entry: &Entry,
    max_w: u32,
    max_h: u32,
) -> PreviewData {
    let key = entry.path.clone();
    cache.clock += 1;
    let stamp = cache.clock;

    if let Some(it) = cache.items.get_mut(&key) {
        it.last_used = stamp;
        return PreviewData {
            texture: it.texture.clone(),
            text: it.text.clone(),
            dims: it.dims,
            note: String::new(),
        };
    }

    let (texture, text, dims, bytes, note) = match entry.kind {
        FileKind::Image => {
            match crate::loader::image_preview(&entry.path, max_w.clamp(16, 1024), max_h.clamp(16, 1024)) {
                Some((rgba, w, h, ow, oh)) => {
                    let pixels: Vec<Color32> = rgba.as_chunks::<4>().0.iter()
                        .map(|c| Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]))
                        .collect();
                    let b = pixels.len() * 4;
                    let image = ColorImage { size: [w as usize, h as usize], pixels };
                    let tex = ctx.load_texture(
                        format!("zenfile-thumb-{}", entry.path.to_string_lossy()),
                        image,
                        TextureOptions::LINEAR,
                    );
                    (Some(tex), None, Some((ow, oh)), b, String::new())
                }
                None => (None, None, None, 0, "此图片无法解码".into()),
            }
        }
        FileKind::Text | FileKind::Code => {
            match crate::loader::text_preview(&entry.path) {
                Some(s) => {
                    let b = s.len();
                    (None, Some(s), None, b, String::new())
                }
                None => (None, None, None, 0, "无法读取文件内容".into()),
            }
        }
        _ => (None, None, None, 0, "此文件类型不提供内容预览".into()),
    };

    cache.evict_to_budget(bytes);
    cache.used = cache.used.saturating_add(bytes);
    cache.items.insert(key, CacheItem {
        bytes, last_used: stamp, texture: texture.clone(), text: text.clone(), dims,
    });

    PreviewData { texture, text, dims, note }
}
