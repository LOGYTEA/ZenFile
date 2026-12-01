/// 地址栏输入的路径解析。返回 None 表示「目标不存在或不可导航」，
/// 调用方必须保持编辑态而不是跳到一个伪造出来的路径。
///
/// 规则与资源管理器一致（环境变量大小写不敏感、`shell:` 已知文件夹、
/// `::{GUID}`、盘符简写），具体解析在 `addrinput` 里，那里有单测。
fn address_target(raw: &str, cur: &std::path::Path) -> Option<PathBuf> {
    let t = raw.trim().trim_matches(|c| c == '"' || c == '\'');
    if t.is_empty() { return None; }
    // 自家虚拟页与压缩包 / 设备页的友好名先拦下：这些不是文件系统路径。
    if t == "此电脑" || t.eq_ignore_ascii_case("::{ZENFILE-THIS-PC}") {
        return Some(this_pc_path());
    }
    if t == "网络" { return Some(network_path()); }
    if t == "设置" { return Some(settings_path()); }
    // 云盘友好名与虚拟路径必须先于通用 CLSID 解析，否则 `::{` 会被 addrinput 截走。
    if t == "云盘" { return Some(cloud_root()); }
    let cloud_path = PathBuf::from(t);
    if crate::cloud::path::cloud_namespace_candidate(&cloud_path) {
        return is_cloud(&cloud_path).then_some(cloud_path);
    }
    if crate::cloud::path::cloud_namespace_candidate(cur) && !t.contains('%')
        && !t.get(..6).is_some_and(|prefix| prefix.eq_ignore_ascii_case("shell:"))
        && !cloud_path.is_absolute() {
            return crate::cloud::path::cloud_relative_path(cur, &cloud_path);
        }
    if (archive_source(cur).is_some() || device_source(cur).is_some())
        && t == crate::app::display_path(cur) {
        return Some(cur.to_path_buf());
    }
    let vars = crate::addrinput::env_vars();
    let p = crate::addrinput::parse_input(t, cur, &vars,
                                          &crate::addrinput::resolve_known)?;
    // `parse_input` may expand %VAR% or normalize `..` into the reserved
    // namespace. Recheck here before any local metadata probe.
    if crate::cloud::path::cloud_namespace_candidate(&p) {
        return is_cloud(&p).then_some(p);
    }
    if crate::cloud::path::cloud_namespace_candidate(cur)
        && !is_cloud(&p) && !p.is_absolute()
    {
        return None;
    }
    if zenfile_core::model::is_virtual(&p) { return Some(p); }
    if p.is_dir() { return Some(p); }
    if p.is_file() {
        return p.parent().map(|x| x.to_path_buf()).filter(|x| x.is_dir());
    }
    None
}

/// 地址栏输入框底色。单独抽出来，让悬停配色能对它做可验证的对比度检查。
fn address_field_bg(t: &Theme) -> Color32 {
    anim::mix(t.chrome, t.text, 0.065)
}

/// 整框悬停时的底色：沿 text 方向提亮（深色）/ 压暗（浅色）。
fn address_hover_bg(t: &Theme) -> Color32 {
    anim::mix(address_field_bg(t), t.text, 0.055)
}

/// 面包屑 / 箭头的悬停底色。`t.control_hover` 在深色主题是 #363636，而输入框
/// 底色是混出来的 #333333 —— 只差 3/255，叠上去等于肉眼看不见。混入少量
/// accent 得到明确的蓝灰高亮块，浅色主题同样成立。
fn crumb_hover_bg(t: &Theme) -> Color32 {
    anim::mix(t.control_bg, t.accent, 0.18)
}

/// 悬停命中不读 `Response::hovered()`：地址栏里那个覆盖整框的「空白区进入
/// 编辑」矩形一旦注册在内层之后，egui 的 hit test 只会把最上层 interactive
/// widget 标为 hovered，所有面包屑与箭头都会永远拿到 false。改按指针几何
/// 判定；箭头矩形与前一个面包屑尾部有 2px 重叠，重叠区归面包屑。
fn crumb_hover_at(pos: Option<Pos2>, chip: Option<Rect>, arrow: Rect) -> (bool, bool) {
    let Some(q) = pos else { return (false, false); };
    let on_chip = chip.is_some_and(|c| c.contains(q));
    (on_chip, arrow.contains(q) && !on_chip)
}

