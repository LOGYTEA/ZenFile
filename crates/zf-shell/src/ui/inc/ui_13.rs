/// 高精度圆角矩形填充。
///
/// `epaint` 的 `RectShape` 走 `path::rounded_rectangle` → `add_circle_quadrant`，
/// 半径小于 18 时每象限只有 8 段（见 epaint-0.31.1/src/tessellator.rs），10pt
/// 圆角在 96dpi 屏上每段弦长约 2px —— 四角就是肉眼可见的多边形台阶，正是
/// 用户说的「坑坑洼洼」。这里按 96 段/象限自己铺一条闭合凸多边形，交给
/// epaint 的 fill feathering 做 1px 抗锯齿，外轮廓才是一条平滑弧。
fn fine_round_fill(rect: egui::Rect, radius: f32, color: Color32) -> egui::Shape {
    const SEG: usize = 96;
    let r = radius.min(rect.width() * 0.5).min(rect.height() * 0.5);
    if r <= 0.75 {
        return egui::Shape::rect_filled(rect, 0.0, color);
    }
    // 象限顺序 右下 → 左下 → 左上 → 右上，与 epaint 的 `rounded_rectangle`
    // 一致（y 轴向下，角度从 +x 旋向 +y）。
    let centers = [
        egui::pos2(rect.max.x - r, rect.max.y - r),
        egui::pos2(rect.min.x + r, rect.max.y - r),
        egui::pos2(rect.min.x + r, rect.min.y + r),
        egui::pos2(rect.max.x - r, rect.min.y + r),
    ];
    let step = std::f32::consts::FRAC_PI_2 / SEG as f32;
    let mut pts: Vec<egui::Pos2> = Vec::with_capacity(SEG * 4);
    for (q, c) in centers.iter().enumerate() {
        let base = std::f32::consts::FRAC_PI_2 * q as f32;
        for i in 0..SEG {
            let ang = base + step * i as f32;
            pts.push(*c + egui::vec2(ang.cos(), ang.sin()) * r);
        }
    }
    egui::Shape::convex_polygon(pts, color, egui::Stroke::NONE)
}

/// 弹层卡片的底色：`list_bg -> popup` 的材质插值，**整体跟着 `a` 变透明**。
///
/// 只淡文字和边框时，卡片本体在入场第一帧就是一块不透明色块、退场是一整块
/// 忽然消失——观感就是「菜单没有打开/关闭动画」，所以透明度必须作用在卡片
/// 底色本身上。`a == 1.0` 时结果与旧的 `mix` 完全一致（不透明）。
fn menu_card_fill(base: Theme, a: f32) -> Color32 {
    anim::dim(anim::mix(base.list_bg, base.popup, a), a)
}

/// 弹层外框。菜单背景与主窗口共用同一张材质模糊纹理（见
/// `Backdrop::paint_window` / `paint_menu`），没有回读、没有节流、没有
/// 逐帧纹理替换，因此入场动画结束不会产生任何跳变。
fn menu_frame(_ctx: &Context, bd: &Backdrop, conf: BackdropConf, ui: &mut Ui, t: Theme, base: Theme,
              alpha: f32, system_layer: bool, blur_full: bool, card_shadow: bool,
              window_card: bool,
              live: Option<&crate::live_blur::LiveBlur>, key_opt: Option<u64>,
              body: impl FnOnce(&mut Ui)) -> Rect {
    let a = alpha.clamp(0.0, 1.0);
    // 独立菜单窗口的「窗口」就是这张卡片本身：卡片之外没有任何像素余量，
    // egui 的投影会被窗口边缘裁断，只在四角/四边留下几像素的纯黑楔形
    // （实测独立菜单窗口右上角是 #000000）。所以投影只画在主窗口内的整合
    // 弹层上；独立窗口靠窗口自身的圆角区域裁剪出边。
    //
    // 这个判断**不能**用 `ui.ctx().viewport_id()`：`show_viewport_immediate`
    // 的回调是在父窗口这一趟 `run` 里同步执行的，栈顶仍是 ROOT，判断永远为
    // 真 —— 实测就是这样把投影画进了独立窗口，在卡片外圈留下 1–2px 黑边。
    let shadow = if card_shadow {
        egui::epaint::Shadow {
            offset: [0, 5],
            blur: 18,
            spread: 0,
            color: anim::dim(popup_shadow_color(t), a),
        }
    } else {
        egui::epaint::Shadow {
            offset: [0, 0],
            blur: 0,
            spread: 0,
            color: Color32::TRANSPARENT,
        }
    };
    // 系统前提不满足时不能透明：clear_color 是全 viewport 共享的，透明
    // 清屏 + 没有 DWM 背板 == 一整块黑菜单。
    let system_layer = system_layer && conf.menu != Material::None
        && conf.menu_system_backdrop;
    let fill = if system_layer || conf.menu_self_blur {
        // 自研模式：底色必须透明，否则回调回读时读到的是这层不透明填充
        // 而不是下层内容。真实底板由回读纹理提供。
        Color32::TRANSPARENT
    } else if window_card {
        // 独立菜单窗口的整窗底板（借来的背景 + 圆角底色）由调用方画：这里再
        // 铺一层不透明底就会把它盖掉，入场/退场的透明度也就白算了。
        Color32::TRANSPARENT
    } else {
        // 用未 themed 的语义色：themed() 在菜单材质非 None 时会把 t.popup
        // 清成透明，Frame 底色一旦透明就可能漏出主窗口的 DWM 蓝紫背板。
        menu_card_fill(base, a)
    };
    // 独立菜单窗口自己画边框（`fine_round_fill` 的高精度圆弧）：Frame 的
    // 描边用的是 `RectShape`，四分之一的弧只有 8 段，1px 边框在四角就是一条
    // 锯齿阶梯。这里关掉它，边框与底板都在调用方用细弧一起画。
    let stroke = if window_card {
        Stroke::NONE
    } else {
        Stroke::new(1.0_f32, anim::dim(t.border, a))
    };
    egui::Frame::popup(ui.style())
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(POPUP_CORNER))
        .shadow(shadow)
        .inner_margin(egui::Margin::same(POPUP_MARGIN as i8))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            // 底板 / 模糊底 / 文本共用一个矩形：`max_rect` 就是这张卡在
            // Area 里的实际可用区（Area 已按 pivot+fixed_pos 定好，见
            // draw_menus，那里关掉了 Area 的 constrain，位置不会被二次
            // 顶到窗口边缘）。顺序：回调 → 底板 → 内容。
            let r = ui.max_rect().expand(POPUP_MARGIN);
            let mut tex_owned: Option<egui::TextureHandle> = None;
            if conf.menu_self_blur {
                if let (Some(lb), Some(key)) = (live, key_opt) {
                    // 是否需要重读只看矩形是否变了（见 `LiveBlur::request`）：
                    // 首帧 Area 用 `menu_height_hint` 的估计高度，和真实卡片
                    // 差一大截，必须重读一次真实框；否则 `texture()` 永远因
                    // 矩形不匹配返回 None，整段入场只剩纯色 floor。入场滑动
                    // 只有 8pt，被容差吃掉，不会逐帧回读。
                    let shape = lb.request(r, key);
                    ui.painter().clone().with_clip_rect(r).add(shape);
                    if let Some(tx) = lb.texture(ui.ctx(), key, r) {
                        tex_owned = Some(tx);
                    }
                }
            }
            // 回读不到（独立菜单窗口没有主窗口 framebuffer，或首帧还没有
            // 快照）时退回纯色底板：至少文字可读、颜色恒定。
            let _ = &tex_owned;
            // 模糊底 alpha：入场（blur_full）始终满不透明 —— 菜单一出现
            // 就是模糊的，而不是先纯色后突然变模糊；只有退场才随 a 淡出。
            let blur_a = if blur_full { 1.0 } else { a };
            // 独立菜单窗口的底板由 `popup_floor` 按 `alpha` 画好：这里再铺一遍
            // 不透明材质，退场时就会盖住淡出，变成一坨黑块（实测）；圆角也会
            // 被第二套半径覆盖，四角重新出现瑕疵。
            if !window_card {
                bd.paint_menu_ba(ui.painter(), r, base, a, blur_a, &conf,
                                 tex_owned.as_ref());
            }
            body(ui);
            r
        })
        .inner
}

fn menu_token(menu: MenuId) -> String { format!("{menu:?}") }

/// 自研菜单模糊的快照槽位 key。同一「菜单序号」下，根菜单与子菜单必须
/// 分开：它们位置不同，共用一个槽位会互相判「矩形变了」→ 每帧重读重传，
/// 而且取纹理时矩形对不上 → 上一级模糊消失。高位放序号、低位放层级。
fn blur_key(menu_seq: u64, layer: u64) -> u64 {
    (menu_seq << 2) | (layer & 0b11)
}

