# 菜单独立窗口渲染模式 实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 给右键主菜单与子菜单增加可选的「独立窗口」渲染方式（设置项 `menu_window` 0/1）。选独立时用一个贴主窗口、不抢焦点、纯系统 DWM 渲染的常驻 OS 窗口显示，使菜单能画到主窗口边界之外；默认「整合」行为一字不变。

**Architecture:** 在 `draw_menus` 顶部按 `cfg.menu_window` 分叉：`1` 走新函数 `draw_menus_windowed`（两个常驻独立 viewport，`popup::frame` 预热、`with_active(false)` 不抢焦点、owner=主窗口、`sysbackdrop::apply` 纯系统背板），复用现有 `menu_body`/`menu_place`/`menu_slide`/`menu_scroll_body` 全部渲染逻辑；`0` 走现有主窗口内 `egui::Area` 路径，一行不动。动作仍由 `emit` 直接 push 到 `d.actions`（`show_viewport_immediate` 闭包同步执行，可捕获 `&mut Draw`）。

**Tech Stack:** Rust, egui 0.31.1 / eframe 0.31（glow）, `ctx.show_viewport_immediate`, winit viewport, windows-sys。

**Spec:** `docs/superpowers/specs/2026-11-23-menu-independent-window-design.md`

## Global Constraints

- 唯一构建目录 `dist/ZenFile`；`<workspace>/target` 绝对禁止存在。
- 交互验证必须用电脑操作技能（desktop-control），禁止脚本模拟点击/按键。
- `cfg.menu_window==0`（整合，默认）时所有现有路径逐字节保持。
- 独立模式纯系统渲染：`sysbackdrop::apply` 走 DWM；前提不满足（`sysbackdrop::blocker()` 有值）时回退不透明主题色，绝不留透明清屏。
- `SetWindowRgn` 只在窗口隐藏（预热帧）时调用。
- 独立 viewport 只允许改 `inner_size`；不改 `active`/`app_id`/按钮 flags。
- 提交格式 `feat: ...`，末尾 `Co-Authored-By: Claude <noreply@anthropic.com>`。

---

## 文件结构

- **Create** `crates/zf-shell/src/menu_layer.rs`：纯函数（坐标/尺寸）+ 标题常量，便于单测。
- **Modify** `crates/zf-shell/src/lib.rs`：注册 `mod menu_layer;`。
- **Modify** `crates/zf-core/src/model.rs`：`Action` 加 `SetMenuWindow(u8)`。
- **Modify** `crates/zf-shell/src/app.rs`：`UiConfig`/`Cfg` 加 `menu_window`；`Action::SetMenuWindow` 处理；构造 `Draw` 处填字段。
- **Modify** `crates/zf-shell/src/ui.rs`：`Draw` 加 `menu_window` 字段；`draw_menus` 分叉 + 新增 `draw_menus_windowed` + 设置页 Choice 行。

---

## Task 1: 配置项 + Action + 设置页开关

**Files:**
- Modify: `crates/zf-core/src/model.rs`（`Action` 枚举，`SetMenuBackdrop` 附近）
- Modify: `crates/zf-shell/src/app.rs`（`UiConfig`、`Cfg`、Action 处理、迁移 UiConfig←Cfg、构造 `Draw`）
- Modify: `crates/zf-shell/src/ui.rs`（`Draw` 结构体加字段；设置页 `菜单模糊方式` 组之前加 Choice 行）

**Interfaces:**
- Produces:
  - `Action::SetMenuWindow(u8)`（0=整合，1=独立）
  - `Cfg::menu_window: u8`（`#[serde(default)]`，默认 0）
  - `UiConfig::menu_window: u8`（默认 0）
  - `Draw::menu_window: u8`

- [ ] **Step 1: `Action` 加变体**

在 `crates/zf-core/src/model.rs` 的 `Action` 枚举里，紧挨 `SetMenuBackdrop(u8)` 加：

```rust
    /// 菜单渲染方式：0 = 整合（主窗口内 Area，默认）；1 = 独立窗口（可画出主窗口）。
    SetMenuWindow(u8),
```

- [ ] **Step 2: 编译暴露未覆盖的 match**

