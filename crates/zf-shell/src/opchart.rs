//! 文件操作窗「全程曲线」的共享模型。
//!
//! 画线的地方（`ui/dialogs.rs`）和调设置的地方（设置页）必须对「有哪几条曲线、
//! 各自什么颜色、数值怎么取」持同一份定义：任何一边自己存一份，用户在设置页
//! 调完颜色回到对话框就会看到另一张图。所以这里只放纯数据与纯函数，不碰
//! egui 的 `Context`、不读时钟、不做 IO，既可以直接单元测试，也不用为测试
//! 开特例。
//!
//! 曲线模型：按帧记录 `(实际运行秒数, 各序列读数)`，低通去噪后用 C² 连续
//! 自然三次样条逐像素取值。横轴是时间窗：起步 8 秒，之后随任务运行时间增长，
//! 旧曲线连续压缩、新内容从右端继续画。不使用完成百分比分箱。

use egui::Color32;

pub const SERIES_COUNT: usize = 6;

/// 时间域曲线的最长点数。按刷新率采样，超过后整体抽稀一半，内存恒定。
pub const MAX_POINTS: usize = 2048;
/// 时间窗的最短宽度：任务刚起步时曲线只占绘图区左侧一小块。
/// 之后窗口随实际操作时间增长，旧曲线被连续压缩，新内容从右端继续画。
pub const MIN_DOMAIN: f32 = 8.0;

/// 速度 EMA 的时间常数（秒）：每帧按 dt 插值，不按固定窗口跳变。
const EMA_TAU: f32 = 0.05;

/// 连续进度模型：把「阶梯计数器」变成时间上处处可导的函数。
///
/// `done` 是原子计数器，每完成一项才 +1，一帧之内可能一步没动、也可能跳
/// 几十项。直接把 `done/total` 当进度画，得到的必然是折线加直角；把
/// `Δdone/Δt` 当速率，得到的是一串方块波。
///
/// 这里把两件事**分开**处理，因为它们回答的不是同一个问题：
///
/// - **位置**（进度条 / 百分比 / 曲线纵轴）用临界阻尼二阶跟随逼近真值。
///   二阶系统 C¹ 连续，每帧都会动，画出来是 sin/cos 那样的圆弧，不会出现
///   台阶，也不会在 100% 处过冲。
/// - **速率**（「即时速度」）必须来自真实计数器在真实时间窗内的差分。
///   曾经直接拿跟随速度当速率，结果是「1230/4000 却显示 204 项/s」：
///   跟随速度度量的是「追赶剩余误差有多快」，不是「每秒真的完成了几项」。
///   位置落后 50 项时，弹簧会以 200 项/s 去追，而真实吞吐只有 4 项/s。
#[derive(Clone, Copy, Debug)]
pub struct ProgressView {
    /// 连续累积量，与 `done` 同量纲（字节或条目）。
    shown: f32,
    /// 位置跟随的瞬时速度（内部状态，**不是**对外速率）。
    vel: f32,
    /// 实测速率（单位/秒），来自时间窗内的真实计数器差分。
    rate: f32,
    wall: f64,
    started: bool,
    /// 已经见过的真值上界，用来判断「真值倒退」（切换任务 / 分母变化）。
    last_true: f32,
    /// 测速窗口的起点：(时间, 真值)。
    mark: (f64, f32),
}

/// 跟随刚度（1/秒）。越大越跟手、越小越平滑。8.0 对应约 0.25s 收敛，
/// 正好让 60fps 下每帧位移约为剩余误差的 5%，肉眼看到的是匀速滑行。
const FOLLOW_OMEGA: f32 = 8.0;
/// 单帧最大步长：卡顿或窗口被挂起后恢复时，不能一帧冲过半个进度条。
const MAX_DT: f32 = 0.05;
/// 测速窗口（秒）。太短会被单帧整数跳变放大成尖刺，太长会让「速度归零」
/// 明显滞后于真实停顿。0.35s 在 60fps 下约 21 帧，足够摊平跳变。
const RATE_WINDOW: f64 = 0.35;
/// 实测速率的平滑时间常数（秒）。
const RATE_TAU: f32 = 0.3;

impl Default for ProgressView {
    fn default() -> Self {
        Self {
            shown: 0.0, vel: 0.0, rate: 0.0, wall: 0.0, started: false,
            last_true: 0.0, mark: (0.0, 0.0),
        }
    }
}

