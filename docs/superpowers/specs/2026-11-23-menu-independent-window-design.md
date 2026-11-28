# 菜单「独立窗口」渲染模式 — 设计规格

日期：2026-11-23
状态：已获用户批准（分类：架构级）

## 1. 目标

给右键菜单增加一个**可选的**「独立窗口」渲染方式，让菜单能物理地画到主窗口边界之外
（绕开「窗口内 Area 被客户区裁断」的架构边界）。默认仍是现有的「整合」（主窗口内
Area），行为一字不变。

用户在设置里二选一：**菜单渲染方式：整合 / 独立**。

## 2. 用户已拍板的三项

| 项 | 决定 |
|---|---|
| 焦点 | **不抢焦点**。菜单窗口 `WS_EX_NOACTIVATE`、主窗口为 owner、`SW_SHOWNOACTIVATE` 显示 |
| 覆盖范围 | **仅右键主菜单 + 子菜单**。顶部下拉 / 排序 / 列头 / 新建轮盘不动 |
| 背景 | **纯系统渲染**。独立模式固定走 DWM 背板（`sysbackdrop::apply`），不做自研分支；前提不满足时回退不透明主题色 |

## 3. 关键背景（历史教训，必须遵守）

2026-11-16 曾真正实现过「菜单独立 OS viewport + DWM 背板」，被用户否决（原话「垃圾」），
三条原因 **本次必须全部避开**：

1. **Win10 DWM blur 对另一个窗口里的应用内容几乎不采样** → 看着像均匀深灰板。
   当年误把数值差分当「实时模糊」，放大目视才发现是灰板。
   ⇒ **本次不吹「清晰糊住主窗口」**。系统模式下在 Win10 观感接近半透明纯色，如实说明。
2. **每次打开销毁重建 OS 窗口** → 「很卡」。
   ⇒ 窗口**常驻隐藏**，`popup::frame` 预热两帧再显示，关闭只隐藏不销毁。
3. **`with_active(true)` 抢焦点 + always_on_top 压住所有应用**。
   ⇒ 本次 `with_active(false)` + owner 关系（不占任务栏、不压其它应用）。

其它硬约束（来自 `tray.rs` 实测）：
- `SetWindowRgn` **只能在窗口隐藏时调用**；在可见窗口上改形状会让 DWM 在绘制中同步
  重入窗口过程，GL 上下文被打断 → 进程静默消失。
- 独立 viewport 的 Win32 句柄 eframe 不返回，只能 `EnumWindows` + 标题 + PID 定位
  （`sysbackdrop::find_hwnd_by_title` 已有）。

## 4. 架构

### 4.1 配置

- `app.rs::UiConfig` 与 `Cfg`（serde）各加 `menu_window: u8`：
  - `0` = 整合（默认，老配置零迁移）
  - `1` = 独立
  - 持久化进 `state.json`，`#[serde(default)]`。
- 新增 `Action::SetMenuWindow(u8)`，`app.rs` 处理：写 `cfg.menu_window` + 保存。

### 4.2 设置页

在「个性化 → 菜单模糊方式」组**之前**新增一组或并入同组一个 `SetRow::Choice`：

```
菜单渲染方式
  整合（现在这样，画在主窗口内，超出窗口会被裁）
  独立窗口（贴主窗口、可画到窗口外；不抢焦点）
```

与现有 `SetRow::Choice { icon: I::Color, ... }` 同款。

### 4.3 新模块 `menu_layer.rs`

封装两个常驻独立 viewport（根菜单 / 子菜单）：```
pub struct MenuLayer {
    // 每个槽：window title、上次尺寸、owner hwnd、是否 rounded
    slots: [Slot; 2],
}
```

职责：
- 给出 viewport 标题常量：`"ZenFile 弹出菜单"`（根）/ `"ZenFile 子菜单"`（子）。
- 由 `draw_menus` 在 `cfg.menu_window==1` 时调用，内部 `ctx.show_viewport_immediate`。
- **窗口尺寸** = 菜单卡片的实测尺寸（首帧用 `menu_outer_width` + `menu_height_hint` 估计，
  预热两帧吸收误差）。**不能用一个大窗口 + region 裁剪**——Win10 DWM 背板按整个窗口
  矩形合成，region 不限制背板范围，会把整块主窗口 UI 糊掉（11-16 实测）。
- **窗口位置** = 主窗口 client 原点（屏幕坐标）+ 菜单锚点 `place`（含入场滑动）。
- owner = 主窗口 HWND（`tray::set_owner`），创建后一次性设置。
- 不抢焦点：`with_active(false)`；显示走 `tray::show_window(hwnd, true)`（`SW_SHOWNOACTIVATE`）。
- 圆角：`tray::round_viewport` / `region_viewport`，**只在预热隐藏帧调用**。
- **纯系统渲染**：对菜单 HWND 固定调用
  `sysbackdrop::apply(hwnd, Kind::from_material(menu_material), build, dark)`。
  - 系统前提满足（Win10 1809+ / 透明效果开 / 非高对比度 / 非远程 / DWM on）：DWM 背板生效，
    `Frame` 填充透明，菜单底板由 `paint_menu` 铺极淡 veil。
  - 前提不满足：`sysbackdrop::blocker()` 有值，回退 `Frame` 不透明主题色填充（不透明纯色），
    绝不留透明清屏 → 黑块。

### 4.4 `ui.rs::draw_menus` 分叉