/// 轮排新建菜单：从「新建」主区拖出后，以按钮中心为圆心，左右交替铺开
/// 各类文件类型。拖得越远展开的圈数越多；松手落在某格就新建该类型。
/// 轮排新建菜单：从「新建」主区拖出后展开。
///
/// 它必须是**独立 OS 窗口**——主窗口内的 egui 图层画不出客户区，轮盘一
/// 超出窗口就被裁断。真透明同样只能靠 Win32 窗口区域（Win10 的 glow
/// 交换链没有逐像素 alpha，且 `with_transparent` 会装上无视区域的 DWM
/// 背板）。两个必须同时满足的约束：
///
///   1. `SetWindowRgn` 只能在窗口**还隐藏**时调用。在可见窗口上改形状会让
///      DWM 在绘制过程中同步重入窗口过程，GL 上下文被打断后进程直接消失
///      （无 panic、无转储）。独立菜单窗一直如此，所以从没崩过。
///   2. 因此几何必须**静态**：区域一次设好就不再随动画变化。
///
/// 色键（`LWA_COLORKEY`）试过，不能用：GPU 的 dithering 让背景像素不再是
/// 精确的颜色值，那些「差一点」的像素没被过滤掉，整片背景都是跳动的杂点。
fn draw_radial_new(d: &mut Draw, ctx: &Context) {
    if !RADIAL_ENABLED {
        d.press.radial_new = None;
        return;
    }
    let t = d.base_theme;
    let ppp = ctx.pixels_per_point();
    let sess = d.press.radial_new;
    let visible = sess.is_some();

    // 窗口尺寸按最大圈数固定：尺寸一变，egui 的 `ViewportBuilder::patch`
    // 会重建整个 OS 窗口，那才是「打开很卡」的来源。
    let outer_r = RADIAL_R0 + (RADIAL_MAX_RINGS as f32 - 1.0) * RADIAL_RING_STEP;
    let card_half_diag = (RADIAL_CARD.x * RADIAL_CARD.x
                          + RADIAL_CARD.y * RADIAL_CARD.y).sqrt() * 0.5;
    let half = outer_r + card_half_diag + 30.0;
    let w = half * 2.0;
    let h = half * 2.0;
    let local_center = egui::pos2(half, half);

    let outer_rect = ctx.input(|i| i.viewport().outer_rect).unwrap_or(Rect::ZERO);
    let mon = ctx.input(|i| i.viewport().monitor_size).unwrap_or(egui::vec2(1920.0, 1080.0));
    let pos_id = Id::new("zf-radial-pos");
    let (wx, wy) = if let Some(s) = sess {
        // 圆心固定在窗口正中，位置只做 clamp：按钮贴屏幕边缘时宁可让窗口
        // 盖住按钮，也要保证轮盘完整。
        let cx = outer_rect.left() + s.center.x;
        let cy = outer_rect.top() + s.center.y;
        let p = ((cx - half).clamp(0.0, (mon.x - w).max(0.0)),
                 (cy - half).clamp(0.0, (mon.y - h).max(0.0)));
        ctx.data_mut(|m| m.insert_temp(pos_id, p));
        p
    } else {
        ctx.data(|m| m.get_temp::<(f32, f32)>(pos_id)).unwrap_or((0.0, 0.0))
    };

    let gate = crate::popup::frame(ctx, "zf-radial-new", visible);
    // 入场进度：只在图形内部做动画（缩放/位移），窗口区域保持静态。
    let open = gate.shown_at
        .map(|t0| (t0.elapsed().as_secs_f32() / RADIAL_OPEN_SECS).min(1.0))
        .unwrap_or(0.0);
    // 只有动画期间才要 60fps。egui 的多 viewport 共用同一个事件循环，
    // 这里每帧 `request_repaint_after` 会把主窗口也一起全量重绘（实测轮盘
    // 自身每帧只 0.42ms，卡的是整窗重绘）。动画结束后不再主动排帧：
    // 指针移到轮盘上时系统会照常投递事件，悬停高亮依然跟手。
    if gate.visible && open < 1.0 {
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    let runs = tile_runs(d.new_menu);
    let groups: Vec<(crate::newitem::Group, usize)> =
        runs.iter().map(|(g, v)| (*g, v.len())).collect();
    let rings = radial_layout(&groups);
    let flat: Vec<(crate::newitem::Group, &Tile)> = runs.iter()
        .flat_map(|(g, v)| v.iter().map(move |tile| (*g, tile)))
        .collect();

    // 指针取 Win32 全局光标位置：轮盘窗口不抢焦点，悬停在它上面时主窗口
    // 收不到移动事件；拖动期间主窗口又持有捕获。只有全局光标两种都对。
    let ptr = {
        #[cfg(windows)]
        {
            crate::tray::cursor_screen()
                .map(|(x, y)| egui::pos2(x as f32 / ppp - wx, y as f32 / ppp - wy))
        }
        #[cfg(not(windows))]
        {
            ctx.input(|i| i.pointer.latest_pos())
                .map(|q| egui::pos2(outer_rect.left() + q.x - wx, outer_rect.top() + q.y - wy))
        }
    };

    // —— 静态几何（绝不随动画变化）——
    let mut cards: Vec<Rect> = Vec::with_capacity(flat.len());
    {
        let mut idx = 0usize;
        'geo: for ring in rings.iter() {
            for pts in [&ring.left.1, &ring.right.1] {
                for off in pts.iter() {
                    if idx >= flat.len() { break 'geo; }
                    cards.push(Rect::from_center_size(local_center + off.to_vec2(), RADIAL_CARD));
                    idx += 1;
                }
            }
        }
    }

    // 每个分组一条弧形框：贴着该组卡片外侧的细弧线 + 两端短径向边。
    const BAND_PAD: f32 = 8.0;
    const BAND_HALF: f32 = 40.0;
    /// 描边半厚，绘制与窗口区域共用。
    const BAND_EDGE: f32 = 1.6;
    const BAND_STEPS: usize = 16;
    struct Band { inner: f32, outer: f32, a0: f32, a1: f32 }
    let mut bands: Vec<Band> = Vec::new();
    for ring in rings.iter() {
        let r = ring.radius;
        for pts in [&ring.left.1, &ring.right.1] {
            if pts.is_empty() { continue; }
            // 左侧卡片的角度跨过 ±180°，直接取 min/max 会选到反方向那
            // 220° 的弧；先按相邻差展开成连续序列。
            let mut angs: Vec<f32> = pts.iter().map(|o| o.y.atan2(o.x)).collect();
            for i in 1..angs.len() {
                while angs[i] - angs[i - 1] > std::f32::consts::PI { angs[i] -= std::f32::consts::TAU; }
                while angs[i] - angs[i - 1] < -std::f32::consts::PI { angs[i] += std::f32::consts::TAU; }
            }
            let a0 = angs.iter().copied().fold(f32::INFINITY, f32::min);
            let a1 = angs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let pad = ((RADIAL_CARD.x * 0.5 + BAND_PAD) / r).min(1.0).asin();
            bands.push(Band {
                inner: (r - BAND_HALF).max(0.0),
                outer: r + BAND_HALF,
                a0: a0 - pad,
                a1: a1 + pad,
            });
        }
    }

    // —— 透明：窗口形状裁剪 ——
    // 色键（LWA_COLORKEY）试过：GPU 对纯色做 dithering，背景像素不再是
    // 精确的颜色值，那些「差一点」的像素没被过滤掉，整片背景都是跳动的
    // 杂点（用户看到的「蚂蚁爬」）。所以只能裁窗口形状。
    //
    // 关键时序：区域必须在窗口**还隐藏**时设好。在可见窗口上改形状会让
    // DWM 在绘制过程中同步重入窗口过程，GL 上下文被打断后进程直接消失
    // （无 panic、无转储）。独立菜单窗一直是「设好区域再显示」，所以从没崩过。
    // 几何是静态的，一次设完就不再动。
    let hwnd_id = Id::new("zf-radial-hwnd");
    let mut hwnd: isize = ctx.data(|m| m.get_temp(hwnd_id).unwrap_or(0));
    if hwnd == 0 {
        hwnd = crate::sysbackdrop::find_hwnd_by_title(crate::edition::NEW_ITEM_TITLE);
        if hwnd != 0 { ctx.data_mut(|m| m.insert_temp(hwnd_id, hwnd)); }
    }
    let shaped_id = Id::new("zf-radial-shaped");
    if visible && !gate.visible {
        // 预热帧：窗口已创建但仍隐藏 —— 这是唯一安全的设置时机。
        // 区域形状直接决定 DWM 的每帧合成成本：整条扇环多边形 → 主窗口
        // 单帧 50ms、整盘 8fps；同样的形状换成 `CreatePolygonRgn` 的凸四边形
        // 切片依旧 54ms，而若干规矩的圆角矩形只要 2.5~3ms。所以这里把每条
        // 弧带近似成一串**沿弧排列的小圆角矩形**，交给 SetWindowRgn 合并，
        // 相邻块互相重叠消除缝隙。
        const REGION_SLICES: usize = 10;
        let mut arc_rects: Vec<[i32; 4]> =
            Vec::with_capacity(bands.len() * REGION_SLICES);
        for b in bands.iter() {
            let half_thick = (b.outer - b.inner) * 0.5;
            let mid = (b.outer + b.inner) * 0.5;
            for i in 0..=REGION_SLICES {
                let a = b.a0 + (b.a1 - b.a0) * i as f32 / REGION_SLICES as f32;
                let (s, c) = a.sin_cos();
                let p0 = local_center + egui::vec2(c * mid, s * mid);
                // 每块半边长 = 弧长/2 + 半径方向半厚，保证相邻块重叠。
                let arc_half = (b.a1 - b.a0).abs() * mid / (2.0 * REGION_SLICES as f32);
                let hx = (arc_half + half_thick * 0.35).max(2.0);
                let hy = (half_thick + arc_half * 0.35).max(2.0);
                arc_rects.push([
                    ((p0.x - hx) * ppp).floor() as i32,
                    ((p0.y - hy) * ppp).floor() as i32,
                    ((p0.x + hx) * ppp).ceil() as i32,
                    ((p0.y + hy) * ppp).ceil() as i32,
                ]);
            }
        }
        let polys: Vec<Vec<[i32; 2]>> = Vec::new();
        let rects: Vec<[i32; 4]> = arc_rects;
        let radius = (10.0 * ppp).round() as i32 * 2;
        if crate::tray::region_viewport(hwnd, &rects, radius, &polys) {
            ctx.data_mut(|m| m.insert_temp(shaped_id, true));
        }
    }
    if !visible {
        ctx.data_mut(|m| m.remove_temp::<bool>(shaped_id));
    }

    let mut vb = egui::ViewportBuilder::default()
        .with_title(crate::edition::NEW_ITEM_TITLE)
        .with_decorations(false)
        .with_resizable(false)
        .with_maximized(false)
        .with_maximize_button(false)
        .with_minimize_button(false)
        .with_close_button(false)
        .with_inner_size([w, h])
        .with_min_inner_size([w, h])
        .with_max_inner_size([w, h])
        .with_position([wx, wy])
        .with_always_on_top()
        .with_taskbar(false)
        // 不让它变成活动窗口：抢走焦点会让系统收回主窗口的鼠标捕获，
        // 拖到窗口外松手的事件就丢了（「窗口外关不掉」）。
        .with_active(false)
        // 刻意不开 `with_transparent`：它给窗口装 DWM 玻璃背板，而 Win10
        // 的背板按整个窗口矩形合成、无视 `SetWindowRgn`，整块会变黑。
        .with_visible(gate.visible);
    if let Some(icon) = crate::window_icon_cached() { vb = vb.with_icon(icon); }

    ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of("zf-radial-new"), vb,
        |vctx, class| {
            if !gate.visible || class == egui::ViewportClass::Embedded {
                // 关闭期间铺一层不透明主题色：空表面在 DWM 重绘时会闪。
                if class != egui::ViewportClass::Embedded {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE.fill(t.list_bg))
                        .show(vctx, |ui| {
                            ui.painter().rect_filled(ui.max_rect(), CornerRadius::ZERO, t.list_bg);
                        });
                }
                return;
            }
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(t.list_bg))
                .show(vctx, |ui| {
                    let p = ui.painter().clone();
                    // 区域外的像素不会显示，区域内必须铺满实色。
                    p.rect_filled(ui.max_rect(), CornerRadius::ZERO, t.list_bg);
                    // 入场：整组从圆心撑开，卡片再错峰弹出。几何只影响绘制，
                    // 窗口区域一次裁好不动，所以扫过的像素始终落在已画好的
                    // 底色上，不会露黑。
                    let grow = anim::ease(open);
                    let born_at = |gi: usize| {
                        anim::ease(((open - 0.25 - gi as f32 * 0.018) / 0.55).clamp(0.0, 1.0))
                    };
                    for b in bands.iter() {
                        // 弧带半径随展开进度插值，起点收缩到圆心附近。
                        let bi = b.inner * grow;
                        let bo = b.outer * grow;
                        let mut mesh = egui::epaint::Mesh::default();
                        for i in 0..=BAND_STEPS {
                            let a = b.a0 + (b.a1 - b.a0) * i as f32 / BAND_STEPS as f32;
                            let (s, c) = a.sin_cos();
                            mesh.colored_vertex(
                                local_center + egui::vec2(c * bi, s * bi), t.chrome);
                            mesh.colored_vertex(
                                local_center + egui::vec2(c * bo, s * bo), t.chrome);
                            if i > 0 {
                                let k = i as u32 * 2;
                                mesh.add_triangle(k - 2, k - 1, k);
                                mesh.add_triangle(k - 1, k + 1, k);
                            }
                        }
                        p.add(egui::Shape::mesh(mesh));
                        let arc = |rad: f32| -> Vec<Pos2> {
                            (0..=BAND_STEPS).map(|i| {
                                let a = b.a0 + (b.a1 - b.a0) * i as f32 / BAND_STEPS as f32;
                                let (s, c) = a.sin_cos();
                                local_center + egui::vec2(c * rad, s * rad)
                            }).collect()
                        };
                        let st = Stroke::new(1.0_f32, t.border);
                        p.add(egui::Shape::line(arc(bi), st));
                        p.add(egui::Shape::line(arc(bo), st));
                        for a in [b.a0, b.a1] {
                            let (s, c) = a.sin_cos();
                            p.line_segment([
                                local_center + egui::vec2(c * bi, s * bi),
                                local_center + egui::vec2(c * bo, s * bo),
                            ], st);
                        }
                    }
                    for (gi, tile) in flat.iter().enumerate() {
                        let Some(card) = cards.get(gi).copied() else { break };
                        let (_, tile) = tile;
                        let b = born_at(gi);
                        if b <= 0.01 { continue; }
                        // 卡片在**自己格子中心**原地弹出（不是从圆心滑过来）：
                        // 窗口区域是静态的，滑动路径一旦出界就会被裁掉。
                        let cc = anim::lerp_rect(
                            Rect::from_center_size(card.center(), egui::vec2(14.0, 14.0)),
                            card, b);
                        let hov = b > 0.9 && ptr.is_some_and(|q| card.contains(q));
                        // 每个类型只画图标和文字，不再有外层卡片底：底板是
                        // 分组那一圈弧带，类型直接躺在上面。
                        let rc = if hov {
                            anim::scale(cc, 1.06).translate(egui::vec2(0.0, -2.0))
                        } else { cc };
                        let isz = 22.0;
                        let ir = Rect::from_min_size(
                            egui::pos2(rc.center().x - isz * 0.5, rc.top() + 7.0),
                            egui::vec2(isz, isz));
                        paint_tile_icon(d, &p, &tile.spec, ir);
                        text(&p, egui::pos2(rc.center().x, rc.bottom() - 10.0),
                             Align2::CENTER_CENTER,
                             &fit(&p, &tile.label, 9.5, rc.width() - 6.0), 9.5,
                             if hov { t.text } else { t.text_sub });
                    }
                });
        });

    if !visible { return; }
    let Some(sess) = sess else { return };

    // 松手判定：egui 的释放事件可能收不到（指针在窗口外、或捕获被抢），
    // 所以以 Win32 全局按键状态为准——按过之后变成「未按下」即视为松手。
    let released = ctx.input(|i| i.pointer.primary_released())
        || (cfg!(windows) && !crate::tray::pointer_down_now());
    if released {
        let rel_pos = ctx.input(|i| i.pointer.latest_pos())
            .or_else(|| {
                #[cfg(windows)]
                { crate::tray::cursor_screen()
                    .map(|(x, y)| egui::pos2(x as f32 / ppp - wx, y as f32 / ppp - wy)) }
                #[cfg(not(windows))]
                { None }
            });
        if let Some(q) = rel_pos {
            if let Some(gi) = cards.iter().position(|r| r.contains(q)) {
                if let Some((_, tile)) = flat.get(gi) {
                    emit(d, Action::NewItem { leaf: sess.leaf, key: tile.spec.key.clone() });
                }
            }
        }
        d.press.radial_new = None;
        d.press.tab_drag_consumed = true;
        d.clicks_blocked = true;
    }
}