fn draw_address_bar(d: &mut Draw, ui: &mut Ui, tree: &Node,
                    native_buttons: bool, custom: Option<&[LayoutButton]>) {
    let t = d.theme;
    let full = ui.max_rect();
    let tab = tree.pane(d.active_leaf).map(|p| p.tab());
    let path = tab.map(|t| t.path.clone()).unwrap_or_else(home_path);
    let in_settings = is_settings(&path);
    let show_hidden = tab.map(|x| x.show_hidden).unwrap_or(false);
    // 地址/目录栏占满整行；设置页不再有左侧导航栏。
    let rect = full;
    let painter = ui.painter().clone();
    let p = &painter;
    hline(p, rect.left(), rect.right(), rect.bottom() - 0.5, t.border);

    let btn_h = 30.0;
    let y = rect.top() + 7.0;
    let mut x = rect.left() + 8.0;
    let leaf = d.active_leaf;
    let can_back = tab.map(|t| t.hist_pos > 0).unwrap_or(false);
    let can_fwd = tab.map(|t| t.hist_pos + 1 < t.history.len()).unwrap_or(false);

    // 设置页只有前进/后退；文件页保留完整的四个导航按钮，并支持用户
    // 在布局编辑器里重排芯片。
    if in_settings {
        for (g, key, enabled, action) in [
            (MonoIcon::ArrowLeft, "addr-back", can_back, Action::Back { leaf }),
            (MonoIcon::ArrowRight, "addr-fwd", can_fwd, Action::Forward { leaf }),
        ] {
            let r = Rect::from_min_size(egui::pos2(x, y), egui::vec2(30.0, btn_h));
            let resp = flat_button(d, ui, r, g, None, enabled, key, false);
            if enabled && released_r(d, &resp) { emit(d, action); }
            x += 32.0;
        }
    } else if native_buttons {
        if let Some(list) = custom {
            let lead: Vec<LayoutButton> = list.iter().copied()
                .filter(|b| *b != LayoutButton::Search).collect();
            x = native_chip_row(d, ui, x, None, y, btn_h, &lead, 78, false);
        } else {
            for (g, key, enabled, action) in [
                (MonoIcon::ArrowLeft, "addr-back", can_back, Action::Back { leaf }),
                (MonoIcon::ArrowRight, "addr-fwd", can_fwd, Action::Forward { leaf }),
                (MonoIcon::ArrowUp, "addr-up", true, Action::Up { leaf }),
                (MonoIcon::Refresh, "addr-refresh", true, Action::Refresh { leaf }),
            ] {
                let r = Rect::from_min_size(egui::pos2(x, y), egui::vec2(30.0, btn_h));
                let resp = flat_button(d, ui, r, g, None, enabled, key, false);
                if enabled && released_r(d, &resp) { emit(d, action); }
                x += 32.0;
            }
        }
    }

    let search_w = 218.0;
    let has_search = !in_settings
        && custom.map(|l| l.contains(&LayoutButton::Search)).unwrap_or(true);
    let field_bg = address_field_bg(&t);
    let addr_right = if has_search { rect.right() - search_w - 20.0 }
                     else { rect.right() - 8.0 };
    let addr_r = Rect::from_min_size(egui::pos2(x + 4.0, y),
        egui::vec2((addr_right - (x + 4.0)).max(20.0), btn_h));
    let ptr = d.ctx.input(|i| i.pointer.latest_pos());
    // 地址栏整框的悬停反馈：沿 text 方向提亮（深色）/ 压暗（浅色），并与
    // 内层面包屑共用 accent 色系，形成「外层轻响应 / 内层更强」的层级。
    let addr_hover = !d.address_editing && ptr.is_some_and(|q| addr_r.contains(q));
    let addr_hv = anim::fade(d.ctx, "addr-hover", addr_hover, anim::HOVER);
    let outer_hi = address_hover_bg(&t);
    p.rect_filled(addr_r, CornerRadius::same(5),
                  anim::mix(field_bg, outer_hi, addr_hv));
    let addr_focus = anim::fade(d.ctx, "addr-focus", d.address_editing, anim::NORMAL);
    let addr_border = anim::mix(
        anim::mix(t.control_border, t.accent, addr_hv * 0.35), t.accent, addr_focus);
    p.rect_stroke(addr_r, CornerRadius::same(5),
                  Stroke::new(1.0_f32 + addr_focus, addr_border),
                  egui::StrokeKind::Inside);

    if secondary_released(d, addr_r) {
        if !d.address_editing {
            d.address = crate::app::display_path(&path);
            d.address_editing = true;
            d.focus_address = true;
            d.press.addr_select = 3;
        }
        let mp = d.ctx.input(|i| i.pointer.latest_pos()).unwrap_or(addr_r.left_center());
        open_menu(d, MenuId::Text(TEXT_ADDRESS), mp);
    }

    // ---- 面包屑数据：文件夹路径与设置分区共用一套结构 --------------------
    let specs: Vec<CrumbSpec> = if in_settings {
        let sec = d.settings_section.min(INTERNAL_SECTION_COUNT - 1);
        let nav = settings_nav_for(sec);
        let mut v = vec![
            CrumbSpec { label: "设置".into(), target: CrumbTarget::Section(NAV_EXPLORER) },
            CrumbSpec { label: SETTINGS_SECTIONS[nav].0.into(),
                        target: CrumbTarget::Section(nav) },
        ];
        let sys_page = settings_system_page(d.ctx);
        if let Some(child) = selected_child(sec, sys_page) {
            v.push(CrumbSpec { label: child.label.into(), target: CrumbTarget::Section(nav) });
        }
        // 必须走 SEC_PLUGINS：这里原本是裸数字 2，分区表插入「曲线」后
        // 它会静默指向新分区，把插件面包屑挂到曲线页上。
        if sec == SEC_PLUGINS {
            v.push(CrumbSpec {
                label: if d.plugin_subpage == 1 { "插件市场" } else { "已安装" }.into(),
                target: CrumbTarget::SubPage(d.plugin_subpage),
            });
            if let Some(id) = d.plugin_detail.as_deref() {
                let name = d.plugins.all_manifests().iter().find(|m| m.id == id)
                    .map(|m| m.name.clone())
                    .or_else(|| zenfile_core::plugins::marketplace().iter()
                        .find(|m| m.id == id).map(|m| m.name.to_owned()))
                    .unwrap_or_else(|| id.to_owned());
                v.push(CrumbSpec { label: name, target: CrumbTarget::PluginDetail });
            }
        }
        v
    } else {
        crumbs(&path).into_iter()
            .map(|(label, p)| CrumbSpec {
                label: cloud_crumb_label(label, &p),
                target: CrumbTarget::Path(p),
            })
            .collect()
    };

    if d.address_editing {
        let id = Id::new("zf-address-edit");
        let initial = crate::app::display_path(&path);
        let changed = d.address.trim() != initial;
        let go_w = 32.0;
        let edit_r = Rect::from_min_size(addr_r.min,
            egui::vec2((addr_r.width() - go_w).max(40.0), addr_r.height()));
        let go_r = Rect::from_min_size(
            egui::pos2(addr_r.right() - go_w, addr_r.top()),
            egui::vec2(go_w, addr_r.height()));

        // ---- 输入联想（与资源管理器一致：shell: / 环境变量 / 目录补全）----
        // 只在文本变化时扫盘，避免每帧 read_dir。
        type AddrSuggestion = (String, PathBuf, u8);
        let sugg: Vec<AddrSuggestion> = {
            let key = Id::new("zf-addr-sugg-cache");
            let cached: Option<(String, Vec<AddrSuggestion>)> =
                d.ctx.data(|m| m.get_temp(key));
            match cached {
                Some((t, v)) if t == d.address => v,
                _ => {
                    let vars = crate::addrinput::env_vars();
                    let v: Vec<AddrSuggestion> = crate::addrinput::suggest(
                        &d.address, &path, &vars, &crate::addrinput::resolve_known)
                        .into_iter()
                        .map(|s| (s.text, s.path, match s.kind {
                            crate::addrinput::SuggestKind::Shell => 0u8,
                            crate::addrinput::SuggestKind::Env => 1,
                            crate::addrinput::SuggestKind::Dir => 2,
                        }))
                        .collect();
                    d.ctx.data_mut(|m| m.insert_temp(key, (d.address.clone(), v.clone())));
                    v
                }
            }
        };
        // 选择下标；文本一变就归零。只在用户改过内容时显示联想，
        // 刚进入编辑态（文本 = 当前路径）不弹出，避免一开就糊一层列表。
        let sel_key = Id::new("zf-addr-sugg-sel");
        let mut sel: usize = d.ctx.data(|m| m.get_temp::<(String, usize)>(sel_key))
            .filter(|(t, _)| *t == d.address).map(|(_, i)| i).unwrap_or(0);
        let show_sugg = changed && !sugg.is_empty();
        if show_sugg {
            sel = sel.min(sugg.len() - 1);
            let up = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp));
            let down = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown));
            if down { sel = (sel + 1) % sugg.len(); }
            if up { sel = (sel + sugg.len() - 1) % sugg.len(); }
            let tab = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab));
            if tab {
                // Tab 补全选中项到输入框（不跳转，再回车才进入）。
                d.address = sugg[sel].0.clone();
            }
        } else {
            sel = 0;
        }
        d.ctx.data_mut(|m| m.insert_temp(sel_key, (d.address.clone(), sel)));

        let e = egui::TextEdit::singleline(&mut d.address)
            .id(id).frame(false)
            .desired_width(edit_r.width() - 16.0)
            .font(body_font(12.5))
            .margin(egui::vec2(8.0, 6.0));
        // 焦点必须在绘制 TextEdit 之前就申请，否则本帧的键盘输入会落到
        // 文件列表，Ctrl+A/Ctrl+V 全部失效。
        // 焦点要在绘制 TextEdit 之前申请，键盘输入才不会落到文件列表。
        // 注意：不要在 ui.put 之后再 request_focus —— 那会让焦点在下一帧才
        // 获得，而 TextEdit 会在 gained_focus 时把选区清成末尾光标。
        if d.press.addr_select > 0 {
            ui.ctx().memory_mut(|m| m.request_focus(id));
        }
        let resp = ui.put(edit_r, e);
        if d.press.addr_select > 0 || resp.gained_focus() {
            let len = d.address.chars().count();
            let mut st = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            st.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0), egui::text::CCursor::new(len),
            )));
            egui::TextEdit::store_state(ui.ctx(), id, st);
        }
        if d.press.addr_select > 0 { d.press.addr_select -= 1; }
        // 内容被修改后，右侧淡入一个回车按钮，点击等于按回车。
        let a = anim::fade(d.ctx, "addr-go", changed, anim::HOVER);
        let mut go_clicked = false;
        if a > 0.001 {
            p.rect_filled(go_r, CornerRadius::same(4), anim::dim(t.accent, 0.18 * a));
            // 不用 ↵ 字形：系统字体缺字会渲染成问号。直接画一个回车箭头。
            let cx = go_r.center().x;
            let cy = go_r.center().y;
            let col = anim::dim(t.accent, a);
            p.line_segment([egui::pos2(cx - 6.0, cy - 5.0),
                            egui::pos2(cx + 4.0, cy - 5.0)],
                           Stroke::new(1.4_f32, col));
            p.line_segment([egui::pos2(cx + 4.0, cy - 5.0),
                            egui::pos2(cx + 4.0, cy + 4.0)],
                           Stroke::new(1.4_f32, col));
            p.line_segment([egui::pos2(cx - 6.0, cy + 4.0),
                            egui::pos2(cx + 4.0, cy + 4.0)],
                           Stroke::new(1.4_f32, col));
            p.line_segment([egui::pos2(cx - 6.0, cy + 4.0),
                            egui::pos2(cx - 6.0, cy - 1.0)],
                           Stroke::new(1.4_f32, col));
            p.line_segment([egui::pos2(cx - 6.0, cy - 1.0),
                            egui::pos2(cx - 3.0, cy + 1.0)],
                           Stroke::new(1.4_f32, col));
            p.line_segment([egui::pos2(cx - 6.0, cy - 1.0),
                            egui::pos2(cx - 9.0, cy + 1.0)],
                           Stroke::new(1.4_f32, col));
            let gr = ui.interact(go_r, ui.id().with("addr-go"), Sense::click());
            if a > 0.5 && released_r(d, &gr) { go_clicked = true; }
        }
        // 合成按键可能在两帧之间被合并，pressed/released 都要认；
        // 只要还在地址栏编辑态就接受回车，不再额外要求 TextEdit 焦点。
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter)
            || i.key_released(egui::Key::Enter));
        let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
        // 单击输入框外任意位置：直接关闭且不保存，回到点击时的路径。
        let outside = d.ctx.input(|i| {
            i.pointer.primary_released() && i.pointer.latest_pos()
                .is_some_and(|q| !addr_r.contains(q))
        });
        if enter || go_clicked {
            // 有联想时回车取高亮项（和资源管理器 / 浏览器地址栏一致）。
            let raw = if show_sugg { sugg[sel].0.clone() }
                      else { d.address.clone() };
            // 不存在的路径不跳转，保持编辑态让用户继续改，并给出明确提示
            // （旧版静默什么都不发生，用户以为程序卡住了）。
            match address_target(&raw, &path) {
                Some(target) => {
                    d.address_editing = false;
                    emit(d, Action::Navigate { leaf, path: target });
                }
                None => {
                    crate::notify::push(format!("找不到该位置：{raw}"), true);
                    d.address_editing = false;
                    d.address = initial;
                    d.focus_address = false;
                }
            }
        } else if esc || outside {
            d.address_editing = false;
            d.address = initial;
            d.focus_address = false;
        }

        // ---- 联想下拉：画在地址栏下方，点击 / 回车即跳转 ----
        if show_sugg && !esc {
            draw_addr_suggest(d, ui, &sugg, sel, addr_r, &path);
        }
        d.crumb_dropdowns.clear();
    } else {
        let n = specs.len();
        // 按实际可用宽度决定是否省略，而不是「段数 > 5 就折叠」。
        // 先尝试全显示，放不下时从中间靠右一段一段收起来，直到放得下。
        let measure = |i: usize| -> f32 {
            width(p, &fit(p, &specs[i].label, 12.0, 140.0), 12.0).min(140.0) + 8.0
        };
        let ell_w = 18.0;
        let max_w = (addr_r.width() - 28.0).max(80.0);
        let widths: Vec<f32> = (0..n).map(measure).collect();
        let (shown, hidden) = collapse_crumbs(&widths, max_w);
        let items: Vec<Option<usize>> = crumb_items(&shown, &hidden);

        // 下拉内容只在菜单真的打开时才扫描磁盘，避免每帧 read_dir。
        d.crumb_dropdowns = vec![Vec::new(); items.len()];

        let cp = p.with_clip_rect(addr_r);
        let hover_bg = crumb_hover_bg(&t);
        let hover_border = anim::mix(t.control_border, t.accent, 0.30);
        // 记录所有「有自己动作」的命中区，其余框内位置都视作可进入编辑的空白。
        let mut crumb_hits: Vec<Rect> = Vec::new();
        // 箭头与紧邻的面包屑尾部有 2px 重叠，重叠区归面包屑。
        let mut last_chip: Option<Rect>;
        // 「空白区进入编辑」的大矩形必须先注册：egui 只把最上层 interactive
        // widget 标为 hovered / clicked，放在内层之后会吞掉它们的交互语义。
        let blank = ui.interact(addr_r, ui.id().with("addr-blank"), Sense::click());
        let mut cx = addr_r.left() + 8.0;
        let first_icon = Rect::from_min_size(
            egui::pos2(cx, addr_r.center().y - 8.0), egui::vec2(16.0, 16.0));
        paint_icon(d, &cp, ColorIcon::for_path(&path), first_icon);
        cx += 20.0;

        for (k, item) in items.iter().enumerate() {
            if let Some(i) = item {
                let lw = measure(*i);
                if cx + lw > addr_r.right() - 4.0 { break; }
                let r = Rect::from_min_size(egui::pos2(cx, addr_r.top()),
                                            egui::vec2(lw, btn_h));
                crumb_hits.push(r);
                let resp = ui.interact(r, ui.id().with(("crumb", *i)), Sense::click());
                let on = crumb_hover_at(ptr, Some(r), Rect::NOTHING).0;
                let ch = anim::fade(d.ctx, ("crumb-hover", *i), on, anim::HOVER);
                if ch > 0.001 {
                    cp.rect_filled(r, CornerRadius::same(4), anim::dim(hover_bg, ch));
                    cp.rect_stroke(r, CornerRadius::same(4),
                                   Stroke::new(1.0_f32, anim::dim(hover_border, ch * 0.8)),
                                   egui::StrokeKind::Inside);
                }
                let base_col = if *i == n - 1 { t.text } else { t.text_sub };
                text(&cp, egui::pos2(cx + 4.0, addr_r.center().y), Align2::LEFT_CENTER,
                     &fit(&cp, &specs[*i].label, 12.0, 140.0), 12.0,
                     anim::mix(base_col, t.text, ch));
                last_chip = Some(r);
                if released_r(d, &resp) {
                    emit(d, crumb_action(&specs[*i].target, leaf));
                }
                cx += lw;
            } else {
                let er = Rect::from_min_size(egui::pos2(cx, addr_r.top()),
                                             egui::vec2(ell_w, btn_h));
                crumb_hits.push(er);
                let resp = ui.interact(er, ui.id().with(("crumb-ell", k)), Sense::click());
                let on = crumb_hover_at(ptr, Some(er), Rect::NOTHING).0;
                let eh = anim::fade(d.ctx, ("crumb-ell-h", k), on, anim::HOVER);
                if eh > 0.001 {
                    cp.rect_filled(er, CornerRadius::same(4), anim::dim(hover_bg, eh));
                    cp.rect_stroke(er, CornerRadius::same(4),
                                   Stroke::new(1.0_f32, anim::dim(hover_border, eh * 0.8)),
                                   egui::StrokeKind::Inside);
                }
                text(&cp, er.center(), Align2::CENTER_CENTER, "…", 13.0,
                     anim::mix(t.text_sub, t.accent, eh));
                last_chip = Some(er);
                if released_r(d, &resp) {
                    open_menu(d, MenuId::Crumbs(k as u8),
                              egui::pos2(er.left(), er.bottom() + 2.0));
                }
                cx += ell_w;
            }
            // 箭头本身也是按钮：点开该层目录的搜索式下拉菜单。
            // 最后一段后面同样保留箭头，用来列出当前目录的子文件夹。
            if cx + 14.0 <= addr_r.right() - 4.0 {
                let cr = Rect::from_min_size(
                    egui::pos2(cx - 2.0, addr_r.center().y - 10.0),
                    egui::vec2(14.0, 20.0));
                crumb_hits.push(cr);
                let resp = ui.interact(cr, ui.id().with(("crumb-arrow", k)), Sense::click());
                let on = crumb_hover_at(ptr, last_chip, cr).1;
                let ah = anim::fade(d.ctx, ("crumb-arrow-h", k), on, anim::HOVER);
                if ah > 0.001 {
                    cp.rect_filled(cr, CornerRadius::same(4), anim::dim(hover_bg, ah));
                    cp.rect_stroke(cr, CornerRadius::same(4),
                                   Stroke::new(1.0_f32, anim::dim(hover_border, ah * 0.75)),
                                   egui::StrokeKind::Inside);
                }
                mono_icon(d, &cp, MonoIcon::ChevronRight,
                          Rect::from_center_size(cr.center(), egui::vec2(12.0, 12.0)),
                          anim::mix(t.text_faint, t.accent, ah));
                if released_r(d, &resp) {
                    open_menu(d, MenuId::Crumbs(k as u8),
                              egui::pos2(cr.left(), cr.bottom() + 2.0));
                }
                cx += 14.0;
            }
        }

        // 地址栏框内「非面包屑/箭头/省略号」的任何位置点击即进入编辑并全选，
        // 与资源管理器一致；设置页保持只读面包屑。
        if !in_settings {
            let q = ptr.unwrap_or_default();
            let on_control = crumb_hits.iter().any(|r| r.contains(q));
            if released_r(d, &blank) && !on_control {
                d.address = crate::app::display_path(&path);
                d.address_editing = true;
                d.focus_address = true;
                d.press.addr_select = 3;
            }
        }

        let crumb_menu_k = active_crumb_menu(d.menu, d.menu_exit, d.menu_exit_alpha);
        if let Some(k) = crumb_menu_k {
            if let Some(item) = items.get(k) {
                let choices = match item {
                    Some(i) => crumb_choices(&specs[*i], show_hidden, d.show_system),
                    None => hidden.iter().map(|&i| CrumbChoice {
                        label: specs[i].label.clone(),
                        target: specs[i].target.clone(),
                        icon: match specs[i].target {
                            CrumbTarget::Path(_) => CrumbIcon::Color(ColorIcon::Folder),
                            _ => CrumbIcon::Mono(MonoIcon::Settings),
                        },
                    }).collect(),
                };
                d.crumb_dropdowns[k] = choices;
            }
        }
    }

    if has_search {
    let search_r = Rect::from_min_size(egui::pos2(rect.right() - search_w - 8.0, y), egui::vec2(search_w, btn_h));
    let search_hover = ptr.is_some_and(|q| search_r.contains(q));
    let search_hv = anim::fade(d.ctx, "search-hover", search_hover, anim::HOVER);
    p.rect_filled(search_r, CornerRadius::same(5),
                  anim::mix(field_bg, t.control_hover, search_hv * 0.72));
    let search_focused = d.ctx.memory(|m| m.focused() == Some(Id::new("zf-search-box")));
    let search_focus = anim::fade(d.ctx, "search-focus", search_focused, anim::NORMAL);
    let idx_on = d.index_mode;
    let focus_mix = search_focus.max(if idx_on { 0.65 } else { 0.0 });
    let search_border = anim::mix(
        anim::mix(t.control_border, t.text_sub, search_hv * 0.42), t.accent, focus_mix);
    p.rect_stroke(search_r, CornerRadius::same(5),
                  Stroke::new(1.0_f32 + focus_mix, search_border),
                  egui::StrokeKind::Inside);
    let sr_i = Rect::from_min_size(egui::pos2(search_r.left() + 6.0, search_r.center().y - 7.0), egui::vec2(14.0, 14.0));
    mono_icon(d, p, MonoIcon::Search, sr_i, if idx_on { t.accent } else { t.text_sub });
    let hint = if idx_on {
        format!("全盘秒搜 · {}", index_status_brief(&d.index_status))
    } else if is_tasks(&path) {
        // 任务管理器页的搜索框用来过滤进程，不显示「搜索 任务管理器」。
        "搜索进程".to_owned()
    } else {
        format!("搜索 {}", folder_name(&path))
    };
    // 全盘按钮 + 高级筛选按钮共占右侧 66px；不可用时不留空。
    let tail = if d.index_available { 92.0 } else { 58.0 };
    let se = egui::TextEdit::singleline(&mut d.search)
        .id(Id::new("zf-search-box"))
        .frame(false)
        .hint_text(hint)
        .desired_width(search_r.width() - tail)
        .font(body_font(12.5))
        .margin(egui::vec2(4.0, 6.0));
    let srect = Rect::from_min_size(egui::pos2(search_r.left() + 26.0, search_r.top()),
                                    egui::vec2(search_r.width() - tail, btn_h));
    let sresp = ui.put(srect, se);
    if d.focus_search { sresp.request_focus(); }
    d.press.search_rect = Some(search_r);

    if secondary_released(d, search_r) {
        let mp = d.ctx.input(|i| i.pointer.latest_pos()).unwrap_or(search_r.left_center());
        open_menu(d, MenuId::Text(TEXT_SEARCH), mp);
        d.ctx.memory_mut(|m| m.request_focus(Id::new("zf-search-box")));
    }
    // 「全盘」开关：切换后搜索框直接走内存索引，结果复用到文件列表。
    if d.index_available {
        let ix = Rect::from_min_size(
            egui::pos2(search_r.right() - 62.0, search_r.top() + 4.0),
            egui::vec2(30.0, btn_h - 8.0));
        let iresp = ui.interact(ix, ui.id().with("search-index"), Sense::click());
        let ih = anim::fade(d.ctx, ("zf-search-index-h",), iresp.hovered(), anim::HOVER);
        let bg = if idx_on { anim::mix(t.control_bg, t.accent, 0.72) }
                 else { anim::mix(t.control_bg, t.accent, 0.20 * ih) };
        p.rect_filled(ix, CornerRadius::same(4), bg);
        p.rect_stroke(ix, CornerRadius::same(4),
                      Stroke::new(1.0_f32,
                                  if idx_on { t.accent } else { t.control_border }),
                      egui::StrokeKind::Inside);
        text(p, ix.center(), Align2::CENTER_CENTER, "全盘", 9.0,
             if idx_on { t.on_accent }
             else if d.index_enabled { t.text_sub } else { t.text_faint });
        if released_r(d, &iresp) && d.index_enabled {
            emit(d, Action::SetIndexMode(!idx_on));
        }
    }
    let hovered = d.ctx.input(|i| {
        i.pointer.latest_pos().is_some_and(|q| search_r.contains(q))
    });
    let adv = anim::fade(d.ctx, "search-adv", hovered || d.search_panel, anim::HOVER);
    if adv > 0.001 {
        let ar = Rect::from_min_size(
            egui::pos2(search_r.right() - 30.0, search_r.top() + 4.0),
            egui::vec2(26.0, btn_h - 8.0),
        );
        let resp = ui.interact(ar, ui.id().with("search-adv"), Sense::click());
        let ah = anim::fade(d.ctx, "search-adv-hover", resp.hovered(), anim::HOVER);
        p.rect_filled(ar, CornerRadius::same(4),
                      anim::dim(t.control_hover, ah * adv));
        let ir = Rect::from_min_size(egui::pos2(ar.center().x - 7.0, ar.center().y - 7.0),
                                     egui::vec2(14.0, 14.0));
        mono_icon(d, p, MonoIcon::Filter, ir, anim::dim(t.text_sub, adv));
        if adv > 0.6 && released_r(d, &resp) { emit(d, Action::ToggleSearchPanel); }
    }
    } else {
        d.press.search_rect = None;
    }
}

