<template>
  <a-modal v-model:visible="m.visible" title="设置" :width="m.enlarged ? 1080 : 680" unmount-on-close
           :footer="true" @before-open="loadState">
    <template #header>
      <div style="display: flex; align-items: center; gap: 8px">
        <span>设置</span>
        <a-button size="mini" @click="m.enlarged = !m.enlarged" title="放大 / 还原窗口">⛶</a-button>
      </div>
    </template>
    <div class="settings-layout">
      <nav class="settings-nav" title="点击快速定位到对应分区">
        <button v-for="cat in CATS" :key="cat.id" :class="{ active: activeCat === cat.id }"
                @click="scrollToCat(cat.id)">{{ cat.label }}</button>
      </nav>
      <div ref="listEl" class="settings-list" @scroll="onListScroll">
        <div id="cat-general" class="set-cat">通用</div>
        <div class="set-row">
          <div class="set-info">
            <div class="set-name">开机自启</div>
            <div class="set-desc">登录 Windows 后自动启动 ServicePilot（不会自动启动服务）</div>
          </div>
          <a-switch :model-value="!!s.auto_start" @change="(v) => save({ auto_start: v })" />
        </div>
        <div class="set-row">
          <div class="set-info">
            <div class="set-name">服务状态通知</div>
            <div class="set-desc">服务异常退出时在界面内弹出提醒</div>
          </div>
          <a-switch :model-value="!!s.notify" @change="(v) => save({ notify: v })" />
        </div>
        <div class="set-row">
          <div class="set-info">
            <div class="set-name">退出时终止所有服务</div>
            <div class="set-desc">退出应用时自动停止全部运行中的服务；应用崩溃或被强杀时同样终止，不留残留进程</div>
          </div>
          <a-switch :model-value="!!s.kill_on_exit" @change="onKillOnExit" />
        </div>
        <div class="set-row">
          <div class="set-info">
            <div class="set-name">关闭时最小化到托盘</div>
            <div class="set-desc">关闭窗口后保留在系统托盘，服务继续运行；从托盘菜单可彻底退出</div>
          </div>
          <a-switch :model-value="!!s.close_to_tray" @change="(v) => save({ close_to_tray: v })" />
        </div>
        <div class="set-row">
          <div class="set-info">
            <div class="set-name">界面主题</div>
            <div class="set-desc">切换即时生效，选择会被记住</div>
          </div>
          <a-radio-group type="button" size="small" :model-value="s.theme" @change="(v) => save({ theme: v })">
            <a-radio value="dark">深色</a-radio>
            <a-radio value="light">亮色</a-radio>
          </a-radio-group>
        </div>
        <div class="set-row">
          <div class="set-info">
            <div class="set-name">视觉效果</div>
            <div class="set-desc">环境光背景与毛玻璃卡片，即时生效。「自动」跟随系统"减少透明度"偏好；显卡较弱或远程桌面时建议关闭</div>
          </div>
          <a-radio-group type="button" size="small" :model-value="fxMode" @change="onFx">
            <a-radio value="auto">自动</a-radio>
            <a-radio value="on">开启</a-radio>
            <a-radio value="off">关闭</a-radio>
          </a-radio-group>
        </div>

        <div id="cat-terminal" class="set-cat">终端</div>
        <div class="set-row">
          <div class="set-info">
            <div class="set-name">默认终端类型</div>
            <div class="set-desc">「项目终端」按钮与新会话弹窗的默认终端；可随时在会话中单独切换</div>
          </div>
          <a-select :model-value="s.term_default_kind || 'cmd'" style="width: 200px"
                    @change="(v) => save({ term_default_kind: v })">
            <a-option value="cmd">CMD（Windows 命令提示符）</a-option>
            <a-option value="powershell">PowerShell</a-option>
            <a-option value="bash">Bash（Git Bash / WSL）</a-option>
            <a-option value="sh">sh</a-option>
          </a-select>
        </div>
        <div class="set-row col">
          <div class="set-info">
            <div class="set-name">Git Bash 路径</div>
            <div class="set-desc">
              留空自动检测（注册表 → 常见安装目录 → PATH）；手动填写优先于自动检测，可填 bash.exe 或 Git 安装根目录
            </div>
          </div>
          <div class="gitbash-ops">
            <a-input v-model="gitBash" size="small" placeholder="留空 = 自动检测" style="flex: 1" @change="onGitBashChange" />
            <a-button size="mini" :loading="detecting" @click="detectGitBash" title="重新扫描注册表与常见安装目录">检测</a-button>
            <a-button size="mini" @click="clearGitBash" title="清除手动配置，回到自动检测">清除</a-button>
          </div>
          <div class="gitbash-state" :class="gbClass">{{ gbStatus }}</div>
        </div>
        <div v-for="k in TERM_PATH_KINDS" :key="k" class="set-row col">
          <div class="set-info">
            <div class="set-name">{{ kindLabel(k) }} 路径</div>
            <div class="set-desc">{{ kindDesc(k) }}</div>
          </div>
          <div class="gitbash-ops">
            <a-input v-model="tp[k].input" size="small" spellcheck="false" style="flex: 1"
                     :placeholder="kindPlaceholder(k)" @change="onTermPathChange(k)" />
            <a-button size="mini" :loading="tp[k].detecting" @click="detectTermPath(k)"
                      :title="`自动检测系统中的 ${kindLabel(k)} 可执行文件`">检测</a-button>
            <a-button size="mini" @click="clearTermPath(k)" :title="`清除 ${kindLabel(k)} 手动配置，回到系统默认`">清除</a-button>
          </div>
          <div class="gitbash-state" :class="tp[k].cls">{{ tp[k].status }}</div>
        </div>

        <div id="cat-update" class="set-cat">软件更新</div>
        <div class="set-row repo-row">
          <div class="set-info">
            <div class="set-name">软件仓库</div>
            <div class="set-desc">源码、问题反馈与版本发布记录</div>
            <div v-if="repoUrl" class="repo-url mono">{{ repoUrl }}</div>
          </div>
          <a-button size="mini" type="primary" title="在系统默认浏览器中打开仓库页面" @click="openRepo">
            打开仓库 ↗
          </a-button>
        </div>
        <div class="set-row">
          <div class="set-info">
            <div class="set-name">更新源</div>
            <div class="set-desc">自动模式按序探测自定义镜像（已配置时）、官方 GitHub 与代理镜像，首个可用者胜出；手动指定后固定使用该源</div>
          </div>
          <a-select :model-value="s.update_source || 'auto'" style="width: 200px"
                    @change="(v) => save({ update_source: v })">
            <a-option value="auto">自动（寻找可用源）</a-option>
            <a-option value="official">官方 GitHub</a-option>
            <a-option value="gh-proxy.com">代理 gh-proxy.com</a-option>
            <a-option value="custom">自定义镜像…</a-option>
          </a-select>
        </div>
        <div v-if="(s.update_source || 'auto') === 'custom'" class="set-row col">
          <div class="set-info">
            <div class="set-name">自定义镜像地址</div>
            <div class="set-desc">填任意 gh-proxy 类加速服务的前缀地址（如自部署 gh-proxy、moeyy 等），API 与安装包下载都会经它中转</div>
          </div>
          <div class="gitbash-ops">
            <a-input v-model="mirrorInput" size="small" spellcheck="false" placeholder="https://your-mirror.example.com/"
                     style="flex: 1" @change="onMirrorChange" />
          </div>
          <div class="gitbash-state" :class="mirrorCls">{{ mirrorStatus }}</div>
        </div>
        <div class="set-row">
          <div class="set-info">
            <div class="set-name">新版本下次启动自动生效</div>
            <div class="set-desc">新版本下载就绪后：开启 = 下次启动自动替换并重启；关闭 = 只在左下角提示，由你手动点击替换。下载过程两种模式都一样自动；在左下角点「取消」则总是顺延到下次启动生效</div>
          </div>
          <a-switch :model-value="s.update_auto_apply !== false" @change="(v) => save({ update_auto_apply: v })" />
        </div>
        <div class="set-row">
          <div class="set-info">
            <div class="set-name">软件更新</div>
            <div class="set-desc">{{ updDesc }}</div>
          </div>
          <div class="upd-actions">
            <a-button size="mini" :loading="checking" @click="checkUpdate">检查更新</a-button>
            <a-button v-if="store.latestUpdate?.has_update" type="primary" size="mini" status="success"
                      @click="modals.upgrade.visible = true">下载并更新</a-button>
          </div>
        </div>
      </div>
    </div>
    <template #footer>
      <a-button @click="m.visible = false">关闭</a-button>
    </template>
  </a-modal>