/// 退场帧与 live 菜单共用同一个 Area id：合成器视角里只有一层、透明度
/// 只降不升，不会出现「菜单复活」闪。`d.menu_exit` 是 App 发布的许可，
/// UI 不会自己造一个。
fn draw_menu_exit(d: &mut Draw, ctx: &Context, tree: &Node, t: Theme,
                  menu: MenuId, pos: Pos2, alpha: f32,
                  live: &crate::live_blur::LiveBlur) {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.001 { return; }
    let saved_inert = d.inert;
    let saved_ghost = d.ghost;
    d.inert = true;
    d.ghost = true;
    d.menu_alpha = a;
    d.submenu = None;
    d.submenu_request = None;
    let w = menu_body_width(d, menu);
    // 退场沿用与入场相同的落位/方向：向上展开的菜单就该向上收回去，
    // 而不是统一向下淡出（用户反馈的「收起方向和展开方向对不上」）。
    let g = menu_exit_geom(ctx);
    let (place, pivot) = match g {
        Some(g) => (g.base, g.pivot),
        None => menu_place(d, menu, pos),
    };
    let slide = menu_slide(pivot, 1.0 - a);
    let max_h = g.map(|g| g.max_h)
        .unwrap_or_else(|| menu_scroll_max_h(d, place, pivot));
    let hint_h = g.map(|g| g.hint_h)
        .unwrap_or_else(|| menu_content_hint(d, menu));
    d.menu_layer = true;
    let exit_area = egui::Area::new(Id::new("zf-menu"))
        .fixed_pos(place + slide)
        .pivot(pivot)
        .order(egui::Order::Foreground)
        // 首帧就给出真实宽高：不给的话 Area 用 600×400 的默认值做
        // constrain，判定「下方放不下」于是顶到窗口上沿，菜单/模糊底
        // 整块跳位（用户看到的「歪」）。
        .default_size(g.map(|g| g.size).unwrap_or_else(|| egui::vec2(
            menu_outer_width(d, menu), menu_height_hint(d, menu))))
        .constrain(true)
        .show(ctx, |ui| {
            menu_frame(d.ctx, d.backdrop, d.backdrop_conf.clone(), ui, t, d.base_theme, a, false, false, false, false, Some(live),
                       Some(blur_key(d.menu_seq, 0)), |ui| {
                ui.set_width(w);
                let right = ui.max_rect().right() + 9.0;
                menu_scroll_body(ui, max_h, hint_h, |ui| {
                    menu_body(d, ui, menu, tree, right);
                });
            });
        });
    // 退场是入场的反放：FLIP 缩回去，而不是原地淡掉。
    ctx.set_transform_layer(
        egui::LayerId::new(egui::Order::Foreground, Id::new("zf-menu")),
        menu_flip(a, pivot, exit_area.response.rect.size()));
    d.menu_layer = false;
    d.menu_alpha = 1.0;
    d.inert = saved_inert;
    d.ghost = saved_ghost;
}

/// 菜单层在主窗口内 `Area`。背景由 `paint_menu` 用主题语义色画不透明
/// 圆角渐变，不贴材质纹理、不读 framebuffer，任何材质下颜色都恒定，
/// 入场动画结束不会换图，也就没有抖动或背景突变。
fn draw_menus(d: &mut Draw, ctx: &Context, tree: &Node, live: &crate::live_blur::LiveBlur) {
    // 独立窗口渲染：菜单画成贴主窗口的独立 OS 窗口，可超出主窗口边界。
    // 整合模式（默认）继续走下面的主窗口内 Area 路径，行为完全不变。
    if d.cfg.menu_window == 1 {
        draw_menus_windowed(d, ctx, tree, live);
    } else {
        draw_menus_integrated(d, ctx, tree, live);
    }
}