/// 面包屑下拉：搜索框 + 带文件/文件夹图标的可滚动目录列表。
/// 返回本帧需要重建目录数据的面包屑下拉索引。
///
/// 关闭淡出期间 `menu` 已被清空，只有 `menu_exit` 留着快照；此时若不继续
/// 提供目录数据，文件夹列表会在淡出第一帧突然变空，而搜索框仍留在原地，
/// 看起来就是「上下两块没有一起消失」。
fn active_crumb_menu(menu: MenuState, exit: Option<(MenuId, Pos2)>, exit_alpha: f32)
                     -> Option<usize> {
    match menu {
        Some((MenuId::Crumbs(k), _)) => Some(k as usize),
        Some(_) => None,
        None => match exit {
            Some((MenuId::Crumbs(k), _)) if exit_alpha > 0.001 => Some(k as usize),
            _ => None,
        },
    }
}

/// 面包屑下拉列表区的固定最大高度。初版 360（整个弹框约 408）缩短 15%
/// 后取 300（整个弹框约 348）。这是**上限**，不是随内容增长的目标高度：
/// 目录再少也保留这个视口（空白铺斑马纹），再多也停在 300 并滚动。
const CRUMB_LIST_H: f32 = 300.0;

fn crumb_list_height() -> f32 { CRUMB_LIST_H }

/// 隔行底色：只比弹层底色亮 / 暗约 12 级，明显但弱于 hover 高亮。
fn crumb_stripe_color(t: &Theme) -> Color32 {
    anim::mix(t.popup, t.text, 0.055)
}

/// 条纹行距必须算上 item_spacing，否则会与 30px 的条目逐行错位。
fn crumb_stripe_pitch(item_spacing_y: f32) -> f32 { 30.0 + item_spacing_y }