</template>

<script setup>
import { computed, reactive, ref } from "vue";
import { invoke } from "../../lib/ipc.js";
import { store, modals, toast, saveSettings, effectsMode, applyEffects } from "../../stores/store.js";

const m = modals.settings;
const s = computed(() => store.settings || {});
// 模板统一走 save(patch)：委托 store.saveSettings（失败 toast、主题应用均在内部处理）
function save(patch) {
  return saveSettings(patch);
}
// 视觉效果偏好：localStorage 来源，弹窗卸载重挂时重读；选中后同步回 ref 以驱动单选组
const fxMode = ref(effectsMode());
function onFx(v) {
  applyEffects(v);
  fxMode.value = effectsMode();
}
const CATS = [
  { id: "cat-general", label: "通用" },
  { id: "cat-terminal", label: "终端" },
  { id: "cat-update", label: "软件更新" },
];
const activeCat = ref("cat-general");
const listEl = ref(null);

// Git Bash 路径
const gitBash = ref("");
const gbStatus = ref("检测中…");
const gbClass = ref("");
const detecting = ref(false);
const checking = ref(false);

// ---------------- 其他终端路径（cmd/powershell/sh；bash 由 Git Bash 配置管理，交互对齐 Git Bash） ----------------
const TERM_PATH_KINDS = ["cmd", "powershell", "sh"];
const kindLabel = (k) => ({ cmd: "CMD", powershell: "PowerShell", sh: "sh" }[k] || k);
const kindPlaceholder = (k) => ({ cmd: "留空 = 系统默认 cmd", powershell: "留空 = 系统 PowerShell", sh: "留空 = PATH 上的 sh" }[k] || "留空 = 使用系统默认");
const kindDesc = (k) =>
  ({
    cmd: "留空使用系统默认 cmd；可指定其他 cmd.exe 完整路径，手动填写优先于系统默认",
    powershell: "留空使用系统 Windows PowerShell；可指定 pwsh.exe（PowerShell 7）等其他可执行文件",
    sh: "留空使用 PATH 上的 sh；可指定 msys2 / msys 的 sh.exe 完整路径",
  }[k] || "留空使用系统默认；手动填写优先，需为可执行文件完整路径");
