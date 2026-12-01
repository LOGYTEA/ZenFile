fn draw_prop_footer(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    view: &PropertiesView,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    let ro = view.draft_readonly;
    let hi = view.draft_hidden;
    let dirty = ro != view.readonly || hi != view.hidden;
    // 个性化: the icon draft is applied by THESE buttons, never by the
    // preset grid. An independent "应用图标" button used to duplicate this.
    let icon_draft = read_draft(d, view);
    let icon_dirty = view.is_dir && view.stat.as_ref()
        .map(|s| icon_draft.icon_file != s.icon.file || icon_draft.icon_index != s.icon.index)
        .unwrap_or(false);
    let enabled = dirty || icon_dirty;
    let bw = 84.0;
    let bh = 32.0;
    let gap = 8.0;
    let ok_r = Rect::from_min_size(
        egui::pos2(r.right() - PAD - bw, r.center().y - bh * 0.5), egui::vec2(bw, bh));
    let apply_r = Rect::from_min_size(
        egui::pos2(ok_r.left() - gap - bw, ok_r.top()), egui::vec2(bw, bh));
    let cancel_r = Rect::from_min_size(
        egui::pos2(apply_r.left() - gap - bw, ok_r.top()), egui::vec2(bw, bh));
    if dbutton(d, ui, p, cancel_r, "取消", false, true, "prop", "cancel") {
        actions.push(Action::CloseProperties);
    }
    let commit = |close: bool| Action::CommitProperties {
        path: view.path.clone(), readonly: ro, hidden: hi,
        write_attributes: dirty,
        icon: if icon_dirty { Some((icon_draft.icon_file.clone(), icon_draft.icon_index)) } else { None },
        close,
    };
    if dbutton(d, ui, p, apply_r, "应用", false, enabled, "prop", "apply") {
        actions.push(commit(false));
    }
    if dbutton(d, ui, p, ok_r, "确定", true, true, "prop", "ok") {
        actions.push(commit(true));
    }
    let note_w = (cancel_r.left() - r.left() - PAD - 12.0).max(40.0);
    text(p, egui::pos2(r.left() + PAD, r.center().y - 9.0), Align2::LEFT_CENTER,
         &fit(p, "统计上限 20000 项 · 大文件夹在后台统计", 9.5, note_w), 9.5, t.text_faint);
    let (status, c) = if icon_dirty {
        ("图标待应用 · 点击 应用 或 确定", t.accent)
    } else if dirty {
        ("有未应用的更改", t.accent)
    } else if view.tab == 1 || view.tab == 2 {
        ("此页使用独立的应用按钮生效", t.text_faint)
    } else {
        ("所有更改均已保存", t.text_faint)
    };
    p.circle_filled(egui::pos2(r.left() + PAD + 3.0, r.center().y + 9.0), 3.0, c);
    text(p, egui::pos2(r.left() + PAD + 12.0, r.center().y + 9.0), Align2::LEFT_CENTER,
         &fit(p, status, 9.5, note_w), 9.5, c);
    actions
}

/// Remembers which page the tab strip is travelling FROM so a 0→2 jump can
/// be drawn as a real slide through the skipped page 1.
#[derive(Clone, Copy, Debug)]
struct FlipState {
    from: u8,
    to: u8,
    start: f64,
    compact: bool,
}

/// One tab page, with its painter taken from the Ui it is actually drawn in
/// (the flip draws several pages in separate scoped Uis).
fn draw_prop_page(
    d: &mut Draw, ui: &mut Ui, body: Rect,
    view: &PropertiesView, name: &str, page: u8,
) -> Vec<Action> {
    let p = ui.painter().clone();
    let p = &p;
    let share_count = view.stat.as_ref().map(|s| s.share.shares.len()).unwrap_or(0);
    let acl_count = view.stat.as_ref().map(|s| s.acl.entries.len()).unwrap_or(0);
    let content_h = match page {
        0 => if view.is_drive { 1180.0 } else if view.is_dir { 840.0 } else { 660.0 },
        1 => 14.0 + 244.0 + 10.0 + (54.0 + share_count as f32 * 36.0).clamp(96.0, 420.0) + 10.0 + 78.0 + 14.0,
        2 => 14.0 + 100.0 + 10.0 + (60.0 + acl_count as f32 * 28.0).max(112.0) + 10.0 + 236.0 + 14.0,
        _ => body.height(),
    };
    egui::ScrollArea::vertical()
        .id_salt(("zf-prop-scroll", view.page_gen, page))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let content = Rect::from_min_size(body.min,
                egui::vec2(body.width(), content_h.max(body.height())));
            match page {
                1 => draw_share_tab(d, ui, p, content, view, name),
                2 => draw_security_tab(d, ui, p, content, view, name),
                3 => draw_personalize_tab(d, ui, p, content, view, name),
                _ => draw_general_tab(d, ui, p, content, view, name),
            }
        }).inner
}

fn draw_properties_content(
    d: &mut Draw, ui: &mut Ui, rect: Rect,
    view: &PropertiesView, name: &str, close_action: Action,
) -> Vec<Action> {
    let t = d.theme;
    let p = ui.painter().clone();
    let p = &p;
    let w = rect.width();
    let title_r = Rect::from_min_size(rect.min, egui::vec2(w, PROP_TITLE_H));
    let tabs_r = Rect::from_min_size(egui::pos2(rect.left(), title_r.bottom()),
                                    egui::vec2(w, PROP_TAB_H));
    let foot_r = Rect::from_min_size(
        egui::pos2(rect.left(), rect.bottom() - PROP_FOOT_H), egui::vec2(w, PROP_FOOT_H));
    let body_r = Rect::from_min_max(
        egui::pos2(rect.left(), tabs_r.bottom()), egui::pos2(rect.right(), foot_r.top()));
    p.rect_filled(rect, CornerRadius::ZERO, t.surface);
    p.rect_filled(foot_r, CornerRadius::ZERO, t.chrome);
    hline(p, rect.left(), rect.right(), foot_r.top() + 0.5, t.border);
    p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, t.border),
                  egui::StrokeKind::Inside);

    // --- horizontal page-flip state ----------------------------------------
    // Duration grows with the index gap: 0→1 = 0.30 s, 0→2 = 0.44 s,
    // 0→3 = 0.58 s. The strip slides continuously, so every skipped page is
    // actually painted while it passes the viewport ("越过隔开那几页的画面").
    let now = d.ctx.input(|i| i.time);
    // Scoped per window instance, so reopening Properties never replays a
    // stale flip left over from the previous window.
    let flip_id = Id::new(("zf-prop-flip", view.page_gen));
    let mut fs: FlipState = d.ctx.data(|m| m.get_temp::<FlipState>(flip_id)
        .unwrap_or(FlipState {
            from: view.tab, to: view.tab, start: now - 10.0,
            compact: view.compact.open,
        }));
    if fs.compact != view.compact.open {
        // Entering / leaving the compression sub-panel uses the vertical
        // reveal below; it is not one of the four tab pages.
        fs = FlipState {
            from: view.tab, to: view.tab, start: now - 10.0,
            compact: view.compact.open,
        };
    } else if fs.to != view.tab {
        fs.from = fs.to;
        fs.to = view.tab;
        fs.start = now;
    }
    d.ctx.data_mut(|m| m.insert_temp(flip_id, fs));
    let dist = (fs.from as i32 - fs.to as i32).unsigned_abs() as usize;
    let flip_secs = 0.18 + dist.saturating_sub(1) as f32 * 0.05;
    let fp = ((now - fs.start) as f32 / flip_secs.max(0.001)).clamp(0.0, 1.0);
    let flipping = dist > 0 && fp < 1.0 && !view.compact.open;

    let mut actions = dtitlebar(d, ui, p, title_r, "prop", MonoIcon::Info,
                                "属性", name, None, close_action);
    actions.extend(draw_prop_tabs(d, ui, p, tabs_r, view.tab, flip_secs));

    // Compression-panel transitions keep the shorter vertical slide + veil.
    // 按窗口实例隔离：旧代码用固定 key 在根 ctx 上共享 since_change 状态，
    // 多开属性窗口时一个窗口切页就会让另一个窗口也蒙上半透明遮罩（整体变灰）。
    // 用 page_gen 把动画状态限定到本窗口。
    let reveal = anim::since_change(d.ctx, ("prop-page-reveal", view.page_gen),
                                    (view.tab, view.compact.open), anim::SLOW);
    let vertical = if flipping { 1.0 } else { reveal };

    if flipping {
        let e = anim::ease_in_out(fp);
        let pw = body_r.width();
        // At p=0 page `from` sits at x=0; at p=1 page `to` sits at x=0.
        let translate = -(fs.from as f32) * pw
            + (fs.from as f32 - fs.to as f32) * pw * e;
        let lo = fs.from.min(fs.to) as usize;
        let hi = fs.from.max(fs.to) as usize;
        for i in lo..=hi {
            let shifted = body_r.translate(egui::vec2(i as f32 * pw + translate, 0.0));
            if shifted.right() <= body_r.left() + 0.5
                || shifted.left() >= body_r.right() - 0.5 { continue; }
            let active = i == fs.to as usize;
            let saved_inert = d.inert;
            if !active { d.inert = true; }
            let inner = ui.allocate_new_ui(
                egui::UiBuilder::new().max_rect(shifted)
                    .id_salt(("zf-prop-page", i)),
                |child| {
                    child.set_clip_rect(body_r);
                    draw_prop_page(d, child, shifted, view, name, i as u8)
                });
            d.inert = saved_inert;
            // A travelling page is a picture, not a control: only the
            // destination page may emit actions.
            if active { actions.extend(inner.inner); }
        }
        // Seam shading makes the passing page edges readable as separate
        // sheets rather than one smeared canvas.
        for k in (lo + 1)..=hi {
            let x = body_r.left() + (k as f32 * pw + translate);
            if x > body_r.left() + 2.0 && x < body_r.right() - 2.0 {
                p.rect_filled(
                    Rect::from_min_size(egui::pos2(x - 2.0, body_r.top()),
                                        egui::vec2(4.0, body_r.height())),
                    CornerRadius::ZERO, anim::dim(t.shadow, 0.55));
            }
        }
        d.ctx.request_repaint_after(Duration::from_millis(16));
    } else {
        let slide = (1.0 - vertical) * 12.0;
        let animated_body = body_r.translate(egui::vec2(0.0, slide));
        if view.compact.open {
            actions.extend(draw_compact_panel(d, ui, p, animated_body, view));
        } else {
            actions.extend(draw_prop_page(d, ui, animated_body, view, name, view.tab));
        }
    }
    if vertical < 0.999 {
        p.rect_filled(body_r, CornerRadius::ZERO,
                      anim::dim(t.surface, (1.0 - vertical) * 0.92));
    }
    actions.extend(draw_prop_footer(d, ui, p, foot_r, view));
    // --- 插件 PropertyPage 扩展点：属性窗口中的可见入口 ---
    {
        use zenfile_core::plugins::ExtensionPoint;
        let pages = d.plugins.active_contributions(ExtensionPoint::PropertyPage).len();
        if pages > 0 {
            let br = Rect::from_min_size(
                egui::pos2(tabs_r.right() - 104.0, tabs_r.top() + 5.0),
                egui::vec2(96.0, PROP_TAB_H - 10.0));
            let resp = ui.interact(br, ui.id().with("prop-ext"), Sense::click());
            p.rect_filled(br, CornerRadius::same(5), anim::dim(t.accent, 0.16));
            text(p, br.center(), Align2::CENTER_CENTER,
                 &format!("扩展 {pages} 页"), 10.5, t.accent);
            if released_r(d, &resp) { actions.push(Action::OpenExtensions); }
        }
    }
    // Modal layer: the self-drawn file picker replaces the OS "Open" dialog.
    // Only ONE of the two modals is interactive at a time, so their raw input
    // fallbacks can never both consume the same pointer release.
    if d.picker.as_ref().map(|p| p.owner == view.path).unwrap_or(false) {
        actions.extend(draw_file_picker(d, ui, rect, view));
    } else {
        actions.extend(draw_hash_verify(d, ui, rect, view));
    }
    actions
}