impl ProgressView {
    /// 推进一帧并返回 (连续累积量, 实测速率)。
    ///
    /// `sampling=false`（暂停 / 取消 / 完成）时速率立刻归零、位置对齐真值：
    /// 曲线冻结在真实终点，不会自己继续往上爬。
    pub fn advance(&mut self, now: f64, done: u64, sampling: bool) -> (f32, f32) {
        let true_v = done as f32;
        if !self.started {
            self.started = true;
            self.wall = now;
            // 首帧直接落到真值：任务刚提交时不该看到一条从 0 爬起来的假曲线。
            self.shown = true_v;
            self.last_true = true_v;
            self.mark = (now, true_v);
            return (self.shown, 0.0);
        }
        let dt = (now - self.wall) as f32;
        // 冻结优先于 dt 判断：暂停 / 取消 / 完成时即使同一时间戳被重复调用，
        // 也必须立刻对齐真值并归零速率，不能因为 dt==0 就跳过。
        if !sampling {
            self.wall = now;
            self.shown = true_v;
            self.vel = 0.0;
            self.rate = 0.0;
            self.last_true = true_v;
            self.mark = (now, true_v);
            return (self.shown, self.rate);
        }
        if !(dt > 0.0) { return (self.shown, self.rate); }
        self.wall = now;

        // 真值倒退只可能来自任务替换或分母重算，此时直接对齐，别把位置往回拽。
        if true_v < self.last_true - 0.5 {
            self.shown = true_v;
            self.vel = 0.0;
            self.rate = 0.0;
            self.last_true = true_v;
            self.mark = (now, true_v);
            return (self.shown, self.rate);
        }
        self.last_true = true_v;

        // --- 位置：临界阻尼跟随 -------------------------------------------
        let dt = dt.min(MAX_DT);
        let err = true_v - self.shown;
        let accel = FOLLOW_OMEGA * FOLLOW_OMEGA * err - 2.0 * FOLLOW_OMEGA * self.vel;
        self.vel += accel * dt;
        self.shown += self.vel * dt;
        // 位置只允许逼近真值，不允许越过它：否则 100% 会先冲过去再退回来。
        if (true_v - self.shown).abs() < 1e-3 { self.shown = true_v; self.vel = 0.0; }
        if self.vel < 0.0 && err >= 0.0 { self.vel = 0.0; }
        if !self.shown.is_finite() { self.shown = true_v; self.vel = 0.0; }

        // --- 速率：真实计数器在真实时间窗内的差分 -------------------------
        let span = now - self.mark.0;
        if span >= RATE_WINDOW {
            let measured = ((true_v - self.mark.1) as f64 / span) as f32;
            let alpha = (span as f32 / RATE_TAU).clamp(0.0, 1.0);
            self.rate += (measured.max(0.0) - self.rate) * alpha;
            self.mark = (now, true_v);
        }
        if !self.rate.is_finite() { self.rate = 0.0; }
        (self.shown, self.rate)
    }

