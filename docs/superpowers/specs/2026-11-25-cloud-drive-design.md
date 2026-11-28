# ZenFile 云盘子系统设计

日期：2026-11-25  
状态：待用户评审  
方案：`zf-shell` 宿主模块 + `ureq`

## 1. 目标与边界

在 ZenFile 内提供十个云盘的一等入口：账号登录、目录浏览、文件下载、取消与断点续传。账号密码直连优先；需要验证码、滑块或风控验证时，明确回退到系统默认浏览器登录并导入 Cookie。不依赖 WebView2。

本期不做：上传、转存、分享链接解析、秒传、验证码绕过、限速绕过、多账号同步、加密备份导出。YunX 仅作为能力清单与协议思路参考，不复制其 AGPL 代码。

## 2. 十家 Provider 与认证顺序

| Provider | 主登录方式 | 兜底登录 | 最小能力 |
| --- | --- | --- | --- |
| 123 云盘 | 账号密码 | 浏览器 Cookie | 登录、根目录、子目录、下载 |
| 蓝奏云 | 账号密码 | 浏览器 Cookie | 登录、个人目录、下载 |
| 蓝奏云优享版 | 账号密码 | 浏览器 Cookie | 登录、个人目录、下载 |
| 迅雷网盘 | 账号密码 / 短信验证码 | 浏览器 Cookie | 登录、目录、下载 |
| 光鸭云盘 | 账号密码 / 短信验证码 | 浏览器 Cookie | 登录、目录、下载 |
| 夸克网盘 | 浏览器 Cookie | 无 | 目录、下载 |
| UC 网盘 | 浏览器 Cookie | 无 | 目录、下载 |
| 百度网盘 | 浏览器 Cookie | 无 | 目录、下载；显式风控提示 |
| 139 和彩云 | 浏览器 Cookie | 无 | 目录、下载 |
| 115 网盘 | 浏览器 Cookie | 无 | 目录、下载 |

Provider 必须声明 `auth_methods()`。UI 按声明顺序展示，直接登录失败且错误属于验证码、风控或协议失效时，只提供浏览器 Cookie 兜底，不自动重试、不绕过验证。没有稳定直接登录协议的 Provider 不得展示无效的密码框。

## 3. 架构

云盘放在 `crates/zf-shell/src/cloud/`，不进入 `zenfile_plugins.dll`。

```text
cloud/
  mod.rs       注册表、CloudManager、公共类型
  provider.rs  Provider trait 与认证能力
  http.rs      ureq Agent、超时、重定向、Cookie、Range、流式读取
  creds.rs     DPAPI 凭证保险箱
  path.rs      虚拟路径解析、编码、面包屑
  listing.rs   异步目录列表、缓存、generation 失效
  download.rs  下载任务、分段、断点续传、取消
  ui.rs        云盘首页、Provider 卡片、登录与 Cookie 对话框
  providers/   十家独立适配器
```

### 3.1 公共类型

- `ProviderId`：稳定的 ASCII 标识，如 `pan123`、`lanzou`、`quark`。
- `RemoteEntry`：远端 id、名称、路径、是否目录、字节数、修改时间；不伪造本地文件属性。
- `AuthMethod`：`Password`、`Sms`、`BrowserCookie`。
- `Session`：访问令牌或 Cookie；仅存在于内存或 DPAPI 加密文件中。
- `ListRequest`：Provider、远端目录 id/路径、generation。
- `ListResult`：条目列表、下一页游标或错误。
- `DownloadRequest`：Provider、远端文件 id/路径、目标路径、已知大小与 ETag。
- `CloudError`：认证失效、协议失效、限流、网络、取消、IO、不支持 Range；错误文案不得包含令牌、Cookie 或密码。

### 3.2 Provider trait

```rust
pub trait Provider: Send + Sync {
    fn id(&self) -> ProviderId;
    fn display_name(&self) -> &str;
    fn auth_methods(&self) -> &[AuthMethod];
    fn login(&self, method: AuthMethod, input: &AuthInput) -> Result<Session, CloudError>;
    fn list(&self, session: &Session, dir: &RemoteDir) -> Result<Vec<RemoteEntry>, CloudError>;
    fn download_target(&self, session: &Session, file: &RemoteEntry)
        -> Result<DownloadTarget, CloudError>;
}
```

Provider 适配器独立编译、独立禁用。一个 Provider 的协议失效不得阻塞其他 Provider 或云盘首页。日志只记录 Provider id、操作名、HTTP 状态与耗时，不记录请求体、响应体、URL 查询令牌或认证头。

