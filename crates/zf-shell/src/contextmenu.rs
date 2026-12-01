//! 文件 / 文件夹 / 空白处右键菜单的「可自定义」数据层。
//!
//! 用户要求：像游戏键位一样，右键菜单里的内置项可以**排序 + 显隐**（不能新增
//! 自定义命令）。菜单本体仍是硬编码的绘制（每项有自己的条件逻辑：选中数、
//! 驱动器、压缩包、占用探测…），这里只负责回答两件事：
//!   1. 有哪些项（`Item` 注册表 + 稳定字符串 key）；
//!   2. 按用户配置应该以什么**顺序**、哪些**可见**（`plan()` 纯函数）。
//!
//! `MenuCfg` 直接持久化到 state.json（serde default，老配置零迁移）。key 用
//! 稳定字符串而不是枚举下标，将来增删项都不会让用户配置错位。

use serde::{Deserialize, Serialize};

/// 文件 / 空白右键主菜单里所有「可自定义的内置项」。顺序即默认显示顺序。
/// 快捷操作格（打开/复制/…那一整块 4×2 网格）作为一个可选隐藏的整体项。
///
/// 注意：这是**默认顺序**；用户拖动后的顺序存在 `MenuCfg.order`。
pub const ITEMS: &[(&str, &str)] = &[
    ("quick", "快捷操作格（打开/复制/删除…）"),
    ("hash_verify", "文件安全检验"),
    ("favorite", "收藏 / 取消收藏"),
    ("open_reader", "在阅读器中打开"),
    ("archive_open", "打开压缩包"),
    ("archive_extract_here", "解压到当前位置"),
    ("archive_extract_folder", "解压到同名文件夹"),
    ("compress", "压缩为…"),
    ("unlock", "解除占用"),
    ("format", "格式化…"),
    ("space_analysis", "清理内存 / 空间分析"),
    ("copy_path", "复制路径"),
    ("shell_other", "其他应用操作"),
    ("new", "新建"),
    ("view", "查看"),
    ("sort", "排序方式"),
    ("toggle_preview", "显示/隐藏预览窗格"),
    ("new_tab", "在此处新建标签页"),
];

/// 某个 key 的展示名（用于设置页）。先在主表里找，找不到再查所有菜单的
/// 注册表——收藏项 / 回收站 / 标签栏等 key 不在 `ITEMS` 里，只查主表会让
/// 这些菜单的预览行全变成空白。
pub fn label(key: &str) -> &'static str {
    if let Some((_, l)) = ITEMS.iter().find(|(k, _)| *k == key) {
        return l;
    }
    for (_, reg) in MENUS {
        if let Some((_, l)) = reg.iter().find(|(k, _)| *k == key) {
            return l;
        }
    }
    ""
}

// ---------------------------------------------------------------------------
// 其它右键菜单：每套菜单一组 (key, 展示名)。key 带菜单前缀避免冲突。
// ---------------------------------------------------------------------------
pub const TABBAR_ITEMS: &[(&str, &str)] = &[
    ("tab_new", "新建标签页"),
    ("tab_nav", "显示/隐藏导航窗格"),
    ("tab_preview", "显示/隐藏预览窗格"),
    ("tab_theme", "切换深色/浅色主题"),
    ("tab_settings", "设置"),
    ("tab_quit", "退出"),
];

pub const TABCTX_ITEMS: &[(&str, &str)] = &[
    ("tc_dup", "复制标签页"),
    ("tc_new", "新建标签页"),
    ("tc_detach", "移至新窗口"),
    ("tc_reload", "重新加载"),
    ("tc_copy_path", "复制标签页路径"),
    ("tc_split_h", "左右拆分"),
    ("tc_split_v", "上下拆分"),
    ("tc_close", "关闭标签页"),
    ("tc_close_other", "关闭其他标签页"),
    ("tc_close_right", "关闭右侧标签页"),
];

pub const COLUMN_ITEMS: &[(&str, &str)] = &[
    ("col_name", "名称列"),
    ("col_modified", "修改日期列"),
    ("col_type", "类型列"),
    ("col_size", "大小列"),
    ("col_ext", "扩展名列"),
    ("col_loc", "位置列"),
    ("col_reset", "恢复默认列"),
];

pub const NAVPANE_ITEMS: &[(&str, &str)] = &[
    ("nav_new", "在新标签页打开"),
    ("nav_fav", "收藏 / 取消收藏"),
    ("nav_unlock", "解除占用"),
];