pub(super) fn draw_properties_window(d: &mut Draw, ctx: &Context) {
    // Several Properties windows can be open at once; each gets its own
    // viewport keyed by instance id and routes its controls to itself via
    // `FocusProperty`, so opening a second never overwrites the first.
    let views = std::mem::take(&mut d.properties);
    // 防御：同一帧里相同 key 只画一个视口。若 instance_id 重复导致两窗口
    // 共用同一 ViewportId，eframe 会把两次 show_viewport_immediate 的内容
    // 渲染进同一个 OS 窗口，表现为互相叠加、整体变灰/半透明、控件互相 inert。
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for view in views.iter() {
        let name = folder_name(&view.path);
        let title = format!("{name} 属性");
        let pos = view.pos;
        let close = Action::CloseProperties;
        let key = format!("zf-properties-viewport-{}", view.instance_id);
        if !seen.insert(key.clone()) { continue; }
        let actions = show_dialog(
            d, ctx, &key, &title, [PROP_W, PROP_H], pos, close.clone(), true,
            |d, ui, rect| draw_properties_content(d, ui, rect, view, &name, close.clone()),
        );
        // Focus THIS window first so every subsequent control below targets it.
        emit(d, Action::FocusProperty { path: view.path.clone() });
        for a in actions { emit(d, a); }
    }
    d.properties = views;
}

// ---------------------------------------------------------------------------
// File-operation progress
// ---------------------------------------------------------------------------

struct OpSnap {
    id: u64,
    kind: OpKind,
    label: String,
    detail: String,
    frac: f32,
    done: u64,
    total: u64,
    counting: bool,
    unit: OpUnit,
    files_done: usize,
    files_total: usize,
    paused: bool,
    cancelled: bool,
    secs: f32,
    finished: bool,
    error: Option<String>,
    policy: zenfile_core::model::CopyPolicy,
    effective: zenfile_core::model::CopyPolicy,
    thread_limit: usize,
}

fn op_verb(kind: OpKind) -> (&'static str, MonoIcon) {
    match kind {
        OpKind::Copy => ("复制", MonoIcon::Copy),
        OpKind::Move => ("移动", MonoIcon::Cut),
        OpKind::Delete => ("删除", MonoIcon::Delete),
        OpKind::NewFolder => ("新建", MonoIcon::FolderAdd),
        OpKind::Download => ("下载", MonoIcon::Cloud),
        OpKind::RecycleRestore => ("还原", MonoIcon::Refresh),
        OpKind::RecyclePurge | OpKind::RecycleEmpty => ("删除", MonoIcon::Delete),
    }
}

fn op_failed(error: Option<&str>, cancelled: bool) -> bool {
    error.is_some() && !cancelled
}

fn op_heading(verb: &str, cancelled: bool, finished: bool, error: Option<&str>) -> String {
    if cancelled {
        if finished { "已取消".into() } else { "正在停止".into() }
    } else if error.is_some() { format!("{verb}失败") }
    else if finished { format!("{verb}完成") }
    else { format!("正在{verb}") }
}

fn op_status(error: Option<&str>, cancelled: bool, paused: bool,
             finished: bool, counting: bool) -> &'static str {
    if cancelled {
        if finished { "已取消，已处理的部分不会回滚" } else { "正在停止…" }
    } else if error.is_some() { "操作失败" }
    else if finished { "已完成" }
    else if paused { "已暂停" }
    else if counting { "正在统计…" }
    else { "正在处理" }
}

/// 剩余时间的人话写法。
fn fmt_eta(secs: f32) -> String {
    if !secs.is_finite() || secs < 0.0 { return "正在计算".to_owned(); }
    if secs < 1.0 { return "即将完成".to_owned(); }
    if secs < 60.0 { return format!("剩余 {:.0} 秒", secs); }
    if secs < 3600.0 { return format!("剩余 {:.0} 分钟", secs / 60.0); }
    format!("剩余 {:.1} 小时", secs / 3600.0)
}

/// 统计卡片里的短写法，避免把「剩余 XX 秒」塞进窄卡片。
fn fmt_eta_short(secs: f32) -> String {
    if !secs.is_finite() || secs < 0.0 { return "—".to_owned(); }
    if secs < 1.0 { return "< 1 秒".to_owned(); }
    if secs < 60.0 { return format!("{:.0} 秒", secs); }
    if secs < 3600.0 { return format!("{:.0} 分钟", secs / 60.0); }
    format!("{:.1} 小时", secs / 3600.0)
}

/// 进度数值按计量单位格式化：复制/移动是字节，回收站任务是条目。
fn fmt_amount(v: u64, unit: OpUnit) -> String {
    match unit {
        OpUnit::Bytes => crate::loader::format_size(v),
        OpUnit::Items => format!("{v} 项"),
    }
}

/// 速率与图例共用 `opchart::fmt_value`，同一个数字在窗口里只允许有一种写法：
/// 自己再搓一份 `/s` 格式化，迟早会出现统计卡「4.0 KB/s」、图例「3.9 KB/s」。
fn fmt_rate(v: f32, unit: OpUnit) -> String {
    match unit {
        OpUnit::Bytes => opchart::fmt_value(opchart::Unit::Bytes, v),
        OpUnit::Items => opchart::fmt_value(opchart::Unit::Count, v),
    }
}

/// 单一 ETA 决策点。速度为零时只在最初 1.5 秒显示「正在计算」，之后明确
/// 给出「等待中」，不再让文案永久停在「正在计算」。
fn op_eta(secs: f32, remaining: f32, speed: f32,
          finished: bool, paused: bool, cancelled: bool) -> String {
    if cancelled {
        return if finished { "已取消".to_owned() } else { "正在停止".to_owned() };
    }
    if finished { return "已完成".to_owned(); }
    if paused { return "已暂停".to_owned(); }
    if speed <= 0.0001 {
        return if secs < 1.5 { "正在计算".to_owned() } else { "等待中".to_owned() };
    }
    fmt_eta(remaining / speed)
}

/// 每帧送给 `opchart::record` 的系统侧数据，同时承载连续进度模型。
///
/// 旧实现用 50ms 窗口对 u64 计数器做差分求速率：计数器只在「完成一项」时
/// 才动，窗口内的增量因此是一串 0 / 1 / 3 / 12 的整数跳变，算出来的速率
/// 天然是方块波，再经过 EMA 也只是方块波的低频版本——这就是「一帧一帧
/// 更新」的来源。现在改由 `opchart::ProgressView`（临界阻尼二阶跟随）
/// 每帧推进：位置与速率都是时间上连续的，即使这一帧真值没变，曲线也在
/// 按当前速率继续前进，视觉上等同于垂直同步下的连续更新。
#[derive(Clone, Default)]
struct OpSampleState {
    view: opchart::ProgressView,
    /// 文件计数单独一套连续模型。「操作数」序列量的是每秒文件数，和
    /// 「速度」序列（字节/秒或条目/秒）量纲不同，共用一条速率会在字节型
    /// 任务里把「项/s」写成几十万。
    files: opchart::ProgressView,
    /// 上一帧推进得到的连续速率（单位/秒），直接喂给速度曲线。
    speed: f32,
    ops: f32,
}

