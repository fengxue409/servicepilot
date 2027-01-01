# servicepilot — 项目管理与运维工具

> **当前版本：v1.0.26** ｜ Rust 实现，单文件二进制，零运行时依赖 ｜ Windows

轻量级多项目/多服务进程管理器：
把每个项目的启动服务（命令、工作目录、环境变量）登记进来，即可启动 / 停止 / 重启
服务，并实时查看运行日志。提供**图形化管理台（GUI）**与**命令行（CLI）**两种使用方式，
共享同一份配置与数据。

> 典型场景：替代"开 N 个终端窗口各跑一个服务"，dev 版 mini-pm2。

---

## 一、构建

依赖：Rust 1.75+（stable，MSVC 工具链）。任一目录下执行：

```bash
cd src-tauri && cargo build --release
# 产物: src-tauri/target/release/servicepilot-tauri.exe
# CLI 与 GUI 已合并为单个 exe（无参数/gui 打开图形界面，cli 进 REPL，
# 其余参数走一次性 CLI 子命令）
```

发布产物：`servicepilot-tauri.exe`（CLI+GUI 合并单文件），可拷贝到任意目录独立运行。
（开发调试可另编独立 CLI：根目录 `cargo build --release` 产出 `target/release/servicepilot.exe`；
egui 版旧 GUI 保留在 `--features egui-gui` 下）

**部署命名约定**（示例）：

| 构建产物 | 部署名 |
|----------|--------|
| servicepilot-tauri.exe | ServicePilot.exe |