/// 把根菜单绘制期间写下的 `submenu_request` / `submenu_close` 结算成
/// `d.submenu`。
///
/// 请求是画菜单行时产生的（悬停或点击带 ▸ 的父项），结算必须在正式画子菜单
/// 之前做一次。整合与独立两条路径都要调用：独立路径早先漏了这一步，于是
/// 悬停父项只会高亮，第二个窗口永远等不到请求。
fn settle_submenu(d: &mut Draw) {
    let keep_sub = d.new_menu_editor.is_some();
    let request = if keep_sub { d.submenu_request = None; None } else { d.submenu_request.take() };
    let close = d.submenu_close && !keep_sub;
    let old_sub = d.submenu;
    if let Some((m, req_pos, pin)) = request {
        if old_sub.map(|(om, _)| om != m).unwrap_or(true) {
            d.sub_seq = d.sub_seq.wrapping_add(1);
            // 换成另一张子菜单：固定状态跟着新菜单走。
            d.submenu_pinned = pin;
        } else if pin {
            d.submenu_pinned = true;
        }
        d.submenu = Some((m, req_pos));
    } else if close && !d.submenu_pinned {
        // 固定态忽略「悬停到别的行」这种 close：点击固定之后，只有点击
        // 外部或点其他项才该关。
        if d.submenu.is_some() { d.sub_seq = d.sub_seq.wrapping_add(1); }
        d.submenu = None;
        d.submenu_pinned = false;
    }
}

/// 整合模式：菜单画在主窗口内的 `Area` 里，超出窗口的部分会被裁掉。
/// 独立窗口模式在子 viewport 不可用时（`ViewportClass::Embedded`）回退到这里。
fn draw_menus_integrated(d: &mut Draw, ctx: &Context, tree: &Node,
                         live: &crate::live_blur::LiveBlur) {
    let t = d.theme;
    let _ = (d.menu_seq, d.sub_seq);

    d.menu_alpha = 1.0;
    d.submenu_request = None;
    d.submenu_close = false;
    // 独立 viewport 方案已撤销：输入与坐标全部回到主窗口 Context。
    d.input_override = None;
    d.menu_origin = Pos2::ZERO;

    // HARD GATE：菜单层只在 App 发布了 live menu 或淡出 permit 时存在。
    if d.menu.is_none() {
        d.menu_rect = None;
        d.submenu = None;
        d.submenu_rect = None;
        d.picker_rect = None;
        // 菜单都没了，固定态必须一起清掉，否则下次弹出时会误判为「固定」。
        d.submenu_pinned = false;
        if let Some((gm, gp)) = d.menu_exit {
            let a = d.menu_exit_alpha;
            if a > 0.001 {
                crate::app::menu_trace::paint("ghost", gm, a);
                draw_menu_exit(d, ctx, tree, t, gm, gp, a, live);
            }
        }
        return;
    }
    let (menu, pos) = d.menu.unwrap();
    crate::app::menu_trace::paint("live", menu, 1.0);

    // 悬停展开的子菜单只是临时状态：指针完全离开「根菜单 + 子菜单」两块
    // 卡片后必须收起。此前只有菜单里的行会报告 close，指针一移到卡片外就
    // 再没有任何事件，子菜单会一直挂着不收（用户实测）。点击固定的子菜单
    // 例外——它只能靠点击外部或点其他项关闭。
    // 「新建 → 编辑菜单」是在**子菜单**里就地切成编辑态的：编辑面板比类型
    // 面板矮一截（少了文件夹/快捷方式那一行），指针还停在原处就会被判成
    // 「离开子菜单」→ 子菜单收起 → 编辑器跟着被丢弃，表现就是「点了编辑
    // 菜单，整个全关掉」。所以编辑态期间把子菜单钉住，只认「取消 / 完成 /
    // 点菜单外面」这三条退出路径。
    let keep_sub = d.new_menu_editor.is_some();
    if !d.submenu_pinned && !keep_sub && d.submenu.is_some() {
        if let Some(mr) = d.menu_rect {
            // 两块卡片各放宽 2pt：级联缝隙只有 0～2pt，贴着边缘划过不该
            // 判成「离开」。
            let mr = mr.expand(2.0);
            let sr = d.submenu_rect.map(|r| r.expand(2.0));
            let away = ctx.input(|i| match i.pointer.latest_pos() {
                Some(p) => !mr.contains(p) && !sr.is_some_and(|r| r.contains(p)),
                // 指针离开窗口时 egui 不再给坐标。
                None => true,
            });
            if away {
                d.submenu = None;
                d.submenu_rect = None;
            }
        }
    }

    // 菜单外点击关闭。卡片边上有圆角与 1px 描边，紧贴边缘的那一行（「编辑
    // 菜单」就在最底下）很容易点出 1～2pt 的偏差，判严了就会「点了最底下的
    // 一行，整张菜单直接消失」。所以先放宽再判。
    if let Some(mr) = d.menu_rect {
        let sub_rect = d.submenu_rect;
        let picker = d.picker_rect;
        let outside = ctx.input(|i| {
            if !i.pointer.primary_released() { return false; }
            let Some(p) = i.pointer.latest_pos() else { return false; };
            !mr.expand(3.0).contains(p)
                && !sub_rect.is_some_and(|r| r.expand(3.0).contains(p))
                && !picker.is_some_and(|r| r.expand(3.0).contains(p))
        });
        if outside { close_menu(d); }
    }

    let closing_now = d.menu.is_none();
    // 诊断用：ZF_MENU_ANIM_SECS 可临时拉长入场时长，便于抓动画中途帧。
    // 拉长时用一条不受 0.9s 收敛上限约束的独立计时（仅诊断）。
    let open_secs = std::env::var("ZF_MENU_ANIM_SECS").ok()
        .and_then(|v| v.parse::<f32>().ok()).unwrap_or(anim::NORMAL);
    let opening = if (open_secs - anim::NORMAL).abs() > 0.001 {
        let id = Id::new(("zf-menu-open-dbg", menu_token(menu), d.menu_seq));
        let mut start: Option<f64> = ctx.data(|m| m.get_temp(id));
        let now = ctx.input(|i| i.time);
        let s = *start.get_or_insert(now);
        ctx.data_mut(|m| m.insert_temp(id, s));
        let p = ((now - s) / open_secs as f64).clamp(0.0, 1.0) as f32;
        if p < 1.0 { ctx.request_repaint_after(Duration::from_millis(16)); }
        anim::ease(p)
    } else {
        anim::since_change(
            ctx, "zf-menu-open", (menu_token(menu), d.menu_seq), open_secs)
    };
    let open = if closing_now { 1.0 } else { opening };
    d.menu_alpha = open;
    d.submenu_request = None;
    d.submenu_close = false;

    let root_w = menu_body_width(d, menu);
    // 贴边翻转：右侧/下方放不下就向左/上展开，入场也顺着同一方向滑入。
    let (place, pivot) = menu_place(d, menu, pos);
    let slide = menu_slide(pivot, 1.0 - open);
    let mut menu_max_h = menu_scroll_max_h(d, place, pivot);
    if matches!(menu, MenuId::NewItem | MenuId::SubNew) {
        menu_max_h = menu_max_h.min(new_menu_cap_h(d));
    }
    let menu_hint_h = menu_height_hint(d, menu);
    let scroll_hint_h = menu_content_hint(d, menu);
    // 退场帧只读这份快照，不重新算落位/滚动参数。
    store_menu_exit_geom(d, MenuExitGeom {
        pivot, base: place, wpos: place, base_wpos: place, size: egui::vec2(
            menu_outer_width(d, menu),
            menu_hint_h.min(menu_max_h + POPUP_MARGIN * 2.0)),
        body_w: root_w, max_h: menu_max_h, hint_h: scroll_hint_h,
    });
    d.menu_layer = true;
    let mut content_h = 0.0_f32;
    let area = egui::Area::new(Id::new("zf-menu"))
        .fixed_pos(place + slide)
        .pivot(pivot)
        .order(egui::Order::Foreground)
        // 首帧就用真实宽高：默认 600×400 会让 constrain 误判「下方放不下」
        // 而把菜单顶到窗口上沿，导致卡片/模糊底整块跳位。
        .default_size(egui::vec2(
            menu_outer_width(d, menu),
            menu_hint_h.min(menu_max_h + POPUP_MARGIN * 2.0)))
        // 位置已由 menu_place 夹在窗口内；再开 constrain 会让 Area 用
        // 上一帧/估计尺寸二次顶到窗口边缘，菜单与模糊底整块跳位。
        .constrain(false)
        .show(ctx, |ui| menu_frame(d.ctx, d.backdrop, d.backdrop_conf.clone(), ui, t, d.base_theme,
                       open, false, true, false, false, Some(live),
                       Some(blur_key(d.menu_seq, 0)), |ui| {
                ui.set_width(root_w);
                let right = ui.max_rect().right() + 9.0;
                content_h = menu_scroll_body(ui, menu_max_h, scroll_hint_h, |ui| {
                    menu_body(d, ui, menu, tree, right);
                });
            }));
    let root_card = area.inner;
    // FLIP 入场：整层锚着「贴住按钮的那条边」放大，叠加在淡入上。
    ctx.set_transform_layer(
        egui::LayerId::new(egui::Order::Foreground, Id::new("zf-menu")),
        menu_flip(open, pivot, root_card.size()));
    d.menu_layer = false;
    // 记「内容高 + 边框」，而不是卡片高：滚动时卡片高被压成 max_h，拿它当
    // 下一帧的 hint 会让滚动区被误撤、菜单重新占满整屏。
    if content_h > 1.0 {
        menu_height_remember(d, menu, content_h + POPUP_MARGIN * 2.0);
    } else {
        menu_height_remember(d, menu, area.response.rect.height());
    }

    if d.menu.is_none() {
        d.menu_rect = None;
        d.submenu = None;
        d.submenu_rect = None;
        d.submenu_request = None;
        d.submenu_close = false;
        d.menu_alpha = 1.0;
        return;
    }
    d.menu_rect = Some(root_card);

    // 根菜单的 hover 报告决定子菜单去留。编辑态例外：此时子菜单就是编辑
    // 面板本身，任何「换一张子菜单 / 收起」都会把编辑器一起带走。
    settle_submenu(d);

    let Some((sub, sub_pos)) = d.submenu else {
        d.submenu_rect = None;
        d.menu_alpha = 1.0;
        return;
    };
    let sub_open = anim::since_change(
        ctx, "zf-submenu-open", (menu_token(sub), d.sub_seq), anim::NORMAL);
    d.menu_alpha = sub_open;
    let sub_w = menu_body_width(d, sub);
    // 子菜单同样按锚点翻转：右侧放不下就贴到父菜单左侧展开，入场方向一致。
    // 翻转时锚点换成父菜单左缘，否则菜单右缘会压回父菜单身上。
    // 注意用 `menu_place_pointer`：子菜单贴的是父菜单里的那一行，不是按钮。
    let (mut sub_place, sub_pivot) = menu_place_pointer(d, sub, sub_pos);
    if matches!(sub_pivot, Align2::RIGHT_TOP | Align2::RIGHT_BOTTOM) {
        if let Some(mr) = d.menu_rect { sub_place.x = mr.left(); }
    }
    let sub_slide = menu_slide(sub_pivot, 1.0 - sub_open);
    d.menu_layer = true;
    let sub_card = egui::Area::new(Id::new("zf-submenu"))
        .fixed_pos(sub_place + sub_slide)
        .pivot(sub_pivot)
        .order(egui::Order::Tooltip)
        .default_size(egui::vec2(
            menu_outer_width(d, sub),
            menu_height_hint(d, sub)))
        .constrain(false)
        .show(ctx, |ui| menu_frame(d.ctx, d.backdrop, d.backdrop_conf.clone(), ui, t, d.base_theme,
                       sub_open, false, true, false, false, Some(live),
                       Some(blur_key(d.menu_seq, 1)), |ui| {
                ui.set_width(sub_w);
                let right = ui.max_rect().right() + 9.0;
                menu_body(d, ui, sub, tree, right);
            }))
        .inner;
    // 子菜单同一套 FLIP：锚着贴父菜单的那条边放大。
    ctx.set_transform_layer(
        egui::LayerId::new(egui::Order::Tooltip, Id::new("zf-submenu")),
        menu_flip(sub_open, sub_pivot, sub_card.size()));
    d.menu_layer = false;
    menu_height_remember(d, sub, sub_card.height());
    d.submenu_rect = Some(sub_card);
    d.submenu_request = None;
    d.submenu_close = false;
    d.menu_alpha = 1.0;
}