impl OpSampleState {
    /// 推进一帧，返回 (连续速率, 每秒文件数, 连续进度比例)。
    ///
    /// `total` 为 0（字节任务还在统计目录大小）时比例返回 0，由调用方把
    /// 文案切成「统计中」；速率仍然有效，曲线照常走。
    fn advance(&mut self, now: f64, done: u64, total: u64, files: u64,
               sampling: bool) -> (f32, f32, f32) {
        let (_, rate) = self.view.advance(now, done, sampling);
        let (_, file_rate) = self.files.advance(now, files, sampling);
        self.speed = if sampling { rate.max(0.0) } else { 0.0 };
        self.ops = if sampling { file_rate.max(0.0) } else { 0.0 };
        (self.speed, self.ops, self.view.fraction(total as f32))
    }
}

/// 一帧的系统侧采样：全盘吞吐求和、整机 CPU、文件操作个数/秒。
/// `sysmon::refresh(false)` 自带 800ms 节流，多窗口重复调用不会变成热点；
/// 没有快照时记 0，曲线会贴着下沿走一段而不是直接断线。
/// 系统侧指标的采样间隔（秒）。曲线靠连续模型逐帧插值，采样本身不需要
/// 跟帧率；250ms 足以让 CPU / 磁盘曲线跟上趋势，又不会和 worker 抢 CPU。
const SYS_SAMPLE_SECS: f64 = 0.25;

fn op_sample(d: &Draw, o: &OpSnap, sampling: bool) -> (opchart::Sample, f32) {
    let now = d.ctx.input(|i| i.time);
    let key = Id::new(("zf-op-sample", o.id));
    let (speed, ops, frac) = d.ctx.data_mut(|m| {
        m.get_temp_mut_or_default::<OpSampleState>(key)
            .advance(now, o.done, o.total, o.files_done as u64, sampling)
    });
    // 系统侧指标只在真正采样时驱动，而且**不再每帧驱动**。
    //
    // 旧代码每帧都调一次 `procman::refresh`：它每次都会新建线程、拍一遍全系统
    // 进程快照、给每个进程开句柄读 CPU / IO / 内存，还要做最多 32 次 Shell
    // 图标提取。那是整帧里最重的调用，每秒 60 次地在文件操作期间和 worker
    // 抢 CPU——用户感受到的「清空回收站卡一会儿」就是这么来的。
    //
    // 曲线本身已经由 `ProgressView` 逐帧插值，系统指标的原始采样频率根本
    // 不需要跟帧率走：两者各自 800ms 内部节流，这里再加一道 250ms 的调用
    // 间隔，把「每秒 60 次判断」压到「每秒 4 次」。
    if sampling {
        let tick = Id::new(("zf-op-sysmon-tick", o.id));
        let due = d.ctx.data_mut(|m| {
            let last = m.get_temp_mut_or_insert_with::<f64>(tick, || 0.0);
            if now - *last >= SYS_SAMPLE_SECS {
                *last = now;
                true
            } else {
                false
            }
        });
        if due {
            crate::sysmon::refresh(false);
            crate::procman::refresh(false);
        }
    }
    let (disk_read, disk_write) = crate::sysmon::disk_throughput();
    let (disk_read, disk_write) = (disk_read as f32, disk_write as f32);
    let cpu = crate::procman::total_cpu();
    (opchart::Sample { speed, ops, disk_read, disk_write, cpu }, frac)
}

/// 图例与曲线的序列集合：只有窗口配置里勾选的序列才出现，
/// 顺序固定按 `Series::ALL`，避免同一条曲线因勾选顺序不同而换色。
fn op_legend(cfg: &opchart::OpChartCfg) -> Vec<opchart::Series> {
    opchart::Series::ALL.iter().filter(|s| cfg.on(**s)).cloned().collect()
}

/// 单条序列的数值文本。`Speed` 量的是任务自己的计数单位（复制/移动是字节，
/// 删除/新建/回收站是条目），不能一律按 opchart 固定的 `Bytes` 写，否则条目型
/// 任务的图例会显示成「150 B/s」而统计卡写着「150 项/s」；其余五条量纲由
/// opchart 定义，直接照搬。图例与悬停浮层共用这一个入口。
fn op_value_text(s: opchart::Series, unit: OpUnit, v: f32) -> String {
    if s == opchart::Series::Speed {
        fmt_rate(v, unit)
    } else {
        opchart::fmt_value(s.unit(), v)
    }
}

/// 曲线的纵向满量程：各序列独立按自身峰值归一化（磁盘 B/s 与 CPU 百分比
/// 差好几个数量级，共用一把尺子会把后三条压成贴底的直线）。加 10% 余量
/// 让峰顶不贴边，峰值为 0 或异常时按 1.0 兜底，避免除零抖动。
fn op_norm_max(peak: f32) -> f32 {
    if peak > 0.0 && peak.is_finite() { peak * 1.1 } else { 1.0 }
}

/// 曲线颜色。设置页改配色时对话框可能还开着，颜色瞬变会闪一下：用 0.18s
/// 过渡（与设置页色块同款时长），旧槽位记在临时槽里，收敛后再更新。
fn op_series_color(ctx: &Context, cfg: &opchart::OpChartCfg, id: u64,
                   s: opchart::Series) -> Color32 {
    let to = cfg.color(s);
    let slot = cfg.slot(s);
    let memo = Id::new(("zf-op-curve-slot", id, s.index()));
    let prev: Option<u8> = ctx.data(|m| m.get_temp(memo));
    // 首帧没有「上一色」可插值，直接落目标色：入场擦出已经把这层交代清楚了。
    let Some(prev) = prev else {
        ctx.data_mut(|m| m.insert_temp(memo, slot));
        return to;
    };
    if prev == slot { return to; }
    let p = anim::since_change(ctx, ("zf-op-curve-mix", id, s.index()), slot, 0.18);
    if p >= 1.0 {
        ctx.data_mut(|m| m.insert_temp(memo, slot));
        return to;
    }
    let from = opchart::PALETTE[(prev as usize).min(opchart::PALETTE.len() - 1)];
    anim::mix(from, to, p)
}

/// 图例退化的三个级别：名称+峰值 → 仅峰值 → 仅色点。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OpLegendMode { Named, Value, Dots }

/// 图例条目间距与「只留色点」时的固定条目宽度。
const OP_LEGEND_DOT_W: f32 = 16.0;
/// 尾部折叠标记「⋯N」的预留宽度。
const OP_LEGEND_FOLD_W: f32 = 22.0;

/// 图例的一帧排布：每个可见条目的绝对起始 x、退化级别、被折掉的条目数。
struct OpLegendLayout {
    xs: Vec<f32>,
    mode: OpLegendMode,
    folded: usize,
    /// 图例块左端的硬下界（标题右边界 + 8），绘制与单测都按它判合规。
    left_lim: f32,
}

fn op_offsets(ws: &[f32], start: f32) -> Vec<f32> {
    let mut out = Vec::with_capacity(ws.len());
    let mut x = start;
    for w in ws { out.push(x); x += w; }
    out
}

/// 图例排布：右对齐、三级退化、最后用 clamp 兜底。宽度全部来自实测文字，
/// 不靠「大概够」——6 条全开 + `999.9 GB/s` 级读数时即使丢掉名称也放不下，
/// 这一级就必须再退到只画色点，否则图例左端会越过标题「全程曲线」并被窗口裁掉。
fn op_legend_layout(card_r: Rect, title_w: f32, rows: &[(&str, &str)],
                    measure: impl Fn(&str, f32) -> f32) -> OpLegendLayout {
    let left_lim = card_r.left() + 12.0 + title_w + 8.0;
    let room = (card_r.right() - 12.0 - left_lim).max(0.0);
    let item_w = |name: &str, val: &str, named: bool| {
        let nm = if named { measure(name, 8.5) + 4.0 } else { 0.0 };
        6.0 + 4.0 + nm + measure(val, 9.0) + 12.0
    };
    let widths = |named: bool| -> Vec<f32> {
        rows.iter().map(|(n, v)| item_w(n, v, named)).collect()
    };
    for (mode, named) in [(OpLegendMode::Named, true), (OpLegendMode::Value, false)] {
        let w = widths(named);
        let total: f32 = w.iter().sum();
        if total <= room + 0.01 {
            let start = (card_r.right() - 12.0 - total).max(left_lim);
            let xs = op_offsets(&w, start);
            return OpLegendLayout { xs, mode, folded: 0, left_lim };
        }
    }
    // 只留色点。宽度固定，先看能否全部放下；再不行就把尾部折进「⋯N」，
    // 宁可少画几个也不侵入标题。
    let n = rows.len();
    let all = n as f32 * OP_LEGEND_DOT_W;
    if all <= room + 0.01 {
        let start = (card_r.right() - 12.0 - all).max(left_lim);
        let xs = op_offsets(&vec![OP_LEGEND_DOT_W; n], start);
        return OpLegendLayout { xs, mode: OpLegendMode::Dots, folded: 0, left_lim };
    }
    let keep = (((room - OP_LEGEND_FOLD_W).max(0.0)) / OP_LEGEND_DOT_W).floor() as usize;
    let keep = keep.min(n);
    let block = keep as f32 * OP_LEGEND_DOT_W
                + if keep < n { OP_LEGEND_FOLD_W } else { 0.0 };
    let start = (card_r.right() - 12.0 - block).max(left_lim);
    let xs = op_offsets(&vec![OP_LEGEND_DOT_W; keep], start);
    OpLegendLayout { xs, mode: OpLegendMode::Dots, folded: n - keep, left_lim }
}

