#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // Action 是既有 UI 动作总线；boxing 会扩散修改。
pub enum Action {
    Navigate { leaf: u64, path: PathBuf },
    Back { leaf: u64 },
    Forward { leaf: u64 },
    Up { leaf: u64 },
    Refresh { leaf: u64 },
    NewTab { leaf: u64, path: Option<PathBuf> },
    /// Spawn a separate OS window (a new ZenFile process) at this path.
    NewWindow { path: Option<PathBuf> },
    DuplicateTab { leaf: u64, index: usize },
    CloseTab { leaf: u64, index: usize },
    CloseOtherTabs { leaf: u64, index: usize },
    /// Close every tab to the right of `index`.
    CloseTabsRight { leaf: u64, index: usize },
    /// Detach one tab into its own window and remove it from the source pane.
    DetachTab { leaf: u64, index: usize },
    /// Re-enumerate a specific tab (not necessarily the active one).
    RefreshTab { leaf: u64, index: usize },
    CopyTabPath { leaf: u64, index: usize },
    /// Drag-reorder: move `from` to slot `to` inside one pane.
    ReorderTab { leaf: u64, from: usize, to: usize },
    /// Cycle the active tab by a signed offset (wraps around).
    ActivateRelative { leaf: u64, delta: i32 },
    ActivateTab { leaf: u64, index: usize },
    FocusLeaf { leaf: u64 },
    Split { leaf: u64, axis: Axis },
    CloseLeaf { leaf: u64 },
    OpenEntry { leaf: u64, path: PathBuf, new_tab: bool },
    OpenExternal { path: PathBuf },
    /// Open an MTP/PTP portable device (phone / camera) through the Windows
    /// Shell namespace. These devices have no drive letter or Win32 path.
    OpenPortableDevice { id: String, name: String, leaf: u64 },
    /// 显式要求在系统资源管理器中打开设备（用户主动选择，非默认行为）。
    OpenPortableExternal { id: String },
    SetSort(SortKey),
    ToggleSortDir,
    /// 列头拖动重排：下标指 `ColumnConfig.order` 的槽位。
    ReorderColumn { from: usize, to: usize },
    /// 拖动列头右缘调整列宽（逻辑像素，zoom=1）。
    ResizeColumn { id: ColumnId, width: f32 },
    /// 列头右键勾选；名称列不可隐藏。
    ToggleColumn(ColumnId),
    /// 列头右键「恢复默认列」：顺序与可见性一起回到出厂值。
    ResetColumns,
    /// 列布局生效范围：0 = 当前目录，1 = 全局。
    SetColumnScope(u8),
    SetViewMode(ViewMode),
    SetZoom(f32),
    SetFilter { leaf: u64, text: String },
    SelectAll { leaf: u64 },
    OpenSelected { leaf: u64 },
    FocusAddress,
    FocusSearch,
    CopyPath { leaf: u64 },
    CopySel { leaf: u64 },
    CutSel { leaf: u64 },
    ShowPropertiesSelected { leaf: u64 },
    Paste { leaf: u64 },
    DeleteSel { leaf: u64 },
    NewFolder { leaf: u64 },
    NewFile { leaf: u64 },
    /// 通用新建：key 见 `newitem::NewSpec::key`（folder / txt / ext:.docx …）。
    NewItem { leaf: u64, key: String },
    /// 把某个新建类型设为「新建」按钮主区的默认动作；`None` = 取消默认
    /// （此时主区新建空白文件）。
    SetDefaultNew { key: Option<String> },
    /// 打开回收站虚拟页。
    OpenRecycleBin { leaf: u64 },
    /// 还原 / 永久删除回收站条目；paths 是 `VIRTUAL_RECYCLE/<n>` 伪路径。
    RecycleRestore { leaf: u64, paths: Vec<PathBuf> },
    RecyclePurge { leaf: u64, paths: Vec<PathBuf> },
    /// 打开「清空回收站」确认弹窗。
    RecycleEmpty { leaf: u64 },
    /// 确认弹窗点「清空回收站」后真正提交任务。
    RecycleEmptyConfirm { leaf: u64 },
    /// 回收站条目「永久删除」确认弹窗点确认后真正提交任务。
    RecyclePurgeConfirm { leaf: u64 },
    /// 粘贴冲突弹窗：目标目录已存在 `n` 个同名项。
    /// 替换 = 覆盖已存在项；保留两者 = 目标自动改名 `X - 副本 (i)`；
    /// 跳过 = 跳过冲突项，其余照常提交。
    PasteReplace { leaf: u64 },
    PasteKeepBoth { leaf: u64 },
    PasteSkip { leaf: u64 },
    /// 关闭通用确认弹窗（取消 / Esc / 点遮罩）。
    CloseConfirm,
    RecycleRefresh { leaf: u64 },
    RenameStart { leaf: u64, path: Option<PathBuf> },
    Rename { leaf: u64, new_name: String },
    ShowMenu { menu: MenuId, pos: (f32, f32) },
    CloseMenu,
    ToggleTheme,
    ToggleNav,
    TogglePreview,
    TogglePcExpand,
    /// 导航窗格「收藏」分区的展开 / 收拢。
    ToggleFavExpand,
    /// 收藏项置顶：把这一项移到收藏区最前。
    PinFavorite(PathBuf),
    /// 收藏项在区内上移 / 下移一位（delta 为 -1 / +1）。
    MoveFavorite { path: PathBuf, delta: i32 },
    /// 对**显式路径**（不是当前选区）执行拷贝 / 剪切 / 删除，供收藏栏、
    /// 导航栏这类「右侧是自己的条目、活动窗格选区无关」的入口使用。
    CopyPaths(Vec<PathBuf>),
    CutPaths(Vec<PathBuf>),
    DeletePaths(Vec<PathBuf>),
    ToggleHidden,
    /// 显示受保护的隐藏文件（带 SYSTEM 属性的条目）。
    ToggleProtected,
    SetAccentWidths { nav: Option<f32>, preview: Option<f32> },
    /// Replace the whole layout from the drag editor (applied every drag frame).
    SetLayout(LayoutConfig),
    ResetLayout,
    /// 布局拖拽吸附总开关（true = 磁吸到最近，false = 精确落点）。
    ToggleLayoutSnap,
    /// Advanced-search refinements; applied to the active tab's DirView.
    SetSearchOptions(SearchOptions),
    ToggleSearchPanel,
    /// 执行一个可重映射命令（状态栏键位菜单点击用）。携带 `Cmd` 的稳定
    /// 下标，菜单与快捷键走同一张 `cmd_action` 表，不会各自漂移。
    RunCmd { cmd: usize },
    /// 设置「接管文件夹打开」的实现路径（0 关闭 / 1 默认动词 / 2 open 动词
    /// / 3 代理监视）。模式 2 由 UI 先弹风险确认，确认后才 emit 这个动作。
    SetFolderOpenMode(u8),
    /// 下拉里选「open 动词」：先弹风险确认卡片，不直接落注册表。
    ShowFolderVerbConfirm,
    /// Startup / background-residency preferences (persisted in state.json).
    ToggleAutostart,
    ToggleSilentStart,
    /// Close-button intent: always hide the window and stay resident.
    RequestClose,
    /// Startup session behaviour: 0=new tab, 1=last location, 2=ask.
    SetStartupMode(u8),
    RestoreSession,
    DismissRestore,
    /// Tray / self-drawn tray menu commands.
    ShowWindow,
    HideWindow,
    ForceQuit,
    OpenSettings,
    SetSettingsSection(usize),
    /// Open the account dialog for a registry provider id (or debug mock).
    OpenCloudLogin { provider: String },
    /// Submit the current cloud dialog; secrets move to a background worker.
    CloudLoginSubmit,
    /// Close the cloud dialog and discard its transient fields.
    CloseCloudLogin,
    /// Open only the provider's static, approved browser login URL.
    OpenCloudBrowser { provider: String },
    /// Request a second confirmation before clearing a cloud account.
    CloudLogout { provider: String },
    /// Confirm the pending cloud logout request and enter the deletion flow.
    CloudLogoutConfirm { provider: String },
    /// Dismiss the pending cloud logout request without changing the account.
    CloudLogoutCancel,
    /// 「新建」菜单底部那一行：打开菜单编辑器（改名 / 重排 / 增删）。
    EditNewMenu,
    /// 关闭菜单编辑器，并把编辑结果写回状态文件。
    CloseNewMenuEditor,
    /// 浏览态直接把「新建」菜单的格子拖着调了顺序：`from`/`to` 都是条目
    /// 下标，UI 只负责预览，提交交给 reducer。
    MoveNewMenuEntry { from: usize, to: usize },
    /// Settings > 背景与材质: menu / window material (Material::as_u8),
    /// custom background path (None = clear) and the dark veil strength.
    SetMenuMaterial(u8),
    SetWindowMaterial(u8),
    SetBackground { path: Option<PathBuf> },
    PickBackground,
    SetBackgroundDim(f32),
    MarqueeSelect { leaf: u64, paths: Vec<PathBuf>, add: bool },
    MoveTo { paths: Vec<PathBuf>, dest: PathBuf },
    CopyTo { paths: Vec<PathBuf>, dest: PathBuf },
    /// Settings > Shortcuts: start / cancel recording a chord for a command.
    CaptureShortcut(Option<usize>),
    /// Empty chord clears the binding.
    AssignShortcut { index: usize, chord: String },
    ResetShortcuts,
    /// Self-drawn Properties / file-operation windows.
    ShowProperties { path: PathBuf },
    CloseProperties,
    /// Route a subsequent Properties action to the window for `path`. Lets
    /// several Properties windows stay open at once without every button
    /// press hitting the same (wrong) dialog.
    FocusProperty { path: PathBuf },
    /// Active tab of the Properties window: 0 常规, 1 共享, 2 安全.
    SetPropertiesTab(u8),
    /// Re-read the background directory / share / ACL snapshot.
    RefreshProperties,
    /// Toggle a switch in the Properties window. Kept as a draft so 取消 discards it.
    SetPropertyDraft { readonly: bool, hidden: bool },
    SetFileAttributes { path: PathBuf, readonly: bool, hidden: bool },
    /// Commit every changed property draft, closing only when every write succeeds.
    CommitProperties {
        path: PathBuf, readonly: bool, hidden: bool,
        write_attributes: bool, icon: Option<(String, i32)>, close: bool,
    },
    /// 个性化: write desktop.ini for a folder and reset it again.
    ApplyFolderIcon { path: PathBuf, file: String, index: i32 },
    ResetFolderIcon { path: PathBuf },
    /// Clear every icon/thumbnail cache and re-read the item (更新缓存).
    RefreshIconCache { path: PathBuf },
    /// Dismiss the rename-failure feedback dialog.
    DismissRenameError,
    /// Context menu: release file locks held by other processes.
    UnlockFile { path: PathBuf },
    /// Properties > 磁盘占用: re-scan the Restart Manager holder list.
    RefreshFileHolders,
    /// Properties > 文件校验: compute MD5 + SHA-1 + SHA-256 in a background
    /// thread, or cancel a job that is still running.
    ComputeFileHashes,
    CancelFileHashes,
    /// Open the modal 文件安全检验 popup for one properties target.
    OpenHashVerify { path: PathBuf },
    CloseHashVerify,
    /// Pick a checksum manifest (or paste a digest) and compare it against
    /// the freshly computed values, then show the verdict in the popup.
    PickVerifyFile,
    HashVerifyManual { value: String },
    HashVerifyPaste,
    /// Self-drawn file browser for 文件安全检验 (replaces the OS Open dialog).
    CloseFilePicker,
    FilePickerNavigate { path: PathBuf },
    FilePickerUp,
    FilePickerSelect { path: PathBuf },
    FilePickerConfirm { path: PathBuf },
    FilePickerToggleFilter,
    FilePickerRefresh,
    /// Properties > 磁盘占用: terminate ONE occupying process.
    TerminateHolder { pid: u32 },
    /// Task Manager page: end one process after in-page confirmation.
    EndProcess { pid: u32 },
    /// Task Manager page: take a fresh process snapshot.
    RefreshProcesses,
    /// Task Manager page: refresh process + hardware + services + startup snapshots.
    RefreshTaskManager,
    /// Task Manager > 服务: start or stop one service.
    ControlService { name: String, start: bool },
    /// Task Manager > 服务: restart one service.
    RestartService { name: String },
    /// Task Manager > 服务: change startup type.
    SetServiceStartType { name: String, start_type: String },
    /// Task Manager > 启动应用: enable or disable one start-up task.
    SetStartup { key: String, scope: String, enabled: bool },
    /// Task Manager > 进程: change scheduling priority.
    SetProcessPriority { pid: u32, priority: String },
    /// Task Manager > 进程: toggle EcoQoS / efficiency mode.
    SetProcessEfficiency { pid: u32, enabled: bool },
    /// Task Manager > 进程: suspend or resume all threads.
    SetProcessSuspended { pid: u32, suspended: bool },
    /// Task Manager > 连接: close one IPv4 TCP connection.
    CloseConnection {
        protocol: String,
        local_addr: String,
        local_port: u16,
        remote_addr: String,
        remote_port: u16,
        state: String,
        pid: u32,
    },
    /// Properties > 磁盘占用 > 压缩: sub-panel and WOF compression controls.
    OpenCompactPanel,
    CloseCompactPanel,
    SetCompactOption {
        fmt: Option<u8>,
        auto: Option<bool>,
        efficient: Option<bool>,
        skip_on: Option<bool>,
        skip: Option<String>,
    },
    CompactRescan,
    CompactStart,
    CompactDecompress,
    CompactStop,
    /// 文件中转站 (nav-pane staging area): add / remove / clear / pin /
    /// toggle the right-hand flyout / open.
    StageAdd { paths: Vec<PathBuf> },
    StageRemove { path: PathBuf },
    StagePin { path: PathBuf },
    StageClear,
    ToggleStagePanel,
    OpenStaged { path: PathBuf },
    /// Failure dialog: release locks, then retry the pending rename.
    UnlockAndRetryRename,
    /// 安全: edit the object's DACL for one trustee.
    SetAccessRight { path: PathBuf, principal: String, right: String, allow: bool },
    RemoveAccessPrincipal { path: PathBuf, principal: String },
    /// 磁盘属性: format the selected drive to a chosen filesystem (NTFS /
    /// FAT32 / exFAT / ReFS). `unit` is the allocation-unit size in bytes
    /// (empty = device default), `quick` toggles /Q, `label` overrides /V.
    /// Carries a confirm flag so the UI can require a second click before
    /// anything touches the disk.
    FormatDrive { path: PathBuf, fs: String, unit: String,
                  quick: bool, label: String, confirm: bool },
    /// 打开独立「格式化」向导窗口。
    OpenFormat { path: PathBuf },
    /// 关闭「格式化」向导窗口。
    CloseFormat,
    /// 修改向导中的一个选项：key = fs / unit / quick / label / confirm。
    SetFormatOption { key: String, value: String },
    /// 磁盘属性: launch Windows 磁盘清理 for the selected drive.
    OpenDiskCleanup { path: PathBuf },
    /// 为磁盘或文件夹打开独立的「空间占用分析」窗口（TreeMap 可视化）。
    OpenSpaceAnalysis { path: PathBuf },
    /// 关闭指定目标的空间分析窗口。
    CloseSpaceAnalysis { path: PathBuf },
    /// 重新扫描（改盘内容后手动刷新）。
    SpaceRescan { path: PathBuf },
    /// 下钻到某个子目录（Treemap 双击 / 排行点击）。
    SpaceFocus { path: PathBuf, focus: PathBuf },
    /// 返回上一级目录（鼠标侧键、Alt+←、工具条）。
    SpaceBack { path: PathBuf },
    /// 沿下钻历史前进。
    SpaceForward { path: PathBuf },
    /// 回到分析目标的根层级。
    SpaceHome { path: PathBuf },
    /// 在资源管理器中定位该节点。
    SpaceReveal { path: PathBuf },
    /// 共享: create/remove an SMB share for this folder.
    CreateShare { path: PathBuf, name: String, remark: String, all_access: bool, max_uses: u32 },
    DeleteShare { path: PathBuf, name: String },
    ToggleOperations,
    CancelOperation { id: u64 },
    PauseOperation { id: u64, paused: bool },
    /// 插件系统：设置 > 插件 中修改某个插件的配置项。
    SetPluginSetting { plugin: String, key: String, value: String },
    /// 打开压缩包内容（宿主把压缩包当作可浏览的虚拟目录）。
    OpenArchive { path: PathBuf },
    /// 解压压缩包到目标目录。
    ExtractArchive { src: PathBuf, dst: PathBuf },
    /// 把若干路径打包为 dst。
    CompressArchive { paths: Vec<PathBuf>, dst: PathBuf, format: String },
    /// 打开设置并直接跳到「插件」页。
    OpenExtensions,
    /// 插件页的「已安装 / 插件市场」子页切换，由地址栏面包屑共用。
    SetPluginSubPage(usize),
    /// 打开 / 关闭某个插件的独立整页设置视图（None 返回列表）。
    SetPluginDetail(Option<String>),
    /// 压缩包虚拟页：逐层浏览 / 展开全部（递归平铺）相互切换。
    ToggleArchiveFlat,
    /// 复制任意文本到剪贴板（设置页的「复制版本号」等）。
    CopyText(String),
    /// 切换「显示系统文件」（控制地址栏目录下拉）。
    ToggleSystem,
    ToggleVisualHidden,
    ToggleVisualSystem,
    ToggleVisualNtfs,
    /// 清空图标 / 缩略图 / 预览缓存。
    ClearCaches,
    /// 切换搜索框的「全盘索引」模式（true=走内存索引，false=当前目录过滤）。
    SetIndexMode(bool),
    /// 立即在后台重建全盘文件名索引。
    RebuildIndex,
    /// 清空内存索引与磁盘快照。
    ClearIndex,
    /// 立即卸载空闲插件描述符。
    UnloadIdlePlugins,
    /// 登录外壳接管开关（`true` = 写入 HKCU Winlogon\Shell，`false` = 还原）。
    ///
    /// 只写当前用户注册表，且必须先备份原值；还原是幂等的。动作本身由
    /// `zf-shell::shellmode::registry` 执行，reducer 只负责调起与提示。
    ShellTakeover(bool),
    /// 启动 / 停止外壳宿主（仅 max；停止时恢复系统任务栏）。
    ShellHost(bool),
    /// 设置自绘任务栏的显示密度（仅 max）。
    SetTaskbarDensity(bool),
    /// 调整后台文件操作的最大并发路数。
    SetMaxConcurrency(usize),
    /// 用遮罩层预览某个条目（不真的打开它）。
    OpenPreview(PathBuf),
    /// 关掉预览遮罩。
    ClosePreview,
    /// 绑定预览触发键（`previewkey` 编码；0 = 未设置）。
    SetPreviewKey(u8),
    /// 进入「按下要用的键」捕获状态。
    CapturePreviewKey(bool),
    ToggleHoverPreview,
    SetHoverDelay(u16),
    /// 文件列表第二次单击进入重命名前的判定时长（毫秒）。
    SetRenameClickDelay(u16),
    /// 快速回收站：删除时优先直接写 `$I`/`$R`，跳过逐文件扫描。
    ToggleFastRecycle,
    /// 打开「设置 → 插件 → 已删除文件恢复」详情面板。
    OpenRecovery,
    /// 只读扫描某个本地 NTFS 卷的空闲 MFT 记录（插件后台执行）。
    RecoveryScan { drive: char },
    /// 把一条已删除文件记录恢复到指定目录（插件后台执行）。
    RecoveryRestore { id: String, dest: String },
    /// 菜单背板材质：0 = 系统 DWM 背板，1 = 自研模糊。
    SetMenuBackdrop(u8),
    /// 菜单渲染方式：0 = 整合（主窗口内 Area，默认）；1 = 独立窗口（可画出主窗口）。
    SetMenuWindow(u8),
    /// 设置 > 外观：新建菜单最大高度占屏幕高度的百分比。
    SetMenuMaxHeight(u8),
    ToggleRestoreUpScroll,
    ToggleRestoreUpSelection,
    /// 某套右键菜单的某一项：切换显隐。参数 = (菜单名, 项 key)。
    ToggleMenuItem(String, String),
    /// 某套右键菜单的某一项上移(-1)/下移(+1)。(菜单名, 项 key, delta)。
    MoveMenuItem(String, String, i32),
    /// 某套右键菜单的某一项拖到指定位置。(菜单名, 项 key, 目标下标)。
    MoveMenuItemTo(String, String, usize),
    /// 某套右键菜单恢复默认。(菜单名)。
    ResetMenuItem(String),
    /// 系统文件对话框下方的伴随工具条。
    ToggleDialogBar,
    ToggleDialogBarConfirm,
    /// 系统文件框接管方式：0 不接管 / 1 部分接管 / 2 完全接管。
    SetDialogMode(u8),
    /// 「完全接管 → 注入应用」：加目录、删目录、立即注入。
    AddInjectDir,
    RemoveInjectDir(usize),
    InjectNow,
    /// 设置默认的复制/移动策略，影响之后提交的所有文件操作。
    SetCopyPolicy(CopyPolicy),
    /// 自定义多线程策略的线程数（会被安全上限自动钳制）。
    SetCopyThreads(usize),
    /// 操作窗口临时切换单个任务的策略。
    SetOperationPolicy { id: u64, policy: CopyPolicy },
    /// 在系统文件管理器中打开某个目录。
    RevealFolder(PathBuf),
    /// 收藏 / 取消收藏一个文件或文件夹：导航窗格「收藏」、右键菜单、
    /// 行内星标按钮共用同一个入口。
    ToggleFavorite(PathBuf),
    /// 跳到快捷方式（.lnk / .url）指向的目录：目录就直接进，文件进它的
    /// 所在文件夹。解析失败时什么都不做（菜单/按钮本身会隐藏）。
    JumpToShortcut(PathBuf),
    /// 用 Windows 资源管理器打开：目录直接进入，文件在所在目录中被选中。
    /// 与 `RevealFolder` 的区别是绕开文件关联——`open::that` 对文件会交给
    /// 默认程序，而这里保证落到 explorer.exe。
    OpenInExplorer { path: PathBuf },
    /// 主窗口内的「打开方式」对话框。
    OpenWith { path: PathBuf },
    /// 对当前选中项打开「打开方式」（快捷键入口）。
    OpenWithCurrent { leaf: u64 },
    OpenWithClose,
    OpenWithPick(usize),
    OpenWithToggleAlways,
    OpenWithConfirm,
    OpenWithBrowse,
    /// 打开方式：执行 Shell 右键菜单里应用注册的一个动词。
    /// id 是本模块快照里的原始命令 id，由 shellmenu 换算偏移。
    InvokeShellVerb { ctx: usize, id: u16 },
    /// 系统集成：切换接管位（0..4 资源管理器项，5..9 扩展名分组）。
    ToggleShellBit(u8),
    /// 文件选择接管子开关：写入 pick_agent.json，常驻 agent 热更新。
    TogglePickHotkey,
    TogglePickAutoEnter,
    TogglePickHook,
    /// 图标接管范围：0 关 / 1 仅接管类型 / 2 所有已注册类型。
    SetShellIcons(u8),
    /// 把设置写入 HKCU 并刷新 Explorer。
    ApplyShellIntegration,
    /// 恢复所有原值、删除 ZenFile 创建的键。
    RestoreShellIntegration,
    /// 设置 ·「曲线」页：切换文件操作窗里某条指标曲线的显示。
    /// `series` 是 `opchart::Series` 的下标；越界（历史 / 手工数据）直接忽略，
    /// 不让一个坏数字把整页设置带崩。
    ToggleOpChartSeries { series: u8 },
    /// 设置 ·「曲线」页：把某条曲线的颜色循环到调色板的下一个槽位。
    CycleOpChartColor { series: u8 },
    /// 设置 ·「曲线」页：曲线选择与配色一起恢复默认组合。
    ResetOpChart,
    HideOperationWindow { id: u64 },
    /// 内置文档阅读器：在 ZenFile 内打开、切编码、切源码/渲染、调字号。
    OpenInReader { path: PathBuf },
    /// 在分屏里打开：文件夹开成新窗格；软件内可打开的文件开成阅读器窗格。
    OpenInSplit { leaf: u64, path: PathBuf },
    /// 按统一打开策略打开一个路径（导航栏 / 收藏等没有「窗格」语义的入口）。
    /// 目录走导航，文件走「始终使用此应用 → 阅读器 → 系统关联」。
    OpenViaPolicy { path: PathBuf },
    /// 右键拖到窗格的某条边后松手：在该方向拆出新窗格并打开目标。
    /// `side`: 0 左 / 1 右 / 2 上 / 3 下。
    OpenInSplitSide { leaf: u64, path: PathBuf, side: u8 },
    /// 交换当前分栏的左右（上下）两半。
    SwapPanes { leaf: u64 },
    SetReaderEncoding(String),
    ToggleReaderView,
    SetReaderFont(f32),
    /// 进入 / 退出编辑态；退出前强制落盘。
    SetReaderEdit(bool),
    /// 立即把编辑缓冲写回原文件。
    ReaderSaveNow,
    /// 在读光标处插入文本（右键菜单、补全、图片插入共用）。
    ReaderInsert(String),
    /// 用前后两段文本包裹当前选区；无选区时插入一对并把光标放中间。
    ReaderWrap { before: String, after: String },
    /// 阅读器视图直接切换：0 排版 / 1 源码 / 2 编辑。
    SetReaderView(u8),
    /// 编辑器全选。
    ReaderSelectAll,
    /// 编辑器剪贴板：0 复制 / 1 剪切 / 2 粘贴。
    ReaderClipboard(u8),
    /// 打开 / 关闭「插入本地图片」选择器。
    SetReaderImagePicker(bool),
    /// Office 风格功能区当前标签页（0 开始 / 1 插入 / 2 视图 / 3 文件）。
    SetReaderTab(u8),
    /// 「自动保存」勾选状态，持久化到插件设置。
    SetReaderAutoSave(bool),
    /// 导出为 pdf / html / md / txt。
    ReaderExport(String),
    /// 排版视图点击某块，直接在该块位置进入编辑态。
    StartReaderInline { block: usize, ln: usize, text: String },
    /// 原位编辑期间的草稿变化：实时写回原文件，但不重排块结构。
    ReaderInlineChange(String),
    /// 应用 / 取消原地编辑。
    ApplyReaderInline(String),
    CancelReaderInline,
    /// 插件启用 / 卸载 / 恢复（内置插件也可卸载，随时可恢复）。
    TogglePluginEnabled(String),
    /// 切换 AI 助手面板。由命令栏按钮插件贡献。
    ToggleAiPanel,
    /// AI 输入框的「添加附件」：弹系统多选对话框。
    PickAiAttachments,
    /// 用系统浏览器打开一个链接（AI 提供商的「获取密钥」）。
    OpenUrl(String),
    /// AI 提议的一次文件操作。只走 ZenFile 自己的操作队列（新建目录 /
    /// 重命名 / 移入回收站 / 导航），绝不调用命令行或外部进程。
    RunAiOp(AiFileOp),
    UninstallPlugin(String),
    RestorePlugin(String),
    Quit,
}