Run: `cargo build -p zf-shell --offline 2>&1 | grep -E "E0004|non-exhaustive|SetMenuWindow" | head`
Expected: 报错指出 `Action` 的 match 未覆盖 `SetMenuWindow`（记下位置，Step 6 补）。

- [ ] **Step 3: `UiConfig` 加字段**

`crates/zf-shell/src/app.rs` 的 `UiConfig` 在 `pub menu_backdrop: u8,` 之后加：

```rust
    /// 菜单渲染方式：0 = 整合（主窗口内）；1 = 独立窗口（可画出主窗口，不抢焦点）。
    pub menu_window: u8,
```

`impl Default for UiConfig` 的 `menu_backdrop: 0,` 之后加 `menu_window: 0,`。

- [ ] **Step 4: `Cfg`（serde）加字段**

`Cfg` 中 `menu_backdrop: u8,` 之后加：

```rust
    /// 菜单渲染方式：0=整合（默认），1=独立窗口。缺省整合（与现状一致）。
    #[serde(default)]
    menu_window: u8,
```

- [ ] **Step 5: 迁移 UiConfig ← Cfg**

`app.rs` 里 `menu_backdrop: p.menu_backdrop,` 同处（UiConfig 从持久化 `p` 拷值处）加：

```rust
                menu_window: p.menu_window,
```

- [ ] **Step 6: 处理 Action**

`app.rs` 的 `Action::SetMenuBackdrop(m) => { ... }` 分支之后加：

```rust
            Action::SetMenuWindow(m) => {
                self.cfg.menu_window = m.min(1);
                self.dirty = true;
            }
```

- [ ] **Step 7: 确认取值路径（无需新增字段）**

`Draw` 已有 `pub cfg: UiConfig`（`ui.rs:874`），渲染层直接读 `d.cfg.menu_window`。
**不需要**给 `Draw` 加新字段，也无需改 `app.rs` 的 `Draw` 构造点。

Run: `grep -n "pub cfg: UiConfig" crates/zf-shell/src/ui.rs`
Expected: 命中一行（确认字段在位）。

- [ ] **Step 8: 设置页 Choice 行**

`ui.rs` 的 `SetGroup::new("菜单模糊方式", ...)` 之前插入：

```rust
            SetGroup::new("菜单渲染方式", "独立窗口可以把菜单画到主窗口之外", I::View, vec![
                SetRow::Choice {
                    icon: I::View, label: "方式",
                    desc: "整合 = 画在主窗口内，超出窗口会被裁；独立 = 贴主窗口的独立小窗，可画到窗口外，不抢焦点",
                    options: vec![
                        ("整合", d.cfg.menu_window == 0, Action::SetMenuWindow(0)),
                        ("独立窗口", d.cfg.menu_window == 1, Action::SetMenuWindow(1)),
                    ],
                },
            ]),
```

- [ ] **Step 9: 编译通过**

Run: `cargo build -p zf-shell --offline 2>&1 | tail -3`
Expected: `Finished`。

- [ ] **Step 10: 默认值单测**

在 `ui.rs` 的 `#[cfg(test)] mod` 内加：

```rust
    #[test]
    fn menu_window_defaults_to_integrated() {
        assert_eq!(crate::app::UiConfig::default().menu_window, 0);
    }
```

- [ ] **Step 11: 跑测试**

Run: `cargo test -p zf-shell menu_window_defaults --offline 2>&1 | tail -6`
Expected: 1 passed。

- [ ] **Step 12: 提交**

```bash
git add crates/zf-core/src/model.rs crates/zf-shell/src/app.rs crates/zf-shell/src/ui.rs
git commit -m "feat: 菜单渲染方式配置项（整合/独立）与设置页开关

Co-Authored-By: Claude <noreply@anthropic.com>"
```

---

## Task 2: 几何纯函数模块 menu_layer.rs

**Files:**
- Create: `crates/zf-shell/src/menu_layer.rs`
- Modify: `crates/zf-shell/src/lib.rs`