## 4. 虚拟路径与目录浏览

根路径：`::{ZENFILE-CLOUD}`。  
Provider 根：`::{ZENFILE-CLOUD}:<provider-id>`。  
远端目录：`::{ZENFILE-CLOUD}:<provider-id>/<encoded-remote-path>`。

路径段使用 percent encoding；禁止 `..`、空段、控制字符和绝对盘符穿越。解析函数对非法输入返回错误，不静默落到本地文件系统。

集成点：

- `zf-core/src/model.rs`：增加云盘路径识别、面包屑与名称解析。
- `app.rs::start_load/load_path`：识别云盘路径后启动后台列表任务，通过有界 channel 回传；切换目录时以 generation 丢弃旧结果。
- `ui.rs`：左侧导航增加“云盘”，此电脑页增加云盘入口；地址栏接受云盘根路径；文件列表渲染远端条目。
- `addrinput.rs`：`::{...}` 继续走虚拟路径解析，不得交给 shell CLSID。
- `openwith`/本地打开逻辑：云盘文件先下载到本地，再走现有打开方式；不得把虚拟路径传给本地阅读器。

目录缓存按 Provider + 远端目录 id 保存，设置容量与 TTL；登录状态变化时清空。UI 线程不执行网络请求、不解析大 JSON、不访问凭证文件。

## 5. 登录与凭证

### 5.1 账号密码 / 短信

凭证只在登录对话框内短暂存在。提交后由后台 worker 调用 Provider；成功后立即丢弃明文输入。短信验证码不落盘。验证码或风控错误只显示服务方原因与 Cookie 兜底入口。

### 5.2 浏览器 Cookie

ZenFile 用系统默认浏览器打开 Provider 登录页。用户登录完成后，将 Cookie 粘贴回 ZenFile；提供字段格式提示与基础校验。Cookie 只发送到该 Provider 白名单域名及其登录流程所需域名，不发送到其他服务。

不读取浏览器 Cookie 数据库，不注入浏览器，不依赖 WebView2。

### 5.3 DPAPI 保险箱

路径：`%APPDATA%\ZenFile\cloud\accounts\<provider>.bin`。

使用 `CryptProtectData/CryptUnprotectData`，当前用户作用域、版本化二进制格式。账号名、密码登录得到的令牌、Cookie 与过期时间均加密；密码本身登录成功后不保存。`state.json` 不保存任何云盘凭证。

退出账号时删除对应加密文件并清内存 Session。删除账号属于用户可见破坏性操作，必须二次确认。

## 6. HTTP 层

使用 `ureq 3.2.1`（精确固定），阻塞式模型与现有线程架构一致。3.2.1 的 MSRV 为 Rust 1.71.1，兼容工作区声明的 Rust 1.80；3.3+ 要求 Rust 1.85，因此不在本期使用。依赖配置：

```toml
ureq = { version = "=3.2.1", default-features = false, features = ["gzip", "json", "native-tls"] }
```

Windows 使用 `native-tls` → Schannel 与系统根证书，不引入 OpenSSL。每个 Provider 持有独立 `Agent` 与内存 Cookie 容器。

- JSON 响应设置上限，防止异常响应占满内存。
- 文本 API 使用 UTF-8；明确声明其他编码的 Provider 单独解码。
- 普通 API 设置连接、接收与总超时；下载使用独立长超时。
- 默认跟随重定向；跨主机重定向移除 Authorization，Provider 自定义域名白名单决定是否保留 Cookie。
- 下载响应必须流式读取，禁止 `read_to_end`。
- 错误分类包含 401/403 认证失效、429 限流、5xx 服务端、Range 不支持与网络中断。

`ureq` 引入后记录 `zenfile_shell.dll` 与 `dist/ZenFile` 的体积前后差；不为缩小体积关闭 TLS 校验。

## 7. 下载、取消与断点续传

新增 `OpKind::Download`，复用 `OpQueue`、`Progress`、暂停/取消、完成通知与操作窗口。策略按钮对下载任务隐藏。

