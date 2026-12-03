#requires -Version 5.1
<#
.SYNOPSIS
    组装 ServicePilot 发布目录（等价于 F:\mytools\ServicePilot 的结构）。

.DESCRIPTION
    合并版：CLI 与 GUI 已合并为单个 exe（src-tauri 构建的 servicepilot-tauri.exe，
    无参数/gui 启动 GUI、cli 进 REPL、其余参数走一次性 CLI 子命令）。
    cargo build --release 把产物写到 src-tauri/target/ 且文件名是小写的 cargo 包名；
    发布目录还需要改名为 ServicePilot.exe、附带使用说明、并保留便携 data/。
    这一步原先靠手工完成，本脚本固化它。

    注意：本脚本从不删除、也不覆盖 data/（便携配置目录，内含 config.json / logs / state.json）。

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package.ps1
    # 输出到 build\<版本号>\（如 build\1.0.10\）

.EXAMPLE
    # 只组装、不重新编译
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package.ps1 -SkipBuild
#>
[CmdletBinding()]
param(
    # 输出目录，相对路径按仓库根目录解析；留空则默认 build\<版本号>\（如 build\1.0.10\）
    [string]$OutDir = '',
    # 跳过 cargo build，直接用现有产物组装
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
if (-not (Test-Path (Join-Path $root 'Cargo.toml'))) {
    throw "仓库根目录识别失败（$root 下没有 Cargo.toml）"
}

# ---- 版本号：以根 Cargo.toml 为准 ----
$verLine = Select-String -Path (Join-Path $root 'Cargo.toml') -Pattern '^\s*version\s*=\s*"([^"]+)"' |
    Select-Object -First 1
if (-not $verLine) { throw 'Cargo.toml 中未找到 version 字段' }
$version = $verLine.Matches[0].Groups[1].Value
Write-Host "ServicePilot v$version" -ForegroundColor Cyan

# ---- 输出目录：未指定时默认 build\<版本号>\ ----
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path 'build' $version
}

# ---- 编译（合并版：只编译 src-tauri，CLI 逻辑在核心库中一并编入） ----
if (-not $SkipBuild) {
    Write-Host '[1/3] 构建前端 (Vue 3 + Arco Design)...' -ForegroundColor Gray
    $webDir = Join-Path $root 'web'
    if (-not (Test-Path (Join-Path $webDir 'package.json'))) { throw "缺少前端工程目录: $webDir" }
    if (-not (Test-Path (Join-Path $webDir 'node_modules'))) {
        Write-Host '  首次构建：安装前端依赖 (npm install)...' -ForegroundColor Gray
        Push-Location $webDir
        try { npm install --no-audit --no-fund; if ($LASTEXITCODE -ne 0) { throw 'npm install 失败' } }
        finally { Pop-Location }
    }
    Push-Location $webDir
    try { npm run build; if ($LASTEXITCODE -ne 0) { throw '前端构建失败 (npm run build)' } }
    finally { Pop-Location }
    if (-not (Test-Path (Join-Path $webDir 'dist\index.html'))) { throw '前端构建产物缺失: web/dist/index.html' }

    Write-Host '[2/3] 编译合并版单文件 (release, custom-protocol)...' -ForegroundColor Gray
    # 必须启用 custom-protocol（tauri CLI 会自动加，直连 cargo 不会）：
    # 缺它时前端资源不内嵌，exe 启动加载 devUrl → 「localhost 拒绝连接」
    & cargo build --release --features custom-protocol --manifest-path (Join-Path $root 'src-tauri\Cargo.toml')
    if ($LASTEXITCODE -ne 0) { throw "合并版编译失败（exit $LASTEXITCODE）" }
}
else {
    Write-Host '[1/3] 跳过前端构建与编译（-SkipBuild）' -ForegroundColor Gray
}

# ---- 定位产物 ----
$exeSrc = Join-Path $root 'src-tauri\target\release\servicepilot-tauri.exe'
if (-not (Test-Path $exeSrc)) { throw "缺少构建产物: $exeSrc" }

# ---- 组装目录 ----
Write-Host '[3/3] 组装发布目录...' -ForegroundColor Gray
if (-not [System.IO.Path]::IsPathRooted($OutDir)) {
    $OutDir = Join-Path $root $OutDir
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

# 部署改名：cargo 包名 -> 发布名（README §一「部署命名约定」）
$dst = Join-Path $OutDir 'ServicePilot.exe'
try {
    Copy-Item -LiteralPath $exeSrc -Destination $dst -Force
    $mb = [math]::Round((Get-Item $dst).Length / 1MB, 2)
    Write-Host ("  + {0}  {1} MB" -f 'ServicePilot.exe', $mb) -ForegroundColor Green
}
catch {
    throw "写入 ServicePilot.exe 失败：$($_.Exception.Message)（若目标程序正在运行，请先退出再打包）"
}

# 合并版残留清理：旧布局的 ServicePilot-GUI.exe 功能已并入单文件，存在则移除
# （运行中被锁定时仅提示，不阻断打包）
$legacyGui = Join-Path $OutDir 'ServicePilot-GUI.exe'
if (Test-Path $legacyGui) {
    try {
        Remove-Item -LiteralPath $legacyGui -Force -Confirm:$false
        Write-Host '  - ServicePilot-GUI.exe 已移除（旧布局残留，功能已并入 ServicePilot.exe）' -ForegroundColor DarkGray
    }
    catch {
        Write-Warning "ServicePilot-GUI.exe 未能删除（可能正在运行），请退出后手动移除旧布局残留"
    }
}

# ---- 使用说明（不在仓库内，只在部署目录里，缺失时明确提示）----
$docNames = @('ServicePilot-使用说明.md', '更新说明.md')
$docDirs = @($root, (Join-Path $root 'docs'))
foreach ($n in $docNames) {
    $found = $null
    foreach ($d in $docDirs) {
        $cand = Join-Path $d $n
        if (Test-Path $cand) { $found = $cand; break }
    }
    if ($found) {
        Copy-Item -LiteralPath $found -Destination (Join-Path $OutDir $n) -Force
        Write-Host "  + $n" -ForegroundColor Green
    }
    elseif ($n -eq 'ServicePilot-使用说明.md') {
        Write-Warning "仓库内没有 $n，发布目录将缺少使用说明（该文档目前只存在于部署目录，建议纳入仓库 docs/）"
    }
}

# ---- data/ 保护 ----
$dataDir = Join-Path $OutDir 'data'
if (Test-Path $dataDir) {
    Write-Host '  = data/ 已存在，保持原样未改动（便携配置不参与打包）' -ForegroundColor Yellow
}
else {
    Write-Host '  i data/ 未创建，首次启动时自动生成空配置；升级已有安装请勿覆盖其 data/' -ForegroundColor Yellow
}

Write-Host ''
Write-Host "完成：$OutDir" -ForegroundColor Cyan