**Interfaces:**
- Produces:
  - `pub const ROOT_TITLE: &str = "ZenFile 弹出菜单";`
  - `pub const SUB_TITLE: &str = "ZenFile 子菜单";`
  - `pub fn window_pos(client_origin: Pos2, place: Pos2) -> [f32; 2]`
  - `pub fn window_size(w: f32, h: f32, mon: Vec2) -> [f32; 2]`

- [ ] **Step 1: 注册模块**

`crates/zf-shell/src/lib.rs` 在 `mod live_blur;` 附近加：

```rust
mod menu_layer;
```

- [ ] **Step 2: 写模块**

Create `crates/zf-shell/src/menu_layer.rs`：

```rust
//! 右键菜单「独立窗口」渲染的几何换算（纯函数，便于单测）。
//! 渲染入口在 ui.rs::draw_menus_windowed；本模块只放可单测的坐标/尺寸逻辑。
//! 详见 docs/superpowers/specs/2026-11-23-menu-independent-window-design.md

use egui::{Pos2, Vec2};

/// 根菜单 / 子菜单独立窗口标题（`sysbackdrop::find_hwnd_by_title` 靠它定位）。
pub const ROOT_TITLE: &str = "ZenFile 弹出菜单";
pub const SUB_TITLE: &str = "ZenFile 子菜单";

/// 菜单窗口屏幕位置（逻辑点）= 主窗口客户区原点 + 菜单锚点。
pub fn window_pos(client_origin: Pos2, place: Pos2) -> [f32; 2] {
    [client_origin.x + place.x, client_origin.y + place.y]
}

/// 菜单窗口尺寸，夹在显示器范围内且不小于 40pt。
pub fn window_size(w: f32, h: f32, mon: Vec2) -> [f32; 2] {
    [w.clamp(40.0, mon.x.max(40.0)), h.clamp(40.0, mon.y.max(40.0))]
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    #[test]
    fn window_pos_adds_client_origin_and_anchor() {
        assert_eq!(
            window_pos(pos2(100.0, 50.0), pos2(320.0, 210.0)),
            [420.0, 260.0]);
    }

    #[test]
    fn window_size_clamps_to_monitor_and_floor() {
        let mon = egui::vec2(1920.0, 1080.0);
        assert_eq!(window_size(280.0, 460.0, mon), [280.0, 460.0]);
        assert_eq!(window_size(3000.0, 460.0, mon), [1920.0, 460.0]);
        assert_eq!(window_size(10.0, 5.0, mon), [40.0, 40.0]);
    }
}
```

- [ ] **Step 3: 跑测试**

Run: `cargo test -p zf-shell menu_layer --offline 2>&1 | tail -8`
Expected: `2 passed`。

- [ ] **Step 4: 提交**

```bash
git add crates/zf-shell/src/menu_layer.rs crates/zf-shell/src/lib.rs
git commit -m "feat: menu_layer 坐标/尺寸纯函数

Co-Authored-By: Claude <noreply@anthropic.com>"
```

---

## Task 3: 主菜单独立窗口（不抢焦点 + 点击 + 画出窗口外）

**Files:**
- Modify: `crates/zf-shell/src/ui.rs`（`draw_menus` 顶部 + 新增 `draw_menus_windowed`）

**Interfaces:**
- Consumes: `menu_layer::{window_pos, window_size, ROOT_TITLE}`；`ui.rs` 私有 `menu_body`/`menu_place`/`menu_slide`/`menu_scroll_body`/`menu_frame`/`menu_outer_width`/`menu_body_width`/`menu_height_hint`/`menu_scroll_max_h`/`menu_token`/`close_menu`/`emit`/`draw_menu_exit`。
- Produces: `fn draw_menus_windowed(d: &mut Draw, ctx: &Context, tree: &Node, live: &LiveBlur)`（`ui.rs` 内私有）。此任务只画根菜单；`d.submenu` 暂不显示（Task 4）。

> **前置确认**：`grep -n "pub cfg\|pub menu_cfg\|pub submenu_pinned" crates/zf-shell/src/ui.rs` 先核对字段名，以下代码以实际字段名为准。`Draw` 已有 `pub cfg: UiConfig`，开关读 `d.cfg.menu_window`。