/// 在列表区一次性铺满连续隔行底色（含末尾空白）。条纹从内容坐标起点按
/// 固定行距交替、宽度铺满整个菜单体，滚动时随内容移动而不会错行；逐行
/// 只在有数据的行画会留下零星色块，看起来比没有斑马纹更怪。
fn crumb_stripe_bands(height: f32, pitch: f32) -> Vec<(f32, f32)> {
    if height <= 0.0 || pitch <= 0.0 { return Vec::new(); }
    let n = (height / pitch).ceil() as usize;
    (1..n).step_by(2)
        .map(|i| { let top = i as f32 * pitch; (top, pitch.min(height - top)) })
        .filter(|(_, h)| *h > 0.5)
        .collect()
}

fn paint_crumb_stripes(ui: &Ui, width: f32, height: f32, t: Theme) {
    let full = ui.available_rect_before_wrap();
    let h = height.min(full.height());
    if h <= 0.0 || width <= 0.0 { return; }
    let pitch = crumb_stripe_pitch(ui.spacing().item_spacing.y);
    let col = crumb_stripe_color(&t);
    let p = ui.painter();
    for (off, bh) in crumb_stripe_bands(h, pitch) {
        p.rect_filled(
            Rect::from_min_size(egui::pos2(full.left(), full.top() + off),
                                egui::vec2(width, bh)),
            CornerRadius::ZERO, col);
    }
}

fn crumbs_menu_body(d: &mut Draw, ui: &mut Ui, k: usize) {
    let t = d.theme;
    let a = d.menu_alpha;
    // 整个下拉体（搜索框边框、放大镜、输入文字/光标/提示、彩色文件夹图标、
    // 列表文字）必须共用同一条 alpha 曲线。逐个元素手工乘 a 会漏掉
    // TextEdit 这类由 egui 自己绘制的 widget；Ui 的 painter 透明度会传给
    // 所有子 Ui（含 ScrollArea 与 TextEdit），关闭时一起淡出。
    ui.multiply_opacity(a);
    let sid = Id::new(("zf-crumb-q", k));
    let mut q: String = d.ctx.data(|m| m.get_temp(sid).unwrap_or_default());
    let w = ui.available_width().max(160.0);
    let sr = Rect::from_min_size(ui.cursor().min, egui::vec2(w, 28.0));
    ui.painter().rect_filled(sr, CornerRadius::same(5), t.control_bg);
    ui.painter().rect_stroke(sr, CornerRadius::same(5),
        Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    // 搜索框的图标 / 文字与下方目录条目的图标 / 文字用同一套左基准，
    // 否则两列文字会错开 20px，看起来像没对齐。
    mono_icon(d, ui.painter(), MonoIcon::Search,
              Rect::from_min_size(egui::pos2(sr.left() + 8.0, sr.center().y - 8.0),
                                 egui::vec2(16.0, 16.0)), t.text_faint);
    let _ = ui.add(egui::TextEdit::singleline(&mut q)
        .hint_text("搜索目录…")
        .desired_width(w - 40.0)
        .font(body_font(11.0))
        .frame(false)
        .margin(egui::vec2(32.0, 5.0)));
    d.ctx.data_mut(|m| m.insert_temp(sid, q.clone()));
    ui.add_space(6.0);

    let ql = q.trim().to_lowercase();
    let all = d.crumb_dropdowns.get(k).cloned().unwrap_or_default();
    let items: Vec<CrumbChoice> = all.into_iter()
        .filter(|c| ql.is_empty() || c.label.to_lowercase().contains(&ql))
        .collect();
    let leaf = d.active_leaf;
    let list_h = crumb_list_height();
    if items.is_empty() {
        paint_crumb_stripes(ui, w, list_h, t);
        let (r, _) = ui.allocate_exact_size(egui::vec2(w, list_h), Sense::hover());
        text(ui.painter(), r.center(), Align2::CENTER_CENTER,
             "没有匹配的目录", 11.0, t.text_faint);
        return;
    }
    // 全局滚动条是 solid + bar_outer_margin=20，用来避开无边框主窗口边缘
    // 的缩放命中带；弹层照搬就会画出一条又宽又黑的轨道。这里局部换成
    // 悬浮细条：不占布局宽度（斑马纹能铺满），静止也能看见滑块位置。
    compact_scroll(ui);
    egui::ScrollArea::vertical()
        // 带上菜单打开序号：每次重新打开都从第一行开始，不会残留上次的
        // 滚动位置把首项裁成半行。
        .id_salt(("zf-crumb-list", k, d.menu_seq))
        .max_height(list_h)
        .min_scrolled_height(list_h)
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .hscroll(false)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // 整块固定视口一次性铺满连续斑马纹，包括末尾空白。
            paint_crumb_stripes(ui, w, list_h, t);
            for (row, c) in items.iter().enumerate() {
                let (alloc, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 30.0), Sense::hover());
                let r = alloc.shrink2(egui::vec2(2.0, 0.0));
                let resp = ui.interact(r, ui.id().with(("crumb-choice", k, row)), Sense::click());
                let hv = if d.ghost { 0.0 } else {
                    anim::fade(d.ctx, ("crumb-choice-h", k, row), resp.hovered(), anim::HOVER)
                };
                let pp = ui.painter();
                if hv > 0.001 {
                    pp.rect_filled(r, CornerRadius::same(5),
                                   anim::dim(t.popup_hover, hv));
                }
                let ir = Rect::from_min_size(
                    egui::pos2(r.left() + 8.0, r.center().y - 8.0), egui::vec2(16.0, 16.0));
                match c.icon {
                    CrumbIcon::Color(ci) => paint_icon(d, pp, ci, ir),
                    CrumbIcon::Mono(mi) => mono_icon(d, pp, mi, ir, t.text_sub),
                }
                text(pp, egui::pos2(r.left() + 32.0, r.center().y), Align2::LEFT_CENTER,
                     &fit(pp, &c.label, 11.5, (r.width() - 40.0).max(20.0)), 11.5,
                     t.text);
                if !d.ghost && released_r(d, &resp) {
                    emit(d, crumb_action(&c.target, leaf));
                }
            }
        });
}

// ---------------------------------------------------------------------------
// navigation pane
// ---------------------------------------------------------------------------

fn nav_is_drive_child(path: &Path) -> bool {
    zenfile_core::model::is_drive_root(path)
        && !zenfile_core::model::is_network(path)
        && !zenfile_core::model::is_this_pc(path)
}

fn nav_pc_node_before(path: &Path, pc_done: bool) -> bool {
    !pc_done && nav_is_drive_child(path)
}

fn draw_nav(d: &mut Draw, ui: &mut Ui, tree: &Node) {
    let t = d.theme;
    let rect = ui.max_rect();
    let painter = ui.painter().clone();
    let p = &painter;
    separator(p, rect.right() - 0.5, rect.top(), rect.bottom(), t.border);
    let active_path = tree.pane(d.active_leaf).map(|x| x.tab().path.clone()).unwrap_or_default();

    // 任务管理器用专属导航栏替代文件夹树：进程 / 详情 / 服务 / 启动应用，
    // 每项带图标。旧的内层文字 rail 已删除，侧栏只保留这一层导航。
    if is_tasks(&active_path) {
        tasks_page::draw_nav(d, ui);
        return;
    }

    // Reserve the header band in the layout so the first section never overlaps it.
    let (head, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 42.0), Sense::hover());
    let burger = Rect::from_min_size(egui::pos2(head.left() + 8.0, head.top() + 6.0), egui::vec2(30.0, 30.0));
    let bhover = d.ctx.input(|i| i.pointer.latest_pos().is_some_and(|q| burger.contains(q)));
    let bh = anim::fade(d.ctx, "nav-burger-hover", bhover, anim::HOVER);
    if bh > 0.001 { p.rect_filled(burger, CornerRadius::same(4), anim::dim(t.control_hover, bh)); }
    let bir = Rect::from_min_size(egui::pos2(burger.center().x - 8.0, burger.center().y - 8.0), egui::vec2(16.0, 16.0));
    mono_icon(d, p, MonoIcon::Navigation, bir, t.text_sub);
    if released(d, burger) {
        emit(d, Action::ToggleNav);
    }
    text(p, egui::pos2(head.left() + 46.0, head.center().y), Align2::LEFT_CENTER, "导航窗格", 12.0, t.text_sub);

    // The staging station is pinned to the BOTTOM of the pane. Reserve its
    // height first so the scroll area can never paint over it.
    let station_h = stage_height(d);
    let tree_h = (ui.available_height() - station_h - 6.0).max(30.0);
    let tree_top = ui.cursor().min.y;
    // 卡片矩形必须在**导航行之前**登记成禁区。ScrollArea 只是把内容裁剪到
    // `tree_h`，命中测试仍按内容坐标进行，卡片底下的那几行照样能收到点击——
    // 用户实测「点中转站却跳到本地磁盘」。禁区由 `released` 统一拦截。
    d.press.stage_card_rect = Some(Rect::from_min_max(
        egui::pos2(rect.left() + 8.0, rect.bottom() - 8.0 - station_h),
        egui::pos2(rect.right() - 8.0, rect.bottom() - 8.0)));
    let _ = ui.allocate_ui(egui::vec2(ui.available_width(), tree_h), |ui| {
        // 「收藏」是固定块，放在滚动区**之外**：它自己有滚轮（限高滚动），
        // 若嵌进外层 ScrollArea，外层会先吃掉滚轮，收藏区就滚不动。
        draw_favorites_section(d, ui, &active_path);
        ui.add_space(8.0);
        // 剩余高度交给滚动区（已固定 / 网络等）。
        egui::ScrollArea::vertical()
            .id_salt("zf-nav-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            let section = |label: &str, ui: &mut Ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), Sense::hover());
                text(ui.painter(), egui::pos2(r.left() + 16.0, r.center().y), Align2::LEFT_CENTER, label, 11.0, t.text_sub);
            };
            // 收藏区已在滚动区外绘制（见上）。
            section("已固定", ui);
            let mut pc_done = false;
            // Drive children grow out of the parent node rather than popping in.
            let reveal = anim::fade(d.ctx, "pc-children", d.cfg.pc_expanded, anim::NORMAL);
            for (icon, label, path) in d.nav.iter().skip(2) {
                // Drive labels are now the volume's own name ("MyUSB (E:)"),
                // so text sniffing no longer works. Classify by the path.
                let is_drive = nav_is_drive_child(path);
                if nav_pc_node_before(path, pc_done) {
                    // "This PC" is the real parent node of drives. Cloud stays
                    // after the user folders and before this synthesized node.
                    nav_pc_node(d, ui, &active_path);
                    pc_done = true;
                }
                if is_drive && reveal <= 0.001 { continue; }
                let indent = if is_drive { 18.0 } else { 0.0 };
                nav_item(d, ui, *icon, label, path, &active_path, indent,
                         &format!("nav2-{label}"), if is_drive { reveal } else { 1.0 });
            }
            ui.add_space(8.0);
            });
    });
    draw_staging(d, ui, rect, tree_top, tree_h);
}