/// 一帧的曲线数据。先一次性取出快照再绘制，避免绘制过程中长期持有 egui
/// 临时存储的借用（那段区间里还要画网格、悬停浮层）。
struct OpCurves {
    legend: Vec<opchart::Series>,
    /// 连续时间序列快照；横轴是实际运行秒数，不是完成百分比分箱。
    trace: opchart::Trace,
    peaks: Vec<f32>,
    /// 任务的计量单位：`Speed` 曲线画的就是它，图例文本要靠它选量词。
    unit: OpUnit,
    /// 当前完成比例（连续值），给大号百分比用。
    frac: f32,
    /// 速度序列的末端平滑读数，统计卡的「即时速度」也用它。
    speed: f32,
}

impl OpCurves {
    /// 图例读数恒为峰值。峰值是单调统计量，任务停下依然有效，而且这里是它唯一
    /// 的展示位置（统计卡的「即时速度」一停就变「—」）——所以只有「瞬时读数」
    /// 那类文案才该随 `live` 失效，不能把整条读数一起门控掉，否则任务一结束
    /// 用户反而看不到全程峰值。停止后加「（峰值）」标注，说明曲线已经冻结、
    /// 这个数是终值而不是当前速率。
    fn legend_text(&self, i: usize, live: bool) -> String {
        let peak = op_value_text(self.legend[i], self.unit, self.peaks[i]);
        if live { peak } else { format!("{peak}（峰值）") }
    }
}

fn op_curves(d: &Draw, o: &OpSnap, sampling: bool) -> OpCurves {
    let now = d.ctx.input(|i| i.time);
    let legend = op_legend(&d.cfg.op_chart);
    let (sample, frac) = op_sample(d, o, sampling);
    let key = Id::new(("zf-op-trace", o.id));
    let (trace, peaks, speed) = d.ctx.data_mut(|m| {
        let h = m.get_temp_mut_or_default::<opchart::Trace>(key);
        opchart::record(h, now, o.done, o.total, sample, sampling);
        let peaks: Vec<f32> = legend.iter().map(|s| h.stats(*s).0).collect();
        (h.clone(), peaks, h.speed())
    });
    // 统计期（分母未知）把比例压到 99% 以下：worker 已经在复制，不能让进度
    // 钉死在 0；但目录还没走完，真实比值此刻没有意义。
    let frac = if o.finished { 1.0 }
               else if o.counting { frac.min(0.99) }
               else { frac };
    OpCurves { legend, trace, peaks, unit: o.unit, frac, speed }
}