- [ ] **Step 1: `draw_menus` 顶部分叉**

`ui.rs` 的 `fn draw_menus(...)` 函数体开头（在 `let t = d.theme;` 之后、`HARD GATE` 注释之前）插入：

```rust
    // 独立窗口渲染：菜单画成贴主窗口的独立 OS 窗口，可超出主窗口边界。
    // 整合模式（默认）继续走下面的主窗口内 Area 路径，行为完全不变。
    if d.cfg.menu_window == 1 {
        draw_menus_windowed(d, ctx, tree, live);
        return;
    }
```

- [ ] **Step 2: 实现 `draw_menus_windowed`（根菜单）**

在 `draw_menus` 函数体结束之后新增：

```rust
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

    // 关闭态：独立窗口隐藏即消失，不在主窗口内画淡出残影（会错位）。
    let Some((menu, pos)) = d.menu else {
        d.menu_rect = None;
        d.submenu = None;
        d.submenu_rect = None;
        d.submenu_pinned = false;
        let _ = live;
        return;
    };

    let w = menu_outer_width(d, menu);
    let hint_h = menu_height_hint(d, menu);
    let (place, pivot) = menu_place(d, menu, pos);
    let open = anim::since_change(
        ctx, "zf-menu-open", (menu_token(menu), d.menu_seq), anim::NORMAL);
    let slide = menu_slide(pivot, 1.0 - open);
    let menu_max_h = menu_scroll_max_h(d, place, pivot);
    let hint_capped = hint_h.min(menu_max_h + POPUP_MARGIN * 2.0);
    d.menu_alpha = open;

    let ppp = ctx.pixels_per_point().max(0.01);
    let mon = ctx.input(|i| i.viewport().monitor_size)
        .unwrap_or(egui::vec2(1920.0, 1080.0));
    // 主窗口客户区原点（屏幕逻辑点）；自绘标题栏，outer_rect.min 即客户区原点。
    let client = ctx.input(|i| i.viewport().outer_rect)
        .map(|r| r.min).unwrap_or(Pos2::ZERO) + slide;
    let wpos = crate::menu_layer::window_pos(client, place);
    let wsz = crate::menu_layer::window_size(w, hint_capped, mon);

    let visible = d.menu.is_some();
    let gate = crate::popup::frame(ctx, "zf-menu-window", visible);
    if visible { ctx.request_repaint_after(Duration::from_millis(16)); }

    // 纯系统渲染：前提判断；圆角/owner/背板只在预热（隐藏）帧做。
    let build = d.backdrop.caps().build;
    let system_layer = crate::sysbackdrop::blocker(build).is_none();
    if !gate.visible {
        let hwnd = crate::sysbackdrop::find_hwnd_by_title(crate::menu_layer::ROOT_TITLE);
        if hwnd != 0 {
            let _ = crate::tray::round_viewport(
                crate::menu_layer::ROOT_TITLE,
                (wsz[0] * ppp) as i32, (wsz[1] * ppp) as i32, (10.0 * ppp) as i32);
            let main_hwnd = crate::sysbackdrop::find_main_hwnd();
            if main_hwnd != 0 { let _ = crate::tray::set_owner(hwnd, main_hwnd); }
            let kind = if system_layer {
                crate::sysbackdrop::Kind::from_material(d.backdrop_conf.menu)
            } else { crate::sysbackdrop::Kind::None };
            let _ = crate::sysbackdrop::apply(hwnd, kind, build, t.dark);
        }
    }

    let mut b = egui::ViewportBuilder::default()
        .with_title(crate::menu_layer::ROOT_TITLE)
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
        .with_visible(gate.visible);
    if let Some(icon) = crate::window_icon_cached() { b = b.with_icon(icon); }

    let _ = ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of("zf-menu-window"), b,
        |vctx, class| {
            if class == egui::ViewportClass::Embedded { return; }
            if !gate.visible {
                // 隐藏帧铺不透明主题色，避免白闪；不画菜单。
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(d.base_theme.popup))
                    .show(vctx, |ui| {
                        ui.painter().rect_filled(ui.max_rect(), CornerRadius::ZERO,
                                                 d.base_theme.popup);
                    });
                return;
            }
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(if system_layer {
                    Color32::TRANSPARENT } else { d.base_theme.popup }))
                .show(vctx, |ui| {
                    // 输入源切到本窗口 Context：released() 读它。
                    let saved_override = d.input_override.clone();
                    d.input_override = Some(vctx.clone());
                    let saved_layer = d.menu_layer;
                    d.menu_layer = true;
                    let right = ui.max_rect().right() + 9.0;
                    menu_frame(d.ctx, d.backdrop, d.backdrop_conf.clone(),
                        ui, t, d.base_theme, open, system_layer, false, None, None,
                        |ui| {
                            ui.set_width(w);
                            menu_scroll_body(ui, menu_max_h, hint_h, |ui| {
                                menu_body(d, ui, menu, tree, right);
                            });
                        });
                    d.menu_layer = saved_layer;
                    d.input_override = saved_override;
                });
        });

    // 卡片在屏幕上的矩形（屏幕逻辑点），用于「点击卡片外关闭」判定。
    let card_screen = egui::Rect::from_min_size(
        egui::pos2(wpos[0], wpos[1]), egui::vec2(wsz[0], wsz[1]));
    d.menu_rect = Some(card_screen);

    // 菜单外点击关闭：全局鼠标轮询（不抢焦点拿不到焦点事件）。
    if crate::tray::click_rising() {
        if let Some((x, y)) = crate::tray::cursor_screen() {
            let p = egui::pos2(x as f32 / ppp, y as f32 / ppp);
            if !card_screen.expand(4.0).contains(p) {
                close_menu(d);
            }
        }
    }
}
```