/// 菜单子窗口的窗口属性。打开态与关闭态（常驻隐藏）必须**完全一致**：
/// `ViewportBuilder::patch` 只要发现除 size/position/visible 之外的属性变了，
/// 就会把整个 OS 窗口销毁重建，而重建发生在当前这一帧里 —— 正是要避免的。
/// 独立窗口版菜单/子菜单共用的 OS 窗口参数。两个窗口必须**逐字段一致**地
/// 走同一份 builder：`ViewportBuilder::patch` 只要发现任一 flag 变化就会销毁
/// 重建 OS 窗口，圆角、位置会跟着丢。
///
/// 圆角靠「借背景」：窗口隐藏帧用 `tray::capture_client_rgba` 抓窗口背后的
/// 真实桌面像素（`menu_patch`），显示时铺满整窗，卡片再用 `fine_round_fill`
/// 自绘细弧叠上去 —— 圆角外露出的就是桌面本身，视觉等同真透明。
/// 为什么不用 `SetWindowRgn` / 逐像素 alpha：Win10 的 glow 交换链没有逐像素
/// alpha（实测 `with_transparent(true)` 加全透明清屏色也没用，清屏色 alpha
/// 恒为 255，DWM 按不透明窗合成），而区域裁剪是纯像素台阶（用户实测
/// 「坑坑洼洼」）；可见帧调 `SetWindowRgn` 还会让 DWM 重入、破坏交换链、
/// 进程假死（实测无 panic 无 dump），`LWA_COLORKEY` 的 layered 路径同样假死。
/// 卡片圆角由 `fine_round_fill` 自绘，独立窗口里不画 egui 投影
/// （窗口==卡片，投影会被窗口边裁断成四角黑楔）。
fn menu_viewport_builder(title: &str, wsz: [f32; 2], wpos: [f32; 2], visible: bool)
    -> egui::ViewportBuilder
{
    let mut b = egui::ViewportBuilder::default()
        .with_title(title)
        .with_decorations(false)
        .with_resizable(false)
        .with_maximized(false)
        .with_maximize_button(false)
        .with_minimize_button(false)
        .with_close_button(false)
        .with_inner_size([wsz[0], wsz[1]])
        .with_min_inner_size([wsz[0], wsz[1]])
        .with_max_inner_size([wsz[0], wsz[1]])
        .with_position(wpos)
        .with_always_on_top()
        .with_taskbar(false)
        .with_active(false)
        .with_visible(visible);
    if let Some(icon) = crate::window_icon_cached() { b = b.with_icon(icon); }
    b
}

/// 弹层入场时长。`ZF_MENU_ANIM_SECS` 可临时拉长：0.14s 的曲线靠截图采样
/// 抓不到中途帧，诊断「到底有没有动画」时把它设成 1.0 以上再抓。
fn menu_anim_secs() -> f32 {
    std::env::var("ZF_MENU_ANIM_SECS").ok()
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|s| *s > 0.0)
        .unwrap_or(anim::NORMAL)
}

/// 独立弹层窗口的入场进度（0→1）。
///
/// 计时不能早于窗口真正显示的那一帧：冷启动时两帧隐藏预热本身就可能花掉
/// 0.15s，若从 `ShowMenu` 起算，首帧 present 时动画已经跑完（用户看到的
/// 「冷启动第一次开菜单没有动画」）。这里让预热帧完全不碰动画状态，等
/// `popup::frame` 报告 `shown_at` 之后再第一次调用 `anim::enter`：起点就是
/// 窗口出现的第一帧，后续到点必然收敛到 1。
fn menu_reveal(ctx: &Context, key: impl std::hash::Hash, shown_at: Option<Instant>) -> f32 {
    match shown_at {
        Some(_) => anim::enter(ctx, key, 0.0, menu_anim_secs()),
        None => 0.0,
    }
}

/// 一张 live 菜单最后一帧的几何与滚动参数。
///
/// 退场必须**逐帧放同一部电影的倒带**：只要有一项（hint、max_h、pivot、
/// 未位移的落点）重新算一遍，就会出现「底下一行被截断」「关菜单时整张卡
/// 变成滚动式」这类和入场对不上的画面。所以绘制 live 菜单时把参数存下来，
/// 幽灵帧只读，不重算。
#[derive(Clone, Copy)]
struct MenuExitGeom {
    pivot: Align2,
    /// 没加入场位移的锚点；退场按 `menu_slide(pivot, 1-a)` 回到原位。
    base: Pos2,
    /// 独立窗口的左上角（屏幕逻辑点）；`base_wpos` 是没加入场位移的版本。
    wpos: Pos2,
    base_wpos: Pos2,
    size: egui::Vec2,
    body_w: f32,
    /// 传入 `menu_scroll_body` 的两个值，必须与 live 帧完全相同。
    max_h: f32,
    hint_h: f32,
}

fn menu_exit_geom_id() -> Id { Id::new("zf-menu-exit-geom") }

fn store_menu_exit_geom(d: &Draw, g: MenuExitGeom) {
    d.ctx.data_mut(|m| m.insert_temp(menu_exit_geom_id(), g));
}

fn menu_exit_geom(ctx: &Context) -> Option<MenuExitGeom> {
    ctx.data(|m| m.get_temp(menu_exit_geom_id()))
}

/// FLIP 式入场：以「贴住锚点的那条边」为中心，从 94% 放大到 100%，再朝锚点
/// 方向带一点位移——和 Win11 弹层一样，菜单是从按钮那条边「长出来」的，而不是
/// 原地淡一下。`open` 同时也是退场的进度（1→0 就反向缩回去）。
fn menu_flip(open: f32, pivot: Align2, size: egui::Vec2) -> egui::emath::TSTransform {
    let t = open.clamp(0.0, 1.0);
    let s = 0.94 + 0.06 * t;
    let ox = if pivot.x() == egui::Align::RIGHT { size.x } else { 0.0 };
    let oy = if pivot.y() == egui::Align::BOTTOM { size.y } else { 0.0 };
    egui::emath::TSTransform {
        scaling: s,
        translation: egui::vec2(ox, oy) * (1.0 - s),
    }
}

/// 独立弹层窗口的整窗底板：先铺隐藏帧 BitBlt 抓来的「窗口背后的真实像素」，
/// 再按 `alpha` 叠圆角边框与卡片底色。
///
/// 卡片底色必须跟着 `alpha` 一起淡，否则入场第一帧就是一块不透明色块、
/// 退场是一整块忽然消失——只淡文字看起来就像没有动画。底下有真实背景像素
/// 兜着，半透明底色不会合成出黑边（纯色兜底分支必须不透明：清屏色是黑的）。
fn popup_floor(vctx: &Context, ui: &Ui, title: &'static str, patch: Id,
               capture: bool, t: Theme, base: Theme, alpha: f32) {
    let a = alpha.clamp(0.0, 1.0);
    let floor = anim::mix(base.list_bg, base.popup, a);
    match menu_patch(vctx, title, patch, capture) {
        Some(tex) => {
            ui.painter().image(tex.id(), ui.max_rect(),
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0),
                    egui::pos2(1.0, 1.0)),
                Color32::WHITE);
            // 卡片本体比窗口内缩 1px（材质自模糊时外框 fill 是透明的），不把
            // 这圈补上就会露出背景贴图，肉眼看是卡片边框内侧一条亮线。边框与
            // 底板都用 `fine_round_fill` 的细弧画：Frame 自带的描边是 8 段/
            // 象限的粗弧，四角会留下锯齿阶梯。
            let card = ui.max_rect();
            // 外圈仍是圆角细弧，内圈半径少 1：这样四角都有等宽描边，不会再
            // 漏出底下那张借来的背景贴图（之前外圈整块矩形让四个角变方）。
            ui.painter().add(fine_round_fill(
                card, POPUP_CORNER as f32, anim::dim(t.border, a)));
            ui.painter().add(fine_round_fill(
                card.shrink(1.0), POPUP_CORNER as f32 - 1.0,
                anim::dim(floor, a)));
        }
        None => {
            ui.painter().rect_filled(ui.max_rect(),
                egui::CornerRadius::ZERO, floor);
        }
    }
}