/// 「收藏」分区：可折叠标题 + 限高列表。
///
/// - 标题行永远可见，点击展开 / 收拢（箭头随状态旋转，带缓动）。
/// - 展开后最多直接显示 `FAV_VISIBLE_ROWS` 行；条目更多时该区自己滚动，
///   用滚轮查看，而不是把整个导航栏撑高。
fn draw_favorites_section(d: &mut Draw, ui: &mut Ui, active_path: &Path) {
    let t = d.theme;
    let open = d.cfg.fav_expanded;
    // 标题行：箭头在左，点击整行切换展开 / 收拢。
    let (head, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 24.0), Sense::hover());
    let hresp = ui.interact(head, ui.id().with("zf-fav-section"), Sense::click());
    let hov = anim::fade(d.ctx, "zf-fav-head-hover", hresp.hovered(), anim::HOVER);
    if hov > 0.001 {
        ui.painter().rect_filled(head, CornerRadius::same(4),
                                 anim::dim(t.row_hover, hov));
    }
    // 箭头：收拢指右，展开转 90° 指下；用旋转角缓动，不是硬切。
    let arrow = anim::number(d.ctx, "zf-fav-arrow", if open { 1.0 } else { 0.0 }, anim::NORMAL);
    let cx = head.left() + 18.0;
    let cy = head.center().y;
    let ang = arrow * std::f32::consts::FRAC_PI_2;
    let (s, c) = ang.sin_cos();
    // 收拢态（ang=0）箭头指向右：顶点在右、两翼在左。
    let tip = egui::pos2(cx + c * 3.5, cy + s * 3.5);
    let l = egui::pos2(cx - c * 2.0 - s * 3.5, cy - s * 2.0 + c * 3.5);
    let r = egui::pos2(cx - c * 2.0 + s * 3.5, cy - s * 2.0 - c * 3.5);
    ui.painter().line_segment([l, tip], Stroke::new(1.4_f32, t.text_sub));
    ui.painter().line_segment([r, tip], Stroke::new(1.4_f32, t.text_sub));
    text(ui.painter(), egui::pos2(head.left() + 34.0, cy), Align2::LEFT_CENTER,
         "收藏", 11.0, t.text_sub);
    if released_r(d, &hresp) {
        emit(d, Action::ToggleFavExpand);
    }
    if !open { return; }

    let favs: Vec<PathBuf> = d.favorites.to_vec();
    if favs.is_empty() {
        let (r, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), 26.0), Sense::hover());
        text(ui.painter(), egui::pos2(r.left() + 34.0, r.center().y),
             Align2::LEFT_CENTER, "右键文件或文件夹 → 收藏", 11.0, t.text_faint);
        return;
    }
    let max_h = FAV_VISIBLE_ROWS as f32 * FAV_ROW_H;
    let need = favs.len() as f32 * FAV_ROW_H;
    let list_h = need.min(max_h);
    let scrolling = need > max_h + 0.5;
    // 收藏区自己接管滚轮与滚动条：外层导航树的 ScrollArea 会先吃掉滚轮，
    // 嵌套滚动区在这里滚不动（实测）。所以这里画一块固定高度的窗口，
    // 用临时状态保存偏移，滚轮进来只改这个偏移。
    let (outer, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), list_h), Sense::hover());
    let max_scroll = (need - list_h).max(0.0);
    let off_id = Id::new("zf-fav-scroll-off");
    let mut off = d.ctx.data(|m| m.get_temp::<f32>(off_id)).unwrap_or(0.0)
        .clamp(0.0, max_scroll);
    // 指针在收藏区内时，滚轮只滚收藏区；离开后交还外层。
    let ptr = d.ctx.input(|i| i.pointer.latest_pos());
    if scrolling && ptr.is_some_and(|q| outer.contains(q)) {
        let wheel = d.ctx.input(|i| i.raw_scroll_delta.y);
        if wheel.abs() > 0.0 {
            // 一格滚轮 120px 对限高区太大（一滚到底）。按行折算：每 120
            // 像素滚一行，手感与列表一致。
            let rows = wheel / 120.0;
            off = (off + rows * FAV_ROW_H).clamp(0.0, max_scroll);
            d.ctx.data_mut(|m| m.insert_temp(off_id, off));
            d.ctx.request_repaint();
        }
    }
    // 只在与本区重叠的裁剪框里画行，滚动时不会画到下面「已固定」上。
    // 直接在 outer 内按偏移逐行绘制（虚拟化）：不建子 Ui，父布局高度
    // 恰好等于 list_h，不会把下面的「已固定」推下去。
    let vis0 = (off / FAV_ROW_H).floor() as usize;
    let vis1 = (((off + list_h) / FAV_ROW_H).ceil() as usize + 1).min(favs.len());
    for i in vis0..vis1 {
        let y = outer.top() + i as f32 * FAV_ROW_H - off;
        let row = Rect::from_min_size(egui::pos2(outer.left(), y),
                                      egui::vec2(outer.width(), FAV_ROW_H));
        if row.bottom() < outer.top() - FAV_ROW_H || row.top() > outer.bottom() + FAV_ROW_H {
            continue;
        }
        draw_favorite_item(d, ui, &favs[i], active_path, i, favs.len(), row, outer);
    }
    // 自绘滚动条：细条贴在右缘，只有溢出时才出现。
    if scrolling {
        let track = Rect::from_min_size(
            egui::pos2(outer.right() - 4.0, outer.top() + 2.0),
            egui::vec2(3.0, list_h - 4.0));
        ui.painter().rect_filled(track, CornerRadius::same(2),
                                 anim::dim(t.control_border, 0.6));
        let thumb_h = (track.height() * list_h / need).max(22.0);
        let frac = if max_scroll > 0.0 { off / max_scroll } else { 0.0 };
        let thumb = Rect::from_min_size(
            egui::pos2(track.left(), track.top() + (track.height() - thumb_h) * frac),
            egui::vec2(3.0, thumb_h));
        ui.painter().rect_filled(thumb, CornerRadius::same(2), t.accent);
        // 拖动滑块本身（不依赖滚轮）也能浏览。
        let sb = ui.interact(track.expand2(egui::vec2(5.0, 0.0)),
                             ui.id().with("zf-fav-sb"), Sense::click_and_drag());
        if sb.dragged() {
            if let Some(q) = d.ctx.input(|i| i.pointer.latest_pos()) {
                let f = ((q.y - track.top() - thumb_h / 2.0)
                         / (track.height() - thumb_h).max(1.0)).clamp(0.0, 1.0);
                d.ctx.data_mut(|m| m.insert_temp(off_id, f * max_scroll));
                d.ctx.request_repaint();
            }
        }
    }
}

fn nav_path_is_dir(path: &Path) -> bool {
    if crate::cloud::path::cloud_namespace_candidate(path) {
        crate::cloud::path::known_cloud_directory(path)
    } else {
        path.is_dir()
    }
}

fn nav_path_is_file(path: &Path) -> bool {
    !crate::cloud::path::cloud_namespace_candidate(path) && path.is_file()
}

/// 单条收藏：图标 + 名字，悬停显示置顶 / 上移 / 下移按钮，右键走文件菜单。
/// `row` 是该行在屏幕上的矩形（已按滚动偏移算好），`clip` 是收藏区的裁剪框。
fn draw_favorite_item(d: &mut Draw, ui: &mut Ui, path: &PathBuf,
                      active_path: &Path, i: usize, total: usize,
                      row: Rect, clip: Rect) {
    let t = d.theme;
    let label = favorite_label(path);
    let rev = anim::fade(d.ctx, ("nav-fav-in", &label), true, anim::NORMAL);
    let r = Rect::from_min_size(egui::pos2(row.left() + 5.0, row.top()),
                                egui::vec2(row.width() - 10.0, row.height()));
    if r.height() < 2.0 { return; }
    let key = format!("nav-fav-{i}-{label}");
    let resp = ui.interact(r, ui.id().with(&key), Sense::click_and_drag());
    if nav_path_is_dir(path) { d.press.nav_targets.push((r, path.clone())); }

    let is_active = path == active_path;
    // 收藏项单击选中态：单击只选中、双击才打开（与文件列表一致）。
    // 没有这个反馈，单击看起来像没反应。
    let sel_id = Id::new("zf-fav-selected");
    let mut selected = d.ctx.data(|m| m.get_temp::<PathBuf>(sel_id)).as_ref() == Some(path);
    if resp.clicked() && !is_active {
        selected = true;
        d.ctx.data_mut(|m| m.insert_temp(sel_id, path.clone()));
    }
    let clipped = ui.painter().with_clip_rect(clip);
    let p = &clipped;
    let act = anim::fade(d.ctx, ("nav-active", &key), is_active || selected, anim::NORMAL);
    let hov = anim::fade(d.ctx, ("nav-hover", &key), resp.hovered() && !is_active, anim::HOVER);
    if act > 0.001 || hov > 0.001 {
        p.rect_filled(r, CornerRadius::same(4),
                      anim::mix(anim::dim(t.row_hover, hov), t.row_selected_unfocused, act));
    }
    if act > 0.001 {
        p.rect_filled(Rect::from_min_size(egui::pos2(r.left(), r.top() + 8.0),
                                          egui::vec2(3.0, 16.0)),
                      CornerRadius::ZERO, anim::dim(t.accent, act));
    }
    let press = anim::fade(d.ctx, ("nav-press", &key),
                           resp.is_pointer_button_down_on(), 0.08);
    let mut ir = Rect::from_min_size(
        egui::pos2(r.left() + 10.0, r.center().y - 9.0), egui::vec2(18.0, 18.0));
    if press > 0.001 { ir = anim::scale(ir, 1.0 - 0.10 * press); }
    if nav_path_is_file(path) {
        let entry = Entry {
            name: label.clone(), path: path.clone(), is_dir: false,
            size: 0, modified: 0, kind: zenfile_core::model::classify(path, false),
            attributes: 0,
        };
        paint_entry_icon_sized(d, p, &entry, ir, thumb_px(ir.width()));
    } else {
        paint_icon(d, p, ColorIcon::for_path(path), ir);
    }

    // 悬停时右侧浮出三个小按钮。名字在悬停时收窄，给按钮让位，
    // 这样长文件名不会被按钮压住（只在悬停态收，平常显示完整）。
    let btn = 18.0;
    let show_actions = hov > 0.02 || resp.hovered();
    let reserve = if show_actions { btn * 3.0 + 8.0 } else { 0.0 };
    let tx = r.left() + 36.0;
    let label = fit(p, &label, 12.5, (r.right() - tx - 8.0 - reserve).max(20.0));
    text(p, egui::pos2(tx, r.center().y), Align2::LEFT_CENTER,
         &label, 12.5, anim::dim(t.text, rev));
    if show_actions {
        let a = anim::fade(d.ctx, ("nav-fav-act", &key), !d.ghost, anim::FAST);
        let mut bx = r.right() - 4.0 - btn * 3.0 - 4.0;
        let by = r.center().y - btn / 2.0;
        // 按钮区先铺一层与行底同色的窄底，盖住下面可能露出的文件名尾部。
        let mask = Rect::from_min_max(egui::pos2(bx - 4.0, r.top() + 2.0),
                                      egui::pos2(r.right() - 2.0, r.bottom() - 2.0));
        let mask_fill = if act > 0.001 {
            anim::mix(t.list_bg, t.row_selected_unfocused, act)
        } else { t.list_bg };
        ui.painter().rect_filled(mask, CornerRadius::same(4), anim::dim(mask_fill, a));
        // 三个按钮：置顶 / 上移 / 下移。第一项已在最前时置顶禁用；
        // 首尾项对应方向的移动禁用。
        let spec: [(&str, MonoIcon, bool); 3] = [
            ("pin", MonoIcon::Pin, i > 0),
            ("up", MonoIcon::ChevronUp, i > 0),
            ("down", MonoIcon::ChevronDown, i + 1 < total),
        ];
        let mut fired: Option<&str> = None;
        for (tag, icon, enabled) in spec {
            let br = Rect::from_min_size(egui::pos2(bx, by), egui::vec2(btn, btn));
            bx += btn + 1.0;
            let rr = ui.interact(br, ui.id().with((&key, tag)), Sense::click());
            let bh = anim::fade(d.ctx, ("nav-fav-btn", &key, tag), rr.hovered(), anim::HOVER);
            if bh > 0.001 {
                ui.painter().rect_filled(br, CornerRadius::same(4),
                                         anim::dim(t.control_hover, bh * a));
            }
            let fg = if !enabled { anim::dim(t.text_faint, a) }
                     else { anim::mix(anim::dim(t.text_sub, a), t.text, bh) };
            mono_icon(d, ui.painter(), icon, br.shrink(3.0), fg);
            if enabled && released_r(d, &rr) { fired = Some(tag); }
        }
        match fired {
            Some("pin") => emit(d, Action::PinFavorite(path.clone())),
            Some("up") => emit(d, Action::MoveFavorite { path: path.clone(), delta: -1 }),
            Some("down") => emit(d, Action::MoveFavorite { path: path.clone(), delta: 1 }),
            _ => {}
        }
    }

    // 目录：单击进入（与导航栏一致）。文件：单击打开，加 350ms 防抖——
    // 双击会连发两次 release，靠防抖只打开一次。
    // 判定用 egui 自身的 `clicked()`：收藏行是手动定位的矩形，raw-input 的
    // `released()` 在这里拿不到按下点（实测单击/双击都无反应）。
    // 目录：单击进入（与导航栏习惯一致）。文件：**双击**才打开——
    // 单击只负责选中，和文件列表完全一样。双击判定用仓库自带的
    // `double_r`（360ms / 10px 阈值），与列表里的双击同一套标准。
    if nav_path_is_dir(path) {
        if released_r(d, &resp) {
            emit(d, Action::Navigate { leaf: d.active_leaf, path: path.clone() });
        }
    } else if double_r(d, &resp) {
        // 与文件列表双击一致：走统一打开策略（始终使用此应用 → 阅读器
        // → 软件自己的打开方式框）。
        emit(d, Action::OpenViaPolicy { path: path.clone() });
        d.press.tab_drag_consumed = true;
    }
    if secondary_r(d, &resp) {
        d.press.context_path = Some(path.clone());
        // 收藏项复用文件右键菜单：两行四列快捷格 + 第三行收藏特有项。
        open_menu(d, MenuId::FavItem, egui::pos2(r.left() + 12.0, r.bottom()));
    }
}