下载目标默认写入 `Downloads\ZenFile\<provider>\`；用户可选择其他目录。重名时生成“ - 副本”名称，不静默覆盖。

流程：

1. Worker 从 DPAPI 读取 Session，解析最新下载地址。
2. 写入 `<目标>.part`，同时维护 `<目标>.zenfile-resume.json`。
3. 元数据包含 Provider、远端 id、文件大小、ETag、分片大小与已完成分片；不保存 Cookie、密码或长期下载令牌。
4. 恢复时重新登录/刷新 Session 并重新解析下载地址；ETag 或大小变化则废弃旧任务重新下载。
5. 服务端支持 Range 时按 206 恢复未完成分片；返回 200 时从文件头重下。
6. 默认保守单流；并发策略只有真实 A/B 数据后才开放。
7. 暂停发生在读取块之间；取消保留 `.part` 与续传记录。
8. 全部字节写入并校验大小后，原子重命名 `.part` 为最终文件，再删除续传记录。
9. 完成后按现有打开方式处理；下载本身不自动执行未知文件。

进度使用真实字节总量；未知时显示“正在统计”。失败显示“操作失败”和脱敏原因，不强制补成 100%。

## 8. UI 与动画

- 左侧导航“云盘”与 This PC 云盘卡片使用现有图标与配色。
- 云盘首页显示十家 Provider：未登录显示登录按钮，已登录显示账号与进入按钮，失效显示重新登录。
- 登录对话框包含方式切换、账号/密码或验证码字段、Cookie 粘贴框、浏览器登录按钮与状态反馈。
- 目录加载使用现有异步列表骨架；空、错误、认证失效分别展示。
- 下载使用现有操作窗口，云盘任务显示 Provider 与远端路径。
- 页面切换使用 `anim::enter/fade`，整体不超过 200ms、位移不超过 30px；登录等待使用现有三点动画；状态切换使用淡入，不新增无意义持续重绘。

## 9. 测试与验收

### 9.1 自动化

- 路径解析：合法 Provider 根、中文与空格、percent encoding、`..`、非法段、UNC/盘符混淆。
- 注册表：十家 id 唯一、显示名稳定、认证顺序符合第 2 节。
- 凭证：DPAPI 加密/解密往返；文件内容不含明文；退出删除；错误文件不解密即报错。
- HTTP：本地测试服务器覆盖 JSON、重定向、401/429、超时、Cookie 域名边界与日志脱敏。
- 下载：完整下载字节一致、Range 206 续传、200 回退、取消保留 part、暂停不推进、大小/ETag 变化重启、完成原子改名。
- 异步列表：旧 generation 结果被丢弃、缓存失效、错误不会阻塞其他 Provider。
- UI 纯函数：登录状态文案、失败/取消优先级、认证方式排序。

### 9.2 真实 Provider 验收

每家单独记录，不以一家通过推断全部：

1. 登录成功或明确降级到 Cookie。
2. 根目录可见。
3. 能进入至少一个子目录。
4. 下载一个文件，字节数与服务端元数据一致。
5. 下载中取消，`.part` 保留且可续传。
6. 中断后续传完成。
7. 退出账号后无法继续访问。

真实登录由用户自行完成；自动化不输入、不记录、不导出凭证。未获得可用账号或服务端协议失效的 Provider 标为“未验”，不得写成通过。

## 10. 实施顺序

1. **基础层**：模块、类型、路径、注册表、DPAPI、HTTP 与本地测试服务器。
2. **浏览外壳**：导航入口、云盘首页、异步目录列表、模拟 Provider 端到端验收。
3. **下载引擎**：OpKind::Download、流式写入、暂停/取消、Range 续传与原子完成。
4. **直连批次**：123、蓝奏云、蓝奏云优享版、迅雷、光鸭，逐个实现与审查。
5. **Cookie 批次**：夸克、UC、百度、139、115，逐个实现与审查。
6. **整体验收**：十家逐项表格、动画与可访问性检查、release 构建、manifest 校验、文档收尾。

每个 Provider 都是独立任务，失败可禁用，不回滚整个云盘子系统。

## 11. 风险与回滚

- 非公开协议改版：Provider 独立禁用，首页显示“暂不可用”，不影响其他家。
- 账号风控：百度等 Provider 显示风险提示；不自动高频重试，不绕过验证。
- 凭证泄露：DPAPI、域名白名单、日志脱敏、内存及时清除；不做明文导出。
- 续传令牌过期：恢复时重新获取，不长期保存签名 URL。
- 磁盘写入冲突：`.part` 与续传记录绑定目标路径和 ETag；完成后才替换最终文件。
- 依赖体积：记录增量；若不可接受，再评估宿主 WinHttp 方案，不在本轮静默切换。
- 回滚：关闭 `cloud` 模块与导航入口即可恢复原有本地文件管理；Provider 数据目录保留，不自动删除用户凭证。