pub const FAVITEM_ITEMS: &[(&str, &str)] = &[
    ("fav_quick", "快捷操作格"),
    ("fav_own", "收藏区操作（置顶/上移/下移/取消）"),
    ("fav_openwith", "打开方式"),
];

pub const RECYCLE_ITEMS: &[(&str, &str)] = &[
    ("rc_restore", "还原"),
    ("rc_purge", "永久删除"),
    ("rc_empty", "清空回收站"),
    ("rc_refresh", "刷新"),
    ("rc_copy_path", "复制原路径"),
];

/// 「查看」菜单（View / SubView 共用）：八种视图 + 显示隐藏项 + 预览窗格。
pub const VIEW_ITEMS: &[(&str, &str)] = &[
    ("vw_xlarge", "超大图标"),
    ("vw_large", "大图标"),
    ("vw_medium", "中等图标"),
    ("vw_small", "小图标"),
    ("vw_list", "列表"),
    ("vw_details", "详细信息"),
    ("vw_tiles", "平铺"),
    ("vw_content", "内容"),
    ("vw_hidden", "显示隐藏的项目"),
    ("vw_protected", "显示受保护的隐藏文件"),
    ("vw_preview", "预览窗格"),
];

/// 「排序方式」菜单（Sort / SubSort 共用）。
pub const SORT_ITEMS: &[(&str, &str)] = &[
    ("srt_name", "名称"),
    ("srt_modified", "修改日期"),
    ("srt_type", "类型"),
    ("srt_size", "大小"),
    ("srt_reverse", "反转排序方向"),
];

/// 命令栏「更多」下拉（MenuId::More）。
///
/// 只放**别处没有**的入口：新建窗口、文件操作面板、设置。复制路径在右键菜单
/// 里、显示隐藏项在「查看」菜单里，重复一遍只会让人以为点了不一样的东西。
pub const MORE_ITEMS: &[(&str, &str)] = &[
    ("more_newwin", "新建窗口"),
    ("more_ops", "文件操作"),
    ("more_settings", "设置"),
];

/// 每个可自定义菜单的 (设置页名, 注册表)。设置页据此逐套渲染。
pub const MENUS: &[(&str, &[(&str, &str)])] = &[
    ("文件 / 空白处右键", ITEMS),
    ("标签栏右键", TABBAR_ITEMS),
    ("标签页右键", TABCTX_ITEMS),
    ("列头右键", COLUMN_ITEMS),
    ("导航窗格右键", NAVPANE_ITEMS),
    ("收藏项右键", FAVITEM_ITEMS),
    ("回收站右键", RECYCLE_ITEMS),
    ("查看菜单", VIEW_ITEMS),
    ("排序方式菜单", SORT_ITEMS),
    ("更多下拉", MORE_ITEMS),
];

/// 取某套菜单的注册表（按设置页名）。
pub fn items_for(menu_name: &str) -> Option<&'static [(&'static str, &'static str)]> {
    MENUS.iter().find(|(n, _)| *n == menu_name).map(|(_, r)| *r)
}

/// 设置页「菜单」编辑器的内容总高（逻辑点）。
///
/// 现在一次只显示**一套**菜单（顶部标签切换），所以高度取「最高的那套」：
/// 标签行 30 + 说明 30 + 标题行 26 + 真菜单卡片（内边距 + 全部内置项 +
/// 组间分隔）+ 已隐藏区预留 + 底部余量。取上界，滚动区略高无碍。
pub fn page_height() -> f32 {
    const TABS: f32 = 30.0;
    const HINT: f32 = 30.0;
    const HEAD: f32 = 26.0;
    const PAD: f32 = 7.0;      // POPUP_MARGIN
    const ITEM: f32 = 30.0;
    const QUICK: f32 = 96.0;   // 4×2 快捷格
    const SEP: f32 = 7.0;
    const HIDDEN_HDR: f32 = 26.0;
    let mut tallest = 0.0_f32;
    for (_, reg) in MENUS {
        let rows: f32 = reg.iter().map(|(k, _)| if *k == "quick" { QUICK } else { ITEM }).sum();
        let seps = SEP * 3.0;
        let hidden = SEP + HIDDEN_HDR + ITEM * 2.0;
        let h = TABS + HINT + HEAD + PAD * 2.0 + rows + seps + hidden;
        tallest = tallest.max(h);
    }
    tallest + 40.0
}