- [ ] **Step 3: 编译**

Run: `cargo build -p zf-shell --offline 2>&1 | grep -E "^error" -A 6 | head -40`
Expected: 无 error。常见修：字段名、`window_icon_cached` 可见性、`egui::ViewportClass` 路径、`d.backdrop.caps().build` 类型。

- [ ] **Step 4: 跑既有测试（整合路径不受影响）**

Run: `cargo test -p zf-shell --offline 2>&1 | tail -6`
Expected: 全绿（既有 383 项）。

- [ ] **Step 5: 真机验证（电脑操作技能 desktop-control）**

1. `cargo build --release --bin ZenFile`；`--detached` 启动新实例。
2. 设置页切到「独立窗口」（或测试性把 `state.json` 的 `menu_window` 置 1，结束恢复）。
3. 主窗口拖到屏幕右下，右键空白 → `desk.py shot` 截图，确认菜单**超出主窗口右缘/下缘**。
4. 点菜单某项 → 动作执行、菜单关闭。
5. 点主窗口别处 → 菜单关闭。
6. 主窗口标题栏**不闪失焦**。

Expected: 六项全过。任一失败 → 记录现象回 Step 2，不进 Task 4。

- [ ] **Step 6: 提交**

```bash
git add crates/zf-shell/src/ui.rs
git commit -m "feat: 右键主菜单独立窗口渲染（不抢焦点，可画出主窗口）

Co-Authored-By: Claude <noreply@anthropic.com>"
```

---

## Task 4: 子菜单接入独立窗口

**Files:**
- Modify: `crates/zf-shell/src/ui.rs`（`draw_menus_windowed` 内，根菜单 `show_viewport_immediate` 之后）

**Interfaces:**
- Consumes: `menu_layer::SUB_TITLE`；`draw_menus_windowed` 已有的 `client`/`ppp`/`mon`/`build`/`system_layer`/`slide` 局部变量。
- Produces: 无新公共接口。

- [ ] **Step 1: 接子菜单**

在 `draw_menus_windowed` 的根菜单 `show_viewport_immediate(...)` 之后、`d.menu_rect = Some(card_screen);` 之后加：

