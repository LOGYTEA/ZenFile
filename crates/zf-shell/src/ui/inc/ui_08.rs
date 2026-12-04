const CLOUD_ENTRY_SECONDS: f32 = anim::FAST;
const CLOUD_CARD_STAGGER_SECONDS: f32 = 0.01;
const CLOUD_CARD_MAX_STAGGER: f32 = 0.09;
const CLOUD_CARD_RISE_PX: f32 = 10.0;
const CLOUD_LOGOUT_ANIM_SECONDS: f32 = anim::FAST;
const CLOUD_LOGOUT_RISE_PX: f32 = 8.0;

fn cloud_card_enter_delay(index: usize) -> f32 {
    (index as f32 * CLOUD_CARD_STAGGER_SECONDS).min(CLOUD_CARD_MAX_STAGGER)
}

fn cloud_settings_button(
    d: &mut Draw,
    ui: &mut Ui,
    p: &Painter,
    rect: Rect,
    label: &str,
    primary: bool,
    enabled: bool,
    id: Id,
) -> bool {
    let t = d.theme;
    let response = ui.interact(rect, id, Sense::click());
    let hover = anim::fade(d.ctx, id, enabled && response.hovered(), anim::HOVER);
    let pressed = anim::pressed_scale(
        d.ctx,
        id.with("pressed"),
        enabled && response.is_pointer_button_down_on(),
    );
    let rect = anim::scale(rect, pressed);
    let base = if primary { t.accent } else { t.control_bg };
    let fill = anim::mix(base, Color32::WHITE, hover * 0.12);
    p.rect_filled(
        rect,
        CornerRadius::same(6),
        if enabled { fill } else { anim::dim(fill, 0.38) },
    );
    p.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(
            1.0_f32,
            if primary { t.accent } else { t.control_border },
        ),
        egui::StrokeKind::Inside,
    );
    text(
        p,
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        10.5,
        if enabled {
            if primary { t.on_accent } else { t.text }
        } else {
            anim::dim(t.text_sub, 0.55)
        },
    );
    enabled && released_r(d, &response)
}

fn cloud_can_logout(state: Option<&crate::cloud::ui::CloudAccountState>) -> bool {
    matches!(
        state,
        Some(crate::cloud::ui::CloudAccountState::LoggedIn(_))
            | Some(crate::cloud::ui::CloudAccountState::Failed)
    )
}

/// 云盘卡片图标：有品牌单色字形的走品牌，其余按 provider 稳定映射，避免卡片同图。
fn cloud_provider_brand(provider: &str) -> Option<MonoIcon> {
    match provider {
        "baidu" => Some(MonoIcon::BrandBaidu),
        _ => None,
    }
}

fn cloud_provider_color(provider: &str) -> ColorIcon {
    match provider {
        "pan123" => ColorIcon::Database,
        "lanzou" => ColorIcon::Archive,
        "lanzou-plus" => ColorIcon::Star,
        "xunlei" => ColorIcon::Downloads,
        "guangya" => ColorIcon::Disc,
        "quark" => ColorIcon::Search,
        "uc" => ColorIcon::Network,
        "139" => ColorIcon::Phone,
        "115" => ColorIcon::Library,
        _ => ColorIcon::Cloud,
    }
}

fn draw_cloud_provider_card(
    d: &mut Draw,
    ui: &mut Ui,
    p: &Painter,
    provider: &str,
    name: &str,
    methods: &[crate::cloud::AuthMethod],
    risk_note: Option<&str>,
    rect: Rect,
    index: usize,
    clip: Rect,
) {
    if !rect.intersects(clip) {
        return;
    }
    let t = d.theme;
    let enter = anim::enter(
        d.ctx,
        ("cloud-settings-card", provider),
        cloud_card_enter_delay(index),
        CLOUD_ENTRY_SECONDS,
    );
    let rect = anim::rise(rect, enter, CLOUD_CARD_RISE_PX);
    p.rect_filled(rect, CornerRadius::same(9), t.control_bg);
    p.rect_stroke(
        rect,
        CornerRadius::same(9),
        Stroke::new(1.0_f32, t.control_border),
        egui::StrokeKind::Inside,
    );
    let icon = Rect::from_min_size(
        egui::pos2(rect.left() + 14.0, rect.top() + 12.0),
        egui::vec2(22.0, 22.0),
    );
    match cloud_provider_brand(provider) {
        Some(glyph) => mono_icon(d, p, glyph, icon, t.text),
        None => paint_icon(d, p, cloud_provider_color(provider), icon),
    }
    let text_x = rect.left() + 46.0;
    let text_w = (rect.width() - 60.0).max(20.0);
    text(
        p,
        egui::pos2(text_x, rect.top() + 20.0),
        Align2::LEFT_CENTER,
        name,
        12.5,
        t.text,
    );
    text(
        p,
        egui::pos2(text_x, rect.top() + 39.0),
        Align2::LEFT_CENTER,
        &fit(p, &cloud_auth_summary(methods), 10.0, text_w),
        10.0,
        t.text_sub,
    );
    let state = d.cloud_accounts.get(provider);
    let account_color = match state {
        Some(crate::cloud::ui::CloudAccountState::Failed) => t.danger,
        Some(crate::cloud::ui::CloudAccountState::LoggedIn(_)) => t.text,
        _ => t.text_faint,
    };
    text(
        p,
        egui::pos2(text_x, rect.top() + 58.0),
        Align2::LEFT_CENTER,
        &fit(p, &cloud_account_summary(state), 10.5, text_w),
        10.5,
        account_color,
    );
    if let Some(note) = risk_note {
        text(
            p,
            egui::pos2(text_x, rect.top() + 78.0),
            Align2::LEFT_CENTER,
            &fit(p, note, 9.5, text_w),
            9.5,
            t.text_sub,
        );
    }

    let button_w = 64.0;
    let gap = 6.0;
    let buttons_y = rect.bottom() - 34.0;
    let buttons_x = rect.right() - 12.0 - (button_w * 3.0 + gap * 2.0);
    let enter = Rect::from_min_size(
        egui::pos2(buttons_x, buttons_y),
        egui::vec2(button_w, 26.0),
    );
    let relogin = enter.translate(egui::vec2(button_w + gap, 0.0));
    let logout = relogin.translate(egui::vec2(button_w + gap, 0.0));
    let target = cloud_provider_root(provider).unwrap_or_else(cloud_root);
    if cloud_settings_button(
        d,
        ui,
        p,
        enter,
        "进入",
        true,
        true,
        ui.id().with(("cloud-enter", provider)),
    ) {
        emit(d, Action::Navigate {
            leaf: d.active_leaf,
            path: target,
        });
    }
    if cloud_settings_button(
        d,
        ui,
        p,
        relogin,
        "重新登录",
        false,
        true,
        ui.id().with(("cloud-relogin", provider)),
    ) {
        emit(
            d,
            Action::OpenCloudLogin {
                provider: provider.into(),
            },
        );
    }
    let can_logout = cloud_can_logout(state);
    if cloud_settings_button(
        d,
        ui,
        p,
        logout,
        "退出账号",
        false,
        can_logout,
        ui.id().with(("cloud-logout", provider)),
    ) {
        emit(
            d,
            Action::CloudLogout {
                provider: provider.into(),
            },
        );
    }
}

#[cfg(test)]
mod cloud_account_state_tests {
    use super::*;

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn cloud_entrance_animations_stay_within_approved_ceiling() {
        for index in [0, 1, 9, 10, 100] {
            let delay = cloud_card_enter_delay(index);
            assert!(delay <= CLOUD_CARD_MAX_STAGGER);
            assert!(delay + CLOUD_ENTRY_SECONDS <= 0.20);
        }
        assert_eq!(CLOUD_ENTRY_SECONDS, anim::FAST);
        assert!(CLOUD_CARD_RISE_PX <= 10.0);
        assert!(CLOUD_LOGOUT_RISE_PX <= 30.0);
        assert_eq!(CLOUD_LOGOUT_ANIM_SECONDS, anim::FAST);
    }

    /// 每张云盘卡片都要有自己的字形，不允许整页同图。
    #[test]
    fn cloud_provider_cards_use_distinct_glyphs() {
        let mut seen: Vec<&'static str> = Vec::new();
        for descriptor in crate::cloud::PROVIDERS {
            let key = match cloud_provider_brand(descriptor.id) {
                Some(glyph) => glyph.key(),
                None => cloud_provider_color(descriptor.id).key(),
            };
            assert!(!seen.contains(&key), "云盘卡片同形：{} → {}", descriptor.id, key);
            seen.push(key);
        }
        assert_eq!(cloud_provider_brand("baidu"), Some(MonoIcon::BrandBaidu));
    }

    #[test]
    fn cloud_logout_is_available_for_logged_in_and_failed_states_only() {
        use crate::cloud::ui::CloudAccountState;

        assert!(!cloud_can_logout(None));
        assert!(!cloud_can_logout(Some(&CloudAccountState::Unknown)));
        assert!(!cloud_can_logout(Some(&CloudAccountState::Loading)));
        assert!(!cloud_can_logout(Some(&CloudAccountState::LoggedOut)));
        assert!(cloud_can_logout(Some(&CloudAccountState::LoggedIn(
            "demo".into()
        ))));
        assert!(cloud_can_logout(Some(&CloudAccountState::Failed)));
    }
}

fn draw_cloud_settings_page(
    d: &mut Draw,
    ui: &mut Ui,
    p: &Painter,
    clip: Rect,
    x: f32,
    width: f32,
    y: f32,
) -> f32 {
    let t = d.theme;
    let note = Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, 64.0));
    p.rect_filled(note, CornerRadius::same(9), t.control_bg);
    p.rect_stroke(
        note,
        CornerRadius::same(9),
        Stroke::new(1.0_f32, t.control_border),
        egui::StrokeKind::Inside,
    );
    mono_icon(
        d,
        p,
        MonoIcon::Shield,
        Rect::from_min_size(egui::pos2(note.left() + 14.0, note.top() + 13.0), egui::vec2(18.0, 18.0)),
        t.text_sub,
    );
    text(
        p,
        egui::pos2(note.left() + 42.0, note.top() + 20.0),
        Align2::LEFT_CENTER,
        &fit(p, "账号与凭据只保存在本机 DPAPI 保险库", 11.5, note.width() - 56.0),
        11.5,
        t.text,
    );
    text(
        p,
        egui::pos2(note.left() + 42.0, note.top() + 40.0),
        Align2::LEFT_CENTER,
        &fit(
            p,
            "退出账号会删除本地会话；ZenFile 不会自动读取剪贴板或上传凭据。",
            10.0,
            note.width() - 56.0,
        ),
        10.0,
        t.text_sub,
    );

    let mut card_y = note.bottom() + 12.0;
    let mut index = 0usize;
    for descriptor in crate::cloud::PROVIDERS {
        let height = if descriptor.risk_note.is_some() { 132.0 } else { 112.0 };
        let card = Rect::from_min_size(
            egui::pos2(x, card_y),
            egui::vec2(width, height),
        );
        draw_cloud_provider_card(
            d,
            ui,
            p,
            descriptor.id,
            descriptor.display_name,
            descriptor.auth_methods,
            descriptor.risk_note,
            card,
            index,
            clip,
        );
        card_y += height + 10.0;
        index += 1;
    }
    card_y - y
}