/// 在默认顺序里的下标；未知 key 返回 None。
fn default_pos(key: &str) -> Option<usize> {
    ITEMS.iter().position(|(k, _)| *k == key)
}

/// 用户自定义：顺序（key 列表）+ 隐藏（key 列表）。两者都只存用户动过的
/// 部分，缺的用默认补齐，所以增删内置项时配置不会错位。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MenuCfg {
    /// 用户排过的顺序；只含已知 key 才生效，其余按默认顺序补在末尾。
    #[serde(default)]
    pub order: Vec<String>,
    /// 被用户隐藏的 key。
    #[serde(default)]
    pub hidden: Vec<String>,
}

impl MenuCfg {
    /// 计算最终要渲染的 key 序列（可见、去重、未知丢弃、缺失补默认）。
    /// 纯函数，便于单测；渲染层只按它逐个画。`registry` 是该菜单的默认项表。
    pub fn plan_for(&self, registry: &'static [(&'static str, &'static str)]) -> Vec<&'static str> {
        let mut out: Vec<&'static str> = Vec::with_capacity(registry.len());
        for k in &self.order {
            if let Some((known, _)) = registry.iter().find(|(kk, _)| *kk == k.as_str()) {
                if !out.contains(known) { out.push(known); }
            }
        }
        for (k, _) in registry {
            if !out.contains(k) { out.push(k); }
        }
        out.retain(|k| !self.hidden.iter().any(|h| h == k));
        out
    }

    /// 文件 / 空白右键主菜单的便捷版（默认注册表 = ITEMS）。
    pub fn plan(&self) -> Vec<&'static str> {
        self.plan_for(ITEMS)
    }

    pub fn is_hidden(&self, key: &str) -> bool {
        self.hidden.iter().any(|h| h == key)
    }

    pub fn set_hidden(&mut self, key: &str, hidden: bool) {
        self.hidden.retain(|h| h != key);
        if hidden { self.hidden.push(key.to_owned()); }
    }

    /// 把 `key` 在用户顺序里上移 / 下移一格。`delta<0` 上移，`>0` 下移。
    /// 操作的是**当前有效顺序**（缺失项先补进 order 再移动），所以第一次
    /// 动某个没排过的项也能正确落到相邻位置。
    pub fn nudge_in(&mut self, key: &str, delta: i32,
                    registry: &'static [(&'static str, &'static str)]) -> bool {
        let mut cur: Vec<String> = self.plan_for(registry).iter().map(|s| s.to_string()).collect();
        let Some(i) = cur.iter().position(|k| k == key) else { return false };
        let j = i as i32 + delta;
        if j < 0 || j as usize >= cur.len() { return false; }
        cur.swap(i, j as usize);
        for h in &self.hidden {
            if !cur.iter().any(|k| k == h) { cur.push(h.clone()); }
        }
        self.order = cur;
        true
    }

    /// 主菜单（ITEMS）的便捷版。
    pub fn nudge(&mut self, key: &str, delta: i32) -> bool {
        self.nudge_in(key, delta, ITEMS)
    }

    /// 把 `key` 移到当前有效顺序的第 `to` 位（拖拽落点用）。越界夹紧，
    /// 位置未变返回 false。隐藏项一并写进 order，保证顺序不丢。
    pub fn move_to(&mut self, key: &str, to: usize,
                   registry: &'static [(&'static str, &'static str)]) -> bool {
        let mut cur: Vec<String> = self
            .plan_for(registry)
            .iter().map(|s| s.to_string())
            .chain(self.hidden.iter().cloned())
            .collect();
        // 去重（隐藏项可能已在可见序列里出现过）。
        let mut seen = std::collections::HashSet::new();
        cur.retain(|k| seen.insert(k.clone()));
        let Some(i) = cur.iter().position(|k| k == key) else { return false };
        let to = to.min(cur.len().saturating_sub(1));
        if i == to { return false; }
        let item = cur.remove(i);
        cur.insert(to, item);
        self.order = cur;
        true
    }

    /// 恢复默认：清空自定义，回到内置项全可见 + 默认顺序。
    pub fn reset(&mut self) {
        self.order.clear();
        self.hidden.clear();
    }
}

/// 全部可自定义菜单的集合：菜单名 -> 该菜单的顺序/显隐配置。
/// 缺省的菜单 = 默认全显示。serde default，老配置零迁移。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MenuCustom {
    #[serde(default)]
    pub menus: std::collections::BTreeMap<String, MenuCfg>,
}