/// 在独立弹层窗口里画一张完整菜单卡片（底板 + 内容），返回实测内容高。
/// 入场与退场共用它，两边的圆角/内边距/滚动上限才不会一边一个样。
#[allow(clippy::too_many_arguments)]
fn paint_menu_card(d: &mut Draw, vctx: &Context, ui: &mut Ui, title: &'static str,
                   patch: Id, capture: bool, t: Theme, menu: MenuId, tree: &Node,
                   alpha: f32, body_w: f32, max_h: f32, hint_h: f32) -> f32 {
    popup_floor(vctx, ui, title, patch, capture, t, d.base_theme, alpha);
    let saved_override = d.input_override.clone();
    d.input_override = Some(vctx.clone());
    let saved_layer = d.menu_layer;
    d.menu_layer = true;
    let right = ui.max_rect().right() + 9.0;
    let mut content_h = 0.0_f32;
    menu_frame(d.ctx, d.backdrop, d.backdrop_conf.clone(), ui, t, d.base_theme,
               alpha, false, false, false, true, None, None,
               |ui| {
        ui.set_width(body_w);
        content_h = menu_scroll_body(ui, max_h, hint_h, |ui| {
            menu_body(d, ui, menu, tree, right);
        });
    });
    d.menu_layer = saved_layer;
    d.input_override = saved_override;
    content_h
}

/// 独立子菜单窗口上一帧的几何快照。
///
/// `d.submenu` 一变 None，就没有任何东西还在描述那张卡片了：窗口若当场
/// 隐藏，子菜单就是「啪」地消失。所以收起时把几何留下来，再用
/// `closed_at` 驱动一段与根菜单等长的淡出，最后才真正关窗。
#[derive(Clone, Copy)]
struct SubGeom {
    menu: MenuId,
    /// 窗口尺寸（逻辑点）。
    size: [f32; 2],
    /// 窗口左上角（屏幕逻辑点）；`base_pos` 是没加入场位移的版本。
    pos: [f32; 2],
    base_pos: [f32; 2],
    body_w: f32,
    max_h: f32,
    hint_h: f32,
    /// 卡片贴住父菜单的那条边：退场要按它反向缩回。
    pivot: Align2,
    /// 收起时刻；`None` 表示这张卡片还开着。
    closed_at: Option<Instant>,
}