// 每类一行：输入框内容 + 状态行（样式/交互与 Git Bash 一致）
const tp = reactive({});
for (const k of TERM_PATH_KINDS) tp[k] = { input: "", status: "检测中…", cls: "", detecting: false };

function syncTermPaths() {
  for (const k of TERM_PATH_KINDS) {
    tp[k].input = s.value.term_paths?.find((e) => e.kind === k)?.path || "";
  }
}

// 把某类型的配置写回 term_paths 列表（空路径 = 移除该条），整体保存
async function saveTermKind(kind, path) {
  const list = [
    ...(s.value.term_paths || []).filter((e) => e.kind !== kind),
    ...(path ? [{ id: 0, kind, path }] : []),
  ].map((e, i) => ({ id: i + 1, kind: e.kind, path: e.path }));
  const ok = await saveSettings({ term_paths: list });
  if (ok) syncTermPaths();
  return ok;
}

function renderTermPathState(k, info) {
  const t = tp[k];
  t.cls = "";
  if (!info) {
    t.status = "无法读取状态";
    t.cls = "err";
    return;
  }
  if (info.error) {
    t.status = info.error;
    t.cls = "err";
    return;
  }
  if (info.source === "manual" && info.path) {
    t.status = `手动配置生效：${info.path}`;
    t.cls = "ok";
    return;
  }
  // 未配置：与 Git Bash 一致，自动检测并回显路径
  if (info.detected) {
    t.status = `自动检测：${info.detected}`;
    t.cls = "ok";
  } else {
    t.status = `未检测到 ${kindLabel(k)}：新建终端时使用系统默认，可手动指定路径`;
    t.cls = "warn";
  }
}