/// Eased 0..1 progress of the RIGHT-HAND staging flyout. The station card
/// itself is always fully drawn; only the chevron and the flyout animate.
fn stage_panel_progress(d: &Draw) -> f32 {
    anim::fade(d.ctx, "zf-stage-panel", d.stage_panel_open, 0.28)
}

/// The station card has a FIXED height. "Default" is the fully drawn card
/// with its drop well - there is no vertical collapse any more.
fn stage_height(_d: &Draw) -> f32 { 116.0 }

/// Marching-dash outline for the drop well. `phase` is driven by the clock
/// while a file drag hovers, so the dashes visibly travel.
fn dashed_rect(p: &Painter, r: Rect, color: Color32, dash: f32, gap: f32, phase: f32) {
    let edges = [
        (r.left(), r.top(), r.right(), r.top()),
        (r.right(), r.top(), r.right(), r.bottom()),
        (r.right(), r.bottom(), r.left(), r.bottom()),
        (r.left(), r.bottom(), r.left(), r.top()),
    ];
    let period = dash + gap;
    for (x0, y0, x1, y1) in edges {
        let len = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
        if len < 0.5 { continue; }
        let (ux, uy) = ((x1 - x0) / len, (y1 - y0) / len);
        let mut s = -(phase % period);
        while s < len {
            let a = s.max(0.0);
            let b = (s + dash).min(len);
            if b > a + 0.5 {
                p.line_segment(
                    [egui::pos2(x0 + ux * a, y0 + uy * a),
                     egui::pos2(x0 + ux * b, y0 + uy * b)],
                    Stroke::new(1.0_f32, color));
            }
            s += period;
        }
    }
}

/// A persistent "文件中转站": an always-visible card pinned to the bottom of
/// the nav pane. The arrow opens a flyout TO THE RIGHT; that panel owns the
/// file list, the smooth scrolling and the edit controls.
fn draw_staging(d: &mut Draw, ui: &mut Ui, rect: Rect, _tree_top: f32, _tree_h: f32) {
    let t = d.theme;
    let p = ui.painter().clone();
    let h = stage_height(d);
    let r = Rect::from_min_max(
        egui::pos2(rect.left() + 8.0, rect.bottom() - 8.0 - h),
        egui::pos2(rect.right() - 8.0, rect.bottom() - 8.0));
    if r.width() < 80.0 { return; }
    // 卡片自身的控件（箭头 / well）必须能收到点击：禁区在这一段临时让路。
    // 卡片绘制结束后恢复成「禁区」，让排在它后面的控件继续让开。
    let saved_owner = d.press.stage_card_owner;
    let saved_rect = d.press.stage_card_rect;
    d.press.stage_card_owner = true;
    d.press.stage_card_rect = Some(r);
    let open = stage_panel_progress(d);

    let drop = Rect::from_min_max(
        egui::pos2(r.left() - 6.0, r.top() - 12.0),
        egui::pos2(r.right() + 6.0, r.bottom() + 4.0));
    d.press.stage_rect = Some(drop);
    d.press.stage_rows.clear();
    d.press.stage_remove.clear();

    let dragging = d.press.file_drag.as_ref().map(|f| f.active).unwrap_or(false);
    let pointer = d.ctx.input(|i| i.pointer.latest_pos());
    let over = dragging && pointer.is_some_and(|q| drop.contains(q));
    let glow = anim::fade(d.ctx, "zf-stage-glow", over, anim::FAST);
    let now = d.ctx.input(|i| i.time) as f32;
    if over { d.ctx.request_repaint_after(Duration::from_millis(32)); }

    // -- soft shadow + card ------------------------------------------------
    let shade = if t.dark { 70.0 } else { 22.0 };
    p.rect_filled(anim::shift(r, 0.0, 4.0).expand(1.0), CornerRadius::same(11),
                  Color32::from_black_alpha((shade * 0.45) as u8));
    p.rect_filled(anim::shift(r, 0.0, 2.0), CornerRadius::same(9),
                  Color32::from_black_alpha((shade * 0.70) as u8));
    if glow > 0.001 {
        p.rect_filled(r.expand(2.0 + 2.0 * glow), CornerRadius::same(11),
                      anim::dim(t.accent, 0.13 * glow));
    }
    p.rect_filled(r, CornerRadius::same(8), t.surface);
    p.rect_stroke(r, CornerRadius::same(8),
                  Stroke::new(1.0_f32 + 0.7 * glow,
                              anim::mix(t.control_border, t.accent, glow)),
                  egui::StrokeKind::Inside);
    if glow > 0.001 {
        let bw = r.width() * (0.18 + 0.82 * glow);
        p.rect_filled(Rect::from_min_size(
            egui::pos2(r.left() + r.width() / 2.0 - bw / 2.0, r.top() + 1.0),
            egui::vec2(bw, 2.0)), CornerRadius::same(1),
            anim::dim(t.accent, 0.85 * glow));
    }

    let head = Rect::from_min_size(
        egui::pos2(r.left() + 3.0, r.top() + 3.0),
        egui::vec2(r.width() - 6.0, 34.0));
    let tile = Rect::from_min_size(
        egui::pos2(head.left() + 8.0, head.top() + 7.0), egui::vec2(20.0, 20.0));
    p.rect_filled(tile, CornerRadius::same(5), anim::dim(t.accent, 0.13 + 0.12 * glow));
    mono_icon(d, &p, MonoIcon::Pin,
        Rect::from_min_size(egui::pos2(tile.left() + 3.0, tile.top() + 3.0),
                            egui::vec2(14.0, 14.0)), t.accent);
    let tx = head.left() + 36.0;
    text(&p, egui::pos2(tx, head.top() + 11.0), Align2::LEFT_CENTER,
         "文件中转站", 11.5, t.text);
    let count = d.staging.len();
    let sub = if over { "松开即可暂存".to_owned() }
              else if count > 0 { format!("{count} 个项目已暂存") }
              else { "拖入文件随时调取".to_owned() };
    text(&p, egui::pos2(tx, head.top() + 24.0), Align2::LEFT_CENTER,
         &sub, 9.0, if over { t.accent } else { t.text_faint });

    let chip = count.to_string();
    let cw = (width(&p, &chip, 10.0) + 14.0).max(20.0);
    let pulse = anim::pulse(d.ctx, "zf-stage-count", count, 0.42);
    let badge = anim::scale(Rect::from_min_size(
        egui::pos2(head.right() - 30.0 - cw, head.top() + 8.0), egui::vec2(cw, 18.0)),
        1.0 + 0.14 * pulse);
    p.rect_filled(badge, CornerRadius::same(9),
                  if count > 0 { anim::dim(t.accent, 0.18 + 0.22 * pulse) }
                  else { anim::dim(t.control_border, 0.45) });
    p.rect_stroke(badge, CornerRadius::same(9),
                  Stroke::new(1.0_f32, anim::dim(t.accent,
                      if count > 0 { 0.55 + 0.45 * pulse } else { 0.0 })),
                  egui::StrokeKind::Inside);
    text(&p, badge.center(), Align2::CENTER_CENTER, &chip, 10.0,
         if count > 0 { t.accent } else { t.text_faint });

    // The same arrow, now rotating 0 -> 180 degrees: ">" opens the flyout to
    // the RIGHT, "<" closes it. One shape, so it can never overlap itself.
    let arrow_r = Rect::from_min_size(
        egui::pos2(head.right() - 28.0, head.top() + 5.0), egui::vec2(24.0, 24.0));
    let arrow = ui.interact(arrow_r, ui.id().with("stage-arrow"), Sense::click());
    let ah = anim::fade(d.ctx, "zf-stage-arrow-hov", arrow.hovered(), anim::HOVER);
    if ah > 0.001 {
        p.rect_filled(arrow_r.shrink(1.0), CornerRadius::same(6), anim::dim(t.row_hover, ah));
    }
    paint_chevron_turn(&p, arrow_r.shrink(7.0), 180.0 * open,
                       anim::mix(t.text_sub, t.accent, (ah * 0.6 + glow * 0.4).min(1.0)));
    if released_r(d, &arrow) { emit(d, Action::ToggleStagePanel); }

    hline(&p, r.left() + 10.0, r.right() - 10.0, r.top() + 38.5, t.divider);

    // -- the always-visible drop well --------------------------------------
    let well = Rect::from_min_size(
        egui::pos2(r.left() + 6.0, r.top() + 40.0),
        // Fill the taller card instead of leaving an empty band under the well.
        egui::vec2(r.width() - 12.0, (r.height() - 46.0).max(46.0)));
    let well_resp = ui.interact(well, ui.id().with("stage-well"), Sense::click());
    let wh = anim::fade(d.ctx, "zf-stage-well-hov", well_resp.hovered(), anim::HOVER);
    let ink = if glow > 0.05 { t.accent } else { t.text_faint };
    p.rect_filled(well, CornerRadius::same(6),
                  anim::dim(t.accent, 0.05 + 0.04 * wh + 0.10 * glow));
    dashed_rect(&p, well, anim::dim(ink, 0.45 + 0.35 * wh + 0.20 * glow),
                5.0, 4.0, if over { now * 18.0 } else { 0.0 });
    // The icon(s) + hint form ONE horizontally centred group in the well.
    let icons_n = count.min(3);
    let hint = if glow > 0.05 { "松开即可暂存" }
               else if count == 0 { "拖入文件，随时快速调取" }
               else { "点击箭头展开" };
    let hint_w = width(&p, hint, 9.5);
    let icons_w = if icons_n > 0 { (icons_n as f32 - 1.0) * 11.0 + 16.0 }
                  else { 14.0 };
    let group_w = icons_w + 6.0 + hint_w;
    let gx = (well.center().x - group_w / 2.0).max(well.left() + 4.0);
    let cy = well.center().y;
    let ink2 = anim::mix(ink, t.text, 0.35);
    if icons_n == 0 {
        mono_icon(d, &p, MonoIcon::Add,
            Rect::from_min_size(egui::pos2(gx, cy - 7.0), egui::vec2(14.0, 14.0)), ink);
    } else {
        // A short overlapping icon stack hints at the contents without
        // duplicating the flyout's file list.
        for (i, path) in d.staging.iter().take(3).enumerate() {
            let icon = ColorIcon::for_entry(path, nav_path_is_dir(path),
                                            zenfile_core::model::classify(path, false));
            if let Some(tex) = d.icons.get(d.ctx, icon, 16) {
                p.image(tex.id(),
                    Rect::from_min_size(
                        egui::pos2(gx + i as f32 * 11.0, cy - 8.0),
                        egui::vec2(16.0, 16.0)),
                    Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
                    Color32::WHITE);
            }
        }
    }
    text(&p, egui::pos2(gx + icons_w + 6.0, cy), Align2::LEFT_CENTER,
         hint, 9.5, ink2);
    if released_r(d, &well_resp) { emit(d, Action::ToggleStagePanel); }

    d.press.stage_card_owner = saved_owner;
    d.press.stage_card_rect = saved_rect;

    draw_stage_panel(d, r);
}