// 设置 >「索引」：状态 / 操作 / 索引范围 / 自动索引时机
//
// 这一页只负责「显示 + 发动作」：所有真实写入都走
// `Action::SetPluginSetting { plugin: "zenfile.index", .. }`（插件设置的统一
// 通道），需要弹系统选择器或直接驱动 DLL 扫描控制的按钮走同一条通道的
// `__index/<op>` 命令（宿主侧在 `App::index_command` 里实现）。UI 不直接改
// 插件状态，避免「界面显示改了、DLL 没收到」这类不一致。

/// 索引插件当前生效的设置值。UI 只读 registry，与插件页读法一致。
#[cfg(feature = "plugins")]
fn index_cfg(d: &Draw, key: &str, fallback: &str) -> String {
    d.plugins.all_manifests().iter()
        .find(|m| m.id == "zenfile.index")
        .and_then(|m| m.setting(key))
        .map(|s| s.value.clone())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

#[cfg(feature = "plugins")]
fn index_cfg_on(d: &Draw, key: &str, fallback: bool) -> bool {
    matches!(index_cfg(d, key, if fallback { "1" } else { "0" }).as_str(),
             "1" | "true" | "yes" | "on")
}

/// 插件清单里该设置项声明的候选值（选择器用；缺插件时为空）。
#[cfg(feature = "plugins")]
fn index_cfg_options(d: &Draw, key: &str) -> Vec<String> {
    d.plugins.all_manifests().iter()
        .find(|m| m.id == "zenfile.index")
        .and_then(|m| m.setting(key))
        .map(|s| s.options.clone())
        .unwrap_or_default()
}

/// 索引页的按钮外观。
#[cfg(feature = "plugins")]
#[derive(Clone, Copy, PartialEq)]
enum IndexBtn { Primary, Plain, Danger }

/// 「移除索引范围」行退场残影的临时槽键（`(String, usize, f64)`）。
#[cfg(feature = "plugins")]
const ROOT_EXIT_ID: &str = "zf-index-root-exit";

/// 「移除索引范围」行退场残影：把 (路径, 序号, 时刻) 写进临时槽。
/// 时刻由调用方先取好，避免 `data_mut` 闭包内嵌套 `ctx.input`。
#[cfg(feature = "plugins")]
fn index_mark_root_exit(ctx: &egui::Context, path: String, idx: usize, at: f64) {
    ctx.data_mut(|m| m.insert_temp(Id::new(ROOT_EXIT_ID), (path, idx, at)));
}


// 「清空索引」的二次确认状态机
// 锁纪律：取时间、读状态、写状态各自独立加锁；`data_mut` 闭包内不调用
// `ctx.input` / `ctx.memory` / `ctx.data`，避免同线程嵌套写锁。

/// 「清空索引」二次确认的时间窗（秒）。
#[cfg(feature = "plugins")]
const CLEAR_CONFIRM_WINDOW: f64 = 4.0;

/// `IdTypeMap` 里存「上膛时刻」的键（0.0 = 未上膛）。
#[cfg(feature = "plugins")]
const CLEAR_ARMED_AT: &str = "zf-index-clear-armed-at";

/// 一次点击的结论。纯函数产出，`ClearArmStep` 不持有任何 egui 状态。
#[cfg(feature = "plugins")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClearArmStep {
    /// 没有上膛 / 上膛已过期 → 这次点击只把按钮「上膛」。
    Arm,
    /// 时间窗内又点了一次 → 这次点击真的清空。
    Fire,
}

/// 二次确认状态机（纯函数）：`armed_at` = 上一次上膛时刻（`None`/`0.0` = 未上膛）。
/// 时间窗为闭区间，边界值仍算确认。
#[cfg(feature = "plugins")]
pub(crate) fn clear_arm_step(armed_at: Option<f64>, now: f64, window: f64) -> ClearArmStep {
    match armed_at {
        Some(at) if at > 0.0 && now >= at && now - at <= window => ClearArmStep::Fire,
        _ => ClearArmStep::Arm,
    }
}

/// 按钮文案要不要显示「确认清空」——与 `clear_arm_step` 同源，不会两处判据打架。
#[cfg(feature = "plugins")]
pub(crate) fn clear_label_armed(armed_at: Option<f64>, now: f64, window: f64) -> bool {
    clear_arm_step(armed_at, now, window) == ClearArmStep::Fire
}

/// 读「上膛时刻」。**只加一次读锁**。
#[cfg(feature = "plugins")]
fn index_clear_armed_at(ctx: &egui::Context) -> Option<f64> {
    ctx.data(|m| m.get_temp::<f64>(Id::new(CLEAR_ARMED_AT)))
}

/// 写「上膛时刻」。**只加一次写锁**，闭包里除了 `insert_temp` 什么都不做。
#[cfg(feature = "plugins")]
fn index_set_clear_armed_at(ctx: &egui::Context, at: f64) {
    ctx.data_mut(|m| m.insert_temp(Id::new(CLEAR_ARMED_AT), at));
}

/// 点一下「清空索引」：返回 true 表示这是时间窗内的第二次点击，应当真的清空。
///
/// `now` 由调用方在此之前用 `ctx.input(|i| i.time)` 取好并传进来 —— 这个参数
/// 是刻意的：它在类型层面禁止了「在 `data_mut` 闭包里再取一次 input」那个
/// 自锁写法。
#[cfg(feature = "plugins")]
fn index_clear_click(ctx: &egui::Context, now: f64) -> bool {
    let armed = index_clear_armed_at(ctx);
    match clear_arm_step(armed, now, CLEAR_CONFIRM_WINDOW) {
        ClearArmStep::Fire => {
            index_set_clear_armed_at(ctx, 0.0);   // 消费掉，连点不会连发两次
            true
        }
        ClearArmStep::Arm => {
            index_set_clear_armed_at(ctx, now);
            false
        }
    }
}

/// 索引页按钮：hover 提亮 + 按下缩进（与标签页/工具栏同一手感），禁用时压暗
/// 且不再吃掉点击（返回 false，由调用方把「为什么不能点」写在旁边）。
#[cfg(feature = "plugins")]
fn index_button(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, label: &str, key: &str,
    style: IndexBtn, enabled: bool,
) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, ui.id().with(("zf-index-btn", key)), Sense::click());
    let hv = if enabled {
        anim::fade(d.ctx, ("zf-index-btn-h", key), resp.hovered(), anim::HOVER)
    } else { 0.0 };
    let r = if enabled {
        anim::scale(r, anim::pressed_scale(
            d.ctx, ("zf-index-btn-p", key), resp.is_pointer_button_down_on()))
    } else { r };
    let base = match style {
        IndexBtn::Primary => t.accent,
        IndexBtn::Danger => t.danger,
        IndexBtn::Plain => t.control_bg,
    };
    let bg = if style == IndexBtn::Plain {
        anim::mix(base, t.control_hover, hv)
    } else {
        anim::mix(base, Color32::WHITE, hv * 0.16)
    };
    p.rect_filled(r, CornerRadius::same(6),
                  if enabled { bg } else { anim::dim(bg, 0.32) });
    if style == IndexBtn::Plain {
        p.rect_stroke(r, CornerRadius::same(6),
                      Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    }
    let fg = if !enabled { anim::dim(t.text_faint, 0.75) }
        else if style == IndexBtn::Plain { t.text } else { t.on_accent };
    text(p, r.center(), Align2::CENTER_CENTER,
         &fit(p, label, 11.5, r.width() - 12.0), 11.5, fg);
    enabled && released_r(d, &resp)
}

/// 设置页里的小节标题。与插件页 `section_title` 同一套观感（图标 + 标题 + 右侧
/// 说明 + 1px divider），复制在这里是为了不动插件页的私有 helper。
#[cfg(feature = "plugins")]
fn index_section_title(d: &mut Draw, p: &Painter, x: f32, y: f32, w: f32,
                       icon: MonoIcon, title: &str, note: &str, t: Theme) {
    // 14×14 与标题文字中线对齐，行高不变。
    mono_icon(d, p, icon,
              Rect::from_min_size(egui::pos2(x, y + 3.0), egui::vec2(14.0, 14.0)),
              t.text_sub);
    text(p, egui::pos2(x + 20.0, y + 10.0), Align2::LEFT_CENTER, title, 13.0, t.text);
    text(p, egui::pos2(x + w, y + 10.0), Align2::RIGHT_CENTER,
         &fit(p, note, 10.0, w * 0.5), 10.0, t.text_faint);
    p.line_segment([egui::pos2(x, y + 22.0), egui::pos2(x + w, y + 22.0)],
                   Stroke::new(1.0_f32, t.divider));
}

/// 千分位。索引条目动辄六位数，不分隔读起来完全没概念。
#[cfg(feature = "plugins")]
fn index_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        // 从左往右写，剩下的位数是 3 的倍数时补逗号（首字符前不加）。
        if i > 0 && (s.len() - i) % 3 == 0 { out.push(','); }
        out.push(ch);
    }
    out
}

/// 快照时间戳（Unix 毫秒）→ 「刚刚 / N 分钟前 / N 小时前 / N 天前」。
#[cfg(feature = "plugins")]
fn index_ago(built_ms: u64) -> String {
    if built_ms == 0 { return "从未".to_owned(); }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64).unwrap_or(0);
    let secs = now.saturating_sub(built_ms) / 1000;
    match secs {
        0..=59 => "刚刚".to_owned(),
        60..=3599 => format!("{} 分钟前", secs / 60),
        3600..=86_399 => format!("{} 小时前", secs / 3600),
        _ => format!("{} 天前", secs / 86_400),
    }
}

/// 「正在扫描」的扫光进度条：轨道 + 一条循环滑过的高亮带。
///
/// 索引进度无法定量（DLL 只报扫描过的目录数），所以用不定长扫光表示「还在
/// 跑」。相位取 `ctx.input(|i| i.time)`，**只有可见时**才请求下一帧，页面切走
/// 后动画自然停止，不会让窗口空转。
#[cfg(feature = "plugins")]
fn index_sweep_bar(d: &mut Draw, p: &Painter, r: Rect) {
    let t = d.theme;
    let rad = CornerRadius::same((r.height() * 0.5) as u8);
    p.rect_filled(r, rad, anim::dim(t.accent, 0.18));
    let phase = d.ctx.input(|i| i.time) as f32;
    let band = (r.width() * 0.30).clamp(24.0, 96.0);
    // 1.6s 一趟：带子从左侧完全出画滑到右侧完全出画，视觉上首尾相接。
    let u = (phase / 1.6).fract();
    let x = r.left() - band + (r.width() + band) * u;
    let seg = Rect::from_min_max(
        egui::pos2(x.max(r.left()), r.top()),
        egui::pos2((x + band).min(r.right()), r.bottom()));
    if seg.width() > 0.5 {
        p.with_clip_rect(r).rect_filled(seg, rad, t.accent);
    }
    d.ctx.request_repaint_after(Duration::from_millis(16));
}

