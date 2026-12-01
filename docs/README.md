# ZenFile 文档索引

面向 GitHub 发布的项目文档。所有内容以当前工作区源码（`crates/`、`tools/`、`dist/ZenFile/config/defaults.json`）为依据；凡涉及数字，均区分「设计常量」与「实测数据」。

| 文档 | 读者 | 内容 |
| --- | --- | --- |
| [README.md](../README.md) | 所有人 | 项目概览、界面截图、快速开始、文档导航、许可与合规 |
| [README.en.md](../README.en.md) | 国际读者 | 英文概要（功能、构建、边界） |
| [features.md](features.md) | 使用者 / 评审者 | 按功能域逐项说明能力、实现路径、性能设计与对应截图 |
| [architecture.md](architecture.md) | 开发者 | crate 划分、DLL 加载策略、C ABI 边界、状态持久化、数据流 |
| [performance.md](performance.md) | 开发者 / 评审者 | 全部设计常量、并发模型、缓存淘汰、重绘节流、无基准数据的边界 |
| [build.md](build.md) | 发版者 | 构建命令顺序、三个版次（max / plus / mini）、目录红线、脚本职责、外部依赖、自检清单 |
| [takeover.md](takeover.md) | 使用者 / 开发者 | 文件选择接管的两套机制、覆盖范围与技术边界、配置与注册表 |
| [limitations.md](limitations.md) | 所有人 | 占位功能、材质降级、插件运行时现状、外壳层边界、字体与第三方合规 |
| [superpowers/specs/2026-12-01-max-shell-takeover-design.md](superpowers/specs/2026-12-01-max-shell-takeover-design.md) | 开发者 | Max 外壳层（任务栏 / 桌面 / 托盘 / Shell 接管）的设计、分阶段计划与实测记录 |

## 三个版次

同一棵源码树产出三个安装包，能力是严格阶梯 `Mini ⊂ Plus ⊂ Max`，可同时安装、互不干扰：

| | 迷你版 `ZenFile Mini` | 标准版 `ZenFile Plus` | 完整版 `ZenFile Max`（默认） |
| --- | --- | --- | --- |
| 安装器 | `ZenFile-Mini-0.1.1-setup.exe`（8.94 MiB） | `ZenFile-Plus-0.1.1-setup.exe`（9.77 MiB） | `ZenFile-Max-0.1.1-setup.exe`（10.95 MiB） |
| 二进制 | `ZenFile.exe` + shell / core / media | 再加 `zenfile_plugins.dll` + 两个 hook DLL | 同 Plus |
| 插件能力 | 全部没有（连加载尝试都不存在） | 压缩包 / 文档阅读器 / 全盘索引 / Office 预览 / 任务管理器 / AI | 同 Plus |
| 系统集成 | 没有 | 文件夹 / 此电脑 / 库 / 压缩包 / 回收站接管、文件选择接管 | 同 Plus |
| 外壳层 | 没有 | 没有 | 任务栏 / 桌面 / 托盘 / 登录 Shell 接管 |
| 设置分区 | 8 个 | 11 个 | 12 个（多「外壳」） |
| 外观 | 强制无材质、无自绘菜单模糊、无自定义背景 | 5 档材质、图片 / 视频背景 | 同 Plus |
| 默认安装位置 | `%LOCALAPPDATA%\Programs\ZenFile Mini` | `...\ZenFile Plus` | `...\ZenFile` |

版次由 `zf-shell` / `zf-setup` 的两个能力 feature（`plugins` / `shell`）组合推导；窗口标题、单实例槽位、配置目录、热启动交接目录均按版次派生，详见 [build.md](build.md#2-标准发版顺序)。

## 截图

[`docs/screenshots/`](screenshots/) 共 13 张真实界面截图，取自运行中的 `dist/ZenFile/ZenFile.exe`（深色主题、主窗口材质设为「无」以保证文字清晰）。其中 `11-properties-compression.png`、`12-settings-system.png`、`13-this-pc.png` 来自此前的构建，布局与当前版本一致。

## 阅读约定

- 路径一律相对仓库根目录（本文件内链接相对 `docs/`）。
- 「设计常量」= 源码或配置中写死的阈值；「实测数据」= 在特定硬件与负载下测量得到的结果。**本项目目前没有归档的实测性能数据**，见 [performance.md](performance.md#0-先说边界本项目没有基准测试)。
- 涉及能力边界时以可执行代码为准；源码中部分文件头注释（如「no blur」「不调用系统背板」）为历史遗留，与当前实现不符，已在 [architecture.md](architecture.md) 中说明。