/// 唯一的可视化：全程曲线卡。横轴恒为 0%→100%，每条启用序列按自身峰值
/// 归一化后过单调三次样条，所以曲线处处平滑、过点且不过冲。
fn op_chart_card(d: &Draw, ui: &mut Ui, p: &Painter, card_r: Rect,
                 id: u64, cur: &OpCurves, live: bool) {
    use egui::{Shape, StrokeKind};
    let t = d.theme;
    let cfg = &d.cfg.op_chart;
    p.rect_filled(card_r, CornerRadius::same(8), t.chrome);
    p.rect_stroke(card_r, CornerRadius::same(8),
                  Stroke::new(1.0_f32, t.control_border), StrokeKind::Inside);

    // 入场动画：窗口首次出现时把曲线从左向右擦出、图例同时淡入。用 one-shot
    // 的 enter()（按任务 id 建键）而不是每帧重算的值，暂停 / 取消 / 完成后
    // 曲线静止但不会反复重放这段动画。
    let reveal = anim::enter(d.ctx, ("zf-op-curve-in", id), 0.0, 0.45);
    let head_y = card_r.top() + 16.0;
    text(p, egui::pos2(card_r.left() + 12.0, head_y), Align2::LEFT_CENTER,
         "全程曲线", 10.5, anim::dim(t.text, reveal.max(0.35)));

    // --- 图例：色点 + 名称 + 峰值 -----------------------------------------
    // 读数取该序列的峰值（瞬时值由统计卡的「即时速度」承担），任务停下后峰值
    // 依旧有效并带「（峰值）」标注。排布按三级退化算，几何见 op_legend_layout。
    let rows: Vec<(&'static str, String)> = cur.legend.iter().enumerate()
        .map(|(i, s)| (s.label(), cur.legend_text(i, live)))
        .collect();
    let row_refs: Vec<(&str, &str)> =
        rows.iter().map(|(n, v)| (*n, v.as_str())).collect();
    let lay = op_legend_layout(card_r, width(p, "全程曲线", 10.5), &row_refs,
                               |s, size| width(p, s, size));
    for (i, &x) in lay.xs.iter().enumerate() {
        p.circle_filled(egui::pos2(x + 3.0, head_y), 3.0,
                        anim::dim(op_series_color(d.ctx, cfg, id, cur.legend[i]),
                                  reveal));
        match lay.mode {
            OpLegendMode::Named => {
                let (name, val) = row_refs[i];
                text(p, egui::pos2(x + 10.0, head_y), Align2::LEFT_CENTER, name, 8.5,
                     anim::dim(t.text_sub, reveal));
                text(p, egui::pos2(x + 14.0 + width(p, name, 8.5), head_y),
                     Align2::LEFT_CENTER, val, 9.0, anim::dim(t.text, reveal));
            }
            OpLegendMode::Value => {
                text(p, egui::pos2(x + 10.0, head_y), Align2::LEFT_CENTER,
                     row_refs[i].1, 9.0, anim::dim(t.text, reveal));
            }
            OpLegendMode::Dots => {}
        }
    }
    if lay.folded > 0 {
        if let Some(&last) = lay.xs.last() {
            text(p, egui::pos2(last + OP_LEGEND_DOT_W, head_y), Align2::LEFT_CENTER,
                 &format!("⋯{}", lay.folded), 8.5, anim::dim(t.text_faint, reveal));
        }
    }

    // --- 绘图区：横轴是实际运行时间。起步 domain=8s，曲线只占左侧一小块；
    // 之后 domain 随 elapsed 逐帧增长，旧点被连续压向左侧，新点从右端进入。
    let plot_r = Rect::from_min_max(
        egui::pos2(card_r.left() + 12.0, card_r.top() + 34.0),
        egui::pos2(card_r.right() - 12.0, card_r.bottom() - 18.0));
    for i in 1..3 {
        let gy = plot_r.top() + plot_r.height() * i as f32 / 3.0;
        p.line_segment([egui::pos2(plot_r.left(), gy), egui::pos2(plot_r.right(), gy)],
                       Stroke::new(1.0_f32, anim::dim(t.border, 0.6)));
    }
    let domain = cur.trace.domain();
    let x_at = |sec: f32| plot_r.left()
               + plot_r.width() * (sec / domain).clamp(0.0, 1.0);
    let labels = ["0s".to_owned(), format!("{:.0}s", domain * 0.5),
                  format!("{:.0}s", domain)];
    for (i, label) in labels.iter().enumerate() {
        let x = plot_r.left() + plot_r.width() * i as f32 / 2.0;
        text(p, egui::pos2(x, card_r.bottom() - 9.0), Align2::CENTER_CENTER,
             label, 9.0, t.text_faint);
    }
    // 擦出只夹曲线本身，网格与刻度始终在位，避免整张卡一起闪。
    let wipe = Rect::from_min_max(
        plot_r.min,
        egui::pos2(plot_r.left() + plot_r.width() * reveal, plot_r.bottom()));
    let cp = p.with_clip_rect(p.clip_rect().intersect(wipe));
    let mut ends: Vec<(Pos2, Color32)> = Vec::new();
    for (i, s) in cur.legend.iter().enumerate() {
        let col = op_series_color(d.ctx, cfg, id, *s);
        let maxv = op_norm_max(cur.peaks[i]);
        let pts = cur.trace.get(*s);
        if pts.len() >= 2 {
            // 先低通去帧级噪声，再用 C² 自然三次样条逐像素取值：
            // 曲线处处连续可导、没有台阶，也不再依赖 56 格完成度分箱。
            let raw: Vec<f32> = pts.iter().map(|p| p.1).collect();
            let vals = opchart::smooth_values(&raw);
            let smooth: Vec<(f32, f32)> = pts.iter().zip(vals)
                .map(|(p, v)| (p.0, v)).collect();
            let sp = opchart::Spline::new(&smooth);
            let end_t = pts.last().map(|p| p.0.min(domain)).unwrap_or(0.0);
            if end_t > 0.0 {
                let steps = ((end_t / domain) * plot_r.width() * 1.5)
                            .max(2.0) as usize;
                let line: Vec<Pos2> = (0..=steps).map(|k| {
                    let sec = end_t * k as f32 / steps as f32;
                    let y = plot_r.bottom()
                            - (sp.at(sec) / maxv).clamp(0.0, 1.0)
                              * (plot_r.height() - 3.0);
                    egui::pos2(x_at(sec), y)
                }).collect();
                cp.add(Shape::line(line, Stroke::new(1.6_f32, col)));
                // 末端点必须落在**样条**上，不能取原始采样值：平滑之后两者
                // 会有差值，取原始值会让末端圆点偏离曲线，看起来像断了一截。
                let y = plot_r.bottom()
                        - (sp.at(end_t) / maxv).clamp(0.0, 1.0)
                          * (plot_r.height() - 3.0);
                ends.push((egui::pos2(x_at(end_t), y), col));
            }
        } else if let Some(last) = pts.last() {
            let y = plot_r.bottom()
                    - (last.1 / maxv).clamp(0.0, 1.0) * (plot_r.height() - 3.0);
            ends.push((egui::pos2(x_at(last.0.min(domain)), y), col));
        }
    }
    // 光晕先画、实心点后画，否则末端的点会被自己的光晕盖住。
    for (e, col) in &ends {
        cp.circle_filled(*e, 4.0, anim::dim(*col, 0.28));
        cp.circle_filled(*e, 2.2, *col);
    }

    // --- 悬停：竖线 + 自绘浮层 --------------------------------------------
    // 不用 egui 默认 tooltip：它的底色 / 圆角 / 字体与这个窗口的材质不同。
    let resp = ui.interact(plot_r, Id::new(("zf-op-plot", id)), Sense::hover());
    let Some(cursor) = resp.hover_pos() else { return; };
    let rel = ((cursor.x - plot_r.left()) / plot_r.width().max(1.0)).clamp(0.0, 1.0);
    let hover_sec = rel * domain;
    let vx = x_at(hover_sec);
    p.line_segment([egui::pos2(vx, plot_r.top()), egui::pos2(vx, plot_r.bottom())],
                   Stroke::new(1.0_f32, anim::dim(t.accent, 0.5)));
    let near = cur.trace.points.iter().min_by(|a, b| {
        (a.t - hover_sec).abs().partial_cmp(&(b.t - hover_sec).abs())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut lines: Vec<(Color32, String)> =
        vec![(t.accent, format!("{hover_sec:.1}s"))];
    lines.extend(cur.legend.iter().map(|s| {
        let txt = match near {
            Some(pt) => format!("{} {}", s.label(),
                                op_value_text(*s, cur.unit, pt.vals[s.index()])),
            None => format!("{} —", s.label()),
        };
        (op_series_color(d.ctx, cfg, id, *s), txt)
    }));
    let box_w = lines.iter().map(|(_, s)| width(p, s, 8.5))
                    .fold(0.0_f32, f32::max) + 23.0;
    let box_h = lines.len() as f32 * 12.0 + 8.0;
    // 浮层跟着指针走：右侧放不下就翻到左边，最后再整体夹进卡片（靠左时翻到
    // 左边会顶出左边界，只夹一侧不够）。
    let left_lim = card_r.left() + 6.0;
    let right_lim = (card_r.right() - 6.0 - box_w).max(left_lim);
    let want = if vx + 8.0 + box_w > card_r.right() - 6.0 { vx - 8.0 - box_w }
               else { vx + 8.0 };
    let bx = want.clamp(left_lim, right_lim);
    let top_lim = card_r.top() + 4.0;
    let low_lim = (card_r.bottom() - box_h - 4.0).max(top_lim);
    let box_r = Rect::from_min_size(
        egui::pos2(bx, (cursor.y - box_h / 2.0).clamp(top_lim, low_lim)),
        egui::vec2(box_w, box_h));
    p.rect_filled(box_r, CornerRadius::same(6), t.surface);
    p.rect_stroke(box_r, CornerRadius::same(6),
                  Stroke::new(1.0_f32, t.control_border), StrokeKind::Inside);
    for (i, (col, s)) in lines.iter().enumerate() {
        let ly = box_r.top() + 10.0 + i as f32 * 12.0;
        p.circle_filled(egui::pos2(box_r.left() + 8.0, ly), 2.5, *col);
        text(p, egui::pos2(box_r.left() + 15.0, ly), Align2::LEFT_CENTER,
             s, 8.5, t.text);
    }
}

/// 操作窗口的固定纵向节奏（逻辑像素）。`op_content_bottom()` 是唯一真源：
/// 单测据此保证内容区既不与页脚重叠、也没有一处多余留白。
const OP_TITLE_H: f32 = 40.0;
const OP_FOOT_H: f32 = 58.0;
const OP_PAD_TOP: f32 = 14.0;
/// 概要 / 状态+百分比 / 三项统计卡 / 曲线卡（含与页脚之间的间隙）。
/// 进度条一块已删除：全程进度只由曲线横轴与顶部大号百分比表达，
/// 窗口里不允许出现第二套进度控件。
const OP_BLOCKS: [f32; 4] = [48.0, 34.0, 60.0, 122.0];
/// 曲线卡与页脚之间留的呼吸间隙，从最后一个块里扣除。
const OP_CHART_GAP: f32 = 8.0;

fn op_content_bottom() -> f32 {
    OP_TITLE_H + OP_PAD_TOP + OP_BLOCKS.iter().sum::<f32>()
}

/// 曲线卡的实际高度（块高扣掉与页脚之间的间隙）。
fn op_chart_height() -> f32 { OP_BLOCKS[3] - OP_CHART_GAP }

/// 单个任务的操作窗口内容。按纵向游标顺序排布：标题 / 概要 / 状态+百分比 /
/// 三项统计 / 全程曲线 / 按钮，所有区块对齐同一左右边距。
fn draw_op_content(
    d: &mut Draw, ui: &mut Ui, rect: Rect,
    o: &OpSnap, close_action: Action,
) -> Vec<Action> {
    use egui::StrokeKind;
    let t = d.theme;
    let p = ui.painter().clone();
    let p = &p;
    let mut actions = Vec::new();
    let ns = format!("op-{}", o.id);
    let w = rect.width();
    let (verb, ic) = op_verb(o.kind);
    let done_col = Color32::from_rgb(0x4C, 0xC2, 0x6D);
    let warn_col = Color32::from_rgb(0xE0, 0xA0, 0x50);

    p.rect_filled(rect, CornerRadius::ZERO, t.surface);
    p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, t.border),
                  StrokeKind::Inside);

    let title_r = Rect::from_min_size(rect.min, egui::vec2(w, OP_TITLE_H));
    let failed = op_failed(o.error.as_deref(), o.cancelled);
    let head = op_heading(verb, o.cancelled, o.finished, o.error.as_deref());
    actions.extend(dtitlebar(d, ui, p, title_r, &ns, ic, &head, "", None, close_action));

    let pad = 22.0;
    let x0 = rect.left() + pad;
    let inner_w = w - pad * 2.0;
    let foot_h = OP_FOOT_H;
    let foot_r = Rect::from_min_size(
        egui::pos2(rect.left(), rect.bottom() - foot_h), egui::vec2(w, foot_h));
    p.rect_filled(foot_r, CornerRadius::ZERO, t.chrome);
    hline(p, rect.left(), rect.right(), foot_r.top() + 0.5, t.border);

    // 暂停/取消按钮在点击当帧直接写原子标志，这里读实时状态而不是帧首
    // 快照，保证按下的那一帧就不再产生新采样点。
    let frozen = d.ops.active().iter().find(|p| p.id == o.id)
        .map(|p| p.paused.load(Ordering::Relaxed)
                || p.cancelled.load(Ordering::Relaxed))
        .unwrap_or(o.paused || o.cancelled);
    let counting_bytes = o.counting;
    // 暂停/取消/完成才冻结曲线；「正在统计」期间 worker 已经在复制，必须继续
    // 采样，否则文件在写而图一动不动。统计中仍由徽标 / 状态文案标明分母未定。
    let sampling = !frozen && !o.finished;
    // 每帧一次系统侧采样 + 一次落格；暂停/取消/完成时 record 不再产生新点。
    let cur = op_curves(d, o, sampling);
    let speed = if sampling { cur.speed } else { 0.0 };
    let remaining = o.total.saturating_sub(o.done) as f32;
    let eta = if failed { "—".to_owned() }
              else { op_eta(o.secs, remaining, speed, o.finished, o.paused, o.cancelled) };

    let mut y = title_r.bottom() + OP_PAD_TOP;

    // --- 概要：任务名 / 说明 + 右上角数据总量徽标 -------------------------
    // 条目型任务只显示确切的条目数，不再展示提交时快照里的字节合计：
    // 回收站内容会随操作变化，那个静态 MB 数与当前状态对不上。
    let badge = match o.unit {
        OpUnit::Items => format!("共 {} 项", o.total),
        OpUnit::Bytes if counting_bytes => "正在统计".to_owned(),
        OpUnit::Bytes => format!("共 {}", crate::loader::format_size(o.total)),
    };
    let badge_w = width(p, &badge, 10.0) + 22.0;
    let badge_r = Rect::from_min_size(
        egui::pos2(x0 + inner_w - badge_w, y + 5.0),
        egui::vec2(badge_w, 24.0));
    p.rect_filled(badge_r, CornerRadius::same(6), t.control_bg);
    p.rect_stroke(badge_r, CornerRadius::same(6),
                  Stroke::new(1.0_f32, t.control_border), StrokeKind::Inside);
    text(p, badge_r.center(), Align2::CENTER_CENTER, &badge, 10.0, t.text_sub);
    let label_w = (inner_w - badge_w - 16.0).max(80.0);
    text(p, egui::pos2(x0, y + 12.0), Align2::LEFT_CENTER,
         &fit(p, &o.label, 14.0, label_w), 14.0, t.text);
    // 失败原因占用说明行（此时任务已停，说明行原本要显示的细节不再重要），
    // 这样删掉旧的「已处理 / ETA」信息行也不会丢掉错误信息。
    let sub = if failed {
        o.error.clone().unwrap_or_default()
    } else if o.detail.is_empty() {
        format!("{}/{} 个文件", o.files_done, o.files_total)
    } else { o.detail.clone() };
    text(p, egui::pos2(x0, y + 34.0), Align2::LEFT_CENTER,
         &fit(p, &sub, 10.0, label_w), 10.0,
         if failed { t.danger } else { t.text_faint });
    y += OP_BLOCKS[0];

    // --- 状态 + 大号百分比 -------------------------------------------------
    let status = op_status(o.error.as_deref(), o.cancelled, o.paused, o.finished, counting_bytes);
    let status_col = if o.cancelled || o.paused { warn_col }
                     else if failed { t.danger }
                     else if o.finished { done_col }
                     else { t.text_sub };
    text(p, egui::pos2(x0, y + 14.0), Align2::LEFT_CENTER,
         status, 11.0, status_col);
    // 大号百分比直接取连续进度值，不再套第二层缓动。
    // 旧代码在连续值外面又走了一遍 `anim::number`：它的目标每帧都在变，
    // 于是每帧都重置起点、`p` 永远接近 0，输出被钉在上一帧的值上，看起来
    // 就是「百分比不动、只偶尔跳一格」。连续模型本身已经是 C¹ 的，再缓动
    // 一次只会引入滞后，两处读数（百分比与曲线末端）也就对不上了。
    let pct_raw = cur.frac.clamp(0.0, 1.0);
    let pct = format!("{:.1}%", pct_raw * 100.0);
    let pct_col = if o.cancelled { warn_col }
                  else if failed { t.danger }
                  else if o.finished { done_col }
                  else if o.paused { t.text_sub }
                  else { t.accent };
    text(p, egui::pos2(x0 + inner_w, y + 14.0), Align2::RIGHT_CENTER,
         &pct, 26.0, pct_col);
    y += OP_BLOCKS[1];

    // --- 三项统计卡 --------------------------------------------------------
    let gap = 8.0;
    let cw = (inner_w - gap * 2.0) / 3.0;
    let processed = if counting_bytes { "统计中".to_owned() }
                   else { format!("{} / {}", fmt_amount(o.done, o.unit),
                                  fmt_amount(o.total, o.unit)) };
    let short_eta = if speed > 0.0001 && !o.finished && !o.paused && !o.cancelled {
        fmt_eta_short(remaining / speed)
    } else { eta.clone() };
    let rate_text = if o.paused { "已暂停".to_owned() }
                    else if o.cancelled || o.finished { "—".to_owned() }
                    else { fmt_rate(speed, o.unit) };
    let stats = [
        ("已处理", processed.as_str()),
        ("即时速度", rate_text.as_str()),
        ("剩余时间", short_eta.as_str()),
    ];
    for (i, (k, v)) in stats.iter().enumerate() {
        let r = Rect::from_min_size(
            egui::pos2(x0 + i as f32 * (cw + gap), y), egui::vec2(cw, 52.0));
        p.rect_filled(r, CornerRadius::same(7), t.chrome);
        p.rect_stroke(r, CornerRadius::same(7),
                      Stroke::new(1.0_f32, t.control_border), StrokeKind::Inside);
        text(p, egui::pos2(r.left() + 12.0, r.top() + 16.0),
             Align2::LEFT_CENTER, k, 9.5, t.text_faint);
        text(p, egui::pos2(r.left() + 12.0, r.top() + 36.0),
             Align2::LEFT_CENTER, &fit(p, v, 12.0, cw - 22.0), 12.0, t.text);
    }
    y += OP_BLOCKS[2];

    // --- 全程曲线：唯一可视化，横轴固定 0% → 100%，点只追加不滚动 ------
    let card_r = Rect::from_min_size(egui::pos2(x0, y),
                                    egui::vec2(inner_w, op_chart_height()));
    op_chart_card(d, ui, p, card_r, o.id, &cur, sampling);

    // --- 底部按钮：点击当帧直接写原子标志，不经动作回传 -------------------
    let bw = 92.0;
    let bh = 32.0;
    let cancel_r = Rect::from_min_size(
        egui::pos2(foot_r.right() - pad - bw, foot_r.center().y - bh / 2.0),
        egui::vec2(bw, bh));
    let pause_r = cancel_r.translate(egui::vec2(-(bw + 10.0), 0.0));
    let policy_r = cancel_r.translate(egui::vec2(-2.0 * (bw + 10.0), 0.0));
    let active = !o.finished && !o.cancelled;
    // 策略切换当帧写入任务的原子锁，下一文件边界即生效；Action 只做状态同步。
    // 云盘下载没有本地复制策略，隐藏该按钮但保留暂停/取消。
    if o.kind != OpKind::Download
        && dbutton(d, ui, p, policy_r, &o.effective.label(), false, active, &ns, "policy") {
        let next = o.policy.next(o.thread_limit);
        if let Some(task) = d.ops.active().iter().find(|task| task.id == o.id) {
            if let Ok(mut g) = task.policy.lock() { *g = next; }
            if let Ok(mut g) = task.auto_candidate.lock() { *g = None; }
        }
        actions.push(Action::SetOperationPolicy { id: o.id, policy: next });
    }
    if dbutton(d, ui, p, pause_r,
               if o.paused { "继续" } else { "暂停" }, false, active,
               &ns, "pause") {
        d.ops.set_paused(o.id, !o.paused);
        actions.push(Action::PauseOperation { id: o.id, paused: !o.paused });
    }
    if dbutton(d, ui, p, cancel_r, "取消", false, active, &ns, "cancel") {
        d.ops.cancel(o.id);
        actions.push(Action::CancelOperation { id: o.id });
    }
    text(p, egui::pos2(foot_r.left() + pad, foot_r.center().y),
         Align2::LEFT_CENTER, "关闭窗口不会中断后台任务", 9.5, t.text_faint);
    actions
}

/// 每个进行中的任务一个独立 OS 窗口：紧凑、互不遮挡（按序右下偏移），
/// 视图状态按任务 id 保存在 App 里。
pub(super) fn draw_operations_window(d: &mut Draw, ctx: &Context) {
    // 旧的单窗口 key：不再使用，清掉可能残留的预热状态。
    crate::popup::reset(ctx, "zf-operations-viewport");
    if !d.operations_open { return; }

    let snaps: Vec<OpSnap> = d.ops.active().iter().map(|p| OpSnap {
        id: p.id,
        kind: p.kind,
        label: p.label.clone(),
        detail: p.detail.clone(),
        frac: p.fraction(),
        done: p.done.load(Ordering::Relaxed),
        total: p.effective_total(),
        counting: p.counting.load(Ordering::Relaxed),
        unit: p.unit,
        files_done: p.files_done.load(Ordering::Relaxed),
        files_total: p.files_total,
        paused: p.paused.load(Ordering::Relaxed),
        cancelled: p.cancelled.load(Ordering::Relaxed),
        secs: p.started.elapsed().as_secs_f32(),
        finished: p.finished.load(Ordering::Relaxed),
        error: p.error.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        policy: *p.policy.lock().unwrap_or_else(|e| e.into_inner()),
        effective: *p.effective_policy.lock().unwrap_or_else(|e| e.into_inner()),
        thread_limit: p.thread_limit,
    }).collect();

    let base = d.ops_pos;
    let mut slot = 0usize;
    for o in &snaps {
        let key = format!("zf-op-viewport-{}", o.id);
        if d.hidden_op_windows.contains(&o.id) {
            crate::popup::reset(ctx, &key);
            continue;
        }
        // 只有一个视图：窗口尺寸不再随切换而跳变。
        let size = [OP_W, OP_H_BAR];
        let pos = base.map(|[x, y]| {
            let off = (slot.min(5) * 26) as f32;
            [x + off, y + off]
        });
        slot += 1;
        let close = Action::HideOperationWindow { id: o.id };
        let (verb, _) = op_verb(o.kind);
        let title = format!("{verb} - ZenFile");
        let actions = show_dialog(
            d, ctx, &key, &title, size, pos, close.clone(), true,
            |d, ui, rect| draw_op_content(d, ui, rect, o, close.clone()),
        );
        for a in actions { emit(d, a); }
    }
}

// ---------------------------------------------------------------------------
// 格式化向导：独立 OS 视窗
// ---------------------------------------------------------------------------

/// 下拉选项：value 为写回 App 的值，label 为主标题，desc 为完整说明。
/// 说明单独占一行，菜单宽度按卡片铺满，不再用省略号截断。
#[derive(Clone)]
struct FmtOpt {
    value: String,
    label: String,
    desc: String,
}

const FMT_DD_ITEM_H: f32 = 30.0;
const FMT_DD_PAD: f32 = 4.0;
const FMT_DD_SECS: f32 = 0.12;

/// Esc 被下拉框消费时打标记，阻止 show_dialog 把整个向导一起关掉。
fn dlg_esc_key() -> Id { Id::new("zf-dlg-esc-eaten") }

fn fmt_dd_key(ns: &str, id: u64) -> Id { Id::new(("zf-fmt-dd-open", ns, id)) }
fn fmt_dd_last_key(id: u64) -> Id { Id::new(("zf-fmt-dd-last", id)) }

fn fmt_dd_is_open(ctx: &Context, ns: &str, id: u64) -> bool {
    ctx.data(|m| m.get_temp(fmt_dd_key(ns, id)).unwrap_or(false))
}

/// 同一时刻只允许一个下拉展开，避免两个菜单叠在一起。
fn fmt_dd_active(ctx: &Context, id: u64) -> Option<&'static str> {
    if fmt_dd_is_open(ctx, "fs", id) { Some("fs") }
    else if fmt_dd_is_open(ctx, "unit", id) { Some("unit") }
    else { None }
}