/// `roots` 里每条根「是不是目录」的缓存。
///
/// `Path::is_dir()` 是系统调用，几十条根如果逐帧 stat 就是白白烧盘；只在
/// `roots` 内容变化时重算一次（键 = 拼起来的当前范围）。
#[cfg(feature = "plugins")]
fn index_root_kinds(d: &mut Draw, roots: &[String]) -> HashMap<String, bool> {
    let id = Id::new("zf-index-root-kinds");
    let stamp = roots.join(";");
    let cached: Option<(String, HashMap<String, bool>)> = d.ctx.data(|m| m.get_temp(id));
    if let Some((cached_stamp, map)) = cached {
        if cached_stamp == stamp { return map; }
    }
    let map: HashMap<String, bool> = roots.iter()
        .map(|p| (p.clone(), Path::new(p).is_dir()))
        .collect();
    d.ctx.data_mut(|m| m.insert_temp(id, (stamp, map.clone())));
    map
}

/// 一条索引范围：路径 + 类型徽章 + 行内「移除」。返回 true 表示要移除。
///
/// `enter` 是这条行的进场进度（0→1）：新增的根淡入 + 上浮，`anim::enter` 按
/// 路径作键，所以只有「新出现的那一条」会动，已有行不会跟着重播。
#[cfg(feature = "plugins")]
fn index_root_row(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, path: &str, is_dir: bool,
    enter: f32, clip: Rect,
) -> bool {
    let t = d.theme;
    let r = anim::rise(r, enter, 10.0);
    if !r.intersects(clip) { return false; }
    let alpha = anim::ease(enter);
    p.rect_filled(r, CornerRadius::same(6), anim::dim(t.control_bg, alpha));
    p.rect_stroke(r, CornerRadius::same(6),
                  Stroke::new(1.0_f32, anim::dim(t.control_border, alpha)),
                  egui::StrokeKind::Inside);
    let resp = ui.interact(r, ui.id().with(("zf-index-root", path)), Sense::click());
    let hv = anim::fade(d.ctx, ("zf-index-root-h", path), resp.hovered(), anim::HOVER);
    if hv > 0.001 {
        p.rect_filled(r, CornerRadius::same(6),
                      anim::dim(anim::mix(t.control_bg, t.row_hover, hv), alpha));
    }
    let ir = Rect::from_min_size(
        egui::pos2(r.left() + 10.0, r.center().y - 8.0), egui::vec2(16.0, 16.0));
    mono_icon(d, p, if is_dir { MonoIcon::FolderOpen } else { MonoIcon::Document },
              ir, anim::dim(t.text_sub, alpha));
    let bw = 42.0;
    let rm = Rect::from_min_size(
        egui::pos2(r.right() - 8.0 - bw, r.center().y - 11.0), egui::vec2(bw, 22.0));
    let path_w = (rm.left() - (r.left() + 34.0) - 10.0).max(40.0);
    text(p, egui::pos2(r.left() + 34.0, r.center().y), Align2::LEFT_CENTER,
         &fit(p, path, 11.5, path_w), 11.5, anim::dim(t.text, alpha));
    // 「移除」只在行可见时才吃点击；动画未落地时点它容易误伤下一条。
    let rm_on = alpha > 0.75;
    if index_button(d, ui, p, rm, "移除", &format!("rm:{path}"),
                    IndexBtn::Plain, rm_on) {
        return true;
    }
    false
}

/// `HH:MM` 输入框缓冲（`buf`）与设置值（`current`）的同步规则。
///
/// * **编辑态**（输入框还握着焦点）：保留用户正在敲的文本，绝不覆盖 —— 否则
///   每敲一个字符都会被设置值冲掉；
/// * **非编辑态**（含刚失焦、回车提交之后）：每帧都从设置值重同步。于是「重置
///   默认」、插件设置重新加载、跟着快照恢复这类**外部**改写能立刻反映到输入框，
///   而不是一直显示旧文本。
#[cfg(feature = "plugins")]
fn time_field_buf(current: &str, buffered: Option<&str>, editing: bool) -> String {
    match buffered {
        Some(b) if editing => b.to_owned(),
        _ => current.to_owned(),
    }
}

/// `HH:MM` 时间输入框。合法才提交，非法给红框 + 抖动（0.36s）。
///
/// 返回 `Some(规范化 "HH:MM")` 表示用户刚提交了一个合法值；返回 `None` 时若
/// 缓冲区非法，`*invalid` 会被置 true，调用方据此把提示文字画成红色。
#[cfg(feature = "plugins")]
fn index_time_field(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, key: &str, current: &str,
    invalid: &mut bool,
) -> Option<String> {
    let t = d.theme;
    let id = Id::new(("zf-index-time", key));
    let edit_id = Id::new(("zf-index-time-edit", key));
    // 缓冲只在「用户正在编辑」时才保留：其它时候一律跟随设置值（见
    // `time_field_buf` 的注释）。
    let editing = d.ctx.memory(|m| m.has_focus(edit_id));
    let stored: Option<String> = d.ctx.data(|m| m.get_temp(id));
    let mut buf = time_field_buf(current, stored.as_deref(), editing);
    let ok = crate::app::parse_hhmm(&buf).is_some();
    if !ok { *invalid = true; }
    // 抖动：每次「非法提交」把时间戳写进临时槽，之后 0.36s 内左右摆 4px。
    // 用上次提交时刻而不是自增计数，重绘帧不会重复触发。
    let shake_id = Id::new(("zf-index-time-shake", key));
    let now = d.ctx.input(|i| i.time);
    let dx = match d.ctx.data(|m| m.get_temp::<f64>(shake_id)) {
        Some(at) if now >= at && now - at < 0.36 => {
            let pr = ((now - at) / 0.36) as f32;
            set_repaint_soon(d);
            (pr * 6.0 * std::f32::consts::PI).sin() * (1.0 - pr) * 4.0
        }
        _ => 0.0,
    };
    let r = anim::shift(r, dx, 0.0);
    p.rect_filled(r, CornerRadius::same(5), t.control_bg);
    p.rect_stroke(r, CornerRadius::same(5),
                  Stroke::new(1.0_f32, if ok { t.control_border } else { t.danger }),
                  egui::StrokeKind::Inside);
    let tr = Rect::from_min_max(
        egui::pos2(r.left() + 7.0, r.top() + 3.0),
        egui::pos2(r.right() - 5.0, r.bottom() - 3.0));
    let resp = ui.put(tr, egui::TextEdit::singleline(&mut buf)
        .id(edit_id)
        .frame(false)
        .hint_text("HH:MM")
        .font(body_font(11.0))
        .desired_width(tr.width()));
    let mut out = None;
    if resp.lost_focus() {
        match crate::app::parse_hhmm(&buf) {
            Some(min) => {
                // 规范化成两位小时：DLL 只认 5 字节的 HH:MM。
                let norm = format!("{:02}:{:02}", min / 60, min % 60);
                buf = norm.clone();
                if norm != current { out = Some(norm); }
            }
            // 非法：编辑态下保留用户输入（红框 + 抖动提示），不要偷偷改回旧值。
            // 一旦失焦，下一帧 `time_field_buf` 会把缓冲重同步回设置值，红框随之
            // 消失 —— 输错的值本来也没被提交过。
            None => d.ctx.data_mut(|m| m.insert_temp(shake_id, now)),
        }
    }
    d.ctx.data_mut(|m| m.insert_temp(id, buf));
    out
}

/// 索引页「清空索引 / 移除范围」的锁纪律与二次确认守卫。
/// 纯状态机覆盖上膛、确认、过期；真实 Context 调用由看门狗防止自锁挂死。
#[cfg(feature = "plugins")]
#[cfg(test)]
mod index_clear_confirm_tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    /// 看门狗窗口：正常实现是微秒级，5 s 足够宽容。
    const WD: Duration = Duration::from_secs(5);

    #[test]
    fn clear_arm_needs_two_clicks_inside_the_window() {
        // 第一次点击：没有任何上膛 → 只上膛。
        assert_eq!(clear_arm_step(None, 100.0, CLEAR_CONFIRM_WINDOW), ClearArmStep::Arm);
        // 450 ms 后：确认。
        assert_eq!(clear_arm_step(Some(100.0), 100.45, CLEAR_CONFIRM_WINDOW),
                   ClearArmStep::Fire);
        // 恰好 4 s：仍算确认（闭区间）。
        assert_eq!(clear_arm_step(Some(100.0), 104.0, CLEAR_CONFIRM_WINDOW),
                   ClearArmStep::Fire);
        // 4.001 s：过期，重新上膛。
        assert_eq!(clear_arm_step(Some(100.0), 104.001, CLEAR_CONFIRM_WINDOW),
                   ClearArmStep::Arm);
        // 未上膛的哨兵值 0.0。
        assert_eq!(clear_arm_step(Some(0.0), 100.0, CLEAR_CONFIRM_WINDOW), ClearArmStep::Arm);
        // 时钟倒退（状态里残留着「未来」的时刻）：不许误判成确认。
        assert_eq!(clear_arm_step(Some(200.0), 100.0, CLEAR_CONFIRM_WINDOW), ClearArmStep::Arm);
    }

    #[test]
    fn button_label_flips_to_confirm_only_while_armed() {
        assert!(!clear_label_armed(None, 5.0, CLEAR_CONFIRM_WINDOW));
        assert!(clear_label_armed(Some(5.0), 5.001, CLEAR_CONFIRM_WINDOW));
        assert!(!clear_label_armed(Some(5.0), 9.5, CLEAR_CONFIRM_WINDOW));
    }

    /// 请求 → 进行中 → 完成/失败：确认后**只发一次** `Action::ClearIndex`
    /// （「进行中重复点不会叠加」的 UI 侧前提），且全程不自锁。
    #[test]
    fn real_context_two_clicks_fire_once_without_deadlock() {
        let ctx = egui::Context::default();
        let (tx, rx) = mpsc::channel::<(bool, bool)>();
        let worker = ctx.clone();
        std::thread::spawn(move || {
            let first = index_clear_click(&worker, 10.0);
            let second = index_clear_click(&worker, 10.45);
            let _ = tx.send((first, second));
        });
        let got = rx.recv_timeout(WD).expect(
            "「清空索引」的点击在真实 egui Context 上自锁了（窗口永久未响应）");
        assert_eq!(got, (false, true), "第一次只上膛，第二次才真的清空");
    }

    /// 上膛状态被「消费」掉：确认之后再点一次又回到「只上膛」，
    /// 不会因为连点发出第二个清空请求。
    #[test]
    fn armed_state_is_consumed_so_a_third_click_rearms() {
        let ctx = egui::Context::default();
        let (tx, rx) = mpsc::channel::<Vec<bool>>();
        let worker = ctx.clone();
        std::thread::spawn(move || {
            let r = vec![
                index_clear_click(&worker, 1.0),
                index_clear_click(&worker, 1.4),
                index_clear_click(&worker, 1.8),
            ];
            let _ = tx.send(r);
        });
        let got = rx.recv_timeout(WD).expect("自锁");
        assert_eq!(got, vec![false, true, false],
                   "第 1 次上膛、第 2 次清空、第 3 次重新上膛");
    }

    /// 过期后点击 = 重新上膛（文案回到「清空索引」）。
    #[test]
    fn expired_arm_rearms_instead_of_firing() {
        let ctx = egui::Context::default();
        let (tx, rx) = mpsc::channel::<Vec<bool>>();
        let worker = ctx.clone();
        std::thread::spawn(move || {
            let r = vec![
                index_clear_click(&worker, 1.0),
                index_clear_click(&worker, 1.0 + CLEAR_CONFIRM_WINDOW + 0.5),
            ];
            let _ = tx.send(r);
        });
        let got = rx.recv_timeout(WD).expect("自锁");
        assert_eq!(got, vec![false, false]);
    }

    /// 「移除索引范围」写退场残影同样只能加一次锁。
    #[test]
    fn root_exit_ghost_write_does_not_deadlock() {
        let ctx = egui::Context::default();
        let (tx, rx) = mpsc::channel::<()>();
        let worker = ctx.clone();
        std::thread::spawn(move || {
            index_mark_root_exit(&worker, "D:\\photos".to_owned(), 0, 12.5);
            let _ = tx.send(());
        });
        rx.recv_timeout(WD).expect(
            "「移除范围」写退场残影时自锁了（点移除即永久未响应）");
    }
}

