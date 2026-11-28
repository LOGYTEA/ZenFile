只认准C:\Users\Administrator\Desktop\project\ZenFile\dist\ZenFile一个构建目录，任何其他构建目录一律禁止
补充（2026-11-12 重申）：C:\Users\Administrator\Desktop\project\ZenFile\target 这个目录绝对不许存在，一次都不行。cargo 的中间产物不是「可发布构建」，必须放在工作区之外，由 .cargo/config.toml 里写死的工作区外绝对路径 C:/Users/Administrator/AppData/Local/ZenFile/cargo-target 承接；禁止改回相对路径、禁止 CARGO_TARGET_DIR/--target-dir 覆盖、禁止在工作区内另建任何编译目录。发版脚本 tools/build_dist.py 与 tools/rebuild_dist.ps1 从该配置读取同一个路径，并在工作区出现 target/ 时直接报错退出。任何自检都必须显式检查 <workspace>/target 不存在，不得用「根目录无散落 exe/dll」冒充合规。
必须使用电脑操作技能替代python脚本进行电脑操作模拟。如果用户取消了直接跳过验证部分。
添加任何功能之类，必须有对应的操作动画