/// The right-hand flyout: at most five visible rows, eased wheel/scrollbar
/// scrolling, an edit button in the top-right, and per-row pin/delete
/// buttons that slide in with a stagger. It is a FOREGROUND Area so it is
/// not clipped by the nav pane it grows out of.
fn draw_stage_panel(d: &mut Draw, card: Rect) {
    let open = stage_panel_progress(d);
    if open < 0.001 { return; }
    let t = d.theme;
    let n = d.staging.len();
    // Keep a comfortable minimum height even with only 1-2 staged items, and
    // let a long list grow up to 8 rows before scrolling.
    let row_h = 40.0;
    let visible = n.clamp(4, 8);
    let body_h = visible as f32 * row_h;
    let head_h = 42.0;
    let foot_h = 32.0;
    let target_h = head_h + body_h + foot_h + 8.0;
    let ph = anim::number(d.ctx, "zf-stage-panel-h", target_h, 0.24);
    let pw = 336.0;
    // The WIDTH is the animated quantity: the panel literally unfolds to the
    // right, and every pixel is clipped to the growing rect.
    let w = pw * (0.10 + 0.90 * open);
    let x = card.right() + 8.0 - (1.0 - open) * 12.0;
    let y = card.bottom() - ph - (1.0 - open) * 8.0;
    let panel = Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, ph));
    d.press.stage_panel_rect = Some(panel);
    // Click anywhere outside the flyout (and outside the station card / its
    // drop halo) to collapse it. Judge on PRESS, once the unfold animation
    // has settled, so the opening click cannot dismiss its own panel and a
    // short click keeps its RELEASE for whatever widget was under the cursor.
    if open > 0.95 && !d.inert {
        let (pressed, q) = d.ctx.input(|i| (
            i.pointer.primary_pressed(), i.pointer.latest_pos()));
        if pressed {
            if let Some(q) = q {
                let inside = panel.contains(q) || card.contains(q)
                    || d.press.stage_rect.map(|r| r.contains(q)).unwrap_or(false);
                if !inside {
                    // Bypass emit(): close_menu() would set clicks_blocked on
                    // this frame and swallow a short click's release.
                    d.actions.push(Action::ToggleStagePanel);
                }
            }
        }
    }
    if open > 0.6 {
        if let Some(cur) = d.press.stage_rect {
            d.press.stage_rect = Some(cur.union(panel));
        }
    }

    let max_scroll = (n as f32 * row_h - body_h).max(0.0);
    let pointer = d.ctx.input(|i| i.pointer.latest_pos());
    let hovered = pointer.is_some_and(|q| panel.contains(q));
    let wheel = d.ctx.input(|i| i.smooth_scroll_delta.y);
    if hovered && wheel.abs() > 0.001 {
        // egui's positive Y delta means "CONTENT moves down", i.e. the
        // scroll OFFSET must DECREASE. Adding it inverted the wheel.
        // Mouse-wheel deltas arrive in LINE units (~1 per notch), so scale
        // to one row per notch and clamp to keep touchpad bursts usable.
        let step = wheel.clamp(-3.0, 3.0) * row_h;
        d.press.stage_scroll = (d.press.stage_scroll - step).clamp(0.0, max_scroll);
        // Consume the wheel so the file list behind the flyout does not also
        // scroll on the same event.
        d.ctx.input_mut(|i| {
            i.smooth_scroll_delta = egui::Vec2::ZERO;
            i.raw_scroll_delta = egui::Vec2::ZERO;
        });
    }
    if d.press.stage_prev_n != n {
        if n > d.press.stage_prev_n { d.press.stage_scroll = 0.0; }
        d.press.stage_prev_n = n;
    }
    d.press.stage_scroll = d.press.stage_scroll.min(max_scroll);
    let scroll = anim::follow(d.ctx, "zf-stage-scroll", d.press.stage_scroll, 0.11);
    let edit = anim::fade(d.ctx, "zf-stage-edit", d.press.stage_edit, 0.22);
    let added = anim::pulse(d.ctx, "zf-stage-top", d.staging.first().cloned(), 0.46);

    let ctx = d.ctx.clone();
    let _ = egui::Area::new(Id::new("zf-stage-flyout"))
        .order(egui::Order::Foreground)
        .fixed_pos(panel.min)
        .interactable(true)
        .show(&ctx, |ui| {
            let _ = ui.allocate_exact_size(egui::vec2(w, ph), Sense::hover());
            let p = ui.painter().with_clip_rect(panel);

            let shade = if t.dark { 78.0 } else { 26.0 };
            p.rect_filled(anim::shift(panel, 3.0, 5.0).expand(1.0), CornerRadius::same(11),
                          Color32::from_black_alpha((shade * 0.45) as u8));
            p.rect_filled(anim::shift(panel, 1.0, 2.0), CornerRadius::same(10),
                          Color32::from_black_alpha((shade * 0.75) as u8));
            p.rect_filled(panel, CornerRadius::same(9), t.popup);
            p.rect_stroke(panel, CornerRadius::same(9),
                Stroke::new(1.0_f32, anim::mix(t.control_border, t.accent, 0.25 * open)),
                egui::StrokeKind::Inside);
            // The 3px accent rail used to be a square bar that painted over
            // the card's rounded left corners. Draw a WIDE rounded rect and
            // clip it to 3px, so the rail inherits the same NW/SW curvature.
            let rail_clip = Rect::from_min_size(panel.min, egui::vec2(3.0, panel.height()));
            p.with_clip_rect(rail_clip).rect_filled(
                Rect::from_min_size(panel.min, egui::vec2(12.0, panel.height())),
                CornerRadius { nw: 9, ne: 0, sw: 9, se: 0 },
                anim::dim(t.accent, 0.9 * open));

            let head = Rect::from_min_size(
                egui::pos2(panel.left() + 9.0, panel.top() + 5.0),
                egui::vec2(w - 18.0, head_h - 9.0));
            text(&p, egui::pos2(head.left(), head.center().y), Align2::LEFT_CENTER,
                 "中转站文件", 12.0, t.text);
            let cnt = format!("{n} 项");
            let cnt_w = width(&p, &cnt, 9.5) + 12.0;
            let cnt_r = Rect::from_min_size(
                egui::pos2(head.left() + 74.0, head.center().y - 9.0),
                egui::vec2(cnt_w, 18.0));
            p.rect_filled(cnt_r, CornerRadius::same(9), anim::dim(t.accent, 0.16));
            text(&p, cnt_r.center(), Align2::CENTER_CENTER, &cnt, 9.5, t.accent);

            // EDIT button, top-right of the expanded panel.
            let edit_r = Rect::from_min_size(
                egui::pos2(head.right() - 30.0, head.center().y - 13.0),
                egui::vec2(26.0, 26.0));
            let er = ui.interact(edit_r, ui.id().with("stage-edit"), Sense::click());
            let eh = anim::fade(&ctx, "zf-stage-edit-hov", er.hovered(), anim::HOVER);
            p.rect_filled(edit_r.shrink(1.0), CornerRadius::same(6),
                          anim::dim(t.row_hover, eh * 0.8 + edit * 0.18));
            p.rect_stroke(edit_r.shrink(1.0), CornerRadius::same(6),
                Stroke::new(1.0_f32, anim::dim(t.accent, edit * 0.55)),
                egui::StrokeKind::Inside);
            paint_pencil(&p,
                Rect::from_min_size(egui::pos2(edit_r.center().x - 7.0, edit_r.center().y - 7.0),
                                    egui::vec2(14.0, 14.0)),
                anim::mix(t.text_sub, t.accent, edit.max(eh * 0.7)), t.popup);
            if released_r(d, &er) { d.press.stage_edit = !d.press.stage_edit; }

            hline(&p, panel.left() + 10.0, panel.right() - 10.0,
                  head.bottom() + 2.0, t.divider);
            let body = Rect::from_min_size(
                egui::pos2(panel.left() + 6.0, head.bottom() + 6.0),
                egui::vec2(w - 12.0, body_h));
            let cp = p.with_clip_rect(body);

            for (i, path) in d.staging.iter().enumerate() {
                let ry = body.top() + i as f32 * row_h - scroll;
                let row = Rect::from_min_size(
                    egui::pos2(body.left(), ry), egui::vec2(body.width(), row_h - 2.0));
                if row.bottom() < body.top() || row.top() > body.bottom() { continue; }
                let resp = ui.interact(row.intersect(body),
                    ui.id().with(("stage-p-row", i)), Sense::click_and_drag());
                let hv = anim::fade(&ctx, ("zf-stage-p-hov", path), resp.hovered(), anim::HOVER);
                let a = anim::ease(((open - 0.08 - i.min(6) as f32 * 0.06) / 0.55)
                                  .clamp(0.0, 1.0));
                let hi = if i == 0 { added } else { 0.0 };
                // Same zebra tone as the main file list, painted BEFORE the
                // hover highlight so hovering still wins.
                if i % 2 == 1 {
                    cp.rect_filled(row, CornerRadius::same(5),
                                   anim::mix(t.list_bg, t.text, 0.030));
                }
                if hv > 0.001 || hi > 0.001 {
                    cp.rect_filled(row, CornerRadius::same(5),
                        anim::mix(anim::dim(t.row_hover, hv),
                                  anim::dim(t.accent, 0.20), hi.min(1.0)));
                    cp.rect_filled(Rect::from_min_size(row.min, egui::vec2(2.5, row.height())),
                        CornerRadius::same(1), anim::dim(t.accent, hv * a));
                }
                let icon = ColorIcon::for_entry(path, nav_path_is_dir(path),
                                                zenfile_core::model::classify(path, false));
                if let Some(tex) = d.icons.get(&ctx, icon, 22) {
                    cp.image(tex.id(),
                        Rect::from_min_size(
                            egui::pos2(row.left() + 6.0, row.center().y - 11.0),
                            egui::vec2(22.0, 22.0)),
                        Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
                        Color32::from_rgba_unmultiplied(255, 255, 255, (a * 255.0) as u8));
                }
                let name = path.file_name()
                    .map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
                let parent = path.parent().and_then(|x| x.file_name())
                    .map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
                let ei = anim::ease(((edit - i.min(6) as f32 * 0.045) / 0.60)
                                   .clamp(0.0, 1.0));
                let reserve = (57.0 + 10.0) * ei;
                // Even with editing off, the pinned (first) row reserves a
                // gutter for a small pin marker on the far right.
                let pinned = i == 0 && n > 1;
                let pin_gutter = if pinned { 20.0 } else { 0.0 };
                let tw = (row.width() - 40.0 - reserve - pin_gutter - 10.0).max(28.0);
                text(&cp, egui::pos2(row.left() + 34.0, row.center().y - 6.0),
                     Align2::LEFT_CENTER, &fit(&cp, &name, 11.0, tw), 11.0,
                     anim::dim(t.text, a));
                text(&cp, egui::pos2(row.left() + 34.0, row.center().y + 8.0),
                     Align2::LEFT_CENTER, &fit(&cp, &parent, 9.0, tw), 9.0,
                     anim::dim(t.text_faint, a));

                // Two buttons, vertically CENTRED on the right of each row:
                // 置顶 (pin to front) and 删除 (remove). Staggered slide-in.
                if ei > 0.001 {
                    let bw = 26.0;
                    let gap = 5.0;
                    let bx = row.right() - 6.0 - (bw * 2.0 + gap) + (1.0 - ei) * 28.0;
                    let pr = Rect::from_min_size(
                        egui::pos2(bx, row.center().y - bw / 2.0), egui::vec2(bw, bw));
                    let dr = Rect::from_min_size(
                        egui::pos2(bx + bw + gap, row.center().y - bw / 2.0),
                        egui::vec2(bw, bw));
                    let prsp = ui.interact(pr, ui.id().with(("stage-p-pin", i)), Sense::click());
                    let drsp = ui.interact(dr, ui.id().with(("stage-p-del", i)), Sense::click());
                    let phh = anim::fade(&ctx, ("zf-stage-p-pin-h", path),
                                         prsp.hovered(), anim::HOVER);
                    let dhh = anim::fade(&ctx, ("zf-stage-p-del-h", path),
                                         drsp.hovered(), anim::HOVER);
                    // A pinned (front) row shows the pin button as a SOLID
                    // accent tile; unpinned rows keep the outlined ghost.
                    let pin_bg = if pinned {
                        anim::mix(t.accent, Color32::WHITE, phh * 0.14)
                    } else {
                        anim::mix(t.control_hover, t.accent, phh * 0.6)
                    };
                    cp.rect_filled(pr, CornerRadius::same(6), anim::dim(pin_bg, ei));
                    cp.rect_stroke(pr, CornerRadius::same(6),
                        Stroke::new(1.0_f32,
                            anim::dim(t.accent, ei * if pinned { 0.95 } else { 0.35 })),
                        egui::StrokeKind::Inside);
                    mono_icon(d, &cp, MonoIcon::Pin,
                        Rect::from_min_size(
                            egui::pos2(pr.center().x - 6.0, pr.center().y - 6.0),
                            egui::vec2(12.0, 12.0)),
                        anim::dim(if pinned { t.on_accent } else { t.accent }, ei));
                    cp.rect_filled(dr, CornerRadius::same(6),
                        anim::dim(anim::mix(t.control_hover, t.danger, dhh * 0.6), ei));
                    cp.rect_stroke(dr, CornerRadius::same(6),
                        Stroke::new(1.0_f32, anim::dim(t.danger, ei * 0.35)),
                        egui::StrokeKind::Inside);
                    mono_icon(d, &cp, MonoIcon::Delete,
                        Rect::from_min_size(
                            egui::pos2(dr.center().x - 6.0, dr.center().y - 6.0),
                            egui::vec2(12.0, 12.0)), anim::dim(t.danger, ei));
                    let live = ei > 0.86;
                    if live && released_r(d, &prsp) {
                        emit(d, Action::StagePin { path: path.clone() });
                    }
                    if live && released_r(d, &drsp) {
                        emit(d, Action::StageRemove { path: path.clone() });
                    }
                } else if pinned {
                    // Editing closed: a compact pin on the far right still
                    // tells the user which entry is pinned to the front.
                    let marker = Rect::from_min_size(
                        egui::pos2(row.right() - 19.0, row.center().y - 7.0),
                        egui::vec2(14.0, 14.0));
                    mono_icon(d, &cp, MonoIcon::Pin, marker,
                              anim::dim(t.accent, 0.9 * a));
                }
                if double_r(d, &resp) {
                    emit(d, Action::OpenStaged { path: path.clone() });
                }
                // Dragging a staged item OUT is always a COPY: the station is
                // a shortcut shelf, not the file's owner. Hand the gesture to
                // the SHARED internal drag pipeline. draw_leaf then owns the
                // ghost, and OLE only starts once the cursor LEAVES the
                // window - starting DoDragDrop while winit still holds the
                // mouse capture is what used to hang the UI.
                if resp.drag_started_by(egui::PointerButton::Primary) {
                    let origin = d.ctx.input(|i| i.pointer.latest_pos())
                        .unwrap_or(row.center());
                    d.press.marquee = None;
                    d.press.file_drag = Some(FileDrag {
                        leaf: d.active_leaf,
                        paths: vec![path.clone()],
                        origin,
                        active: true,
                        copy: true,
                        stage: true,
                    });
                    d.ctx.request_repaint();
                }
            }

            if max_scroll > 0.5 {
                let track = Rect::from_min_size(
                    egui::pos2(panel.right() - SCROLL_GUTTER - 3.0, body.top() + 2.0),
                    egui::vec2(3.0, body_h - 4.0));
                p.rect_filled(track, CornerRadius::same(2),
                              anim::dim(t.control_border, 0.65));
                let thumb_h = (track.height() * body_h / (n as f32 * row_h)).max(24.0);
                let frac = (scroll / max_scroll).clamp(0.0, 1.0);
                let thumb = Rect::from_min_size(
                    egui::pos2(track.left(), track.top() + (track.height() - thumb_h) * frac),
                    egui::vec2(3.0, thumb_h));
                p.rect_filled(thumb, CornerRadius::same(2), t.accent);
                let hit = Rect::from_min_size(
                    egui::pos2(track.left() - 5.0, track.top()),
                    egui::vec2(13.0, track.height()));
                let sb = ui.interact(hit, ui.id().with("stage-p-scroll"),
                                     Sense::click_and_drag());
                if sb.dragged() {
                    if let Some(q) = pointer {
                        let f = ((q.y - track.top() - thumb_h / 2.0)
                                 / (track.height() - thumb_h).max(1.0)).clamp(0.0, 1.0);
                        d.press.stage_scroll = f * max_scroll;
                    }
                }
            }

            let fy = body.bottom() + 4.0;
            hline(&p, panel.left() + 10.0, panel.right() - 10.0, fy - 2.0, t.divider);
            let foot = Rect::from_min_size(
                egui::pos2(panel.left() + 10.0, fy),
                egui::vec2(w - 20.0, foot_h - 6.0));
            text(&p, egui::pos2(foot.left(), foot.center().y), Align2::LEFT_CENTER,
                 if max_scroll > 0.5 { "滚轮或拖动右侧滚动条浏览" }
                 else { "拖入左侧卡片可继续添加" },
                 9.0, t.text_faint);
            if d.press.stage_edit && n > 0 {
                let cw2 = 56.0;
                let cr = Rect::from_min_size(
                    egui::pos2(foot.right() - cw2, foot.top() + 2.0),
                    egui::vec2(cw2, foot.height() - 4.0));
                let crsp = ui.interact(cr, ui.id().with("stage-p-clear"), Sense::click());
                let ch = anim::fade(&ctx, "zf-stage-p-clear-h", crsp.hovered(), anim::HOVER);
                p.rect_filled(cr, CornerRadius::same(4), anim::dim(t.row_hover, ch));
                text(&p, cr.center(), Align2::CENTER_CENTER, "清空全部", 9.0,
                     anim::mix(t.text_sub, t.danger, ch));
                if released_r(d, &crsp) { emit(d, Action::StageClear); }
            }
        });

    // A foreground overlay drawn over the file list must swallow the same
    // raw-input release for widgets painted later in this frame.
    if d.ctx.input(|i| i.pointer.primary_released()) {
        if let Some(q) = pointer {
            if panel.contains(q) { d.press.stage_panel_click = true; }
        }
    }
}