async function refreshTermPathState(k) {
  try {
    renderTermPathState(k, await invoke("term_path_info", { kind: k }));
  } catch (_) {
    renderTermPathState(k, null);
  }
}

async function detectTermPath(k) {
  tp[k].detecting = true;
  try {
    const found = await invoke("term_path_detect", { kind: k });
    if (found) {
      tp[k].input = found;
      toast(`已检测到 ${kindLabel(k)}：${found}（回车确认或直接点其他项保存）`, false);
    } else {
      toast(`未检测到 ${kindLabel(k)}，请手动指定可执行文件路径`, true);
    }
  } catch (e) {
    toast("检测失败: " + e, true);
  } finally {
    tp[k].detecting = false;
    await refreshTermPathState(k);
  }
}

async function clearTermPath(k) {
  tp[k].input = "";
  const ok = await saveTermKind(k, "");
  if (ok) toast(`${kindLabel(k)} 已清除手动配置，回到系统默认`, false);
  await refreshTermPathState(k);
}

async function onTermPathChange(k) {
  const raw = (tp[k].input || "").trim();
  if (!raw) return clearTermPath(k);
  // 先校验再落库：无效路径不入配置（与 Git Bash 行为一致）
  try {
    const norm = await invoke("term_path_validate", { path: raw });
    tp[k].input = norm;
    const ok = await saveTermKind(k, norm);
    if (ok) toast(`${kindLabel(k)} 路径已保存`, false);
  } catch (err) {
    toast(`${kindLabel(k)} 路径无效: ${err}`, true);
    tp[k].input = s.value.term_paths?.find((e) => e.kind === k)?.path || "";
  }
  await refreshTermPathState(k);
}
// 仓库地址取自后端（Cargo.toml 的 repository，单一来源），前端不重复硬编码
const repoUrl = ref("");

async function loadState() {
  gitBash.value = s.value.git_bash_path || "";
  syncTermPaths();
  mirrorInput.value = s.value.update_custom_mirror || "";
  mirrorStatus.value = mirrorInput.value ? `当前镜像：${mirrorInput.value}` : "未配置";
  mirrorCls.value = mirrorInput.value ? "ok" : "warn";
  try {
    repoUrl.value = await invoke("repo_url");
  } catch (_) {
    repoUrl.value = "";
  }
  await refreshGitBashState();
  for (const k of TERM_PATH_KINDS) await refreshTermPathState(k);
}

async function openRepo() {
  try {
    await invoke("open_repo_url");
  } catch (err) {
    toast(`打开仓库页面失败：${err}`, true);
  }
}