```
if d.cfg.menu_window == 1 {
    crate::menu_layer::draw_independent(d, ctx, tree, live);
    return;   // 旧 Area 路径完全不动
}
... 现有实现 ...
```

- 复用 `menu_body` / `menu_item*` / `menu_place` / `menu_slide` / `menu_scroll_body`
  / `blur_key` 等全部渲染逻辑，只换「画在哪个 Context」。
- 独立窗口内坐标 = 主窗口客户区坐标 − `menu_origin`（窗口左上角在主窗口客户区的
  偏移）。`Draw::menu_origin` 与 `Draw::input_override` 字段已在（`ui.rs:974/977`），
  `released()` 已支持（`ui.rs:438,490`），直接复用。

### 4.5 输入回路（不抢焦点的关键）

- **菜单内点击**：`show_viewport_immediate` 闭包内临时设置
  `d.input_override = Some(vctx.clone())`（`Context` 是 `Arc` 语义，clone 便宜），
  `menu_body` 里的 `released()` 因此读菜单 Context 的 `primary_released`。
  - 但 `with_active(false)` 的窗口收不到键盘/焦点，鼠标在窗口上的事件 winit 仍会投递
    （NOACTIVATE 只禁用激活，不否决鼠标）。
- **菜单外点击关闭**：全局鼠标轮询 `tray::left_click_pos()`，落在两块卡片外即关
  （托盘菜单同款，`tray::left_click_outside` 已有）。菜单打开期间 `ctx.request_repaint_after(16ms)`
  以保证轮询被调到。
- **hover 展开子菜单**：`menu_body` 已通过 `d.submenu_request` 上报，独立窗口内同样有效。
- **Escape 关闭**：主窗口 Context 收（主窗口仍激活）；独立窗口内也监听一次。

### 4.6 退场

- 退场 ghost 沿用现有 `draw_menu_exit` 逻辑，但目标 Context 改成独立窗口；保持
  「同一 Area id、透明度只降」的语义。
- 关闭时窗口**不销毁**，只 `with_visible(false)` + 铺一层不透明主题色（避免白闪）。
  下次打开走预热 → 显示。

## 5. 尺寸与位置细节

- 位置换算：`menu_origin = 主窗口 client 左上角（屏幕坐标） / ppp`。
  菜单窗口 `with_position([origin.x + place.x, origin.y + place.y])`。
- 尺寸：`with_inner_size([w, h])`，`with_min/max_inner_size` 同值（固定，避免
  `ViewportBuilder::patch` 重建窗口）。
  - ⚠ 尺寸变化会重建 OS 窗口 = 卡。所以窗口尺寸只能「跟随内容在当前帧改 `inner_size`」，
    egui 对 `inner_size` 变化只发 `ViewportCommand::InnerSize` 不重建（11-16 已实测确认）。
- 首帧尺寸估计来自 `menu_height_hint`（上一帧实测缓存），预热两帧吸收误差。

## 6. 风险与边界（如实）

1. **不抢焦点下的菜单内点击是本方案唯一真实风险**。托盘菜单已证明「NOACTIVATE + 轮询
   兜底」可行，但右键菜单行多、有子菜单、有 hover 展开，比托盘复杂。**先只做主菜单**
   跑通这条链，再接子菜单。
2. **Win10 背景**：纯系统渲染下，DWM blur 对跨窗口内容采样弱，观感接近半透明纯色，
   不如 Win11。系统前提不满足时回退不透明纯色。不比现在差，但别期待「清晰糊住主窗口」。
3. **全局快捷键**：菜单打开期间不做键盘拦截（不抢焦点），主窗口快捷键照常。
4. **多显示器 / DPI**：位置用屏幕物理像素 + ppp 换算；跨显示器不同 DPI 时以主窗口
   所在显示器为准（现有 `monitor_size` 逻辑）。

## 7. 落地顺序

1. 配置项 + 设置页 + `Action`（可先 `menu_window=1` 走占位分支，验证开关落盘）。
2. `menu_layer.rs`：**只做主菜单**的常驻独立窗口 + 不抢焦点 + 点击 + 超出窗口。
   真机用电脑操作技能在贴窗口右缘/下缘处右键，截图确认超出边界、点击执行、点外关闭、
   主窗口不闪失焦。
3. 接通子菜单（同一套配方，第二个槽位）。
4. 退场动画 + 纯系统渲染的背板分支（前提不满足回退不透明主题色）。
5. 全量测试 + dist + 安装器。

## 8. 测试

- 纯逻辑单测：
  - `menu_origin` 坐标换算（客户区点 ↔ 窗口局部点）往返一致。
  - 分叉开关：`menu_window==1` 调用独立路径、`0` 调用 Area 路径（可用可注入的桩断言）。
  - 关闭后不残留（槽位状态复位）。
- 真机（电脑操作技能，非脚本模拟）：
  - 贴右缘右键 → 截图，菜单完整在窗口右缘之外。
  - 点击某项 → 动作执行、菜单关闭。
  - 点菜单外 → 关闭、主窗口不闪失焦。
  - 子菜单 hover 展开、点击执行、Escape 关闭。

## 9. 不做（YAGNI）

- 不做顶部下拉 / 排序 / 列头 / 新建轮盘的独立窗口。
- 不做 Win11 式 Mica 模糊。
- 不做菜单窗口的拖动 / 记忆位置。
- 不做「独立模式下菜单窗口跟随主窗口移动的实时重定位」（打开时定位一次；主窗口在
  菜单打开期间被移动属罕见，暂不处理）。