impl MenuCustom {
    /// 取某套菜单的配置（不存在则空配置 = 默认）。
    pub fn get(&self, menu_name: &str) -> MenuCfg {
        self.menus.get(menu_name).cloned().unwrap_or_default()
    }
    pub fn set(&mut self, menu_name: &str, cfg: MenuCfg) {
        self.menus.insert(menu_name.to_owned(), cfg);
    }
    /// 某菜单的最终渲染序列（按注册表补默认）。找不到注册表返回空。
    pub fn plan(&self, menu_name: &str) -> Vec<&'static str> {
        match items_for(menu_name) {
            Some(reg) => self.get(menu_name).plan_for(reg),
            None => Vec::new(),
        }
    }
    /// 切换某菜单某 key 的显隐，返回新配置。
    pub fn toggle(&mut self, menu_name: &str, key: &str) {
        let mut c = self.get(menu_name);
        let now = c.is_hidden(key);
        c.set_hidden(key, !now);
        self.set(menu_name, c);
    }
    pub fn nudge(&mut self, menu_name: &str, key: &str, delta: i32) {
        let Some(reg) = items_for(menu_name) else { return };
        let mut c = self.get(menu_name);
        if c.nudge_in(key, delta, reg) { self.set(menu_name, c); }
    }
    /// 把某菜单的某 key 拖到第 `to` 位。
    pub fn move_to(&mut self, menu_name: &str, key: &str, to: usize) {
        let Some(reg) = items_for(menu_name) else { return };
        let mut c = self.get(menu_name);
        if c.move_to(key, to, reg) { self.set(menu_name, c); }
    }
    pub fn reset(&mut self, menu_name: &str) {
        self.menus.remove(menu_name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_plan_is_every_item_in_registry_order() {
        let cfg = MenuCfg::default();
        let plan = cfg.plan();
        assert_eq!(plan.len(), ITEMS.len());
        let expected: Vec<&str> = ITEMS.iter().map(|(k, _)| *k).collect();
        assert_eq!(plan, expected);
    }

    #[test]
    fn hiding_removes_only_that_item() {
        let mut cfg = MenuCfg::default();
        cfg.set_hidden("quick", true);
        cfg.set_hidden("favorite", true);
        let plan = cfg.plan();
        assert!(!plan.contains(&"quick"));
        assert!(!plan.contains(&"favorite"));
        assert!(plan.contains(&"copy_path"));
        // 再次取消隐藏应回到默认顺序位置。
        cfg.set_hidden("quick", false);
        assert_eq!(cfg.plan()[0], "quick");
    }

    #[test]
    fn custom_order_is_respected_and_missing_appended() {
        let cfg = MenuCfg {
            order: vec!["new_tab".into(), "copy_path".into()],
            hidden: vec![],
        };
        let plan = cfg.plan();
        assert_eq!(&plan[..2], &["new_tab", "copy_path"]);
        // 其余内置项仍在（按默认顺序补在末尾），一个不少。
        assert_eq!(plan.len(), ITEMS.len());
        assert!(plan.contains(&"quick"));
    }

    #[test]
    fn unknown_and_duplicate_keys_are_ignored() {
        let cfg = MenuCfg {
            order: vec!["bogus".into(), "copy_path".into(), "copy_path".into()],
            hidden: vec!["nope".into()],
        };
        let plan = cfg.plan();
        assert_eq!(plan.len(), ITEMS.len(), "未知/重复不该改变条目总数");
        assert_eq!(plan[0], "copy_path");
    }

    #[test]
    fn nudge_moves_one_step_and_never_goes_out_of_range() {
        let mut cfg = MenuCfg::default();
        let first = ITEMS[0].0;
        assert!(!cfg.nudge(first, -1), "首项不能再上移");
        assert!(cfg.nudge(first, 1));
        assert_eq!(cfg.plan()[0], ITEMS[1].0);
        assert_eq!(cfg.plan()[1], first);
        let last = ITEMS[ITEMS.len() - 1].0;
        assert!(!cfg.nudge(last, 1), "末项不能再下移");
    }

    #[test]
    fn reset_restores_defaults() {
        let mut cfg = MenuCfg::default();
        cfg.set_hidden("quick", true);
        cfg.nudge("copy_path", -1);
        cfg.reset();
        assert_eq!(cfg.plan(), MenuCfg::default().plan());
    }

    #[test]
    fn move_to_places_item_at_target_index() {
        let mut cfg = MenuCfg::default();
        let first = ITEMS[0].0;
        // 首项拖到第 3 位。
        assert!(cfg.move_to(first, 3, ITEMS));
        assert_eq!(cfg.plan()[3], first);
        // 原地放下 = 无变化。
        assert!(!cfg.move_to(first, 3, ITEMS));
        // 拖到末尾。
        let first = ITEMS[0].0;
        assert!(cfg.move_to(first, ITEMS.len() - 1, ITEMS));
        assert_eq!(*cfg.plan().last().unwrap(), first);
        // 越界夹紧不 panic，且总数不变。
        assert_eq!(cfg.plan().len(), ITEMS.len());
    }

    #[test]
    fn move_to_keeps_hidden_items_in_order() {
        let mut cfg = MenuCfg::default();
        cfg.set_hidden("quick", true);
        // 隐藏项也能被拖动排序：它不进入可见 plan，但配置里仍记得新位置。
        assert!(cfg.move_to("quick", 0, ITEMS));
        assert!(!cfg.plan().contains(&"quick"), "仍处于隐藏状态");
        assert_eq!(cfg.order.first().map(|s| s.as_str()), Some("quick"));
        // 取消隐藏后应出现在用户排到的位置（最前）。
        cfg.set_hidden("quick", false);
        assert_eq!(cfg.plan()[0], "quick");
    }

    #[test]
    fn existing_state_without_menu_cfg_defaults_cleanly() {
        // 老 state.json 没有 menu_cfg 字段 → serde default → 空配置 → 全显示。
        let cfg: MenuCfg = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg.plan().len(), ITEMS.len());
    }

    #[test]
    fn multi_menu_custom_is_independent_per_menu() {
        let mut mc = MenuCustom::default();
        // 默认：每套菜单都是全集、默认顺序。
        assert_eq!(mc.plan("列头右键").len(), COLUMN_ITEMS.len());
        assert_eq!(mc.plan("回收站右键").len(), RECYCLE_ITEMS.len());
        // 只隐藏列头的一项，其它菜单不受影响。
        mc.toggle("列头右键", "col_loc");
        assert!(!mc.plan("列头右键").contains(&"col_loc"));
        assert_eq!(mc.plan("回收站右键").len(), RECYCLE_ITEMS.len());
        assert_eq!(mc.plan("文件 / 空白处右键").len(), ITEMS.len());
    }

    #[test]
    fn multi_menu_nudge_and_reset() {
        let mut mc = MenuCustom::default();
        let first = RECYCLE_ITEMS[0].0;
        mc.nudge("回收站右键", first, 1);
        assert_eq!(mc.plan("回收站右键")[0], RECYCLE_ITEMS[1].0);
        mc.reset("回收站右键");
        assert_eq!(mc.plan("回收站右键")[0], RECYCLE_ITEMS[0].0);
    }

    #[test]
    fn every_menu_registry_key_is_unique_across_menus() {
        // 同名的 key 不能出现在两套菜单里（避免配置串味）。
        let mut seen = std::collections::HashSet::new();
        for (name, reg) in MENUS {
            for (k, _) in *reg {
                assert!(seen.insert(*k), "重复 key {k} 出现在 {name}");
            }
        }
    }

    #[test]
    fn multi_menu_serializes_and_defaults() {
        let mut mc = MenuCustom::default();
        mc.toggle("标签栏右键", "tab_quit");
        let json = serde_json::to_string(&mc).unwrap();
        let back: MenuCustom = serde_json::from_str(&json).unwrap();
        assert!(!back.plan("标签栏右键").contains(&"tab_quit"));
        // 缺字段的旧配置 → 默认全显示。
        let empty: MenuCustom = serde_json::from_str("{}").unwrap();
        assert_eq!(empty.plan("文件 / 空白处右键").len(), ITEMS.len());
    }
}

#[cfg(test)]
mod label_tests {
    use super::*;

    /// 设置 › 菜单 的每套菜单、每个 key 都必须能取到非空展示名——否则预览
    /// 行会变成只有图标没有文字的空白条（收藏项 / 回收站等 key 不在主表里，
    /// 曾经就全显示成空白）。
    #[test]
    fn every_registered_key_has_a_label() {
        for (menu, reg) in MENUS {
            for (key, _) in reg.iter() {
                assert!(!label(key).is_empty(), "菜单「{menu}」的 key「{key}」缺展示名");
            }
        }
    }
}