// ---------------- 自定义镜像前缀（后端 norm_mirror 做最终归一，这里只做即时回显） ----------------
const mirrorInput = ref("");
const mirrorStatus = ref("");
const mirrorCls = ref("");
function normMirrorClient(v) {
  let t = String(v || "").trim().replace(/^"+|"+$/g, "");
  if (!t) return "";
  if (!/^https?:\/\//i.test(t)) t = "https://" + t;
  return t.endsWith("/") ? t : t + "/";
}
async function onMirrorChange() {
  const norm = normMirrorClient(mirrorInput.value);
  mirrorInput.value = norm;
  const ok = await save({ update_custom_mirror: norm });
  if (ok) {
    mirrorStatus.value = norm ? `镜像已保存：${norm}` : "已清除：自动模式只探测内置源";
    mirrorCls.value = norm ? "ok" : "warn";
  }
}

const updDesc = computed(() => {
  const u = store.latestUpdate;
  if (!u) return "发现新版本会自动后台下载，左下角显示进度，完成后提示重启生效";
  return u.has_update
    ? `发现新版本 v${u.latest}（当前 v${u.current}，来自 ${u.source}）`
    : `当前版本 v${u.current} 已是最新（来自 ${u.source}）`;
});

async function onKillOnExit(v) {
  const ok = await saveSettings({ kill_on_exit: v });
  if (ok) {
    toast(
      v
        ? "已开启：退出应用时将自动停止全部运行中的服务（对当前已运行的服务立即生效）"
        : "已关闭：正常退出不再停止服务；完全解除退出保护需重启应用",
      false,
    );
  }
}

// ---------------- Git Bash ----------------
function renderGbState(info) {
  gbClass.value = "";
  if (!info) {
    gbStatus.value = "无法读取状态";
    gbClass.value = "err";
    return;
  }
  if (info.error) {
    gbStatus.value = `配置无效：${info.error}（修正或清除后生效）`;
    gbClass.value = "err";
    return;
  }
  if (info.source === "manual" && info.path) {
    gbStatus.value = `手动配置生效：${info.path}`;
    gbClass.value = "ok";
    return;
  }
  if (info.source === "auto" && info.path) {
    gbStatus.value = `自动检测：${info.path}`;
    gbClass.value = "ok";
    return;
  }
  gbStatus.value = "未检测到 Git Bash：Bash 会话将使用 PATH 上的 bash（可能是 WSL）；可手动指定路径";
  gbClass.value = "warn";
}
async function refreshGitBashState() {
  try {
    renderGbState(await invoke("term_git_bash_info"));
  } catch (_) {
    renderGbState(null);
  }
}
async function detectGitBash() {
  detecting.value = true;
  try {
    const found = await invoke("term_git_bash_detect");
    if (found) {
      gitBash.value = found;
      toast(`已检测到 Git Bash：${found}（回车确认或直接点其他项保存）`, false);
    } else {
      toast("未检测到 Git Bash，请手动指定 bash.exe 路径", true);
    }
  } catch (e) {
    toast("检测失败: " + e, true);
  } finally {
    detecting.value = false;
    await refreshGitBashState();
  }
}
async function clearGitBash() {
  gitBash.value = "";
  const ok = await saveSettings({ git_bash_path: "" });
  if (ok) toast("已清除手动配置，回到自动检测", false);
  await refreshGitBashState();
}
async function onGitBashChange() {
  const raw = gitBash.value.trim();
  if (!raw) return clearGitBash();
  // 先校验再落库：无效路径不入配置
  try {
    const norm = await invoke("term_git_bash_validate", { path: raw });
    gitBash.value = norm;
    const ok = await saveSettings({ git_bash_path: norm });
    if (ok) toast("Git Bash 路径已保存", false);
  } catch (err) {
    toast("路径无效: " + err, true);
    gitBash.value = s.value.git_bash_path || "";
  }
  await refreshGitBashState();
}

async function checkUpdate() {
  checking.value = true;
  try {
    store.latestUpdate = await invoke("check_update");
    if (store.latestUpdate.has_update) modals.upgrade.visible = true;
    else toast(`当前已是最新版本 v${store.latestUpdate.current}`, false);
  } catch (err) {
    toast(`检查更新失败：${err}`, true);
  } finally {
    checking.value = false;
  }
}

// ---------------- 分区导航 ----------------
function scrollToCat(id) {
  activeCat.value = id;
  document.getElementById(id)?.scrollIntoView({ behavior: "smooth", block: "start" });
}
function onListScroll() {
  const list = listEl.value;
  if (!list) return;
  const lr = list.getBoundingClientRect();
  let cur = CATS[0].id;
  for (const c of CATS) {
    const el = document.getElementById(c.id);
    if (el && el.getBoundingClientRect().top - lr.top <= 16) cur = c.id;
  }
  activeCat.value = cur;
}
</script>