```rust
    // —— 子菜单：第二个独立窗口槽 ——
    let Some((sub, sub_pos)) = d.submenu else { d.submenu_rect = None; return; };
    let sub_open = anim::since_change(
        ctx, "zf-submenu-open", (menu_token(sub), d.sub_seq), anim::NORMAL);
    let sub_w = menu_body_width(d, sub);
    let sub_hint = menu_height_hint(d, sub);
    let (mut sub_place, sub_pivot) = menu_place(d, sub, sub_pos);
    if matches!(sub_pivot, Align2::RIGHT_TOP | Align2::RIGHT_BOTTOM) {
        if let Some(mr) = d.menu_rect { sub_place.x = mr.left(); }
    }
    let sub_slide = menu_slide(sub_pivot, 1.0 - sub_open);
    let sub_max_h = menu_scroll_max_h(d, sub_place, sub_pivot);
    let sub_hint_capped = sub_hint.min(sub_max_h + POPUP_MARGIN * 2.0);
    let swsz = crate::menu_layer::window_size(sub_w + 14.0, sub_hint_capped, mon);
    // 子菜单锚点已是客户区点且含自身滑动；client 含 slide，这里回退 slide。
    let swpos = crate::menu_layer::window_pos(client - slide, sub_place + sub_slide);

    let sub_gate = crate::popup::frame(ctx, "zf-submenu-window", true);
    if !sub_gate.visible {
        let hwnd = crate::sysbackdrop::find_hwnd_by_title(crate::menu_layer::SUB_TITLE);
        if hwnd != 0 {
            let _ = crate::tray::round_viewport(crate::menu_layer::SUB_TITLE,
                (swsz[0] * ppp) as i32, (swsz[1] * ppp) as i32, (10.0 * ppp) as i32);
            let main_hwnd = crate::sysbackdrop::find_main_hwnd();
            if main_hwnd != 0 { let _ = crate::tray::set_owner(hwnd, main_hwnd); }
            let kind = if system_layer {
                crate::sysbackdrop::Kind::from_material(d.backdrop_conf.menu)
            } else { crate::sysbackdrop::Kind::None };
            let _ = crate::sysbackdrop::apply(hwnd, kind, build, t.dark);
        }
    }
    let mut sb = egui::ViewportBuilder::default()
        .with_title(crate::menu_layer::SUB_TITLE)
        .with_decorations(false).with_resizable(false)
        .with_maximized(false)
        .with_maximize_button(false).with_minimize_button(false).with_close_button(false)
        .with_inner_size([swsz[0], swsz[1]])
        .with_min_inner_size([swsz[0], swsz[1]])
        .with_max_inner_size([swsz[0], swsz[1]])
        .with_position(swpos).with_always_on_top().with_taskbar(false)
        .with_active(false).with_visible(sub_gate.visible);
    if let Some(icon) = crate::window_icon_cached() { sb = sb.with_icon(icon); }
    let _ = ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of("zf-submenu-window"), sb,
        |vctx, class| {
            if class == egui::ViewportClass::Embedded { return; }
            if !sub_gate.visible {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(d.base_theme.popup))
                    .show(vctx, |ui| { ui.painter().rect_filled(ui.max_rect(),
                        CornerRadius::ZERO, d.base_theme.popup); });
                return;
            }
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(if system_layer {
                    Color32::TRANSPARENT } else { d.base_theme.popup }))
                .show(vctx, |ui| {
                    let saved_override = d.input_override.clone();
                    d.input_override = Some(vctx.clone());
                    let saved_layer = d.menu_layer;
                    d.menu_layer = true;
                    let right = ui.max_rect().right() + 9.0;
                    menu_frame(d.ctx, d.backdrop, d.backdrop_conf.clone(),
                        ui, t, d.base_theme, sub_open, system_layer, false, None, None,
                        |ui| { ui.set_width(sub_w);
                            menu_body(d, ui, sub, tree, right); });
                    d.menu_layer = saved_layer;
                    d.input_override = saved_override;
                });
        });
    d.submenu_rect = Some(egui::Rect::from_min_size(
        egui::pos2(swpos[0], swpos[1]), egui::vec2(swsz[0], swsz[1])));
```

> 说明：子菜单「指针离开两块卡片收起」在本任务先依赖现有 `menu_body` 上报的
> `submenu_request`/`submenu_close`（Root 菜单窗口是激活态输入源的兄弟窗口，指针
> 离开时 root 的 Context 会收到 pointer 事件并触发 close）。若实测不收起，在 Step 3
> 补一段全局轮询（用 `tray::cursor_screen` 判两块卡片外则 `d.submenu=None`）。