一键组装发布目录（编译 + 改名 + 附文档，**不碰 data/**）：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package.ps1
# 产物：build\ServicePilot\ServicePilot.exe
# 已有产物跳过编译：加 -SkipBuild
```

数据目录默认为 `%APPDATA%\ServicePilot\data\`（config.json / logs / state.json），与 exe 所在位置无关；设置 `SERVICEPILOT_HOME` 可整体改到任意目录（整个目录拷走即完整便携版）。旧版 exe 同级 `data/` 中已有数据时，首次运行新版会自动迁移到新路径。
**升级已有安装只需替换单个 exe**——数据在用户目录下，替换 exe 不影响项目/服务配置。
（旧布局部署的 ServicePilot-GUI.exe 升级后可删除：新版单文件已包含 GUI 全部功能；
合并版 exe 为 windows 子系统，双击/开机自启/更新接力均零 CMD 窗口）

**CLI 调用兼容性**（windows 子系统的取舍，实测结论）：

| 调用方式 | 输出 | 等待 | 退出码 |
|----------|------|------|--------|
| bash / 程序化调用（管道重定向，AI Agent 推荐） | ✅ 可捕获 | ✅ | ✅ |
| PowerShell 终端交互 | ✅ 屏幕可见 | ✅ | ✅ `$LASTEXITCODE` |
| PowerShell 脚本捕获（`$o = & exe`） | ❌ 为空，用 `Start-Process -Wait -NoNewWindow -RedirectStandardOutput` 代替 | ✅ | ✅ |
| cmd / .bat 脚本 | ✅ 可见 | ❌ 不等待，取退出码用 `start /wait /b` | ❌ 需上述替代 |

## 二、图形化管理台（推荐日常使用，Tauri + WebView2）

双击 **`ServicePilot.exe`**（无参数运行）即可打开，界面布局：

```
┌──────────────────────────────────────────────────────────┐
│ P ServicePilot 管理台           [＋项目] [＋服务]              │
├───────────────┬──────────────────────────────────────────┤
│ ● demo        │ [▤ demo/tree ×] [⌂ demo ×] [⌨ 终端 ×]   │
│   ● tree …    │  demo/tree  [运行中]  PID 42724 · 0:03   │
│   ○ node1 …   │  [▶ 启动] [■ 停止] [⟳ 重启] [编辑] [删除] │
│   ○ node1 …   │  [命令预览条]                            │
│ （状态灯实时） │  运行日志   ☑ 自动滚动   [清屏]           │
│               │  tick 0                                  │
│               │  tick 1 …（实时刷新，ERROR 红/WARN 橙）   │
└───────────────┴──────────────────────────────────────────┘
```

- **多标签页**：主区顶部标签栏，服务页（顶栏+运行日志）、项目首页、终端页可同时打开——
  点击侧栏服务/项目即打开对应标签页（已打开则直接切换）；切换仅显隐、不销毁不重新加载，
  各页的日志增量、滚动位置、勾选、输入、树形折叠全部原样保留，日志按 offset 无缝续读；
  仅首次打开做一次初始化加载；✕ / 中键关闭，关闭活动页自动落到相邻页，
  指向已删除项目/服务的标签页随数据刷新自动关闭
- **窗口状态持久化**：关闭时记录窗口位置/大小/最大化状态，下次启动原位恢复；
  内置多显示器安全校验——显示器被移除或分辨率改变导致窗口不可见时，自动回退到屏幕居中
- **侧栏拖动排序**：按住服务行（限同项目内）或项目名长按拖动即可调序，松手落位；
  顺序与一键启动顺序同步（拖动结果归一 `order`），右键菜单「上移/下移」同样可用；
  CLI 对应 `svc mv <项目> <id> up|down`
- 暗色/亮色双主题：侧栏「⚙ 设置」即时切换，选择持久化到 settings.json（下次启动无闪烁恢复）
- **系统托盘**：关闭窗口默认最小化到托盘（服务继续运行），左键点托盘图标唤出主窗口，
  右键菜单「打开主界面 / 退出应用」；可在设置中改为「关闭即退出」
- **一键启动/停止**：鼠标悬停左侧项目行，出现 ▶ / ■ 按钮——按依赖顺序启动全部服务
  （端口就绪等待、失败自动回滚），停止按依赖逆序；服务弹窗支持配置就绪端口、
  依赖服务、启动顺序、就绪等待
- **启动前自动构建（增量）**：服务可配置构建命令（如 `mvn package -DskipTests`），
  每次启动（含一键启动/重启）前自动执行——**默认增量**：自上次成功构建后工作目录
  无文件变更（mtime+size 快照比对，自动排除 target/build/dist/node_modules/logs
  等生成目录）则直接跳过构建，秒级拉起；有变更才执行构建命令。构建输出写入该服务
  日志，退出码非 0 或超时（默认 600 秒，可调）则不启动；Spring Boot 等
  「先打包再 java -jar」场景一条配置即闭环
- **服务编辑可视化**：编辑弹窗 780px 双列布局；环境变量以行式表格编辑
  （逐条增删改，告别手敲 K=V）；classpath 通过环境变量 `CLASSPATH` 行的
  值单元格点击唤起**二级窗口**编辑——行式条目列表，支持模糊筛选（子序列
  匹配，输错/省略字符也能定位）与折叠收起，可手动「+ 添加条目」或「自动
  扫描工作目录 jar」（结果按目录分组弹出勾选面板，三列对齐，已配置条目
  自动勾选、可取消；关键字筛选、全选/清空、按类型全选 classes / jar 均
  先筛后选），  确定后写回 `CLASSPATH` 环境变量（单一配置入口），条目非空
  时启动自动注入 `CLASSPATH` 环境变量
- **端口检测**：项目首页卡片展示本机全部 TCP 监听端口占用（端口号/PID/进程名，
  本项目服务配置的端口带「本项目」徽标），支持行内清理、一键清理全部、
  手动输入端口号或 PID 定向清理——所有清理操作均有确认弹窗（列出将被
  强制结束的进程），结果逐条实时反馈（成功/失败原因），系统保留进程
  （PID 0~4）后端拒绝结束
- **克隆**：项目行 ⧉（克隆整个项目含全部服务）、选中服务后顶栏「克隆」（克隆单个服务）——
  新条目 id 自动取 `原名-copy / -copy2 / …`，名称加「副本」后缀，运行态不复制（默认停止）；
  CLI 对应 `proj clone` / `svc clone`
- **右键菜单**：右键项目行弹出「一键启动全部 / 一键停止全部 / 克隆项目 / 编辑项目 / 打开终端 / 删除项目」，
  与悬停按钮（▶ ■ ⧉ ✎ ⌨）功能项一致并额外提供删除；Esc 或点击其他位置关闭；
  项目编辑（ID/名称/备注/工作空间）在右键菜单或悬停 ✎ 均可打开——ID 可改，
  项目内有运行中服务时拒绝改名，日志目录随改迁移（历史保留）；
  「删除项目」有确认弹窗，项目内服务配置一并删除（运行中拒绝、日志保留）
- **设置项**：开机自启（写 HKCU Run 注册表）、服务状态通知（异常退出弹提醒）、
  关闭行为、界面主题、**默认终端类型**（项目终端与新会话弹窗的默认项，cmd/powershell/bash/sh，
  未配置时 Windows 默认 CMD、Linux 默认 sh）——均即时生效并持久化；
  设置弹窗按「通用 / 终端 / 软件更新」分类排版
- **自动更新（项目已开源，免 Token）**：启动静默检查 GitHub Releases，发现新版本即自动
  后台预下载（官方 GitHub + gh-proxy.com/ghproxy.net/ghfast.top 代理镜像按序探测，
  自动寻找首个可用源，设置中可固定指定），左下角展示下载进度；就绪后提示重启——
  点击即原地交换程序并重启（运行中的服务不受影响，重启后自动重连）；选择取消则
  本次不重启，下次启动时自动生效；升级窗口展示版本对比/更新说明/下载进度
- **项目首页**：点击项目名打开——提交历史 / 待提交变更（可勾选提交，Git 与 SVN 均支持）/
  各服务运行日志卡（可放大全屏）。提交历史支持**区间导出**：任选两条提交「设为起 / 设为止」
  （止可取「最新」），一键**导出变更文件包**（按原目录结构拷出 + 变更清单.txt）或
  **导出补丁包 zip**（变更文件按目录结构打包，系统可直接解压；零第三方依赖），
  部署增量发布场景直接取用；CLI 对应 `vcs export` / `vcs patch`，
  省略目标路径时导出到「桌面\ServicePilot导出\」；
  **补丁包在线比对导入**：侧栏项目右键「导入补丁包」加载任意 zip 补丁
  （本工具导出的 STORE 包或第三方 DEFLATE 包均可），与当前工作副本逐文件比对——
  新增/变更/二进制/超大分类、未纳管本地修改标 ⚠ 冲突、`../` 等非法路径自动拒绝；
  行级差异红删绿增可逐行勾选，支持**整包 / 单文件 / 单变更行**三种导入粒度，
  导入按比对对齐结果重建文件（未选中的变更绝不进入结果，上下文保留当前内容）；
  二进制文件整文件替换；导入前冲突确认，导入后返回成功/失败/跳过明细；
  CLI 对应 `vcs patch-diff`（比对摘要）与 `vcs patch-import --all | --file <路径>`；提交历史与
  待提交变更**每 5 秒静默自动刷新**（内容未变不闪烁，保留勾选/提交信息/折叠状态，仅当前
  标签可见时运行，切回立即刷新）；待提交变更支持
  **平铺列表 / 树形目录**双视图（切换保留勾选，目录行可折叠并批量勾选其下文件；
  列表/树形模式持久记忆，下次打开沿用）；
  按工作区根的 `.gitignore` / `.svnignore`
  过滤未纳管（?）条目（支持 `*`、`**`、`?` 通配、`#` 注释、尾 `/` 仅目录、行首 `/` 锚定根；
  已纳管的 M/A/D 条目不受影响，避免漏提交）；
  「忽略规则」按钮可在线查看/编辑/保存（SVN 对应 .svnignore、Git 对应 .gitignore），
  保存立即生效；右键任意变更行弹出排除菜单——**精确排除 / 同名文件（任意层级）/
  同扩展名（\*.ext）/ 所在目录（其下全部）**四种模式按需选择，写入后即时刷新；
  页头「⌨ 项目终端」按钮一键在项目工作空间目录打开终端；
  **VS Code 快捷打开**（v1.0.26 起）：项目页页头「VSCode」、服务页顶栏「VSCode」（优先服务工作目录，
  未配置回退项目工作空间）、侧栏项目行快捷图标与右键菜单均可一键用 VS Code 打开对应目录，
  未绑定工作空间时置灰提示；
  侧栏项目行的**悬停快捷菜单与右键菜单**均含「⌨ 打开终端」入口（未绑定工作空间时置灰）
- **多终端命令代理执行**（侧栏 ⌨ 打开）：新建/管理/切换多个终端会话，每会话指定终端类型
  （CMD、PowerShell、Bash、sh），命令按类型经对应 shell 执行（`cmd /C`、`powershell -Command`、
  `bash -c`），语法差异由后端归一——cd 类命令被拦截改写会话工作目录（目录在会话内持久，
  cmd 的 `cd /d`、盘符切换、PowerShell 的 `Set-Location`/`sl` 均识别；相对路径
  `.\src`/`..`/裸名按会话当前目录解析，`~` 展开为主目录；输入 `cd ` 时自动提示
  下级子目录供快速选择，前缀过滤、↑↓/Tab 选用）；
  stdout/stderr 分行实时流式显示（错误行红色、系统消息斜体），命令回显 `$ 命令` 一并留档；
  **中文智能解码**：输出逐行「严格 UTF-8 → GBK 兜底」解码，中文程序/GBK 日志不再乱码
  （cmd 前置 `chcp 65001`、PS 前置输出编码设置，两端通吃）；输入框带 IME 组合守卫，
  中文输入法选字回车不会误发命令；**行内 / 多行双模式**：行内回车即执行，
  Ctrl+Enter 或「¶ 多行」进入多行编辑（Enter 换行、Ctrl+Enter 提交、Esc 返回行内），
  cmd 多行自动合并为 `&` 顺序链，PowerShell/bash/sh 保留换行分隔；
  状态栏显示执行中（PID/时长）、已完成/失败（退出码/耗时）、已终止；
  「中断」按 Job Object 整树终止 + taskkill 兜底；每会话输出历史保留 3000 行滚动查看，
  切换会话不丢历史；**项目终端**：项目首页「⌨ 项目终端」按钮或侧栏项目右键/悬停菜单的
  「⌨ 打开终端」以项目工作空间目录为起始路径打开终端（同一项目幂等复用同一会话），
  终端类型取设置中的「默认终端类型」（未配置时 Windows=CMD / Linux=sh）；
  **类型热切换**：终端工具栏下拉即换当前会话类型（执行中禁用，历史保留）；
  **真实终端观感**：输出区/输入区固定终端配色（深底浅字，双主题一致），命令回显带真实提示符
  （`D:\x>` / `PS D:\x>` / `D:\x $`）。**交互细节**：
  - 行内模式：回车即执行；↑/↓ 翻本会话命令历史（≤200 条）；Tab 不补全（无 PTY）
  - 多行模式：Ctrl+Enter 进入/提交（cmd 多行合并为 `&` 顺序链），Esc 返回行内，已输内容保留
  - 快捷键：Ctrl+C 中断执行中的命令（选区存在时放行为复制）、Ctrl+L 清屏、Ctrl+Enter 多行
  - 中文输入：IME 组合期回车为选字，不误发命令
  - 流式输出：stdout 白 / stderr 红 / 系统消息绿，≤120ms 延迟推送，自动滚动可关
  - 多标签独立：终端页与其他标签页并列共存；终端内多个会话标签输出/输入/历史/工作目录
    各自独立，后台会话命令继续运行并在切回时无缝续显
  - **管理员模式**：工具栏「🛡 管理员」复选框按会话开关（默认不勾选=普通权限）。勾选后该会话
    每条命令经 UAC 提权执行（ShellExecute runas，输出/退出码经临时文件流式回传，展示完全一致）；
    **取消 UAC 授权**时命令不执行并提示「已取消管理员授权」；提权命令无 PTY 通道故 Ctrl+C 不可用，
    「■ 中断」走强制终止（管理员进程可能拒绝普通权限应用的终止请求）；执行中禁止切换开关
- **反向代理**（项目页「⇄ 反向代理」或侧栏项目右键打开独立标签页）：本地端口监听 +
  最长前缀匹配转发（代理到上游或返回本地文件下载），未命中走兜底（直通原站或 404）；
  监听器与近期请求左右分栏可拖动调宽（比例记忆、双击复位、窄屏上下堆叠），两侧均支持
  搜索与状态/结果筛选，监听器可复制为模板；请求历史记录状态/耗时/命中来源并支持重放；
  配置支持导出 JSON 与导入（逐条校验、冲突跳过、导入后默认停用）；HTTPS 支持自签 CA
  或自定义证书，并提供 CA 证书查看与安装目录入口
- 状态灯带呼吸动画、卡片式布局、平滑过渡与悬停反馈
- 左侧服务树实时反映运行状态，点击选中即切换日志
- 启动 / 停止 / 重启 / 编辑 / 删除全按钮化，操作结果 Toast 即时反馈
- 添加 / 编辑弹窗：项目下拉、ID、名称、启动命令、工作目录、环境变量（每行 K=V）
- 日志增量渲染（0.5s）、ERROR/WARN 着色、自动滚动可关、超长自动截断；
  中文智能解码（UTF-8 → GBK 兜底，encoding_rs），GBK 编码的服务日志正常显示
- 数据目录、跨会话重连逻辑与 CLI 完全一致，GUI 与 CLI 可交替使用同一份配置
- 渲染走系统 WebView2（Chromium 内核），远程桌面与本地均流畅

## 三、命令行模式

| 模式 | 启动方式 | 说明 |
|------|----------|------|
| 交互模式 | `servicepilot`（无参数） | 进入 `ServicePilot>` 提示符，逐条敲命令 |
| 一次性命令 | `servicepilot <命令> [参数]` | 适合脚本/快捷方式，如 `servicepilot start demo/backend` |

两种模式命令完全一致。交互模式下 `logs -f` 跟读日志时**按回车退出跟读**（Ctrl+C 会直接退出工具）。

### 后台守护式运行与 GUI 协同（v1.0.5 起）

所有 `start / stop / restart` 都是**后台守护式**：命令立即返回，不占终端。

- **GUI 在运行时（推荐）**：CLI 自动把请求转交 GUI 代执行（本机 IPC，输出标注 `[GUI 代执行]`）。
  服务由 GUI 持有，跨终端稳定存活；运行状态与日志实时显示在 GUI 界面，CLI 侧
  `status` / `logs` 随时可查。这也是 AI 沙箱等受限终端（命令结束即回收整棵进程树）
  下让服务存活的唯一可靠路径——**先开 GUI，再让 CLI 启动**。
- **GUI 未运行时**：CLI 本地直启兜底（普通终端里同样跨终端存活；受限终端里进程会
  随命令结束被回收，此时应改走 GUI）。
- GUI 与 CLI 共享同一份 config/state，**任一侧启动的服务在另一侧可见、可停**；
  CLI 的 `svc add/edit` 改动即时反映到 GUI（无需重启）。

典型操作方式（以项目 `TTV3` 服务 `backend-dev` 为例）：

```bash
"F:/mytools/ServicePilot/ServicePilot.exe" start TTV3/backend-dev --wait 60  # 启动（等端口就绪）
"F:/mytools/ServicePilot/ServicePilot.exe" status                            # 查全部服务状态
"F:/mytools/ServicePilot/ServicePilot.exe" logs TTV3/backend-dev 3           # 最近 3 行日志
"F:/mytools/ServicePilot/ServicePilot.exe" stop  TTV3/backend-dev            # 停止
```

AI/脚本自行控制编译的场景（推荐工作流）：`redeploy` 一键完成「停止 → 等旧进程
真正退出 → 启动前构建 → 免构建启动 → 端口就绪等待」，任一步失败输出原因并以
**退出码 1** 结束（AI/脚本拿确定性信号，成功为 0）：

```bash
"F:/mytools/ServicePilot/ServicePilot.exe" redeploy TTV3/backend-dev --wait 90
# 外部已自行编译好（如 IDE/手工 mvn）时跳过构建：
"F:/mytools/ServicePilot/ServicePilot.exe" redeploy TTV3/backend-dev --no-build --wait 90
```

等价的手工分步操作（redeploy 就是它们的编排）：

```bash
"F:/mytools/ServicePilot/ServicePilot.exe" stop  TTV3/backend-dev                       # 停止
"F:/mytools/ServicePilot/ServicePilot.exe" svc build TTV3/backend-dev                   # 只编译
"F:/mytools/ServicePilot/ServicePilot.exe" restart TTV3/backend-dev --no-build          # 免构建重启
"F:/mytools/ServicePilot/ServicePilot.exe" start  TTV3/backend-dev --no-build --wait 60 # 免构建启动+等就绪
```

### 增量构建缓存与手动全量构建

启动前构建默认增量：以「构建命令 + 工作目录 + 源码文件快照（mtime+size）」判定变更，
快照存 `<数据>/logs/<项目>/<服务>/build-state.json`，只在构建**成功**后刷新
（构建失败不落快照，不影响下次判定）。无变更时跳过构建并在服务日志记一行
「增量构建：无变更，跳过构建」，启动结果与 toast 同样可见；
构建命令/工作目录变更、快照损坏、工作目录未配置等情况自动回退全量构建（安全侧）。

怀疑缓存误判或产物被外部改动时，手动强制全量：

```bash
svc build TTV3/backend-dev --full           # 只构建：忽略缓存强制全量
start  TTV3/backend-dev --full-build        # 启动前强制全量构建（单服务）
restart TTV3/backend-dev --full-build       # 重启前强制全量构建（单服务）
redeploy TTV3/backend-dev --full-build      # 一键重部署走强制全量
```

GUI：服务右键菜单新增「强制全量构建」（忽略增量缓存，构建中可点「停止」终止）。

### 构建互斥与 devtools 冲突规避（v1.0.8 起）

- **构建锁**：同服务的构建（启动钩子/`svc build`）互斥——进行中再触发会拒绝并提示
  持有者 PID 与开始时间；持锁进程已死（残留锁）自动接管，不会永久卡死。
- **Maven 竞态防护**：检测到系统里已有 `mvn` 进程在跑时取消本次构建（外部全量
  `mvn clean package` 与运行中服务的 spring-boot-devtools 相互作用，曾导致
  「类已被 clean 删除、尚未编完」窗口内反复重启失败直至进程退出）。
- **运行中服务拒绝构建**：`svc build` 对 RUNNING 的服务直接拒绝（提示先 stop
  或用 restart）。GUI 的启动/重启带构建钩子时本来就先停后建，不受影响。
- **GUI 免构建入口**：服务右键菜单新增「仅启动（跳过构建）/仅重启（跳过构建）」，
  与 CLI `--no-build` 同通路。

### 崩溃感知（v1.0.8 起）

- 服务进程**异常退出**（非人为停止）时 GUI 立即弹出错误告警（含 PID 与失败原因），
  不再静默消失；`status` 对异常退出的服务输出「上次为何起不来」单行摘要
  （从 svc.log 提取 `Application run failed` 后第一条 `Caused by:`）。

### 构建中 / 启动中的可终止态

启动前构建与端口就绪等待可能长达数分钟，期间服务既不是「运行中」也不是「空闲停止」。
这类中间态现在会被登记并实时同步到界面（构建期间轮询不再被锁阻塞，状态照常刷新）：

- 状态徽标显示「构建中」（琥珀）/「启动中」（蓝），侧栏状态灯快呼吸；
- 「启动 / 重启 / 删除」自动禁用，**「停止」反转为可用**——点击即终止构建进程树
  （mvn/npm 经 cmd.exe 包装，按树结束）并中止本次启动，日志追加一行终止说明；
- 一键编排（`start <项目>`）期间同样生效：停止会中止端口就绪等待，本次已拉起的
  服务按逆序回滚；
- CLI 的 `stop` 经 IPC 转发时走同一条取消通路，不会等到构建结束后才响应。

## 四、数据目录

配置与日志集中存放（目录不存在会自动创建）：

```
<data>/
├── config.json        # 项目与服务配置（自动保存，原子写入）
├── settings.json      # 应用设置（开机自启/通知/托盘行为/主题）
├── state.json         # 运行状态（重启工具后自动重连运行中的进程）
├── ipc.json           # GUI 的 IPC 端口/令牌（GUI 运行期间存在，供 CLI 转发）
└── logs/
    └── <项目>/<服务>/svc.log      # 每服务一个日志文件，5MB 轮转，保留 3 份
```

`<data>` 的确定顺序：环境变量 `SERVICEPILOT_HOME` → 系统 `%APPDATA%\ServicePilot\data\`（类 Unix: `~/.local/share/ServicePilot/data`）→ 当前目录 `servicepilot-data/`。

## 五、快速上手

```text
ServicePilot> proj add demo 演示项目 示例前后端
ServicePilot> svc add demo backend 后端 --cmd "java -Dfile.encoding=UTF-8 -jar D:/apps/demo/target/app.jar --server.port=8080" --dir D:/apps/demo/target --port 8080
ServicePilot> svc add demo frontend 前端 --cmd "npm.cmd run dev" --dir D:/apps/demo/web --env NODE_OPTIONS=--openssl-legacy-provider --deps backend
ServicePilot> start demo              # ★ 一键启动：先启 backend，等 8080 端口就绪，再启 frontend
ServicePilot> status                  # 状态总览（含 PORT 列）
ServicePilot> logs -f demo/backend    # 跟读后端日志（按回车退出）
ServicePilot> stop demo               # 一键停止（按依赖逆序）
```

服务地址支持**前缀匹配**：`start de/back` 等价于 `start demo/backend`（唯一匹配即可）。

### 一键启动编排（start <项目> / start --all）

- **启动顺序**：按 `--deps` 依赖做拓扑排序（检测未知依赖与循环依赖），同层按 `--order` 权重（小者先），再按声明顺序
- **就绪判定**：配置了 `--port` 的服务，启动后轮询端口直到监听（`--wait` 秒，默认 30）；
  未配置端口的只做进程存活观察（800ms）
- **失败处理**：任一服务启动失败（拉起失败/进程即退/端口未就绪/端口被占用/项目内端口冲突）
  都会给出明确错误，并**自动回滚**——逆序停止本次已拉起的服务；先前已在运行的服务不受影响
- **一键停止**：`stop <项目>` / `stop --all` 按依赖逆序停止

## 六、命令一览

```
项目管理
  proj add <id> [名称] [备注]             添加项目
  proj edit <id> [名称] [备注]            编辑项目显示信息（id 不可变，省略的字段保留）
  proj clone <id> [新id]                  克隆项目（含全部服务，新项目默认全部停止）
  proj rm <id>                            删除项目（运行中服务须先停止）
  proj show <id>                          项目与服务详情（含运行状态）
服务管理
  svc add <项目> <id> <名称> --cmd <启动命令> [--dir <工作目录>] [--env K=V]...
        [--port <端口>] [--order <n>] [--deps <id,id,...>] [--wait <秒>]
        [--build <构建命令>] [--build-timeout <秒>] [--classpath <a;b;c>]
  svc edit <项目> <id> [字段...]          编辑服务配置（省略保留，传空清除）
  svc build <项目>/<服务> | <项目> [--full]
                                          只执行启动前构建（不启动服务；默认增量，
                                          无变更跳过；--full 强制全量；
                                          运行中服务拒绝构建；同服务并发互斥）
  svc clone <项目> <id> [新id]            克隆服务（命令/目录/环境/端口/依赖全保留）
  svc rm <项目> <id>                      删除服务
  svc show <项目> <id>                    查看服务配置与状态
  svc mv <项目> <id> up|down              服务上移/下移（界面顺序与启动顺序同步）
端口检测
  ports list [项目]                       TCP 监听端口总览（占用行含 PID/进程名）
  ports kill-port <端口> [--yes]          清理占用指定端口的进程
  ports kill-pid <PID> [--yes]            按 PID 强制结束进程
运行控制
  start   <项目>/<服务> | <项目> | --all [--wait <秒>] [--no-build] [--full-build]
                                          启动（<项目> = 一键启动编排，失败自动回滚；
                                          单服务加 --wait 则轮询端口就绪后返回；
                                          --no-build 跳过启动前构建、--full-build 强制
                                          全量构建，仅单服务；默认增量，无变更自动跳过）
  stop    <项目>/<服务> | <项目> | --all  停止（<项目> = 依赖逆序一键停止）
  restart <项目>/<服务> | <项目> | --all [--no-build] [--full-build]
                                          重启（--no-build 跳过 / --full-build 强制全量，
                                          仅单服务）
  status / list                           全部服务状态总览表（含 PORT 列）
日志
  logs <项目>/<服务> [行数]               查看最近日志（默认 50 行；logs x/y 3 = 最近 3 行）
  logs -f <项目>/<服务> [行数]            跟读日志（交互模式按回车退出）
其他
  save                                    立即保存配置
  help / version / exit
```

## 七、配置文件格式（config.json）

> 以下 CLI 小节同样适用于 GUI——两者共享 config.json / state.json / logs。

```json
{
  "projects": [
    {
      "id": "demo",
      "name": "演示项目",
      "remark": "示例前后端",
      "services": [
        {
          "id": "backend",
          "name": "后端",
          "command": "java -Dfile.encoding=UTF-8 -jar D:/x/app.jar --server.port=8080",
          "workdir": "D:/x/target",
          "env": { "JAVA_HOME": "C:/Java/jdk17" },
          "port": 8080,
          "depends_on": [],
          "order": 0,
          "wait_secs": null,
          "build_command": "mvn clean package -DskipTests",
          "build_timeout_secs": null,
          "classpath": ["D:/x/target/app.jar", "D:/x/target/lib/*"]
        },
        {
          "id": "frontend",
          "name": "前端",
          "command": "npm.cmd run dev",
          "workdir": "D:/x/ui",
          "env": { "NODE_OPTIONS": "--openssl-legacy-provider" },
          "port": null,
          "depends_on": ["backend"],
          "order": 0,
          "wait_secs": null
        }
      ]
    }
  ]
}
```

- `port`：就绪检测端口（一键启动时等待该端口监听才算成功，并显示在 status 表 PORT 列）
- `depends_on`：依赖的服务 id 列表（一键启动先启依赖；拓扑排序 + 循环/未知依赖检测）
- `order`：同层启动顺序权重，小者先（默认 0，再按声明顺序）
- `wait_secs`：端口就绪等待秒数（默认 30；仅配置了 port 时生效）
- 旧配置文件没有这些字段也能正常加载（全部可选）
- `command`：整串启动命令，支持引号包裹含空格的参数。需要 shell 语法（`&&`、重定向）时写
  `cmd /c "cd /d D:/x && npm run dev"`（Linux/macOS 写 `sh -c "..."`）。
- 直接编辑文件也行：改完在工具里执行 `save` 前先关闭工具，或重启工具加载。
  文件损坏时启动会自动备份为 `config.json.bad-<时间戳>` 并以空配置继续。

## 八、设计说明（模块划分）

```
src/
├── lib.rs             核心库入口（CLI 与 GUI 共用）
├── store.rs           配置模型与 JSON 持久化（临时文件 + rename 原子写、损坏备份）
├── manager.rs         服务生命周期：spawn、启动前构建、Windows Job Object 进程树终止、
│                      状态轮询、跨会话重连、classpath 扫描
├── orchestrate.rs     一键启动编排：依赖拓扑排序、端口就绪轮询、失败逆序回滚
├── activity.rs        进行中任务登记（构建中/启动中），供界面展示与「停止」取消，
│                      独立短锁——不持有 Manager 锁，长任务期间状态照常可读
├── logsink.rs         日志：5MB×3 轮转（启动时检查）、tail / 增量 follow / read_since
├── ipc.rs             CLI → 常驻 GUI 的本机遥控（单行 JSON over TCP + ipc.json 令牌）
├── ports.rs           TCP 监听端口枚举与占用清理（netstat / taskkill）
├── vcs.rs             Git / SVN 提交历史/待提交变更/区间导出（svn 走 --xml 规避 GBK）、忽略规则编辑
├── patch.rs           补丁包在线比对导入：zip 解析（STORE/DEFLATE）、行级 diff 对齐与按行应用
├── util.rs            命令拆分（引号感知）、数据目录定位、时长格式化、表格打印、颜色
├── main.rs            CLI 入口（REPL / 一次性子命令）
├── commands.rs        CLI 命令实现
├── repl.rs            交互循环
└── bin/
    └── servicepilot-egui.rs GUI 入口（egui/eframe 备用版，--features egui-gui）
src-tauri/            Tauri 图形化管理台（正式 GUI）
├── src/main.rs        IPC 命令层：overview/start/stop/restart/read_log/增删改/排序
│                       + 终端会话命令（term_*，含 term_open_project 项目终端）+ 托盘、关窗拦截与窗口状态恢复
├── src/term.rs        终端会话代理执行：多会话管理（项目终端幂等绑定）、按类型经 shell 执行、
│                       stdout/stderr 流式事件推送、cd 语法归一、Job Object 整树中断
├── src/settings.rs    应用设置（settings.json 读写、开机自启注册表）
├── src/updater.rs     自更新：多源探测（官方 GitHub + 代理镜像自动寻找可用源）+
│                       预下载暂存（<data>/update/）+ 左下角提醒重启替换
├── src/window_state.rs 窗口状态持久化（位置/尺寸/最大化，多显示器可见性校验回退）
├── src/webview_watchdog.rs 渲染进程挂死自愈（心跳 + 重载冷却/预算）
├── tauri.conf.json    窗口与打包配置（WebView2、暗色、1220×800、禁用原生拖放）
├── capabilities/      Tauri v2 能力声明
└── icons/             应用图标（icon.ico 多尺寸 / tray.png 托盘专用）
web/                  Tauri 前端（Vue 3 + Arco Design + Vite 构建产物 dist/）
├── src/App.vue       应用骨架（侧栏 + 多标签页宿主 + 全局弹窗）
├── src/components/   视图组件（服务页 / 项目首页 / 终端面板 / 各弹窗）
├── src/stores/       全局状态层（轮询 / 动作 / 标签页 / 终端会话）
├── src/lib/          纯函数层（日志级别 / ANSI 解析 / 进度折叠 / 模糊匹配，node 可单测）
└── tests/run.mjs     纯函数单测（npm test）
ui/                   旧版原生 JS 前端（已被 web/ 取代，保留作迁移参考，可安全删除）
scripts/package.ps1   发布目录组装（前端构建 + 编译 + 部署改名 + 附文档，不动 data/）
```

关键机制：

- **进程树终止**：Windows 用 Job Object（纯 Win32 调用，不依赖 taskkill），
  子进程及其所有后代一锅端；Unix 侧子进程独立进程组 + `kill -9 -pgid`。
  Job 挂载失败时（如父进程已在其他 Job 中）自动降级：taskkill 整树 → 直杀，三级兜底。
- **日志链路**：子进程 stdout/stderr 直接重定向到日志文件（追加模式），
  与工具进程生命周期完全解耦——工具退出后服务照常运行并继续写日志，无管道断裂问题。
  每次启动时检查轮转（5MB，保留 3 份历史）。GUI 通过 read_since 增量读取。
- **跨会话重连**：运行 PID 记入 `state.json`；工具重启时探测进程仍存活则重连
  （可 stop 可看日志），已死则清理。
- **异常处理**：所有 IO/解析错误均以 `✘` 提示行返回，不 panic；启动失败会提示
  程序不存在/PATH 问题；配置损坏自动备份重建。

## 九、已知边界

- 工具退出后运行中的服务**不会**被关闭（守护式设计），下次启动自动重连；如需全停执行 `stop --all`。
- 日志文件为子进程原生输出（无时间戳前缀）；轮转发生在服务启动时，运行期间不轮转。
- `logs -f` 在一次性命令模式下会一直跟随到 Ctrl+C。
- **webpack 进度单行刷新**：跟读时 `[webpack.Progress]` 行（含 `<s>` 杂散前缀/控制字符）
  自动剥前缀并解析摘要，用 `\r` 回行首原地覆盖（空格补齐擦残留、按终端宽度截断、
  显式 flush），进度序列期间不输出换行；普通日志行到来或退出跟读时补 `\n` 收尾。
  历史尾部（tail 预热）中的进度行直接过滤。
- 服务状态刷新是拉取式（执行命令时轮询），无后台定时器；进程被外部杀掉后状态在下一次 `status` 时更新。
- **构建中/启动中的「停止」语义是取消本次启动**：不产生运行态服务，构建进程树被终止并
  在日志追加一行说明；取消后原启动请求以错误返回（对调用方即为「没起来」）。
- **发布目录需脚本组装**：`cargo build --release` 的产物名（`servicepilot-tauri.exe`）
  与部署名不同，且不含使用说明文档，一律走 `scripts/package.ps1`。
- **终端会话是逻辑终端（无 PTY）**：每条命令经对应 shell 一次性执行，`cd` 被拦截改写
  会话目录（等效持久），但 shell 内的临时环境变量/函数等不跨命令保留；
  进度条类单行刷新输出（`\r` 覆盖型）按行缓冲，会延迟到命令结束一并显示；
  会话与输出历史仅存内存（重启 GUI 清空）；bash 依赖系统 PATH 中的 Git Bash/WSL。