/// 独立窗口版菜单：根菜单画在贴主窗口、不抢焦点、纯系统背板的常驻 OS 窗口。
/// 约束见 specs 2026-11-23：不抢焦点 / 常驻隐藏 / 预热两帧 / 纯系统渲染 /
/// 圆角只在隐藏帧设。
fn draw_menus_windowed(d: &mut Draw, ctx: &Context, tree: &Node,
                       live: &crate::live_blur::LiveBlur) {
    let t = d.theme;
    d.menu_alpha = 1.0;
    d.submenu_request = None;
    d.submenu_close = false;
    d.input_override = None;
    d.menu_origin = Pos2::ZERO;

    // 关闭态只清状态，**不再提前返回**（见下面的 idle 分支）。
    let want = d.menu.is_some();
    if !want {
        d.menu_rect = None;
        d.submenu = None;
        d.submenu_rect = None;
        d.submenu_pinned = false;
    }
    // 上一帧的真实几何：关闭帧拿它把窗口（隐藏）留在原处，尺寸与位置都不变，
    // `ViewportBuilder::patch` 才不会因为尺寸变化重建 OS 窗口。
    let geom_id = Id::new("zf-menu-window-geom");
    let remembered: Option<(f32, f32, f32, f32, f32, [f32; 2])> =
        ctx.data(|m| m.get_temp(geom_id));

    // 关闭帧：窗口常驻但隐藏。绝不在这里「不建窗直接 return」——那样窗口只能
    // 在菜单打开的那一帧现场创建，而那一帧正处在鼠标事件处理里；实测这条
    // 路径会把主进程卡死（右键后系统里没有「弹出菜单」窗口，约 3.6s 后主
    // 窗口变成未响应）。独立菜单窗没有这个问题，因为窗口在打开前就建好了。
    let Some((menu, pos)) = d.menu else {
        let (sw, sh, wpos, shrunk) = match remembered {
            Some((_, bw, hint, sw, sh, wpos)) => (sw, sh, wpos, (bw, hint)),
            None => (260.0, 246.0, [60.0, 60.0], (246.0, 232.0)),
        };
        // 幽灵透明度就是「入场进度」的倒放值：位移也必须按同一个 pivot 倒放。
        let ghost_alpha = d.menu_exit_alpha.clamp(0.0, 1.0);
        let g = menu_exit_geom(ctx);
        let (sw, sh, wpos, shrunk) = match g {
            Some(g) => {
                let s = menu_slide(g.pivot, 1.0 - ghost_alpha);
                let p = g.base_wpos + s;
                (g.size.x, g.size.y, [p.x, p.y],
                 (g.body_w, g.hint_h))
            }
            None => (sw, sh, wpos, shrunk),
        };
        // 退场：App 发布的幽灵许可（`menu_exit` + 逐帧透明度）就是动画时钟。
        // 独立窗口没法像整合路径那样把残影画在主窗口里（会错位），所以在
        // **这块窗口里**把同一张卡片按透明度重画一遍——不画的话，`d.menu`
        // 变 None 的下一帧窗口就直接隐藏，关菜单一个中间帧都没有。
        let ghost = d.menu_exit.filter(|_| d.menu_exit_alpha > 0.001);
        let alpha = d.menu_exit_alpha.clamp(0.0, 1.0);
        // 淡出期间窗口要继续可见（`want = true`，否则预热闸门会被清成关闭）；
        // 淡完的下一帧才 want=false：窗口隐藏 + 闸门复位，下次打开重新预热。
        let gate = crate::popup::frame(ctx, "zf-menu-window", ghost.is_some());
        if ghost.is_some() { ctx.request_repaint_after(Duration::from_millis(16)); }
        // 可见性只看预热闸门，**不重跑** `menu_window_vis` 的尺寸标定：
        // 那套标定要求「客户区尺寸连续两帧不变」，关闭帧里等它收敛没意义，
        // 还会把 `st.want` 清成 false —— 下次打开要重新标定，窗口就一直
        // 不显示（菜单「打开了却看不见」）。区域裁剪在打开那次隐藏帧里装好
        // 之后与当前尺寸一致，这里沿用即可。
        let vis = gate.visible;
        let b = menu_viewport_builder(
            crate::menu_layer::ROOT_TITLE, [sw, sh], wpos, vis);
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("zf-menu-window"), b,
            |vctx, class| {
                if class == egui::ViewportClass::Embedded { return; }
                // 没有幽灵许可时这一帧不画任何东西：窗口保持隐藏、位置与尺寸
                // 沿用上一帧，`ViewportBuilder::patch` 才不会因为几何变化重建
                // OS 窗口。抓背景只能在隐藏帧做，这些帧正是唯一保证隐藏的时机。
                let Some((gm, _)) = ghost else { return };
                vctx.set_style(ctx.style());
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(vctx, |ui| {
                        // 同一张卡片、同一条透明度曲线收尾：不可交互，也不许再
                        // 请求子菜单（和整合路径的 `draw_menu_exit` 同规则）。
                        let saved_inert = d.inert;
                        let saved_ghost = d.ghost;
                        let saved_alpha = d.menu_alpha;
                        let saved_sub = d.submenu;
                        d.inert = true;
                        d.ghost = true;
                        d.submenu = None;
                        d.submenu_request = None;
                        d.menu_alpha = alpha;
                        let max_h = g.map(|g| g.max_h)
                            .unwrap_or((sh - POPUP_MARGIN * 2.0).max(1.0));
                        let hint_h = g.map(|g| g.hint_h)
                            .unwrap_or(shrunk.1);
                        let _ = paint_menu_card(d, vctx, ui,
                            crate::menu_layer::ROOT_TITLE, Id::new("zf-menu-patch"),
                            !vis, t, gm, tree, alpha, shrunk.0, max_h, hint_h);
                        // 退场没有 FLIP：见入场处的说明（背景层是主窗口那一层）。
                        d.menu_alpha = saved_alpha;
                        d.submenu = saved_sub;
                        d.inert = saved_inert;
                        d.ghost = saved_ghost;
                    });
            });
        let _ = live;
        return;
    };

    let w = menu_outer_width(d, menu);
    // 内容宽要用「内宽」：窗口尺寸 `w` 已经把左右内边距算进去了，`menu_frame`
    // 还会再各扣 POPUP_MARGIN，用 `w` 当 set_width 会让内容比可用区宽 14pt，
    // 卡片右缘被窗口裁掉（快捷键提示正好在那条边上）。
    let body_w = menu_body_width(d, menu);
    let hint_h = menu_height_hint(d, menu);

    let ppp = ctx.pixels_per_point().max(0.01);
    let mon = ctx.input(|i| i.viewport().monitor_size)
        .unwrap_or(egui::vec2(1920.0, 1080.0));
    // 主窗口客户区原点（屏幕逻辑点）；自绘标题栏，outer_rect.min 即客户区原点。
    let client_origin = ctx.input(|i| i.viewport().outer_rect)
        .map(|r| r.min).unwrap_or(Pos2::ZERO);

    // 独立模式的关键：落位基准是**显示器工作区**，不是主窗口客户区。
    // 复用 menu_place 会按主窗口边界翻转/夹紧，菜单永远伸不出窗口——那就
    // 失去了「独立窗口」的意义。这里把显示器工作区（物理像素→逻辑点）当作
    // `menu_place_in` 的 `sr`，锚点换成屏幕逻辑点，于是菜单优先在锚点
    // 右下方展开，只有碰到显示器边缘才翻转/夹紧。
    let wa = crate::tray::work_area(0); // [left, top, right, bottom] 物理像素
    let (sr, anchor_screen) = match wa {
        Some([l, t, r, b]) => (
            egui::Rect::from_min_max(
                egui::pos2(l as f32 / ppp, t as f32 / ppp),
                egui::pos2(r as f32 / ppp, b as f32 / ppp)),
            egui::pos2(
                client_origin.x + pos.x,
                client_origin.y + pos.y),
        ),
        None => (
            egui::Rect::from_min_size(Pos2::ZERO, mon),
            egui::pos2(client_origin.x + pos.x, client_origin.y + pos.y),
        ),
    };
    // 显示器内的落位（屏幕逻辑点）。height 用 hint，翻转只需大致高度。
    // 按钮下拉：贴着按钮正下方（把锚点矩形从客户区换算到屏幕点）；
    // 右键菜单没有锚点，仍按指针落位。
    let (place_screen, pivot) = match menu_anchor(d) {
        Some(btn) => menu_place_below_in(
            sr, w, hint_h, btn.translate(client_origin.to_vec2())),
        None => menu_place_in(sr, w, hint_h, anchor_screen),
    };
    // 入场进度对齐全窗口预热之后（见 `menu_reveal`），菜单开着就一直按
    // 60fps 请求重绘，动画与卡内悬停才不会被空闲掉。
    let gate = crate::popup::frame(ctx, "zf-menu-window", true);
    ctx.request_repaint_after(Duration::from_millis(16));
    let open = menu_reveal(ctx, ("zf-menu-open", menu_token(menu), d.menu_seq),
                           gate.shown_at);
    // 退场帧要用同一个 pivot 反向缩回去：窗口还在、内容还在，只是 `d.menu`
    // 已经清空，pivot 只能先记在这里。
    ctx.data_mut(|m| m.insert_temp(Id::new("zf-menu-pivot"), pivot));
    let slide = menu_slide(pivot, 1.0 - open);
    let base_screen = place_screen;
    let place_screen = place_screen + slide;
    // 滚动上限按「锚点到显示器所朝那条边」的余量给。
    let mut menu_max_h = menu_scroll_max_h_in(sr, place_screen, pivot);
    if matches!(menu, MenuId::NewItem | MenuId::SubNew) {
        menu_max_h = menu_max_h.min(new_menu_cap_h_in(sr.height(), d.cfg.menu_max_height));
    }
    let hint_capped = hint_h.min(menu_max_h + POPUP_MARGIN * 2.0);
    // 退场用同一份几何/滚动参数：倒放时才不会出现「底部被截断 / 变滚动式」。
    store_menu_exit_geom(d, MenuExitGeom {
        pivot, base: base_screen, wpos: place_screen, base_wpos: place_screen,
        size: egui::vec2(w, hint_capped), body_w,
        max_h: menu_max_h, hint_h: menu_content_hint(d, menu),
    });
    d.menu_alpha = open;

    // 窗口高度会被 egui 当成 `ui.max_rect` 的可用高，反过来限制内容布局：
    // 若按一个偏小的 hint 定高，超出部分被窗口裁掉、`ui.min_rect()` 也只
    // 测到裁掉后的高度，hint 永远长不上去（鸡生蛋）。所以还没有实测缓存
    // （hint 仍为默认 260）时先按显示器允许的最大高开，让内容完整布局；
    // 测出真实内容高写回 hint 后（下一帧起），窗口再收缩到真实高。
    const DEFAULT_HINT: f32 = 260.0;
    let first_frame = (hint_h - DEFAULT_HINT).abs() < 0.5;
    let win_h = if first_frame {
        (menu_max_h + POPUP_MARGIN * 2.0).min(mon.y)
    } else {
        hint_capped
    };
    // 窗口尺寸取整到整点：egui 的屏幕矩形来自后端报告的 inner_rect，而
    // 交换链的像素尺寸是整数。给一个 209.625 的宽度时窗口是 210px、egui 只
    // 认 209.625，右/下最外 0.375px 永远没被卡片盖到，露出一条比卡片底色更暗
    // 的边（实测右缘 x=838/839 是 #1F1F1F）。取整后卡片正好铺满整窗。
    let wsz = crate::menu_layer::window_size(w, win_h, mon);
    let wsz = [wsz[0].ceil(), wsz[1].ceil()];
    // 落位：`menu_place_in` 给的是「卡片哪个角贴锚点」，OS 窗口只认左上角，
    // 折算出左上角后再夹进工作区 —— 否则贴屏幕底部/右缘右键时整张菜单会被
    // 推出屏幕外（翻上/翻左实际仍朝右下生长）。
    let wpos = crate::menu_layer::window_topleft(place_screen, pivot, wsz, sr);
    // 记下这帧的真实几何，关闭帧要靠它把隐藏窗口留在原处（不重建窗口）。
    ctx.data_mut(|m| m.insert_temp(geom_id, (w, body_w, hint_h, wsz[0], wsz[1], wpos)));
    if let Some(mut g) = menu_exit_geom(ctx) {
        g.wpos = egui::pos2(wpos[0], wpos[1]);
        g.base_wpos = g.wpos - slide;
        g.size = egui::vec2(wsz[0], wsz[1]);
        store_menu_exit_geom(d, g);
    }

    // 纯系统渲染（DWM 背板 + 区域圆角）在独立菜单窗口上不可用：
    // `round_viewport` / `sysbackdrop::apply` 必须在窗口**隐藏**时调用，而这个
    // 窗口是按菜单尺寸即时改大小的 —— 尺寸一变 eframe 就重建 OS 窗口，圆角与
    // 背板随之丢失；若在可见帧补做一次，DWM 会在绘制中途重入窗口过程，GL
    // swapchain 被破坏，进程直接假死（无 panic、无 dump；实测右键后约 3.6s
    // 主窗口变「未响应」）。所以退到设计文档允许的兜底：不透明主题色窗口，
    // 卡片圆角由窗口内自绘完成，DWM 背板一律不碰。

    // 圆角不再靠 `SetWindowRgn` 硬裁（像素级锯齿），改为「借背景」：隐藏帧
    // 抓一次窗口背后的真实像素铺在整窗底层，卡片自绘的圆角抗锯齿边混在它上面
    // = 视觉真透明。
    let menu_vis = menu_window_vis(ctx, crate::menu_layer::ROOT_TITLE,
        Id::new("zf-menu-region"), wsz, gate.visible);
    let b = menu_viewport_builder(
        crate::menu_layer::ROOT_TITLE, wsz, wpos, menu_vis);

    // 窗口高度来自 `menu_height_hint`（上一帧实测值）。独立模式下这张卡片
    // 不在 Area 里，没有别处会写回实测高度，不在这里记就永远停在 260 默认值，
    // 高于它的菜单会被固定尺寸的窗口裁掉。
    let mut content_h = 0.0_f32;
    let mut embedded = false;
    ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of("zf-menu-window"), b,
        |vctx, class| {
            // 子 viewport 是一个独立的 egui Context，字体/配色不会自动继承主
            // 窗口。不显式拷贝的话，卡片虽按主题色铺底，里面的文字却按 egui
            // 默认样式取色（深色字压在深色底上，几乎读不清）。
            vctx.set_style(ctx.style());
            if class == egui::ViewportClass::Embedded {
                // 后端不支持子 viewport：退回主窗口内绘制，菜单照样能用。
                embedded = true;
                return;
            }
            // 预热（隐藏）帧也画完整内容：窗口高来自上一帧实测的内容高，隐藏
            // 帧若留空就永远测不到真实内容高，窗口随后在可见帧才长为真实高度，
            // 而那时窗口已经显示出来，卡片的实测高与窗口高对不上，底部被裁。
            // 隐藏帧同样布局一次，实测高在下一隐藏帧就收敛，窗口按最终高度建好
            // 再显示。
            // 窗口尺寸是被 `ViewportBuilder` 改的，而 egui 每帧的屏幕矩形/裁剪
            // 矩形来自后端报告的 inner_rect：若后端这一帧还报着旧尺寸，绘制就会
            // 被裁在旧高度上（实测窗口 340、菜单只画到 245，下面 95px 全透明）。
            // 尺寸没对齐时主动发一次 InnerSize，逼后端把交换链一起改到目标尺寸。
            let reported = vctx.input(|i| i.viewport().inner_rect.map(|r| r.size()));
            if let Some(rs) = reported {
                if (rs.x - wsz[0]).abs() > 0.5 || (rs.y - wsz[1]).abs() > 0.5 {
                    vctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                        egui::vec2(wsz[0], wsz[1])));
                }
            }
            // 尺寸后再显示。
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(vctx, |ui| {
                    // 底板 + 内容一体：入场按 `open` 淡入，退场按幽灵透明度淡出，
                    // 两边共用 `paint_menu_card`，圆角/内边距/滚动上限只有一个版本。
                    content_h = paint_menu_card(d, vctx, ui,
                        crate::menu_layer::ROOT_TITLE, Id::new("zf-menu-patch"),
                        !menu_vis, t, menu, tree, open, body_w, menu_max_h,
                        menu_exit_geom(ctx).map(|g| g.hint_h)
                            .unwrap_or_else(|| menu_content_hint(d, menu)));
                    // 独立窗口**不能**做层缩放：immediate viewport 的回调跟主窗口
                    // 共用同一个 Context，`LayerId::background()` 就是主窗口那一层，
                    // 缩放它会让整个软件 UI 一起缩小（用户实测）。这里只保留
                    // 淡入 + 位移 + 卡片底色淡入；FLIP 缩放只在主窗口内的整合模式做。
                    let _ = pivot;
                });
        });

    if embedded {
        draw_menus_integrated(d, ctx, tree, live);
        return;
    }

    // 与整合路径同一条规则：记「内容高 + 边框」而不是卡片高，否则滚动时
    // 卡片被压成 max_h，拿它当下一帧的 hint 会让滚动区被误撤。
    if content_h > 1.0 {
        menu_height_remember(d, menu, content_h + POPUP_MARGIN * 2.0);
    }

    // 点菜单项会在绘制过程中 close_menu。整合路径在这里立刻清掉状态并返回；
    // 独立路径也必须如此，否则下面会把已经关掉的那张卡的矩形重新写进
    // `menu_rect`，App 拿到的就是「菜单已关但矩形还在」的自相矛盾状态。
    if d.menu.is_none() {
        d.menu_rect = None;
        d.submenu = None;
        d.submenu_rect = None;
        d.submenu_request = None;
        d.submenu_close = false;
        d.menu_alpha = 1.0;
        return;
    }

    // 卡片在屏幕上的矩形（屏幕逻辑点），用于「点击卡片外关闭」判定。
    let card_screen = egui::Rect::from_min_size(
        egui::pos2(wpos[0], wpos[1]), egui::vec2(wsz[0], wsz[1]));
    d.menu_rect = Some(card_screen);

    // 根菜单的悬停 / 点击在绘制时写下子菜单请求，这里结算成 `d.submenu`，
    // 下面才会为它开第二个窗口。
    settle_submenu(d);

    // —— 子菜单：第二个独立窗口槽（仅当根菜单请求了子菜单）——
    let mut sub_card_screen: Option<egui::Rect> = None;
    // 上一帧子菜单的几何。收起后窗口不能当场消失（那样子菜单没有关闭动画），
    // 所以留着它把卡片淡出画完，见下面的 `SubGeom`。
    let sub_rec_id = Id::new("zf-submenu-geom");
    let sub_rec: Option<SubGeom> = ctx.data(|m| m.get_temp(sub_rec_id));
    let sub_fade_secs = crate::menu_exit::FADE.as_secs_f32().max(0.001);
    // 本帧要画的卡片：几何 + 透明度 + 窗口是否可显示。`None` 表示这一帧没有
    // 子菜单。预热闸门每帧只能推进一次，所以 `visible` 在这里一并带出来。
    let mut sub_paint: Option<(SubGeom, f32, bool)> = None;
    if let Some((sub, sub_pos)) = d.submenu {
        let sub_w = menu_body_width(d, sub);
        let sub_hint = menu_height_hint(d, sub);
        // 子菜单锚点在**根菜单窗口**的局部坐标里（`menu_row_sub` 用子窗口的
        // 行矩形算出来的），所以基准是根菜单窗口左上角，不是主窗口客户区原点。
        // 用 client_origin 会把子菜单甩到主窗口左侧的错误位置。
        let sub_anchor = egui::pos2(wpos[0] + sub_pos.x, wpos[1] + sub_pos.y);
        let (mut sub_place, sub_pivot) = menu_place_in(sr, sub_w + 14.0, sub_hint, sub_anchor);
        // 向左展开时贴父菜单左缘（父卡片是屏幕点，二者同系）。
        if matches!(sub_pivot, Align2::RIGHT_TOP | Align2::RIGHT_BOTTOM) {
            sub_place.x = card_screen.left();
        }
        // 入场进度同样延后到窗口预热之后（见 `menu_reveal`）。
        let sub_gate = crate::popup::frame(ctx, "zf-submenu-window", true);
        let sub_open = menu_reveal(ctx,
            ("zf-submenu-open", menu_token(sub), d.sub_seq), sub_gate.shown_at);
        ctx.request_repaint_after(Duration::from_millis(16));
        let sub_slide = menu_slide(sub_pivot, 1.0 - sub_open);
        let sub_place = sub_place + sub_slide;
        let sub_max_h = menu_scroll_max_h_in(sr, sub_place, sub_pivot);
        let sub_hint_capped = sub_hint.min(sub_max_h + POPUP_MARGIN * 2.0);
        const DEFAULT_SUB_HINT: f32 = 260.0;
        let sub_first = (sub_hint - DEFAULT_SUB_HINT).abs() < 0.5;
        let sub_win_h = if sub_first {
            (sub_max_h + POPUP_MARGIN * 2.0).min(mon.y)
        } else {
            sub_hint_capped
        };
        // 与根菜单同一原因取整到整点，卡片才能铺满整窗。
        let swsz = crate::menu_layer::window_size(sub_w + 14.0, sub_win_h, mon);
        let swsz = [swsz[0].ceil(), swsz[1].ceil()];
        // 与根菜单同一套落位规则：pivot → 窗口左上角，再夹进工作区。
        let swpos = crate::menu_layer::window_topleft(sub_place, sub_pivot, swsz, sr);
        let geom = SubGeom {
            menu: sub, size: swsz, pos: swpos,
            base_pos: [swpos[0] - sub_slide.x, swpos[1] - sub_slide.y],
            body_w: sub_w, max_h: sub_max_h, hint_h: sub_hint_capped,
            pivot: sub_pivot, closed_at: None,
        };
        ctx.data_mut(|m| m.insert_temp(sub_rec_id, geom));
        sub_paint = Some((geom, sub_open, sub_gate.visible));
    } else {
        d.submenu_rect = None;
        // 子菜单收起：从上一帧的几何开始按 `menu_exit::FADE` 同一时长淡出。
        if let Some(mut g) = sub_rec {
            let at = *g.closed_at.get_or_insert_with(Instant::now);
            let t = (at.elapsed().as_secs_f32() / sub_fade_secs).clamp(0.0, 1.0);
            if t < 1.0 {
                g.closed_at = Some(at);
                ctx.data_mut(|m| m.insert_temp(sub_rec_id, g));
                ctx.request_repaint_after(Duration::from_millis(16));
                // 入场是 ease(p)，退场取它在 1-p 处的值 = 严格倒放；
                // 顺便按同一个 pivot 把入场位移倒回去。
                let a = anim::ease(1.0 - t);
                let s = menu_slide(g.pivot, 1.0 - a);
                g.pos = [g.base_pos[0] + s.x, g.base_pos[1] + s.y];
                // 退场期间窗口保持可见，计数器已「显示过」，闸门不会再预热。
                let gate = crate::popup::frame(ctx, "zf-submenu-window", true);
                sub_paint = Some((g, a, gate.visible));
            } else {
                // 淡完彻底收起：闸门复位，下次展开重新预热、从头播放动画。
                ctx.data_mut(|m| m.remove::<SubGeom>(sub_rec_id));
                crate::popup::frame(ctx, "zf-submenu-window", false);
            }
        }
    }
    if let Some((g, alpha, gate_visible)) = sub_paint {
        let live = d.submenu.is_some();
        // 与根菜单同一套：区域裁剪只在隐藏帧装，尺寸对上才显示。
        let sub_vis = menu_window_vis(ctx, crate::menu_layer::SUB_TITLE,
            Id::new("zf-sub-region"), g.size, gate_visible);
        let sb = menu_viewport_builder(
            crate::menu_layer::SUB_TITLE, g.size, g.pos, sub_vis);
        let mut sub_content_h = -1.0_f32;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("zf-submenu-window"), sb,
            |vctx, class| {
                if class == egui::ViewportClass::Embedded { return; }
                vctx.set_style(ctx.style());
                // 与根菜单同理：预热（隐藏）帧也画完整内容，实测内容高才能在
                // 显示前收敛，圆角区域才会按最终高度装好；退场帧则是同一张
                // 卡片按透明度收尾，不允许再响应输入。
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(vctx, |ui| {
                        let saved_inert = d.inert;
                        let saved_ghost = d.ghost;
                        let saved_alpha = d.menu_alpha;
                        let saved_sub = d.submenu;
                        if !live {
                            d.inert = true;
                            d.ghost = true;
                            d.submenu = None;
                            d.submenu_request = None;
                        }
                        d.menu_alpha = alpha;
                        sub_content_h = paint_menu_card(d, vctx, ui,
                            crate::menu_layer::SUB_TITLE, Id::new("zf-sub-patch"),
                            !sub_vis, t, g.menu, tree, alpha, g.body_w, g.max_h,
                            g.hint_h);
                        // 子菜单同理：不缩放（会和主窗口共用 background 层）。
                        let _ = g.pivot;
                        d.menu_alpha = saved_alpha;
                        d.submenu = saved_sub;
                        d.inert = saved_inert;
                        d.ghost = saved_ghost;
                    });
            });
        if live && sub_content_h > 1.0 {
            menu_height_remember(d, g.menu, sub_content_h + POPUP_MARGIN * 2.0);
        }
        if live {
            let sc = egui::Rect::from_min_size(
                egui::pos2(g.pos[0], g.pos[1]), egui::vec2(g.size[0], g.size[1]));
            sub_card_screen = Some(sc);
            d.submenu_rect = Some(sc);
        }
    }
    d.submenu_request = None;
    d.submenu_close = false;
    d.menu_alpha = 1.0;

    // 菜单外点击关闭：全局鼠标轮询（不抢焦点拿不到焦点事件）。根卡片与
    // 子菜单卡片都算内部——落在任一卡片内都不关，否则点子菜单会把整张菜单关掉。
    if crate::tray::click_rising() {
        if let Some((x, y)) = crate::tray::cursor_screen() {
            let p = egui::pos2(x as f32 / ppp, y as f32 / ppp);
            let inside_root = card_screen.expand(4.0).contains(p);
            let inside_sub = sub_card_screen
                .map(|r| r.expand(4.0).contains(p)).unwrap_or(false);
            if !inside_root && !inside_sub {
                close_menu(d);
            }
        }
    }
}