fn fmt_dd_set(ctx: &Context, id: u64, ns: Option<&str>) {
    ctx.data_mut(|m| {
        for k in ["fs", "unit"] { m.insert_temp(fmt_dd_key(k, id), Some(k) == ns); }
        if let Some(k) = ns { m.insert_temp(fmt_dd_last_key(id), k.to_owned()); }
    });
}

fn fmt_dd_last(ctx: &Context, id: u64) -> Option<String> {
    ctx.data(|m| m.get_temp(fmt_dd_last_key(id)))
}

/// 展开与收起共用同一条插值。收起时仍然绘制到 a 归零为止，因此有真实的
/// 关闭动画，而不是 `if !open { return; }` 那样瞬间消失。
fn fmt_dd_anim(ctx: &Context, ns: &str, id: u64) -> f32 {
    anim::fade(ctx, ("zf-fmt-dd-anim", ns, id), fmt_dd_is_open(ctx, ns, id), FMT_DD_SECS)
}

/// 一行式下拉选择器：左侧图标 + 双行说明，右侧占位框 + chevron。
/// `locked` 为真时（另一个下拉正展开）本行不接受点击，防止交互区重叠。
#[allow(clippy::too_many_arguments)]
fn fmt_dd_row(
    d: &mut Draw, ui: &mut Ui, p: &Painter, card: Rect,
    view: &crate::app::FormatView, ns: &str, icon: MonoIcon,
    title: &str, subtitle: &str, current: &str, locked: bool,
) {
    let t = d.theme;
    let open = fmt_dd_is_open(ui.ctx(), ns, view.instance_id);
    let r = Rect::from_min_size(
        egui::pos2(card.left() + 8.0, card.top() + 44.0),
        egui::vec2(card.width() - 16.0, 50.0));
    p.rect_filled(r, CornerRadius::same(7), anim::mix(t.control_bg, t.chrome, 0.35));
    p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    mono_icon(d, p, icon,
        Rect::from_min_size(egui::pos2(r.left() + 12.0, r.center().y - 10.0),
                            egui::vec2(20.0, 20.0)), t.text);
    let ph_w = (r.width() * 0.50).clamp(176.0, 248.0);
    let ph = Rect::from_min_size(
        egui::pos2(r.right() - 10.0 - ph_w, r.center().y - 15.0),
        egui::vec2(ph_w, 30.0));
    let label_w = (ph.left() - (r.left() + 44.0) - 10.0).max(28.0);
    text(p, egui::pos2(r.left() + 44.0, r.center().y - 8.0), Align2::LEFT_CENTER,
         &fit(p, title, 12.0, label_w), 12.0, t.text);
    text(p, egui::pos2(r.left() + 44.0, r.center().y + 9.0), Align2::LEFT_CENTER,
         &fit(p, subtitle, 10.0, label_w), 10.0, t.text_sub);

    let resp = ui.interact(ph, ui.id().with(("zf-fmt-dd-ph", ns, view.instance_id)),
                           Sense::click());
    let hov = anim::fade(d.ctx, ("fmt-dd-hov", ns, view.instance_id),
                         resp.hovered(), anim::HOVER);
    let bg = anim::mix(t.control_bg, t.control_hover,
                       (hov * 0.7).max(if open { 0.55 } else { 0.0 }));
    p.rect_filled(ph, CornerRadius::same(6), bg);
    p.rect_stroke(ph, CornerRadius::same(6),
        Stroke::new(1.0_f32, if open { t.accent } else { t.control_border }),
        egui::StrokeKind::Inside);
    text(p, egui::pos2(ph.left() + 10.0, ph.center().y), Align2::LEFT_CENTER,
         &fit(p, current, 11.0, ph.width() - 30.0), 11.0, t.text);
    mono_icon(d, p, if open { MonoIcon::ChevronUp } else { MonoIcon::ChevronDown },
        Rect::from_min_size(egui::pos2(ph.right() - 20.0, ph.center().y - 7.0),
                            egui::vec2(14.0, 14.0)),
        if open { t.accent } else { t.text_sub });
    if !locked && dclick(d.ctx, &resp) {
        fmt_dd_set(ui.ctx(), view.instance_id, if open { None } else { Some(ns) });
    }
}