    /// 连续进度比例；分母未知（统计中）时按 0 处理，由调用方决定文案。
    pub fn fraction(&self, total: f32) -> f32 {
        if total <= 0.0 { return 0.0; }
        (self.shown / total).clamp(0.0, 1.0)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Series {
    Speed = 0,
    Ops = 1,
    DiskRead = 2,
    DiskWrite = 3,
    Cpu = 4,
    DiskIo = 5,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Unit {
    Bytes,
    Count,
    Percent,
}

impl Series {
    /// 顺序即「启用位」与「调色板数组」的顺序，不要再按别的规则重排。
    pub const ALL: [Series; SERIES_COUNT] = [
        Series::Speed,
        Series::Ops,
        Series::DiskRead,
        Series::DiskWrite,
        Series::Cpu,
        Series::DiskIo,
    ];

    /// 状态文件里的位是用户手改 / 旧版本留下的，越界必须返回 None 而不是 panic。
    pub fn from_index(i: usize) -> Option<Series> {
        match i {
            0 => Some(Series::Speed),
            1 => Some(Series::Ops),
            2 => Some(Series::DiskRead),
            3 => Some(Series::DiskWrite),
            4 => Some(Series::Cpu),
            5 => Some(Series::DiskIo),
            _ => None,
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn bit(self) -> u8 {
        1u8 << self.index()
    }

    pub fn label(self) -> &'static str {
        match self {
            Series::Speed => "速度",
            Series::Ops => "操作数",
            Series::DiskRead => "硬盘读取",
            Series::DiskWrite => "硬盘写入",
            Series::Cpu => "CPU",
            Series::DiskIo => "硬盘 I/O",
        }
    }

    pub fn unit(self) -> Unit {
        match self {
            Series::Speed | Series::DiskRead | Series::DiskWrite | Series::DiskIo => Unit::Bytes,
            Series::Ops => Unit::Count,
            Series::Cpu => Unit::Percent,
        }
    }

    /// 设置页每行一句话：说清「这个指标到底在量什么」，用户才知道要不要开。
    pub fn hint(self) -> &'static str {
        match self {
            Series::Speed => "每秒实际复制的字节数，平滑后显示，代表「现在有多快」。",
            Series::Ops => "每秒完成的项目数；小文件很多时它比速度更能说明进度。",
            Series::DiskRead => "每秒从磁盘读出的字节数，读取来源的瓶颈看这条。",
            Series::DiskWrite => "每秒写入磁盘的字节数，写入目标的瓶颈看这条。",
            // 采样源是 GetSystemTimes 的整机 busy 占比（`procman::snapshot().total_cpu`），
            // 不是本进程的占用：写成「本进程」会让用户把别的程序抢 CPU 的责任算到 ZenFile 头上。
            Series::Cpu => "整机 CPU 占用百分比；曲线贴着顶部时限制来自计算而不是磁盘。",
            Series::DiskIo => "读取加写入的总量；这条打到顶说明磁盘本身已经被跑满。",
        }
    }
}

/// 曲线取值的文本标注。三条序列的量纲完全不同，混在一个图例里时必须带单位，
/// 否则「速度 900」和「操作数 900」看起来是同一个数。
pub fn fmt_value(unit: Unit, v: f32) -> String {
    // 采样值可能因为分母为 0 或时钟回拨变成 NaN / inf，图例绝不能显示 "NaN"。
    let v = if v.is_finite() { v.max(0.0) } else { 0.0 };
    match unit {
        Unit::Bytes => fmt_bytes_rate(v),
        Unit::Count => fmt_count_rate(v),
        Unit::Percent => format!("{:.0}%", v.min(100.0)),
    }
}

/// 与 `zf_core::model::format_size` 用同一套阈值与位数，保证图例和对话框顶部的
/// 速率读数是同一个数（不会一个写 0.9 MB 一个写 900 KB）。
fn fmt_bytes_rate(v: f32) -> String {
    const KB: f32 = 1024.0;
    if v < KB {
        return format!("{v:.0} B/s");
    }
    if v < KB * KB {
        return format!("{:.1} KB/s", v / KB);
    }
    if v < KB * KB * KB {
        return format!("{:.1} MB/s", v / (KB * KB));
    }
    if v < KB * KB * KB * KB {
        return format!("{:.2} GB/s", v / (KB * KB * KB));
    }
    format!("{:.2} TB/s", v / (KB * KB * KB * KB))
}

fn fmt_count_rate(v: f32) -> String {
    // 操作数是「每秒项目数」：小文件居多时会到几千几万，用中文量级词比堆一串
    // 数字好读，也与进度文案里的「X 项」共用同一套量词。
    if v >= 10_000.0 {
        format!("{:.1} 万项/s", v / 10_000.0)
    } else if v >= 1_000.0 {
        format!("{:.1} 千项/s", v / 1_000.0)
    } else {
        format!("{v:.0} 项/s")
    }
}

/// 8 个互相可辨识的颜色。取值集中在中亮度：纯饱和色在深色主题下刺眼、在浅色
/// 主题下又会发灰，这一组在两种主题里都能看清，也都能和背景拉开对比。
pub const PALETTE: [Color32; 8] = [
    Color32::from_rgb(52, 148, 232),  // 天蓝
    Color32::from_rgb(30, 178, 168),  // 青碧
    Color32::from_rgb(230, 148, 40),  // 橙黄
    Color32::from_rgb(148, 110, 222), // 紫罗兰
    Color32::from_rgb(222, 82, 120),  // 玫红
    Color32::from_rgb(146, 184, 52),  // 黄绿
    Color32::from_rgb(72, 104, 208),  // 靛蓝
    Color32::from_rgb(196, 96, 64),   // 赭红
];

pub const PALETTE_NAMES: [&'static str; 8] = [
    "天蓝", "青碧", "橙黄", "紫罗兰", "玫红", "黄绿", "靛蓝", "赭红",
];

/// 曲线的启用位与配色槽位。`active` 是位掩码（`Series::bit` 的组合），
/// `colors` 是「这条序列用调色板的第几格」。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OpChartCfg {
    pub active: u8,
    pub colors: [u8; SERIES_COUNT],
}

impl Default for OpChartCfg {
    fn default() -> Self {
        Self {
            // 默认三条：速度 + 硬盘读取 + 硬盘写入。这三条正好回答「复制到哪里慢」，
            // CPU / 操作数 / 总量属于进一步排查时才需要。
            active: Series::Speed.bit() | Series::DiskRead.bit() | Series::DiskWrite.bit(),
            colors: [0, 1, 2, 3, 4, 5],
        }
    }
}

impl OpChartCfg {
    pub fn on(self, s: Series) -> bool {
        self.active & s.bit() != 0
    }

    pub fn set_on(&mut self, s: Series, on: bool) {
        if on {
            self.active |= s.bit();
            return;
        }
        // 至少保留一条曲线：全关之后图上只剩坐标轴，用户会以为曲线坏了，
        // 而且没有任何入口能重新打开它（图例本身不画了）。
        let cleared = self.active & !s.bit();
        if cleared != 0 {
            self.active = cleared;
        }
    }

    pub fn toggle(&mut self, s: Series) {
        let on = self.on(s);
        self.set_on(s, !on);
    }

    /// 槽位来自状态文件，越界时回落到「序列自身下标」，永远指向一个真实颜色。
    pub fn slot(self, s: Series) -> u8 {
        let slot = self.colors[s.index()];
        if (slot as usize) < PALETTE.len() {
            slot
        } else {
            s.index() as u8
        }
    }

    pub fn color(self, s: Series) -> Color32 {
        PALETTE[self.slot(s) as usize]
    }

    /// 槽位向后循环，跳过其它序列已经占用的槽，保证同屏曲线颜色不撞。
    pub fn cycle_color(&mut self, s: Series) {
        let mut slot = self.slot(s) as usize;
        for _ in 0..PALETTE.len() {
            slot = (slot + 1) % PALETTE.len();
            let taken = Series::ALL
                .iter()
                .any(|o| *o != s && self.slot(*o) as usize == slot);
            if !taken {
                self.colors[s.index()] = slot as u8;
                return;
            }
        }
    }

    pub fn active_count(self) -> usize {
        let mask = Series::ALL.iter().fold(0u8, |m, s| m | s.bit());
        (self.active & mask).count_ones() as usize
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// 一帧的瞬时采样。Bytes 系列是「字节/秒」，Cpu 是 0..100。
#[derive(Clone, Copy, Debug, Default)]
pub struct Sample {
    pub speed: f32,
    pub ops: f32,
    pub disk_read: f32,
    pub disk_write: f32,
    pub cpu: f32,
}

/// 一个采样点：横轴是任务已经实际运行的时间（秒，暂停不计），纵轴是各序列读数。
#[derive(Clone, Copy, Debug)]
pub struct Point {
    pub t: f32,
    pub vals: [f32; SERIES_COUNT],
}

/// 一个操作任务的连续曲线状态。整体可 Clone：下游把它放进 egui 临时存储槽，
/// 每帧读出、采样、再写回，跨帧状态不依赖全局变量。
#[derive(Clone)]
pub struct Trace {
    /// egui 墙上时钟基准，用来算帧间 dt；暂停时只推进它。
    wall: f64,
    /// 实际采样时长（秒），暂停 / 取消期间不走。
    pub elapsed: f32,
    started: bool,
    /// 速度的 EMA 平滑值。
    pub ema: f32,
    /// 各序列的峰值与平均值累加器。
    pub peak: [f32; SERIES_COUNT],
    pub sum: [f32; SERIES_COUNT],
    pub n: u32,
    pub points: Vec<Point>,
}

impl Default for Trace {
    fn default() -> Self {
        Self {
            wall: 0.0,
            elapsed: 0.0,
            started: false,
            ema: 0.0,
            peak: [0.0; SERIES_COUNT],
            sum: [0.0; SERIES_COUNT],
            n: 0,
            points: Vec::new(),
        }
    }
}

impl Trace {
    /// 该序列的 (时间, 值) 采样点。
    pub fn get(&self, s: Series) -> Vec<(f32, f32)> {
        self.points.iter().map(|p| (p.t, p.vals[s.index()])).collect()
    }

    pub fn stats(&self, s: Series) -> (f32, f32) {
        let i = s.index();
        (self.peak[i], if self.n == 0 { 0.0 } else { self.sum[i] / self.n as f32 })
    }

    pub fn speed(&self) -> f32 { self.ema }

    /// 绘图横轴宽度。起步固定 8 秒，之后 = 实际运行时间：老点 x=t/domain 会
    /// 随 domain 增长而连续左移压缩，新点永远落在右端。domain 每帧变化，
    /// 因此压缩本身也是逐帧连续的动画，不是分段跳变。
    pub fn domain(&self) -> f32 { MIN_DOMAIN.max(self.elapsed) }
}

/// 采样核心（纯函数）：每帧按真实 dt 追加一个点。`sampling=false`（暂停 /
/// 取消 / 完成）时只推进墙上时钟基准，不产生点、也不推进实际时间，恢复后
/// 不会把暂停时长算进曲线。点数超过上限时整体抽稀一半，保留首尾与形状。
pub fn record(h: &mut Trace, now: f64, _done: u64, _total: u64, s: Sample, sampling: bool) {
    if !sampling || !h.started {
        h.wall = now;
        h.started = true;
        return;
    }
    let dt = now - h.wall;
    if !(dt > 0.0) { return; }
    h.wall = now;
    h.elapsed += dt as f32;

    let speed = if s.speed.is_finite() { s.speed.max(0.0) } else { 0.0 };
    let alpha = (dt as f32 / EMA_TAU).clamp(0.0, 1.0);
    h.ema += (speed - h.ema) * alpha;

    let mut vals = [0.0f32; SERIES_COUNT];
    vals[Series::Speed.index()] = h.ema;
    vals[Series::Ops.index()] = s.ops.max(0.0);
    vals[Series::DiskRead.index()] = s.disk_read.max(0.0);
    vals[Series::DiskWrite.index()] = s.disk_write.max(0.0);
    vals[Series::Cpu.index()] = s.cpu.clamp(0.0, 100.0);
    vals[Series::DiskIo.index()] = s.disk_read.max(0.0) + s.disk_write.max(0.0);
    for (i, v) in vals.iter().enumerate() {
        h.peak[i] = h.peak[i].max(*v);
        h.sum[i] += *v;
    }
    h.n = h.n.saturating_add(1);
    h.points.push(Point { t: h.elapsed, vals });

    if h.points.len() > MAX_POINTS {
        // 抽稀：保留偶数下标和最后一个点。时间轴不变，曲线形状仍在，
        // 只是采样密度随之减半；多次抽稀后内存恒定在 MAX_POINTS 附近。
        let mut kept = Vec::with_capacity(MAX_POINTS / 2 + 2);
        let last = h.points.len() - 1;
        for (i, p) in h.points.drain(..).enumerate() {
            if i % 2 == 0 || i == last { kept.push(p); }
        }
        h.points = kept;
    }
}

/// 5 点二项式低通（[1,4,6,4,1]/16）：只压掉帧级噪声，不抹掉趋势。
/// 边界用夹紧的邻居，所以首尾点仍会被保留，曲线不会在两端翘起来。
pub fn smooth_values(vals: &[f32]) -> Vec<f32> {
    let n = vals.len();
    if n < 5 { return vals.to_vec(); }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let im2 = i.saturating_sub(2);
        let im1 = i.saturating_sub(1);
        let ip1 = (i + 1).min(n - 1);
        let ip2 = (i + 2).min(n - 1);
        let v = (vals[im2] + 4.0 * vals[im1] + 6.0 * vals[i]
                 + 4.0 * vals[ip1] + vals[ip2]) / 16.0;
        out.push(if v.is_finite() { v.max(0.0) } else { 0.0 });
    }
    out
}

/// C² 连续自然三次样条。二阶导在两端为 0、内部由三对角方程解出，
/// 因此曲率连续——视觉上就是 sin/cos 那种没有折角的曲线，而不是分段
/// 直线或只有 C¹ 的 Hermite。用 Thomas 算法，O(n)。
pub struct Spline {
    xs: Vec<f32>,
    ys: Vec<f32>,
    h: Vec<f32>,
    m: Vec<f32>,
}

impl Spline {
    pub fn new(points: &[(f32, f32)]) -> Self {
        let n = points.len();
        let xs: Vec<f32> = points.iter().map(|p| p.0).collect();
        let ys: Vec<f32> = points.iter().map(|p| p.1).collect();
        let mut h = vec![1.0f32; n.saturating_sub(1)];
        for i in 0..h.len() {
            h[i] = (xs[i + 1] - xs[i]).max(f32::EPSILON);
        }
        let mut m = vec![0.0f32; n];
        if n >= 3 {
            // 前瞻消元：对角 / 上对角 / 右端项。
            let mut diag = vec![0.0f32; n];
            let mut upper = vec![0.0f32; n];
            let mut rhs = vec![0.0f32; n];
            for i in 1..n - 1 {
                let sec_prev = (ys[i] - ys[i - 1]) / h[i - 1];
                let sec_next = (ys[i + 1] - ys[i]) / h[i];
                diag[i] = 2.0 * (h[i - 1] + h[i]) - h[i - 1] * upper[i - 1] / diag[i - 1].max(f32::EPSILON);
                rhs[i] = 6.0 * (sec_next - sec_prev)
                         - h[i - 1] * rhs[i - 1] / diag[i - 1].max(f32::EPSILON);
                upper[i] = h[i];
            }
            for i in (1..n - 1).rev() {
                m[i] = (rhs[i] - upper[i] * m[i + 1]) / diag[i].max(f32::EPSILON);
                if !m[i].is_finite() { m[i] = 0.0; }
            }
        }
        Self { xs, ys, h, m }
    }

    /// 任意横坐标上的样条值；x 夹在采样区间内。
    pub fn at(&self, x: f32) -> f32 {
        let n = self.xs.len();
        if n == 0 { return 0.0; }
        if n == 1 { return self.ys[0]; }
        let x = x.clamp(self.xs[0], self.xs[n - 1]);
        let i = self.xs.partition_point(|v| *v <= x).saturating_sub(1).min(n - 2);
        let hi = self.h[i];
        let a = (self.xs[i + 1] - x) / hi;
        let b = (x - self.xs[i]) / hi;
        let y = a * self.ys[i] + b * self.ys[i + 1]
                + ((a * a * a - a) * self.m[i] + (b * b * b - b) * self.m[i + 1]) * hi * hi / 6.0;
        if y.is_finite() { y } else { 0.0 }
    }

    pub fn is_empty(&self) -> bool { self.xs.is_empty() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(speed: f32, ops: f32, read: f32, write: f32, cpu: f32) -> Sample {
        Sample { speed, ops, disk_read: read, disk_write: write, cpu }
    }

    fn slot_taken(cfg: OpChartCfg, slot: u8, except: Series) -> bool {
        Series::ALL.iter().any(|s| *s != except && cfg.slot(*s) == slot)
    }

    #[test]
    fn default_config_shows_three_series_with_distinct_colors() {
        let cfg = OpChartCfg::default();
        assert_eq!(cfg.active_count(), 3);
        assert!(cfg.on(Series::Speed));
        assert!(cfg.on(Series::DiskRead));
        assert!(cfg.on(Series::DiskWrite));
        for (i, a) in Series::ALL.iter().enumerate() {
            for b in Series::ALL.iter().skip(i + 1) {
                assert_ne!(cfg.color(*a), cfg.color(*b));
            }
            assert!((cfg.slot(*a) as usize) < PALETTE.len());
        }
    }

    #[test]
    fn out_of_range_slots_fall_back_to_a_real_color() {
        let mut cfg = OpChartCfg::default();
        cfg.colors = [200, 3, 7, 8, 99, 1];
        for s in Series::ALL {
            assert!((cfg.slot(s) as usize) < PALETTE.len());
            assert_eq!(cfg.color(s), PALETTE[cfg.slot(s) as usize]);
        }
    }

    #[test]
    fn the_last_enabled_curve_cannot_be_switched_off() {
        let mut cfg = OpChartCfg::default();
        cfg.set_on(Series::DiskRead, false);
        cfg.set_on(Series::DiskWrite, false);
        cfg.set_on(Series::Speed, false);
        assert_eq!(cfg.active_count(), 1);
        assert!(cfg.on(Series::Speed));
    }

    #[test]
    fn cycle_color_skips_slots_used_by_other_series() {
        let mut cfg = OpChartCfg::default();
        cfg.cycle_color(Series::Speed);
        assert_eq!(cfg.slot(Series::Speed), 6);
        cfg.cycle_color(Series::Speed);
        assert_eq!(cfg.slot(Series::Speed), 7);
        cfg.cycle_color(Series::Speed);
        assert_eq!(cfg.slot(Series::Speed), 0);
        for s in Series::ALL {
            for other in Series::ALL {
                if s != other { assert_ne!(cfg.slot(s), cfg.slot(other)); }
            }
        }
        assert!(!slot_taken(cfg, 0, Series::Speed));
    }

    #[test]
    fn reset_restores_the_documented_defaults() {
        let mut cfg = OpChartCfg::default();
        cfg.set_on(Series::Cpu, true);
        cfg.cycle_color(Series::Ops);
        cfg.reset();
        assert_eq!(cfg, OpChartCfg::default());
    }

    #[test]
    fn trace_records_every_frame_and_only_while_sampling() {
        let mut h = Trace::default();
        let s = sample(100.0, 2.0, 3.0, 4.0, 5.0);
        record(&mut h, 0.0, 0, 100, s, true); // 对齐基准
        assert!(h.points.is_empty());
        record(&mut h, 0.016, 1, 100, s, true);
        assert_eq!(h.points.len(), 1, "每帧一个点，不再 200ms 一跳");
        assert!((h.elapsed - 0.016).abs() < 1e-5);

        record(&mut h, 1.016, 1, 100, s, false); // 暂停
        assert_eq!(h.points.len(), 1);
        assert!((h.elapsed - 0.016).abs() < 1e-5, "暂停时长不能计入曲线");
        record(&mut h, 1.032, 2, 100, s, true);
        assert_eq!(h.points.len(), 2);
        assert!((h.elapsed - 0.032).abs() < 1e-5);
    }

    #[test]
    fn trace_caps_memory_by_decimating_in_place() {
        let mut h = Trace::default();
        let s = sample(10.0, 1.0, 1.0, 1.0, 1.0);
        record(&mut h, 0.0, 0, 100, s, true);
        for i in 1..=MAX_POINTS + 20 {
            record(&mut h, i as f64 * 0.016, i as u64, 10_000, s, true);
        }
        assert!(h.points.len() <= MAX_POINTS);
        assert!(h.points.len() >= MAX_POINTS / 2);
        // 首尾仍在，时间轴没有回退。
        assert!(h.points.first().unwrap().t < h.points.last().unwrap().t);
        assert!(h.points.windows(2).all(|w| w[1].t > w[0].t));
    }

    #[test]
    fn domain_starts_small_then_compresses_old_points() {
        let mut h = Trace::default();
        let s = sample(10.0, 1.0, 1.0, 1.0, 1.0);
        record(&mut h, 0.0, 0, 100, s, true);
        record(&mut h, 1.0, 1, 100, s, true);
        assert_eq!(h.domain(), MIN_DOMAIN, "起步时曲线只占左侧小区域");
        let early_x = 1.0 / h.domain();
        for i in 2..=20 {
            record(&mut h, i as f64, i as u64, 100, s, true);
        }
        assert_eq!(h.domain(), 20.0);
        assert!(1.0 / h.domain() < early_x, "旧点随时间被压缩到左侧");
    }

    #[test]
    fn progress_view_rate_matches_real_throughput_not_catch_up_speed() {
        // 真值每秒只走 4 项，但位置因为起始落后会快速追赶。速率必须报告
        // 真实的 4 项/s，而不是弹簧的追赶速度——曾经这里报过 200 项/s。
        let mut v = ProgressView::default();
        v.advance(0.0, 0, true);
        let mut last_rate = 0.0f32;
        for i in 1..=180 {
            let t = i as f64 / 60.0;
            let done = (t * 4.0) as u64;
            let (_, rate) = v.advance(t, done, true);
            last_rate = rate;
        }
        assert!((last_rate - 4.0).abs() < 1.5,
                "速率必须贴近真实吞吐 4 项/s，实际 {last_rate}");
    }

    #[test]
    fn progress_view_rate_drops_to_zero_when_the_counter_stalls() {
        // 计数器停住后速率必须跟着掉下来，否则「剩余时间」会一直算错。
        let mut v = ProgressView::default();
        v.advance(0.0, 0, true);
        for i in 1..=60 { v.advance(i as f64 / 60.0, (i / 10) as u64, true); }
        let mut rate = 1.0;
        for i in 61..=180 {
            let (_, r) = v.advance(i as f64 / 60.0, 6, true);
            rate = r;
        }
        assert!(rate < 0.5, "计数器停住后速率必须归零，实际 {rate}");
    }

    #[test]
    fn progress_view_moves_every_frame_even_when_done_does_not() {
        // 计数器整秒不动（典型的「清空回收站」：单项 IFileOperation 要几百
        // 毫秒），连续模型必须仍在推进，否则曲线就是台阶。
        let mut v = ProgressView::default();
        v.advance(0.0, 0, true);
        let mut last = 0.0f32;
        for i in 1..=60 {
            let (shown, _) = v.advance(i as f64 / 60.0, 10, true);
            assert!(shown >= last, "位置不能倒退");
            last = shown;
        }
        // 一秒后已经明显逼近真值，而不是还停在 0。
        assert!(last > 1.0, "连续模型必须在真值不动时也前进，实际 {last}");
    }

    #[test]
    fn progress_view_never_overshoots_the_true_value() {
        // 临界阻尼：不能冲过 100% 再弹回来，否则进度条会在终点抖动。
        let mut v = ProgressView::default();
        v.advance(0.0, 0, true);
        let mut prev = 0.0f32;
        for i in 1..=120 {
            let (shown, _) = v.advance(i as f64 / 60.0, 100, true);
            assert!(shown <= 100.0001, "不得过冲，实际 {shown}");
            // 单调不降：真值不动时位置只许向前。
            assert!(shown >= prev - 1e-3, "不得回退");
            prev = shown;
        }
        assert!((prev - 100.0).abs() < 1.0, "最终要收敛到真值，实际 {prev}");
    }

    #[test]
    fn progress_view_is_continuous_not_stepped() {
        // 逐帧位移必须是小量：一帧跳过总进度的 30% 以上就是台阶。
        let mut v = ProgressView::default();
        v.advance(0.0, 0, true);
        let mut prev = 0.0f32;
        for i in 1..=90 {
            let (shown, _) = v.advance(i as f64 / 60.0, 100, true);
            let step = shown - prev;
            assert!(step >= 0.0);
            assert!(step < 30.0, "第 {i} 帧位移 {step} 太大，仍是台阶");
            prev = shown;
        }
    }

    #[test]
    fn progress_view_freezes_when_not_sampling() {
        // 暂停 / 取消 / 完成：位置对齐真值，速率归零，不能自己继续爬。
        let mut v = ProgressView::default();
        v.advance(0.0, 0, true);
        for i in 1..=30 { v.advance(i as f64 / 60.0, 50, true); }
        let (shown, rate) = v.advance(0.5, 50, false);
        assert_eq!(shown, 50.0, "冻结时直接对齐真值");
        assert_eq!(rate, 0.0, "冻结时速率必须为 0");
        let (shown2, _) = v.advance(0.6, 50, false);
        assert_eq!(shown2, 50.0, "冻结期间不得自行前进");
    }

    #[test]
    fn progress_view_realigns_when_the_true_value_goes_backwards() {
        // 任务替换或分母重算会让真值变小，此时必须直接对齐而不是往回拽。
        let mut v = ProgressView::default();
        v.advance(0.0, 80, true);
        let (shown, rate) = v.advance(0.1, 5, true);
        assert_eq!(shown, 5.0);
        assert_eq!(rate, 0.0);
    }

    #[test]
    fn progress_view_fraction_is_clamped() {
        let mut v = ProgressView::default();
        v.advance(0.0, 0, true);
        assert_eq!(v.fraction(0.0), 0.0, "分母未知时比例必须是 0");
        assert_eq!(v.fraction(100.0), 0.0);
        let mut w = ProgressView::default();
        w.advance(0.0, 100, true);
        assert!((w.fraction(100.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn natural_spline_follows_a_sine_and_is_curved_between_samples() {
        let pts: Vec<(f32, f32)> = (0..=24)
            .map(|i| { let x = i as f32 * 0.25; (x, x.sin()) })
            .collect();
        let spline = Spline::new(&pts);
        for (x, y) in &pts {
            assert!((spline.at(*x) - *y).abs() < 1e-4, "样条必须过采样点");
        }
        // 中点不能等于线性插值——那说明绘图又退回折线了。
        let mid = 0.125f32;
        let linear = (0.0f32.sin() + 0.25f32.sin()) * 0.5;
        assert!((spline.at(mid) - linear).abs() > 5e-4,
                "中点必须有真实曲率");
        assert!((spline.at(mid) - mid.sin()).abs() < 0.01,
                "自然样条应贴近原函数形状");
    }

    #[test]
    fn smooth_values_kills_single_frame_spikes() {
        let mut v = vec![1.0; 20];
        v[10] = 100.0;
        let out = smooth_values(&v);
        assert!(out[10] < 40.0, "单帧尖刺必须被压掉");
        assert!(out[9] > 1.0 && out[11] > 1.0, "尖刺要摊到邻域，不能变成台阶");
        assert!((out[0] - 1.0).abs() < 0.001, "边界不能翘起");
    }

    #[test]
    fn fmt_value_speaks_the_right_unit() {
        assert_eq!(fmt_value(Unit::Bytes, 890.0 * 1024.0 * 1024.0), "890.0 MB/s");
        assert_eq!(fmt_value(Unit::Bytes, 0.0), "0 B/s");
        assert_eq!(fmt_value(Unit::Count, 1_200.0), "1.2 千项/s");
        assert_eq!(fmt_value(Unit::Percent, 38.4), "38%");
        assert_eq!(fmt_value(Unit::Bytes, f32::NAN), "0 B/s");
    }

    #[test]
    fn series_metadata_is_consistent() {
        for s in Series::ALL {
            assert_eq!(Series::from_index(s.index()), Some(s));
            assert_eq!(s.bit(), 1 << s.index());
            assert!(!s.label().is_empty() && !s.hint().is_empty());
        }
        assert_eq!(Series::from_index(SERIES_COUNT), None);
        let all_bits = Series::ALL.iter().fold(0u8, |m, s| m | s.bit());
        assert_eq!(all_bits, (1 << SERIES_COUNT) - 1);
    }
}