/// 时间输入框缓冲的同步规则 + 设置页搜索清除，都是纯逻辑，单独用断言覆盖。
#[cfg(feature = "plugins")]
#[cfg(test)]
mod index_settings_field_tests {
    use super::*;

    #[test]
    fn time_field_buffer_follows_external_changes_when_not_editing() {
        // 非编辑态跟随设置值，忽略残留缓冲。
        assert_eq!(time_field_buf("02:00", Some("05:00"), false), "02:00");
        // 无缓冲时直接显示设置值。
        assert_eq!(time_field_buf("06:00", None, false), "06:00");
        // 失焦后不保留未提交的文本。
        assert_eq!(time_field_buf("06:00", Some("garbage"), false), "06:00");
    }

    #[test]
    fn time_field_buffer_keeps_user_input_while_editing() {
        // 编辑态保留缓冲输入，设置值不覆盖半截文本。
        assert_eq!(time_field_buf("02:00", Some("03"), true), "03");
        assert_eq!(time_field_buf("02:00", Some("25:99"), true), "25:99");
        // 首次进入编辑态时从设置值起跳。
        assert_eq!(time_field_buf("02:00", None, true), "02:00");
    }

    #[test]
    fn clear_settings_search_leaves_the_section_renderable() {
        // 从搜索结果点进某个分区：跳转前页面是搜索态（内容区只剩结果），
        // 清空搜索串之后必须回到「正常渲染分区内容」。
        let ctx = egui::Context::default();
        let qid = egui::Id::new(SETTINGS_QUERY_ID);
        let last = egui::Id::new(SETTINGS_QUERY_LAST_ID);
        let mut q = "索".to_owned();
        ctx.data_mut(|m| {
            m.insert_temp(qid, q.clone());
            m.insert_temp(last, q.clone());
        });
        assert!(settings_search_active(&q), "有搜索串 → 搜索态");

        clear_settings_search(&ctx);

        q = ctx.data(|m| m.get_temp(qid).unwrap_or_else(|| "残留".to_owned()));
        assert!(q.is_empty(), "跳转分区必须清掉搜索串");
        assert!(!settings_search_active(&q), "清掉之后不再是搜索态（分区正常渲染）");
        let prev: String = ctx.data(|m| m.get_temp(last).unwrap_or_else(|| "残留".to_owned()));
        assert!(prev.is_empty(), "上次查询快照也要清，否则会以为「查询刚变」再滚一次");
    }

    #[test]
    fn settings_search_ignores_blank_queries() {
        assert!(!settings_search_active(""));
        assert!(!settings_search_active("   "));
        assert!(!settings_search_active("\n\t"));
        assert!(settings_search_active(" 索引 "));
    }
}

/// 下一帧继续画（抖动 / 扫光这类短动画共用）。非 TTY 语义：等价 60fps 一帧。
#[cfg(feature = "plugins")]
fn set_repaint_soon(d: &Draw) {
    d.ctx.request_repaint_after(Duration::from_millis(16));
}