/// 悬浮菜单：锚定在卡片下方、铺满卡片宽度，带遮罩与轻微上浮。
/// 选项多的分配单位自动分两列，保证完整说明不被截断。
#[allow(clippy::too_many_arguments)]
fn fmt_dd_menu(
    d: &mut Draw, ui: &mut Ui, body: Rect, card: Rect,
    view: &crate::app::FormatView, ns: &str, opts: &[FmtOpt], current: &str,
    action_key: &str, a: f32, interactive: bool,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    if a <= 0.001 || opts.is_empty() { return actions; }
    let cols = if opts.len() > 6 { 2 } else { 1 };
    let rows = opts.len().div_ceil(cols);
    let full_h = rows as f32 * FMT_DD_ITEM_H + FMT_DD_PAD * 2.0;
    let top = (card.bottom() + 6.0)
        .min(body.bottom() - full_h - 8.0)
        .max(body.top() + 4.0);
    let menu = Rect::from_min_size(
        egui::pos2(card.left() + 8.0, top - 6.0 * (1.0 - a)),
        egui::vec2(card.width() - 16.0, full_h * a.max(0.02)));
    let lp = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Foreground, Id::new(("zf-fmt-dd-layer", view.instance_id))));

    // 遮罩把下方卡片压暗：下拉期间它们不再绘制，彻底消除「选项重叠」和
    // dclick 的physical-cursor 兜底误触底层按钮的问题。
    let scrim = Rect::from_min_max(egui::pos2(body.left(), menu.top()), body.max);
    lp.rect_filled(scrim, CornerRadius::ZERO,
        Color32::from_rgba_unmultiplied(6, 8, 12, (150.0 * a) as u8));
    lp.rect_filled(menu.translate(egui::vec2(0.0, 3.0)), CornerRadius::same(8),
        Color32::from_rgba_unmultiplied(0, 0, 0, (100.0 * a) as u8));
    lp.rect_filled(menu, CornerRadius::same(8), t.popup);
    lp.rect_stroke(menu, CornerRadius::same(8),
        Stroke::new(1.0_f32, anim::mix(t.control_border, t.accent, a)),
        egui::StrokeKind::Inside);

    let ip = lp.with_clip_rect(menu);
    let inner = Rect::from_min_max(
        egui::pos2(menu.left() + FMT_DD_PAD, menu.top() + FMT_DD_PAD),
        egui::pos2(menu.right() - FMT_DD_PAD, menu.bottom() - FMT_DD_PAD));
    let col_w = inner.width() / cols as f32;
    let mut picked: Option<String> = None;
    for (i, o) in opts.iter().enumerate() {
        let ir = Rect::from_min_size(
            egui::pos2(inner.left() + (i % cols) as f32 * col_w,
                       inner.top() + (i / cols) as f32 * FMT_DD_ITEM_H),
            egui::vec2(col_w, FMT_DD_ITEM_H));
        if !menu.contains(ir.center()) { continue; }
        let resp = ui.interact(ir, ui.id().with(("zf-fmt-dd-item", ns, i)), Sense::click());
        let active = o.value == current;
        let hov = anim::fade(d.ctx, ("zf-fmt-dd-item-h", ns, i),
                             interactive && resp.hovered(), anim::HOVER);
        if active {
            ip.rect_filled(ir.shrink(1.0), CornerRadius::same(4),
                anim::dim(switch_on(t), 0.32 + 0.10 * hov));
        } else if hov > 0.001 {
            ip.rect_filled(ir.shrink(1.0), CornerRadius::same(4),
                anim::dim(t.popup_hover, hov));
        }
        text(&ip, egui::pos2(ir.left() + 9.0, ir.top() + 10.0), Align2::LEFT_CENTER,
             &fit(&ip, &o.label, 10.5, col_w - 18.0), 10.5,
             if active { t.accent } else { t.text });
        text(&ip, egui::pos2(ir.left() + 9.0, ir.top() + 22.0), Align2::LEFT_CENTER,
             &fit(&ip, &o.desc, 9.0, col_w - 18.0), 9.0, t.text_sub);
        if interactive && dclick(d.ctx, &resp) { picked = Some(o.value.clone()); }
    }

    if interactive {
        // 捕获整块遮罩的点击，点菜单外任意处都只收起下拉。
        let catch = ui.interact(scrim,
            ui.id().with(("zf-fmt-dd-catch", ns, view.instance_id)), Sense::click());
        let esc = ui.ctx().input(|i| i.key_pressed(egui::Key::Escape));
        let outside = ui.ctx().input(|i| {
            if !i.pointer.primary_released() { return false; }
            i.pointer.latest_pos().is_some_and(|q| !menu.contains(q))
        });
        if dclick(d.ctx, &catch) || outside || esc {
            if esc { ui.ctx().data_mut(|m| m.insert_temp(dlg_esc_key(), true)); }
            fmt_dd_set(ui.ctx(), view.instance_id, None);
        }
        if let Some(v) = picked {
            fmt_dd_set(ui.ctx(), view.instance_id, None);
            actions.push(Action::SetFormatOption { key: action_key.into(), value: v });
        }
    }
    ui.ctx().request_repaint_after(Duration::from_millis(16));
    actions
}

pub(super) fn draw_format_window(d: &mut Draw, ctx: &Context) {
    let Some(view) = d.format_view.clone() else {
        crate::popup::reset(ctx, "zf-format-viewport");
        return;
    };
    let name = crate::devices::display_name(&view.path);
    let title = format!("{name} 格式化");
    let close = Action::CloseFormat;
    let actions = show_dialog(
        d, ctx, "zf-format-viewport", &title,
        [crate::theme::FORMAT_W, crate::theme::FORMAT_H], view.pos,
        close.clone(), true,
        |d, ui, rect| draw_format_content(d, ui, rect, &view, &name, close.clone()),
    );
    for a in actions { emit(d, a); }
}