- [ ] **Step 2: 编译**

Run: `cargo build -p zf-shell --offline 2>&1 | grep -E "^error" -A 6 | head -40`
Expected: 无 error。

- [ ] **Step 3: 真机验证子菜单**

1. `cargo build --release --bin ZenFile`；`--detached` 启动。
2. 右键菜单 hover 有子菜单的行（「新建」「排序」等）→ `desk.py shot`，确认子菜单独立窗口在父菜单旁、可超出主窗口。
3. 点子菜单某项 → 执行、关闭。
4. 指针移开两块卡片 → 子菜单收起。
5. Escape / 点外面 → 全关。

Expected: 五项全过。

- [ ] **Step 4: 提交**

```bash
git add crates/zf-shell/src/ui.rs
git commit -m "feat: 右键子菜单接入独立窗口渲染

Co-Authored-By: Claude <noreply@anthropic.com>"
```

---

## Task 5: 收尾 + 全量验证 + dist

**Files:**
- Modify: `crates/zf-shell/src/ui.rs`（必要时）

**Interfaces:**
- Consumes: 前面所有。
- Produces: 无新接口。

- [ ] **Step 1: 退场确认**

`draw_menus_windowed` 关闭分支已是「`d.menu` 为 None → 窗口隐藏即消失，不画残影」，
无需改。确认 `d.menu_exit` 在独立模式下不会被 `draw_menu_exit` 画到主窗口内（本函数
关闭分支已不调用它）。若 App 层另有 ghost 提交路径影响主窗口，用
`grep -n "menu_exit" crates/zf-shell/src/app.rs` 确认并在独立模式下跳过。

- [ ] **Step 2: 编译 + 全量测试**

Run: `cargo build -p zf-shell --offline 2>&1 | tail -2`
Run: `cargo test --workspace --offline -- --test-threads=8 2>&1 | grep -E "test result|^error" | tail -10`
Expected: 全绿（含既有 524 项）。

- [ ] **Step 3: 回归「整合」模式**

1. 设置页切回「整合」（`menu_window=0`）。
2. 右键开菜单 → 与改动前一致（窗口内、有模糊/材质、动画正常、子菜单正常、淡出正常）。

Expected: 无回归。

- [ ] **Step 4: dist + 安装器 + 规约自检**

```bash
python tools/build_dist.py release
python tools/build_setup.py
ls -d target 2>/dev/null && echo FORBIDDEN_TARGET || echo no-workspace-target
md5sum dist/ZenFile/zenfile_shell.dll "C:/Users/Administrator/AppData/Local/ZenFile/cargo-target/release/zenfile_shell.dll"
```

Expected: dist 就绪、`no-workspace-target`、两 hash 一致、安装器生成。

- [ ] **Step 5: 提交**

```bash
git add crates/zf-shell/src/ui.rs crates/zf-shell/src/menu_layer.rs
git commit -m "feat: 菜单独立窗口收尾与全量验证

Co-Authored-By: Claude <noreply@anthropic.com>"
```

---

## Self-Review 结论

- **Spec 覆盖**：配置（Task 1）、几何（Task 2）、主菜单独立窗口不抢焦点+点击+出窗口（Task 3）、子菜单（Task 4）、纯系统渲染与退场（Task 3 背板分支 + Task 5 退场确认）、全量验证与 dist（Task 5）——全部有对应任务。
- **占位符扫描**：无 TBD/TODO；每步含实际代码或确切命令。字段名未知处改为 `grep` 前置确认（不写死猜测）。
- **类型一致**：`window_pos/window_size/ROOT_TITLE/SUB_TITLE` 在 Task 2 定义，Task 3/4 原样使用；`Draw::menu_window` 在 Task 1 Step 7 定义，Task 3 Step 1 使用；`Action::SetMenuWindow` 在 Task 1 定义并在设置页使用。命名前后一致。
- **风险标注**：Task 3 是「不抢焦点点击链」的风险集中点，单独一任务且真机验证不过就不进 Task 4。