/// 「索引」分区整页。返回内容高度，供设置页的滚动条使用。
#[cfg(feature = "plugins")]
fn draw_index_settings_page(
    d: &mut Draw, ui: &mut Ui, p: &Painter, clip: Rect,
    x: f32, width: f32, y: f32,
) -> f32 {
    let t = d.theme;
    // 进入本页的淡入 + 上浮，与插件详情页同一套 one-shot 入场。
    let enter = anim::enter(d.ctx, "zf-index-page", 0.0, 0.26);
    let y = y + (1.0 - enter) * 12.0;

    let status = serde_json::from_str::<serde_json::Value>(&d.index_status)
        .unwrap_or(serde_json::Value::Null);
    let entries = status["entries"].as_u64().unwrap_or(0);
    let dirs = status["dirs"].as_u64().unwrap_or(0);
    let elapsed = status["elapsed_ms"].as_u64().unwrap_or(0);
    let built = status["built_ms"].as_u64().unwrap_or(0);
    let dbp = status["db_path"].as_str().unwrap_or("").to_owned();
    let err = status["error"].as_str().unwrap_or("").to_owned();
    let state = status["state"].as_str().unwrap_or("idle").to_owned();
    let running = status["running"].as_bool().unwrap_or(false);
    let plugin_on = d.index_available && d.index_enabled;
    let state_word = if !plugin_on { "已停用" }
        else if running { "正在建立索引" }
        else {
            match state.as_str() {
                "ready" => "就绪", "error" => "出错", _ => "未建立",
            }
        };
    let state_color = if !plugin_on || state == "error" { t.danger }
        else if running { t.accent } else { t.text_sub };

    // ---- 状态卡 ---------------------------------------------------------
    let card_h = if running { 112.0 } else { 96.0 };
    let card = Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, card_h));
    if card.intersects(clip) {
        p.rect_filled(card, CornerRadius::same(9), t.control_bg);
        p.rect_stroke(card, CornerRadius::same(9),
                      Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
        let ir = Rect::from_min_size(
            egui::pos2(card.left() + 16.0, card.top() + 15.0), egui::vec2(18.0, 18.0));
        mono_icon(d, p, MonoIcon::Search, ir, t.text_sub);
        text(p, egui::pos2(card.left() + 44.0, card.top() + 24.0), Align2::LEFT_CENTER,
             "索引状态", 13.0, t.text);
        // 状态词右对齐：一眼能看到「就绪 / 正在建立索引 / 出错」。
        text(p, egui::pos2(card.right() - 16.0, card.top() + 24.0),
             Align2::RIGHT_CENTER, state_word, 11.5, state_color);
        // 三个数字：条目 / 目录 / 上次重建耗时。
        let stats = [
            ("已索引", format!("{} 项", index_count(entries))),
            ("目录", format!("{} 个", index_count(dirs))),
            ("上次重建耗时", if elapsed > 0 {
                format!("{} ms", index_count(elapsed))
            } else { "—".to_owned() }),
        ];
        let cw3 = (card.width() - 44.0) / 3.0;
        for (i, (label, value)) in stats.iter().enumerate() {
            let sx = card.left() + 44.0 + cw3 * i as f32;
            text(p, egui::pos2(sx, card.top() + 48.0), Align2::LEFT_CENTER,
                 label, 10.0, t.text_faint);
            text(p, egui::pos2(sx, card.top() + 66.0), Align2::LEFT_CENTER,
                 &fit(p, value, 14.0, cw3 - 8.0), 14.0, t.text);
        }
        // 第三行：错误信息（红）优先，否则显示快照位置与「多久之前建的」。
        let line = if !err.is_empty() {
            (fit(p, &format!("错误：{err}"), 10.5, card.width() - 60.0), t.danger)
        } else if dbp.is_empty() {
            ("快照：尚未生成（完成一次扫描后自动落盘）".to_owned(), t.text_faint)
        } else {
            (fit(p, &format!("快照：{dbp} · {}", index_ago(built)),
                  10.5, card.width() - 60.0), t.text_faint)
        };
        text(p, egui::pos2(card.left() + 44.0, card.top() + 86.0),
             Align2::LEFT_CENTER, &line.0, 10.0, line.1);
        if running {
            let bar = Rect::from_min_size(
                egui::pos2(card.left() + 16.0, card.bottom() - 14.0),
                egui::vec2(card.width() - 32.0, 4.0));
            index_sweep_bar(d, p, bar);
        }
    }
    let mut cy = card.bottom() + 12.0;

    // ---- 操作按钮 -------------------------------------------------------
    // 操作按钮按忙态置灰并显示进度，禁用原因紧邻按钮。
    let clearing = d.index_ops.clearing;
    // 每帧只取一次时间：egui 的 `Context` 是一把 RwLock，`input()` 要写锁，
    // 所以「取时间」必须在任何 `data_mut` 闭包**之外**（见 `index_clear_click`）。
    let now = d.ctx.input(|i| i.time);
    let armed_now = clear_label_armed(
        index_clear_armed_at(d.ctx), now, CLEAR_CONFIRM_WINDOW);
    let btns = [
        ("立即重建", "rebuild", IndexBtn::Primary, plugin_on && !clearing),
        ("取消扫描", "cancel", IndexBtn::Plain, plugin_on && running),
        (if clearing { "正在清空…" }
         else if armed_now { "确认清空" } else { "清空索引" },
         "clear", IndexBtn::Danger, plugin_on && !clearing),
        ("释放内存", "release", IndexBtn::Plain, plugin_on && !clearing),
    ];
    let bw = ((width - 3.0 * 8.0) / 4.0).clamp(56.0, 124.0);
    let mut reason = if !d.index_available { "索引组件缺失：找不到 zenfile_plugins.dll" }
        else if !plugin_on { "索引插件已关闭：先在「插件」页启用「全盘索引搜索」" }
        else if clearing { "正在清空索引（后台线程），界面保持可用…" }
        else if !running { "取消扫描：仅在扫描进行中可用" }
        else { "" };
    for (i, (label, key, style, enabled)) in btns.iter().enumerate() {
        let r = Rect::from_min_size(
            egui::pos2(x + bw * i as f32 + 8.0 * i as f32, cy),
            egui::vec2(bw, 28.0));
        if !r.intersects(clip) { continue; }
        if index_button(d, ui, p, r, label, &format!("index-{key}"), *style, *enabled) {
            match *key {
                "rebuild" => emit(d, Action::RebuildIndex),
                "cancel" => emit(d, Action::SetPluginSetting {
                    plugin: "zenfile.index".into(),
                    key: "__index/cancel".into(), value: String::new(),
                }),
                "release" => {
                    // 释放只是把常驻索引表还给系统（不删快照），切到全盘搜索
                    // 或重启时会自动重新 load，所以不需要二次确认。
                    emit(d, Action::SetPluginSetting {
                        plugin: "zenfile.index".into(),
                        key: "__index/release".into(), value: String::new(),
                    });
                }
                "clear" => {
                    // 首次点击只「上膛」，4 秒内再点一次才真的删快照。
                    // 判定与两次状态迁移各自只碰一次 `Context` 锁。
                    if index_clear_click(d.ctx, now) { emit(d, Action::ClearIndex); }
                }
                _ => {}
            }
        }
    }
    // 确认态超时需重读本帧状态，避免用帧首旧值清掉刚上的膛。
    // 第二次点击必须能读到上膛状态，否则确认流程无法完成。
    if let Some(at) = index_clear_armed_at(d.ctx) {
        let live = clear_label_armed(Some(at), now, CLEAR_CONFIRM_WINDOW);
        if live {
            // 确认态用脉冲提亮，提示「这一下会真的删」。
            let pulse = 0.5 + 0.5 * ((now - at) * std::f64::consts::TAU / 1.1).sin() as f32;
            let glow = Rect::from_min_size(
                egui::pos2(x + (bw + 8.0) * 2.0, cy), egui::vec2(bw, 28.0));
            if glow.intersects(clip) {
                p.rect_filled(glow, CornerRadius::same(6),
                              anim::dim(t.danger, 0.10 + 0.14 * pulse));
            }
            if reason.is_empty() { reason = "清空索引会删除快照文件，需再点一次确认"; }
            set_repaint_soon(d);
        } else if at != 0.0 {
            // 过期：撤回上膛（写 0.0 免得每帧都重写同一个值）。
            index_set_clear_armed_at(d.ctx, 0.0);
        }
    }
    // 禁用原因写在按钮右侧的空白里（按钮用固定宽度，剩余空间才够放一行说明）。
    let used = bw * 4.0 + 8.0 * 3.0;
    let reason_w = (width - used - 12.0).max(0.0);
    if !reason.is_empty() && reason_w > 48.0 {
        text(p, egui::pos2(x + used + 10.0, cy + 14.0), Align2::LEFT_CENTER,
             &fit(p, reason, 10.0, reason_w), 10.0, t.text_faint);
    }
    // 清空进行中：按钮条正下方走一条扫光（与卡片里的扫描进度条同一套观感），
    // 让「正在清空…」不只是静止文案。它落在 28 行高与 14px 间隙之间，不影响布局。
    if clearing {
        let bar = Rect::from_min_size(
            egui::pos2(x, cy + 28.0 + 4.0), egui::vec2(width, 3.0));
        if bar.intersects(clip) { index_sweep_bar(d, p, bar); }
    }
    cy += 28.0 + 14.0;

    // ---- 索引范围 -------------------------------------------------------
    index_section_title(d, p, x, cy, width, MonoIcon::HardDrive,
                        "索引范围", "留空 = 自动包含本机固定磁盘", t);
    cy += 30.0;
    let roots: Vec<String> = index_cfg(d, "roots", "")
        .split([';', '\n'])
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    let kinds = index_root_kinds(d, &roots);
    const ROOT_H: f32 = 38.0;
    let mut remove: Option<usize> = None;
    if roots.is_empty() {
        let hint = Rect::from_min_size(egui::pos2(x, cy), egui::vec2(width, ROOT_H));
        if hint.intersects(clip) {
            p.rect_filled(hint, CornerRadius::same(6), anim::dim(t.control_bg, 0.55));
            text(p, egui::pos2(hint.left() + 14.0, hint.center().y), Align2::LEFT_CENTER,
                 &fit(p, "还没有自定义范围：点下面的按钮添加文件夹或单个文件",
                      11.0, hint.width() - 28.0),
                 11.0, t.text_faint);
        }
        cy += ROOT_H + 8.0;
    }
    // 第一条范围行的纵向起点。行位置与退场残影共用这套坐标，所以统一取在
    // 「空列表提示」之后：列表为空时残影正好落在提示所在的那一行上。
    let rows_y = cy;
    for (i, path) in roots.iter().enumerate() {
        let r = Rect::from_min_size(
            egui::pos2(x, rows_y + i as f32 * (ROOT_H + 6.0)), egui::vec2(width, ROOT_H));
        let en = anim::enter(d.ctx, ("zf-index-root-enter", path.as_str()), 0.0, 0.22);
        let is_dir = kinds.get(path).copied().unwrap_or(true);
        if index_root_row(d, ui, p, r, path, is_dir, en, clip) { remove = Some(i); }
    }
    cy = rows_y + roots.len() as f32 * (ROOT_H + 6.0);

    // 行级退场淡出并保留路径文字，便于确认移除目标。
    let exit_id = Id::new(ROOT_EXIT_ID);
    let exit: Option<(String, usize, f64)> = d.ctx.data(|m| m.get_temp(exit_id));
    if let Some((gone, idx, at)) = exit {
        let now = d.ctx.input(|i| i.time);
        let pr = ((now - at) / 0.22) as f32;
        if pr < 1.0 {
            let gr = Rect::from_min_size(
                egui::pos2(x, rows_y + idx as f32 * (ROOT_H + 6.0)),
                egui::vec2(width, ROOT_H));
            let gr = anim::shift(gr, 0.0, 10.0 * pr);
            if gr.intersects(clip) {
                let alpha = 1.0 - pr;
                p.rect_filled(gr, CornerRadius::same(6),
                              anim::dim(t.control_hover, alpha));
                p.rect_stroke(gr, CornerRadius::same(6),
                              Stroke::new(1.0_f32, anim::dim(t.danger, alpha * 0.6)),
                              egui::StrokeKind::Inside);
                text(p, egui::pos2(gr.left() + 34.0, gr.center().y), Align2::LEFT_CENTER,
                     &fit(p, &gone, 11.5, gr.width() - 90.0), 11.5,
                     anim::dim(t.text_sub, alpha));
            }
            set_repaint_soon(d);
        } else {
            d.ctx.data_mut(|m| m.remove_temp::<(String, usize, f64)>(exit_id));
        }
    }
    if let Some(i) = remove {
        let keep: Vec<String> = roots.iter().enumerate()
            .filter(|(k, _)| *k != i)
            .map(|(_, p)| p.clone()).collect();
        // 退场起始时刻须在 `data_mut` 之前读取，避免 `input()` 与写锁嵌套。
        let at = d.ctx.input(|i| i.time);
        let gone = roots[i].clone();
        index_mark_root_exit(d.ctx, gone, i, at);
        emit(d, Action::SetPluginSetting {
            plugin: "zenfile.index".into(), key: "roots".into(),
            value: keep.join(";"),
        });
    }
    // 添加按钮：文件夹 / 文件各一个（单个文件也是合法的索引根）。
    // 等待选择器期间两个按钮都置灰、文案变成「等待选择…」+ 三点跳动 ——
    // 选择器跑在独立进程/独立线程里，UI 线程一帧都不会被挡住。
    let aw = 108.0;
    let picking = d.index_ops.picking;
    // 三点跳动：0.35 s 一点、1.4 s 一轮，纯由「已用时长」推导（不需要定时器）。
    let wait_label = format!(
        "等待选择{}",
        ".".repeat(((d.index_ops.picking_secs / 0.35) as i32).rem_euclid(4) as usize));
    // 只有「正在等的那个」换成等待文案（等文件夹时文件按钮保持原文案），
    // 两个按钮都置灰，避免重复发起。
    let dir_label = if picking && d.index_ops.picking_folder {
        wait_label.as_str()
    } else { "+ 添加文件夹" };
    let file_label = if picking && !d.index_ops.picking_folder {
        wait_label.as_str()
    } else { "+ 添加文件" };
    let add_dir = Rect::from_min_size(egui::pos2(x, cy), egui::vec2(aw, 28.0));
    let add_file = add_dir.translate(egui::vec2(aw + 8.0, 0.0));
    if add_dir.intersects(clip)
        && index_button(d, ui, p, add_dir, dir_label, "index-add-dir",
                        IndexBtn::Plain, plugin_on && !picking)
    {
        emit(d, Action::SetPluginSetting {
            plugin: "zenfile.index".into(),
            key: "__index/add_root_dir".into(), value: String::new(),
        });
    }
    if add_file.intersects(clip)
        && index_button(d, ui, p, add_file, file_label, "index-add-file",
                        IndexBtn::Plain, plugin_on && !picking)
    {
        emit(d, Action::SetPluginSetting {
            plugin: "zenfile.index".into(),
            key: "__index/add_root_file".into(), value: String::new(),
        });
    }
    if picking {
        // 等待中的呼吸点：落在两个按钮右侧的说明位上，让「在等」有持续动效。
        let now = d.ctx.input(|i| i.time);
        let pulse = 0.45 + 0.55 * ((now * std::f64::consts::TAU / 1.2).sin() as f32 * 0.5 + 0.5);
        let dot = Rect::from_center_size(
            egui::pos2(x + aw * 2.0 + 16.0 + 5.0, cy + 14.0),
            egui::vec2(7.0, 7.0));
        if dot.intersects(clip) {
            p.circle_filled(dot.center(), 3.5, anim::dim(t.accent, pulse));
        }
        set_repaint_soon(d);
    }
    // 页内提示：清空 / 添加范围 / 取消的结果。占「范围变化会立刻重建索引」那一行，
    // 不新增行、不弹阻塞框；进入淡入 + 上浮，4 s 后淡出。
    let mut hint_shown = false;
    if let Some((msg, age, ok)) = d.index_ops.notice.as_ref() {
        if *age < 4.0 {
            let enter = anim::enter(d.ctx, ("zf-index-op-notice", msg.as_str()), 0.0, 0.22);
            let alpha = if *age > 3.2 { (1.0 - (*age - 3.2) / 0.8).clamp(0.0, 1.0) } else { 1.0 };
            let col = if *ok { t.accent } else { t.text_sub };
            let pos = egui::pos2(x + aw * 2.0 + 16.0, cy + 14.0 - (1.0 - enter) * 6.0);
            text(p, pos, Align2::LEFT_CENTER,
                 &fit(p, msg, 10.0, width - aw * 2.0 - 24.0),
                 10.0, anim::dim(col, alpha * enter));
            hint_shown = true;
            set_repaint_soon(d);
        }
    }
    if !hint_shown {
        text(p, egui::pos2(x + aw * 2.0 + 16.0 + 8.0, cy + 14.0), Align2::LEFT_CENTER,
             &fit(p, "范围变化会立刻重建索引", 10.0, width - aw * 2.0 - 40.0),
             10.0, t.text_faint);
    }
    cy += 28.0 + 16.0;

    // ---- 自动索引时机 ---------------------------------------------------
    index_section_title(d, p, x, cy, width, MonoIcon::Calendar, "自动索引时机",
                        "三个门全部满足才自动重建 · 手动按钮不受限制", t);
    cy += 30.0;
    // 两列：窄窗口退成一列（与设置页 3 列布局同一套思路）。
    let cols = if width >= 700.0 { 2usize } else { 1 };
    let gap = 8.0;
    let cell_w = (width - gap * (cols as f32 - 1.0)) / cols as f32;
    const ROW_H: f32 = 54.0;
    enum IdxRow {
        Toggle(&'static str, MonoIcon, &'static str, &'static str, bool),
        Choice(&'static str, MonoIcon, &'static str, &'static str),
    }
    let rows = [
        IdxRow::Toggle("auto_rebuild", MonoIcon::Refresh, "自动重建索引",
                       "关闭后只在点「立即重建」时扫描", true),
        IdxRow::Choice("rebuild_interval_min", MonoIcon::Clock, "重建间隔（分钟）",
                       "0 = 仅手动重建"),
        IdxRow::Toggle("auto_idle", MonoIcon::Eye, "仅在键鼠空闲时重建",
                       "打字、移动鼠标或文件操作进行中都会跳过", true),
        IdxRow::Choice("idle_minutes", MonoIcon::Clock, "空闲多久才算空闲",
                       "分钟；到达后仍需周期门到点"),
        IdxRow::Toggle("auto_schedule", MonoIcon::Clock, "仅在指定时间段内重建",
                       "窗口见下方时间输入", false),
        IdxRow::Toggle("default_global", MonoIcon::Search, "搜索默认走全盘索引",
                       "打开搜索框即切到全盘模式", false),
    ];
    for (i, row) in rows.iter().enumerate() {
        let r = Rect::from_min_size(
            egui::pos2(x + (i % cols) as f32 * (cell_w + gap),
                       cy + (i / cols) as f32 * (ROW_H + gap)),
            egui::vec2(cell_w, ROW_H));
        // 滚出可视区的行不参与交互：否则它们仍会吃掉 hover，滚回来时
        // 出现「没碰过却亮着」的怪状态。
        if !r.intersects(clip) { continue; }
        match row {
            IdxRow::Toggle(key, icon, label, desc, def) => {
                let on = index_cfg_on(d, key, *def);
                set_toggle(d, ui, p, r, *icon, label, desc, on,
                           Action::SetPluginSetting {
                               plugin: "zenfile.index".into(),
                               key: (*key).to_owned(),
                               value: if on { "0".to_owned() } else { "1".to_owned() },
                           });
            }
            IdxRow::Choice(key, icon, label, desc) => {
                let options = index_cfg_options(d, key);
                let current = index_cfg(d, key, "");
                if !options.is_empty() {
                    set_plugin_choice(d, ui, p, r, *icon, label, desc,
                                      "zenfile.index", key, &options, &current);
                }
            }
        }
    }
    cy += rows.len().div_ceil(cols) as f32 * (ROW_H + gap);

    // ---- 时间段 ---------------------------------------------------------
    // 两个 `HH:MM` 输入框：跨午夜与「起止相等 = 全天」的语义写在描述里，
    // 非法输入红框 + 抖动（与门控的严格解析共用 `parse_hhmm`）。
    let twr = Rect::from_min_size(egui::pos2(x, cy), egui::vec2(width, 66.0));
    let mut invalid = false;
    let mut start_new = None;
    let mut end_new = None;
    if twr.intersects(clip) {
        let on = index_cfg_on(d, "auto_schedule", false);
        p.rect_filled(twr, CornerRadius::same(7), anim::mix(t.control_bg, t.chrome, 0.35));
        p.rect_stroke(twr, CornerRadius::same(7),
                      Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
        let ir = Rect::from_min_size(
            egui::pos2(twr.left() + 14.0, twr.center().y - 10.0), egui::vec2(20.0, 20.0));
        mono_icon(d, p, MonoIcon::Clock, ir, if on { t.text } else { t.text_faint });
        // 右侧两个输入框 + 中间一个「→」：开始 → 结束。
        let fw = 78.0;
        let mid = 20.0;
        let end_r = Rect::from_min_size(
            egui::pos2(twr.right() - 12.0 - fw, twr.top() + 12.0), egui::vec2(fw, 26.0));
        let start_r = end_r.translate(egui::vec2(-(fw + mid), 0.0));
        let label_w = (start_r.left() - (twr.left() + 46.0) - 10.0).max(60.0);
        text(p, egui::pos2(twr.left() + 46.0, twr.top() + 25.0), Align2::LEFT_CENTER,
             &fit(p, "只在时间段内自动重建", 12.5, label_w), 12.5, t.text);
        text(p, egui::pos2(twr.left() + 46.0, twr.top() + 45.0), Align2::LEFT_CENTER,
             &fit(p, "支持跨午夜（22:00–03:00）· 起止相同 = 全天", 10.5, label_w),
             10.5, t.text_sub);
        text(p, egui::pos2(start_r.right() + mid * 0.5, start_r.center().y),
             Align2::CENTER_CENTER, "→", 12.0, t.text_faint);
        start_new = index_time_field(d, ui, p, start_r, "schedule_start",
                                     &index_cfg(d, "schedule_start", "02:00"),
                                     &mut invalid);
        end_new = index_time_field(d, ui, p, end_r, "schedule_end",
                                   &index_cfg(d, "schedule_end", "06:00"), &mut invalid);
        let hint = if invalid {
            ("时间格式必须是 HH:MM（例 02:30）", t.danger)
        } else {
            ("范围含开始、不含结束", t.text_faint)
        };
        text(p, egui::pos2(twr.right() - 12.0, twr.top() + 52.0), Align2::RIGHT_CENTER,
             hint.0, 10.0, hint.1);
        if invalid { set_repaint_soon(d); }
    }
    if let Some(v) = start_new {
        emit(d, Action::SetPluginSetting {
            plugin: "zenfile.index".into(), key: "schedule_start".into(), value: v });
    }
    if let Some(v) = end_new {
        emit(d, Action::SetPluginSetting {
            plugin: "zenfile.index".into(), key: "schedule_end".into(), value: v });
    }
    cy += 66.0;

    if enter < 1.0 {
        // 入场：整页盖一层 list_bg，随 enter 淡出 —— 与分区切换的 reveal 同一手法。
        p.rect_filled(clip, CornerRadius::ZERO, anim::dim(t.list_bg, 1.0 - enter));
    }
    cy - y
}

/// A settings page needs the 216 px rail plus a usable content column and a
/// body taller than the fixed 85 px header. Viewports being created or
/// resized can hand us a 160x0 rect for one frame; drawing into it produces
/// negative-width clip rects and `min > max` panics in the scrollbar clamps.
#[inline]
fn settings_rect_usable(rect: Rect) -> bool {
    rect.width() >= 276.0 && rect.height() >= 140.0
}

/// 设置页搜索串的临时槽 id（输入框的文本就活在这里）。
const SETTINGS_QUERY_ID: &str = "zf-settings-q";
/// 上一帧搜索串的快照槽 id：用来判断「查询变了，滚回顶部」。
const SETTINGS_QUERY_LAST_ID: &str = "zf-settings-q-last";

/// 搜索串是否处于「搜索态」（有非空白内容）。
///
/// 只看这一个判据：搜索态下内容区会整个换成搜索结果，分区内容不画。所以
/// 「从搜索结果跳到某个分区」必须先把搜索串清掉，否则跳过去看到的是一片空白。
fn settings_search_active(query: &str) -> bool {
    !query.trim().is_empty()
}

/// 清空设置页的搜索串（输入框内容 + 上一帧快照）。
///
/// `Action::SetSettingsSection` 跳转分区时调用：跳转语义是「看这个分区」，
/// 不是「在这个分区里继续搜」。清掉后下一帧 `settings_search_active` 为 false，
/// 分区内容正常渲染。
pub(crate) fn clear_settings_search(ctx: &egui::Context) {
    ctx.data_mut(|m| {
        m.insert_temp(egui::Id::new(SETTINGS_QUERY_ID), String::new());
        m.insert_temp(egui::Id::new(SETTINGS_QUERY_LAST_ID), String::new());
    });
}

fn draw_settings_page(
    d: &mut Draw, ui: &mut Ui, rect: Rect,
    show_hidden: bool, show_protected: bool, mode: ViewMode, sort: SortKey,
) {
    if !settings_rect_usable(rect) { return; }
    let t = d.theme;
    let painter = ui.painter().clone();
    let p = &painter;
    p.rect_filled(rect, CornerRadius::ZERO, t.list_bg);
    d.press.drag_hints.push((rect, "不可用"));

    let sec = d.settings_section.min(INTERNAL_SECTION_COUNT - 1);
    let nav = settings_nav_for(sec);
    // 分区内的当前子页下标：系统类是内容页，任务栏 / 右键菜单靠它区分高亮。
    let sub_page = settings_system_page(d.ctx);
    let sys_tab = system_tab_token(d.ctx, sec, sub_page);
    // 切换标签时把滚动位置归零，避免上一个标签的偏移带过来。
    let last_id = Id::new("zf-settings-last-sec");
    let last: (usize, usize, usize) = d.ctx.data(|m| m.get_temp(last_id))
        .unwrap_or((sec, sub_page, sys_tab));
    if last != (sec, sub_page, sys_tab) {
        d.press.settings_page_scroll = 0.0;
        // 保留上一帧测得的内容高度，切换后第一帧就能滚，不必等一次测量。
        d.ctx.data_mut(|m| m.insert_temp(last_id, (sec, sub_page, sys_tab)));
        // 从面包屑 / 搜索跳进别的分区时，左侧跟着展开它，子项不会看不见。
        if last.0 != sec { set_settings_expanded(d.ctx, nav); }
    }
    // 分类切换、子页切换与系统内嵌子页切换都要重播入场，换了必须有动画。
    let reveal = anim::since_change(d.ctx, "settings-page", (sec, sub_page, sys_tab), 0.30);

    // 左侧分区栏与顶部目录栏并存：栏用于快速切换，目录栏显示当前层级。
    let rail_w = 216.0;
    let rail = Rect::from_min_max(
        rect.min, egui::pos2(rect.left() + rail_w, rect.bottom()));
    let content = Rect::from_min_max(
        egui::pos2(rail.right(), rect.top()), rect.max);
    p.rect_filled(rail, CornerRadius::ZERO, t.chrome);
    separator(p, rail.right() - 0.5, rail.top(), rail.bottom(), t.border);

    let hi = Rect::from_min_size(
        egui::pos2(rail.left() + 18.0, rail.top() + 18.0), egui::vec2(32.0, 32.0));
    paint_icon(d, p, ColorIcon::Folder, hi);
    text(p, egui::pos2(rail.left() + 58.0, rail.top() + 30.0), Align2::LEFT_CENTER,
         "ZenFile", 14.5, t.text);
    text(p, egui::pos2(rail.left() + 58.0, rail.top() + 47.0), Align2::LEFT_CENTER,
         "设置", 10.5, t.text_sub);

    // ---- 分区栏顶部：设置搜索 -------------------------------------------
    // 设置搜索跨全部分区过滤，结果点击后跳转到对应分区。
    let qid = egui::Id::new(SETTINGS_QUERY_ID);
    let mut query: String = d.ctx.data(|m| m.get_temp(qid).unwrap_or_default());
    let field = Rect::from_min_size(
        egui::pos2(rail.left() + 12.0, rail.top() + 62.0),
        egui::vec2(rail_w - 24.0, 26.0));
    p.rect_filled(field, CornerRadius::same(6), t.control_bg);
    p.rect_stroke(field, CornerRadius::same(6),
                  Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    mono_icon(d, p, MonoIcon::Search,
              Rect::from_min_size(egui::pos2(field.left() + 7.0, field.center().y - 6.0),
                                  egui::vec2(12.0, 12.0)), t.text_faint);
    let tr = Rect::from_min_max(
        egui::pos2(field.left() + 24.0, field.top() + 4.0),
        egui::pos2(field.right() - 6.0, field.bottom() - 4.0));
    ui.put(tr, egui::TextEdit::singleline(&mut query)
        .id(egui::Id::new("zf-settings-q-input"))
        .frame(false)
        .hint_text("搜索设置…")
        .font(egui::FontId::proportional(11.5))
        .desired_width(tr.width()));
    let searching = settings_search_active(&query);
    // 查询变了就把内容区滚回顶部，否则会在结果里停在上一屏的位置。
    let last_q = egui::Id::new(SETTINGS_QUERY_LAST_ID);
    let prev_q: String = d.ctx.data(|m| m.get_temp(last_q).unwrap_or_default());
    if prev_q != query {
        d.press.settings_page_scroll = 0.0;
        d.ctx.data_mut(|m| m.insert_temp(last_q, query.clone()));
        // 命中子项标题就把左侧分类展开到它所在的位置：子项露出来，点一下就到位。
        if let Some((hit, _)) = nav_child_hit(&query) { set_settings_expanded(d.ctx, hit); }
    }
    d.ctx.data_mut(|m| m.insert_temp(qid, query.clone()));

    // 分区行文字左内距与行距：让开行首图标（父 18、子 14），节距固定。
    const RAIL_TEXT_PAD: f32 = 38.0;
    const RAIL_CHILD_TEXT_PAD: f32 = 28.0;
    const RAIL_PITCH: f32 = 48.0;
    const RAIL_CHILD_PITCH: f32 = 32.0;
    let mut ry = rail.top() + 96.0;
    let mut indicator_y = None;

    // 搜索结果**在右侧**用原来的设置卡片渲染，左侧保持分区列表不动。
    let mut search_groups: Vec<(usize, SetGroup)> = Vec::new();
    let mut search_count = 0usize;
    if searching {
        let needle = query.trim().to_lowercase();
        for (si, (slabel, _, _)) in SETTINGS_SECTIONS.iter().enumerate() {
            let whole = slabel.contains(query.trim());
            for child in nav_children_sorted(si) {
                if child.section == usize::MAX { continue; }
                // 子项标题命中 = 跳到该子页：整页的行都进结果，不留空结果。
                let scope = whole || child.label.contains(query.trim())
                    || child.desc.contains(query.trim());
                let groups = if child.section == SEC_SYSTEM {
                    // 搜索列标签本身；子页详情只在正文里出现。
                    system_page_list(child.system_page.unwrap_or(0))
                } else {
                    settings_groups(&*d, child.section, show_hidden, show_protected, mode, sort)
                };
                for g in groups {
                    let rows: Vec<SetRow> = g.rows.into_iter().filter(|row| {
                        // 大卡片（布局编辑器 / 快捷键表）塞进结果里没法用，跳过。
                        if row.full_width() { return false; }
                        if scope { return true; }
                        let (label, desc) = row.search_text();
                        label.to_lowercase().contains(&needle)
                            || desc.to_lowercase().contains(&needle)
                    }).collect();
                    if !rows.is_empty() {
                        search_count += rows.len();
                        search_groups.push((si, SetGroup {
                            title: g.title, desc: g.desc, icon: g.icon,
                            rows, bare: g.bare, ordered: g.ordered,
                        }));
                    }
                }
            }
        }
    }

    let sel = selected_child(sec, sub_page);
    let expanded = settings_expanded(d.ctx, nav);
    for (i, (label, icon, desc)) in SETTINGS_SECTIONS.iter().enumerate() {
        let internal = NAV_INTERNAL[i];
        // 显示顺序按首字母排；内容下标仍走 `nav_children` 那一份顺序。
        let children = nav_children_sorted(i);
        // 展开与收起共用一份进度：高度和透明度同步过渡，下方分类只做平滑位移。
        let open = anim::number(d.ctx, ("set-child-open", i),
                                if i == expanded { 1.0 } else { 0.0 }, 0.20);
        let rr = Rect::from_min_size(
            egui::pos2(rail.left() + 10.0, ry), egui::vec2(rail_w - 20.0, 44.0));
        let resp = ui.interact(rr, ui.id().with(("set-section", i)), Sense::click());
        let active = i == nav;
        let act = anim::fade(d.ctx, ("set-sec-active", i), active, anim::NORMAL);
        let hov = anim::fade(d.ctx, ("set-sec-hover", i),
                             resp.hovered() && !active, anim::HOVER);
        if act > 0.001 || hov > 0.001 {
            p.rect_filled(rr, CornerRadius::same(7),
                          anim::mix(anim::dim(t.row_hover, hov), t.row_selected, act));
        }
        // 分类收起时指示条留在分类行上；展开过半交给子项，切换由 anim 平滑带动。
        if active && (children.is_empty() || open < 0.5) { indicator_y = Some(rr.top() + 11.0); }
        let ir = Rect::from_min_size(
            egui::pos2(rr.left() + 12.0, rr.center().y - 9.0), egui::vec2(18.0, 18.0));
        mono_icon(d, p, *icon, ir, anim::mix(t.text_sub, t.accent, act));
        let nav_text = if internal == usize::MAX { t.text_faint } else { t.text };
        text(p, egui::pos2(rr.left() + RAIL_TEXT_PAD, rr.center().y - 7.0),
             Align2::LEFT_CENTER, label, 12.5, nav_text);
        text(p, egui::pos2(rr.left() + RAIL_TEXT_PAD, rr.center().y + 9.0),
             Align2::LEFT_CENTER, desc, 9.5, t.text_faint);
        if !children.is_empty() {
            let chev = if open > 0.5 { MonoIcon::ChevronDown } else { MonoIcon::ChevronRight };
            mono_icon(d, p, chev,
                      Rect::from_min_size(egui::pos2(rr.right() - 22.0,
                                                     rr.center().y - 6.0),
                                          egui::vec2(12.0, 12.0)), t.text_faint);
        }
        if internal != usize::MAX && released_r(d, &resp) {
            if children.is_empty() {
                emit(d, Action::SetSettingsSection(internal));
            } else {
                // 点已展开的分类 = 收起；点别的分类 = 展开并落到它的第一档子页。
                let opening = i != expanded;
                set_settings_expanded(d.ctx, if opening { i } else { NAV_COLLAPSED });
                // 子项在指针下方改变布局，同一点的下一松开不能再当成新控件点击。
                spend_click_chain(d, DOUBLE_CLICK_MS as f64 / 1000.0);
                if opening {
                    if let Some(first) = nav_children(i).first().copied() {
                        if let Some(page) = first.system_page {
                            set_settings_system_page(d.ctx, page);
                        }
                        emit(d, Action::SetSettingsSection(first.section));
                    }
                }
            }
        }
        ry += RAIL_PITCH;

        if open > 0.004 {
            let total = children.len() as f32 * RAIL_CHILD_PITCH * open;
            let clip = Rect::from_min_size(
                egui::pos2(rail.left() + 16.0, ry),
                egui::vec2(rail_w - 26.0, total));
            let cp = p.with_clip_rect(clip);
            for (ci, child) in children.iter().enumerate() {
                let cy = ry + ci as f32 * RAIL_CHILD_PITCH;
                if cy > clip.bottom() - 2.0 { break; }
                let cr = Rect::from_min_size(
                    egui::pos2(rail.left() + 26.0, cy), egui::vec2(rail_w - 36.0, 30.0));
                let cresp = ui.interact(cr, ui.id().with(("set-child", i, ci)),
                                        Sense::click());
                // 同一分区里只有被选中的那一档高亮：任务栏 / 右键菜单共用整页，
                // 光靠 section 相等会让整列一起亮。
                let child_active = sec == child.section
                    && sel.is_some_and(|s| s.label == child.label);
                let ca = anim::fade(d.ctx, ("set-child-active", i, ci),
                                    child_active, anim::NORMAL);
                let ch = anim::fade(d.ctx, ("set-child-hover", i, ci),
                                    cresp.hovered() && !child_active, anim::HOVER);
                if ca > 0.001 || ch > 0.001 {
                    cp.rect_filled(cr, CornerRadius::same(6),
                        anim::dim(anim::mix(anim::dim(t.row_hover, ch), t.row_selected, ca),
                                  open));
                }
                if child_active { indicator_y = Some(cy + 5.0); }
                mono_icon(d, &cp, child.icon,
                          Rect::from_min_size(egui::pos2(cr.left() + 8.0, cr.center().y - 7.0),
                                              egui::vec2(14.0, 14.0)),
                          anim::dim(anim::mix(t.text_sub, t.accent, ca), open));
                text(&cp, egui::pos2(cr.left() + RAIL_CHILD_TEXT_PAD, cr.center().y),
                     Align2::LEFT_CENTER, child.label, 11.0,
                     anim::dim(anim::mix(t.text, t.accent, ca), open));
                // 展开过半才接受点击：半截高的行不该被误点。
                if open > 0.6 && released_r(d, &cresp) {
                    if let Some(page) = child.system_page {
                        set_settings_system_page(d.ctx, page);
                    }
                    emit(d, Action::SetSettingsSection(child.section));
                }
            }
            ry += total;
        }
    }
    if let Some(sy) = indicator_y {
        let sy = anim::number(d.ctx, "set-rail-indicator", sy, anim::NORMAL);
        p.rect_filled(Rect::from_min_size(
            egui::pos2(rail.left() + 10.0, sy), egui::vec2(3.0, 22.0)),
            CornerRadius::ZERO, t.accent);
    }
    text(p, egui::pos2(rail.left() + 20.0, rail.bottom() - 20.0), Align2::LEFT_CENTER,
         concat!("ZenFile ", env!("CARGO_PKG_VERSION"), "  ·  MIT"), 10.0, t.text_faint);

    // ---- 固定标题 -------------------------------------------------------
    let cx = content.left() + 32.0;
    let cw = (content.width() - 64.0).max(240.0);
    let hdr_y = content.top() + 30.0 + (1.0 - reveal) * 8.0;
    // 同上：裸数字 2 在分区重排后会指向「曲线」页，把标题与副标题整段换成
    // 插件详情，所以这里也必须用 SEC_PLUGINS（mini 版为 usize::MAX，恒 false）。
    let detail_name = if sec == SEC_PLUGINS { d.plugin_detail.as_deref().and_then(|id| {
        d.plugins.all_manifests().iter().find(|m| m.id == id).map(|m| m.name.clone())
            .or_else(|| zenfile_core::plugins::marketplace().iter()
                .find(|m| m.id == id).map(|m| m.name.to_owned()))
    }) } else { None };
    let child = selected_child(sec, sub_page);
    // 系统页的内嵌子页有自己的一档标题，面包屑跟着走才不会指错页。
    let sys_tab_title = if sec == SEC_SYSTEM {
        settings_system_tab(d.ctx, sub_page).map(system_tab_label)
    } else { None };
    let title = if searching { "搜索结果".to_owned() }
        else if let Some(name) = detail_name.as_deref() { name.to_owned() }
        else if let Some((name, _)) = sys_tab_title { name.to_owned() }
        else if let Some(c) = child { c.label.to_owned() }
        else { SETTINGS_SECTIONS[nav].0.to_owned() };
    text(p, egui::pos2(cx, hdr_y), Align2::LEFT_CENTER,
         &title, 21.0, t.text);
    let subtitle: String = if searching {
        if search_count == 0 {
            format!("没有匹配「{}」的设置", query.trim())
        } else {
            format!("{} 项匹配「{}」· 可直接在本页修改", search_count, query.trim())
        }
    } else if detail_name.is_some() {
        "插件设置 · 独立页面".to_string()
    } else if let Some((_, hint)) = sys_tab_title {
        format!("{hint} · 本机实时数据")
    } else if let Some(c) = child {
        c.desc.to_string()
    } else {
        SETTINGS_SECTIONS[nav].2.to_string()
    };
    text(p, egui::pos2(cx, hdr_y + 24.0), Align2::LEFT_CENTER,
         &subtitle,
         11.5, t.text_sub);
    // 提示文字上移，给右上角的「应用 / 还原」留出一行。
    text(p, egui::pos2(content.right() - 32.0, hdr_y + 2.0), Align2::RIGHT_CENTER,
         "点击上方目录栏箭头切换分区  ·  滚轮浏览", 10.0, t.text_faint);
    // 仅在「系统集成」分区且有未应用改动时淡入；应用或还原后淡出。
    if sec == SEC_INTEGRATION {
        let av = anim::fade(d.ctx, "zf-shell-actions", d.shell_pending, 0.24);
        if av > 0.01 {
            let bw = 74.0_f32;
            let by = hdr_y + 16.0;
            let ok_r = Rect::from_min_size(
                egui::pos2(content.right() - 32.0 - bw, by),
                egui::vec2(bw, 26.0));
            let restore_r = ok_r.translate(egui::vec2(-(bw + 8.0), 0.0));
            for (r, label, action, primary) in [
                (restore_r, "还原", Action::RestoreShellIntegration, false),
                (ok_r, "应用", Action::ApplyShellIntegration, true),
            ] {
                let resp = ui.interact(r, Id::new(("zf-shell-btn", label)),
                                      Sense::click());
                let hv = anim::fade(d.ctx, ("zf-shell-btn-h", label),
                                    resp.hovered(), anim::HOVER);
                let bg = if primary {
                    anim::mix(t.accent, Color32::WHITE, hv * 0.16)
                } else { anim::mix(t.control_bg, t.control_hover, hv) };
                p.rect_filled(r, CornerRadius::same(6), anim::dim(bg, av));
                text(p, r.center(), Align2::CENTER_CENTER, label, 11.0,
                     anim::dim(if primary { t.on_accent } else { t.text }, av));
                if av > 0.75 && released_r(d, &resp) { emit(d, action); }
            }
        }
    }
    let hdr_bottom = hdr_y + 46.0;
    p.line_segment(
        [egui::pos2(cx, hdr_bottom), egui::pos2(cx + cw, hdr_bottom)],
        Stroke::new(1.0_f32, t.divider));

    // ---- 可滚动内容区 ---------------------------------------------------
    let body = Rect::from_min_max(
        egui::pos2(content.left(), hdr_bottom + 1.0), content.max);
    let bp = p.with_clip_rect(body);
    let max_scroll = (d.press.settings_page_max - body.height() + 12.0).max(0.0);
    let mut target = d.press.settings_page_scroll.clamp(0.0, max_scroll);
    let (wheel, pointer, ctrl) = d.ctx.input(|i| (
        i.smooth_scroll_delta.y, i.pointer.latest_pos(), i.modifiers.ctrl));
    // 与资源管理器文件列表完全一致：egui 的 ScrollArea 把
    // `smooth_scroll_delta` 直接减到偏移上，消费后清零。这里不再自造倍率
    // 或二次缓动，否则同一滚轮在两处速度不同。快捷键页自带可滚动表格，
    // 那一页由表格自己消费滚轮。
    let can_scroll = max_scroll > 0.5 && sec != SEC_SHORTCUTS;
    let in_detail = pointer.and_then(|q| d.press.plugin_detail_rect
        .map(|r| r.contains(q))).unwrap_or(false);
    if can_scroll && !in_detail && !ctrl
        && pointer.is_some_and(|q| body.contains(q)) && wheel.abs() > 0.01 {
        target = (target - wheel).clamp(0.0, max_scroll);
        d.ctx.input_mut(|i| {
            i.smooth_scroll_delta.y = 0.0;
            i.raw_scroll_delta.y = 0.0;
        });
    }
    // 平滑已由 egui 的 smooth_scroll_delta 完成，不能再叠 anim::follow。
    let mut scroll = target.clamp(0.0, max_scroll);

    // 右侧滚动条（可拖动）
    if max_scroll > 0.5 {
        let track = Rect::from_min_size(
            egui::pos2(content.right() - SCROLL_GUTTER - 4.0, body.top() + 8.0),
            egui::vec2(4.0, (body.height() - 16.0).max(20.0)));
        p.rect_filled(track, CornerRadius::same(2), anim::dim(t.divider, 0.65));
        let thumb_h = (track.height() * body.height()
            / (d.press.settings_page_max.max(body.height())))
            .clamp(30.0, track.height().max(30.0));
        let frac = scroll / max_scroll;
        let thumb = Rect::from_min_size(
            egui::pos2(track.left(), track.top() + (track.height() - thumb_h) * frac),
            egui::vec2(4.0, thumb_h));
        let sb = ui.interact(track, ui.id().with("zf-settings-scrollbar"),
                             Sense::click_and_drag());
        let sh = anim::fade(d.ctx, "zf-settings-scrollbar-h",
                            sb.hovered() || sb.dragged(), anim::HOVER);
        p.rect_filled(thumb, CornerRadius::same(2),
                      anim::mix(anim::mix(t.text_faint, t.accent, 0.35), t.accent, sh));
        if sb.dragged() {
            if let Some(q) = pointer {
                let f = ((q.y - track.top() - thumb_h * 0.5)
                    / (track.height() - thumb_h).max(1.0)).clamp(0.0, 1.0);
                target = f * max_scroll;
                scroll = target;
            }
        }
    }
    d.press.settings_page_scroll = target;

    let base_y = body.top() + 12.0;
    let draw_y = base_y - scroll;
    // 产品决策（2026-11-16）：每个设置项占一列，一行三个。
    // 普通项不因文字长而扩列或独占整行；只有材质/背景/布局/快捷键等大卡片整行。
    let cols = 3usize;
    let content_h = if sec == SEC_CLOUD && !searching {
        draw_cloud_settings_page(d, ui, &bp, body, cx, cw, draw_y)
    } else if sec == SEC_INDEX && !searching {
        // mini 版没有索引分区（SEC_INDEX 为 usize::MAX，此分支不可达）。
        #[cfg(feature = "plugins")]
        {
            let h = draw_index_settings_page(d, ui, &bp, body, cx, cw, draw_y);
            h
        }
        #[cfg(not(feature = "plugins"))]
        {
            0.0
        }
    } else if sec == SEC_PLUGINS && !searching {
        // mini 版没有插件分区（SEC_PLUGINS 为 usize::MAX，此分支不可达）。
        #[cfg(feature = "plugins")]
        {
            plugins_page::draw(d, ui, &bp, cx, cw, draw_y, body)
        }
        #[cfg(not(feature = "plugins"))]
        {
            0.0
        }
    } else {
        let groups: Vec<(usize, SetGroup)> = if searching {
            std::mem::take(&mut search_groups)
        } else {
            settings_groups(d, sec, show_hidden, show_protected, mode, sort)
                .into_iter().map(|g| (sec, g)).collect()
        };
        let mut gy = draw_y;
        for (gi, (gsec, g)) in groups.iter().enumerate() {
            let gh = g.height(cols, body.height(), cw, p);
            let gr = Rect::from_min_size(egui::pos2(cx, gy), egui::vec2(cw, gh));
            render_group(d, ui, &bp, g, gr, cols, *gsec, gi, body.height(), body);
            gy += gh + 16.0;
        }
        gy - draw_y
    };
    d.press.settings_page_max = content_h + 12.0;

    if reveal < 1.0 {
        p.rect_filled(content, CornerRadius::ZERO,
                      anim::dim(t.list_bg, 1.0 - reveal));
    }
}

#[cfg(test)]
mod settings_rail_icon_tests {
    /// `draw_settings_page` 的函数体，用于源码级契约断言。
    fn page_body() -> &'static str {
        let src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"),
                                       "/src/ui/inc/ui_08.rs"));
        // 切到测试段之前：断言字面量不能来自本模块自身。
        let impl_end = src.find("mod settings_rail_icon_tests")
            .expect("缺少 settings_rail_icon_tests");
        let src = &src[..impl_end];
        let start = src.find("fn draw_settings_page").expect("缺少 draw_settings_page");
        &src[start..]
    }

    /// 分区栏行首必须画图标：父项走 SETTINGS_SECTIONS、子项走 NavChild::icon。
    #[test]
    fn rail_rows_draw_icons() {
        let body = page_body();
        assert!(body.contains("let ir = Rect::from_min_size("), "父项图标矩形缺失");
        assert!(body.contains("mono_icon(d, p, *icon, ir,"), "父项未画分区图标");
        assert!(body.contains("mono_icon(d, &cp, child.icon,"), "子项未画子页图标");
        assert!(body.contains("(18.0, 18.0)"), "父项图标不是 18");
        assert!(body.contains("(14.0, 14.0)"), "子项图标不是 14");
        assert!(body.contains("mono_icon(d, p, chev,"), "展开箭头不是装饰，不能删");
        assert!(body.contains("mono_icon(d, p, MonoIcon::Search"),
                "搜索框图标不是装饰，不能删");
    }

    /// 图标缩进：文字左缘回到图标右侧，父项 38，子项 28。
    #[test]
    fn rail_text_origins_clear_icons() {
        let body = page_body();
        assert!(body.contains("RAIL_TEXT_PAD: f32 = 38.0"), "父项文字内距不是 38");
        assert!(body.contains("RAIL_CHILD_TEXT_PAD: f32 = 28.0"), "子项文字内距不是 28");
        assert!(!body.contains("rr.left() + 38.0"), "父项文字起点未走常量");
        assert!(!body.contains("cr.left() + 28.0"), "子项文字起点未走常量");
    }

    /// 图标不改变节距：父项 48，子项 32。
    #[test]
    fn rail_row_pitch_is_unchanged() {
        let body = page_body();
        assert!(body.contains("RAIL_PITCH: f32 = 48.0"), "父项节距不是 48");
        assert!(body.contains("RAIL_CHILD_PITCH: f32 = 32.0"), "子项节距不是 32");
        assert!(body.contains("ry += RAIL_PITCH"), "父项推进未走常量");
        assert!(body.contains("children.len() as f32 * RAIL_CHILD_PITCH * open"),
                "子项总高未走常量");
        assert!(body.contains("ci as f32 * RAIL_CHILD_PITCH"), "子项行距未走常量");
        assert!(!body.contains("ry += 48.0"), "父项又写死 48");
        assert!(!body.contains("* 32.0 * open"), "子项又写死 32");
    }
}