fn draw_format_content(
    d: &mut Draw, ui: &mut Ui, rect: Rect,
    view: &crate::app::FormatView, name: &str, close: Action,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    let p = ui.painter().clone();
    let p = &p;
    p.rect_filled(rect, CornerRadius::ZERO, t.surface);
    p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, t.border),
                  egui::StrokeKind::Inside);
    let title_r = Rect::from_min_size(rect.min,
        egui::vec2(rect.width(), crate::theme::PROP_TITLE_H));
    actions.extend(dtitlebar(d, ui, p, title_r, "fmtwiz", MonoIcon::HardDrive,
                             "格式化", name, None, close));
    let body = Rect::from_min_max(egui::pos2(rect.left(), title_r.bottom()), rect.max);
    let cw = body.width() - 32.0;
    let x = body.left() + 16.0;
    let class = crate::devices::classify(&view.path);
    let id = view.instance_id;

    // 两个下拉共用一套状态：同时只允许一个展开，展开/收起都走同一条插值。
    let active = fmt_dd_active(ui.ctx(), id);
    let fs_a = fmt_dd_anim(ui.ctx(), "fs", id);
    let unit_a = fmt_dd_anim(ui.ctx(), "unit", id);
    let modal = fs_a.max(unit_a);
    // 下拉可见期间下半部分卡片不绘制：既避免视觉重叠，也避免 dclick 的
    // 物理光标兜底把点击送到底层按钮上。
    let show_lower = modal <= 0.001;

    // --- 1. 目标磁盘 -------------------------------------------------------
    let c1 = Rect::from_min_size(egui::pos2(x, body.top() + 12.0), egui::vec2(cw, 76.0));
    dcard(p, c1, t);
    let icon = class.icon();
    paint_icon(d, p, icon, Rect::from_min_size(
        egui::pos2(c1.left() + 14.0, c1.center().y - 22.0), egui::vec2(44.0, 44.0)));
    text(p, egui::pos2(c1.left() + 70.0, c1.center().y - 13.0), Align2::LEFT_CENTER,
         &fit(p, name, 14.0, cw - 190.0), 14.0, t.text);
    text(p, egui::pos2(c1.left() + 70.0, c1.center().y + 8.0), Align2::LEFT_CENTER,
         &fit(p, &format!("{} · {}", crate::devices::format_profile_label(class),
                          class.label()), 10.0, cw - 190.0),
         10.0, t.text_sub);
    let unit = view.current_unit.map(crate::devices::unit_label)
        .unwrap_or_else(|| "未知".to_owned());
    let chip = Rect::from_min_size(
        egui::pos2(c1.right() - 106.0, c1.center().y - 13.0), egui::vec2(94.0, 26.0));
    p.rect_filled(chip, CornerRadius::same(6), anim::dim(t.accent, 0.14));
    text(p, chip.center(), Align2::CENTER_CENTER,
         &format!("簇 {}", unit), 10.0, t.accent);
    text(p, egui::pos2(c1.right() - 14.0, c1.center().y + 17.0), Align2::RIGHT_CENTER,
         "当前分配单位", 8.5, t.text_faint);
    // 说明文字只占左侧，避免与右侧「当前分配单位」挤在同一行。
    text(p, egui::pos2(c1.left() + 14.0, c1.bottom() - 8.0), Align2::LEFT_CENTER,
         &fit(p, crate::devices::format_profile_note(class), 8.5, cw - 150.0),
         8.5, t.text_faint);

    // --- 2. 文件系统（下拉）-----------------------------------------------
    let c2 = Rect::from_min_size(egui::pos2(x, c1.bottom() + 10.0), egui::vec2(cw, 104.0));
    dcard_head(d, p, c2, "文件系统 · 全部格式", MonoIcon::HardDrive);
    fmt_dd_row(d, ui, p, c2, view, "fs", MonoIcon::HardDrive,
               "文件系统", "可选择全部支持的格式", &view.fs, active.is_some());

    // --- 3. 分配单位大小（与文件系统同款下拉）-----------------------------
    let c3 = Rect::from_min_size(egui::pos2(x, c2.bottom() + 10.0), egui::vec2(cw, 104.0));
    dcard_head(d, p, c3, "分配单位大小", MonoIcon::Grid);
    let units = crate::devices::format_unit_options(class, &view.fs);
    let unit_label = units.iter().find(|(v, _)| *v == view.unit)
        .map(|(_, l)| l.clone()).unwrap_or_else(|| "默认值".to_owned());
    fmt_dd_row(d, ui, p, c3, view, "unit", MonoIcon::Grid,
               "分配单位大小", "簇越小越省空间，越大顺序读写越快",
               &unit_label, active.is_some());

    // --- 4. 卷标 / 快速格式化 / 操作按钮 ----------------------------------
    if show_lower {
        let c4 = Rect::from_min_size(egui::pos2(x, c3.bottom() + 10.0), egui::vec2(cw, 104.0));
        dcard_head(d, p, c4, "选项", MonoIcon::Settings);
        let mut label = view.label.clone();
        let before = label.clone();
        dinput(d, ui, p, Rect::from_min_size(
            egui::pos2(c4.left() + 10.0, c4.top() + 42.0), egui::vec2(cw - 20.0, 26.0)),
            "卷标", &mut label);
        if label != before {
            actions.push(Action::SetFormatOption { key: "label".into(), value: label });
        }
        let sw = Rect::from_min_size(
            egui::pos2(c4.left() + 8.0, c4.top() + 70.0), egui::vec2(cw - 16.0, 30.0));
        if dswitch(d, ui, p, sw, MonoIcon::Refresh, "快速格式化", "仅重建文件系统结构，不扫描坏扇区",
                   view.quick, "fmtwiz", "quick") {
            actions.push(Action::SetFormatOption {
                key: "quick".into(), value: if view.quick { "0" } else { "1" }.into() });
        }

        let warn_y = c4.bottom() + 16.0;
        text(p, egui::pos2(x + 2.0, warn_y), Align2::LEFT_CENTER,
             "注意：格式化会清除该磁盘上的全部数据，请提前备份", 10.0, t.danger);
        let bw = 118.0;
        let by = warn_y + 16.0;
        let right_r = Rect::from_min_size(
            egui::pos2(body.right() - 16.0 - bw, by), egui::vec2(bw, 32.0));
        let left_r = right_r.translate(egui::vec2(-(bw + 8.0), 0.0));
        let go = if view.confirming {
            dbutton_danger(d, ui, p, right_r, "确认格式化", "fmtwiz", "go")
        } else {
            dbutton_danger(d, ui, p, right_r, "格式化", "fmtwiz", "go")
        };
        if go {
            if view.running {
                actions.push(Action::SetFormatOption {
                    key: "reset".into(), value: String::new() });
            } else if view.confirming {
                actions.push(Action::FormatDrive {
                    path: view.path.clone(), fs: view.fs.clone(), unit: view.unit.clone(),
                    quick: view.quick, label: view.label.clone(), confirm: true });
            } else {
                actions.push(Action::SetFormatOption {
                    key: "confirm".into(), value: "1".into() });
            }
        }
        if view.confirming {
            if dbutton(d, ui, p, left_r, "取消", false, true, "fmtwiz", "cancel") {
                actions.push(Action::SetFormatOption {
                    key: "confirm".into(), value: "0".into() });
            }
        // 底部「关闭」与标题栏右上角关闭按钮必须拥有不同的交互 Id，
        // 否则悬停任一处会让两处同时亮起，且点击可能重复派发。
        } else if dbutton(d, ui, p, left_r, "关闭", false, true, "fmtwiz", "close-text") {
            actions.push(Action::CloseFormat);
        }
        if let Some((ok, msg)) = &view.status {
            let c = if *ok { t.accent } else { t.danger };
            p.circle_filled(egui::pos2(x + 6.0, by + 48.0), 3.0, c);
            text(p, egui::pos2(x + 14.0, by + 48.0), Align2::LEFT_CENTER,
                 &fit(p, msg, 9.5, cw - 16.0), 9.5, c);
        }
    }

    // --- 5. 悬浮菜单最后绘制，盖在所有卡片之上 -----------------------------
    let last = fmt_dd_last(ui.ctx(), id);
    let menu_ns: Option<&'static str> = active.or(match last.as_deref() {
        Some("fs") => Some("fs"),
        Some("unit") => Some("unit"),
        _ => None,
    });
    if let Some(ns) = menu_ns {
        let a = if ns == "fs" { fs_a } else { unit_a };
        let card = if ns == "fs" { c2 } else { c3 };
        let opts: Vec<FmtOpt> = if ns == "fs" {
            crate::devices::all_format_fs_options().iter().map(|(v, d)| FmtOpt {
                value: (*v).into(), label: (*v).into(), desc: (*d).into(),
            }).collect()
        } else {
            crate::devices::format_unit_options(class, &view.fs).into_iter()
                .map(|(v, l)| {
                    let desc = if v.is_empty() { "由 Windows 按卷容量自动选择".to_owned() }
                               else { format!("每簇 {v} 字节") };
                    FmtOpt { value: v, label: l, desc }
                }).collect()
        };
        let current = if ns == "fs" { &view.fs } else { &view.unit };
        actions.extend(fmt_dd_menu(d, ui, body, card, view, ns, &opts, current,
                                   ns, a, active == Some(ns)));
    }

    if view.running {
        let bar = Rect::from_min_size(
            egui::pos2(x + 2.0, body.bottom() - 8.0), egui::vec2(cw - 4.0, 3.0));
        p.rect_filled(bar, CornerRadius::same(1), t.divider);
        let now = d.ctx.input(|i| i.time) as f32;
        let sw = bar.width() * 0.24;
        let sx = bar.left() + (bar.width() - sw) * (now * 0.55).fract();
        p.rect_filled(Rect::from_min_size(egui::pos2(sx, bar.top()),
                                          egui::vec2(sw, 3.0)),
                      CornerRadius::same(1), t.accent);
        ui.ctx().request_repaint_after(Duration::from_millis(30));
    }
    actions
}

// ---------------------------------------------------------------------------
// 空间占用分析：SpaceSniffer 风格独立视窗
// ---------------------------------------------------------------------------

