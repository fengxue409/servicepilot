//! 配置数据模型与 JSON 持久化（原子写 + 损坏自动备份）。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct ServiceCfg {
    pub id: String,
    pub name: String,
    /// 启动命令（整串，含参数）。需要 shell 语法时写 `cmd /c "..."`
    pub command: String,
    #[serde(default)]
    pub workdir: String,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// 期望监听端口：配置了则一键启动时等待端口就绪才算成功（可选）
    #[serde(default)]
    pub port: Option<u16>,
    /// 依赖的服务 id：一键启动时先于本服务启动（可选，多值）
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// 同层启动顺序权重，小者先（默认 0，再按配置声明顺序）
    #[serde(default)]
    pub order: i32,
    /// 端口就绪等待秒数（默认 30，仅 port 配置时生效）
    #[serde(default)]
    pub wait_secs: Option<u64>,
    /// 启动前构建命令（可选）：非空时启动服务前先同步执行（如 mvn package），
    /// 退出码非 0 或超时则不启动；构建输出写入该服务日志
    #[serde(default)]
    pub build_command: String,
    /// 构建超时秒数（默认 600，仅 build_command 非空时生效）
    #[serde(default)]
    pub build_timeout_secs: Option<u64>,
    /// Classpath 条目（可选）：非空时启动时自动注入 CLASSPATH 环境变量
    /// （Windows 分号连接，覆盖 env 同名项）；GUI 支持扫描工作区 jar 一键填充
    #[serde(default)]
    pub classpath: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Project {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub remark: String,
    #[serde(default)]
    pub services: Vec<ServiceCfg>,
    /// 绑定的工作空间（本地工作目录）：版本历史/待提交变更查询的根目录（可选）
    #[serde(default)]
    pub workdir: Option<String>,
    /// 项目级反向代理监听器（v1.0.17 起；旧配置无此字段 → 空）
    #[serde(default)]
    pub proxy_listeners: Vec<crate::proxy::ProxyListener>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct ConfigData {
    #[serde(default)]
    pub projects: Vec<Project>,
}

pub struct Store {
    pub path: PathBuf,
    pub data: ConfigData,
    /// 加载时的告警（如配置损坏已备份），由调用方打印
    pub warning: Option<String>,
}

impl Store {
    /// 从数据目录加载 config.json；不存在则创建空配置
    pub fn load(dir: &std::path::Path) -> Store {
        let path = dir.join("config.json");
        if !path.exists() {
            return Store { path, data: ConfigData::default(), warning: None };
        }
        match fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<ConfigData>(&text) {
                Ok(data) => Store { path, data, warning: None },
                Err(e) => {
                    let bak = path.with_extension(format!("json.bad-{}", chrono::Local::now().format("%Y%m%d%H%M%S")));
                    let _ = fs::rename(&path, &bak);
                    Store {
                        path,
                        data: ConfigData::default(),
                        warning: Some(format!("配置文件解析失败（{}），已备份到 {} 并以空配置启动", e, bak.display())),
                    }
                }
            },
            Err(e) => Store {
                path,
                data: ConfigData::default(),
                warning: Some(format!("配置文件读取失败（{}），以空配置启动", e)),
            },
        }
    }

    /// 原子保存：先写临时文件再改名覆盖
    pub fn save(&self) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let text = serde_json::to_string_pretty(&self.data).map_err(|e| format!("配置序列化失败: {}", e))?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, text).map_err(|e| format!("写入临时配置失败: {}", e))?;
        // Windows 上 rename 覆盖已存在文件会失败，先删旧文件
        if self.path.exists() {
            let _ = fs::remove_file(&self.path);
        }
        fs::rename(&tmp, &self.path).map_err(|e| format!("配置落盘失败: {}", e))?;
        Ok(())
    }

    pub fn find_project(&self, id: &str) -> Option<&Project> {
        self.data.projects.iter().find(|p| p.id == id)
    }

    pub fn find_project_mut(&mut self, id: &str) -> Option<&mut Project> {
        self.data.projects.iter_mut().find(|p| p.id == id)
    }

    /// 按前缀找唯一项目；**精确 id 优先**（否则 src 与其克隆 src-copy 互为前缀，src 会变多义）；
    /// 无精确匹配时前缀唯一即可，0 个或多个匹配返回 Err（带候选提示）
    pub fn resolve_project(&self, spec: &str) -> Result<&Project, String> {
        if let Some(p) = self.data.projects.iter().find(|p| p.id == spec) {
            return Ok(p);
        }
        let m: Vec<&Project> = self.data.projects.iter().filter(|p| p.id.starts_with(spec)).collect();
        match m.len() {
            1 => Ok(m[0]),
            0 => Err(format!("未找到项目 \"{}\"", spec)),
            _ => Err(format!(
                "项目 \"{}\" 有多个前缀匹配: {}",
                spec,
                m.iter().map(|p| p.id.as_str()).collect::<Vec<_>>().join(", ")
            )),
        }
    }

    /// 上移/下移服务：同项目内交换相邻声明位置，并把 order 归一为 0..n
    /// —— 界面顺序（声明顺序）与启动顺序（(order, 声明下标)）永远一致
    pub fn move_service(&mut self, proj: &str, svc: &str, up: bool) -> Result<(), String> {
        let i = self
            .find_project(proj)
            .ok_or_else(|| format!("未找到项目 \"{}\"", proj))?
            .services
            .iter()
            .position(|s| s.id == svc)
            .ok_or_else(|| format!("项目 {} 下未找到服务 \"{}\"", proj, svc))?;
        if up && i == 0 {
            return Err("已在最顶部".into());
        }
        if !up && i + 1 >= self.find_project(proj).unwrap().services.len() {
            return Err("已在最底部".into());
        }
        self.move_service_to(proj, svc, if up { i - 1 } else { i + 1 })
    }

    /// 把服务移动到同项目内目标下标（「移除后语义」：先取出再插入，越界自动收敛），
    /// order 归一为 0..n。拖动排序用。
    pub fn move_service_to(&mut self, proj: &str, svc: &str, index: usize) -> Result<(), String> {
        let p = self
            .find_project_mut(proj)
            .ok_or_else(|| format!("未找到项目 \"{}\"", proj))?;
        let i = p
            .services
            .iter()
            .position(|s| s.id == svc)
            .ok_or_else(|| format!("项目 {} 下未找到服务 \"{}\"", proj, svc))?;
        let cfg = p.services.remove(i);
        p.services.insert(index.min(p.services.len()), cfg);
        for (idx, s) in p.services.iter_mut().enumerate() {
            s.order = idx as i32;
        }
        self.save()
    }

    /// 把项目移动到目标下标（「移除后语义」，越界自动收敛）。项目无 order 字段，数组序即显示序。
    pub fn move_project_to(&mut self, id: &str, index: usize) -> Result<(), String> {
        let i = self
            .data
            .projects
            .iter()
            .position(|p| p.id == id)
            .ok_or_else(|| format!("未找到项目 \"{}\"", id))?;
        let p = self.data.projects.remove(i);
        self.data.projects.insert(index.min(self.data.projects.len()), p);
        self.save()
    }

}

/// 克隆命名规则：`{base}-copy`、`{base}-copy2`、`{base}-copy3`……直到与 existing 不冲突；
/// base 过长时截断，保证总长 ≤64（与 valid_id 上限一致）
pub fn unique_clone_id(existing: &[String], base: &str) -> String {
    let mk = |n: u32| {
        let suffix = if n == 1 { "-copy".to_string() } else { format!("-copy{}", n) };
        let room = 64usize.saturating_sub(suffix.len());
        format!("{}{}", base.chars().take(room).collect::<String>(), suffix)
    };
    let mut n = 1;
    loop {
        let cand = mk(n);
        if !existing.iter().any(|s| s == &cand) {
            return cand;
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_cfg_backward_compat_without_build_fields() {
        // 旧版本配置（无 build_command/build_timeout_secs）必须能解析，默认空=不构建
        let old = r#"{"id":"a","name":"A","command":"java -jar x.jar"}"#;
        let cfg: ServiceCfg = serde_json::from_str(old).unwrap();
        assert_eq!(cfg.build_command, "");
        assert_eq!(cfg.build_timeout_secs, None);
        assert!(cfg.classpath.is_empty());
        // 新字段序列化往返
        let cfg2: ServiceCfg = serde_json::from_str(
            r#"{"id":"b","name":"B","command":"c","build_command":"mvn package","build_timeout_secs":120}"#,
        )
        .unwrap();
        assert_eq!(cfg2.build_command, "mvn package");
        assert_eq!(cfg2.build_timeout_secs, Some(120));
    }

    #[test]
    fn clone_id_rules() {        assert_eq!(unique_clone_id(&[], "app"), "app-copy");
        assert_eq!(unique_clone_id(&["app-copy".into()], "app"), "app-copy2");
        assert_eq!(unique_clone_id(&["app-copy".into(), "app-copy2".into()], "app"), "app-copy3");
        // 冲突判定精确匹配，不影响相似 id
        assert_eq!(unique_clone_id(&["app-copyx".into()], "app"), "app-copy");
        // 超长截断到 64
        let long = "x".repeat(70);
        assert_eq!(unique_clone_id(&[], &long).len(), 64);
    }

    #[test]
    fn resolve_project_prefers_exact_id() {
        let mut st = Store { path: PathBuf::from("unused"), data: ConfigData::default(), warning: None };
        st.data.projects.push(Project { id: "src".into(), name: "源".into(), remark: String::new(), services: vec![], workdir: None, proxy_listeners: Vec::new() });
        st.data.projects.push(Project { id: "src-copy".into(), name: "副本".into(), remark: String::new(), services: vec![], workdir: None, proxy_listeners: Vec::new() });
        // 精确命中不被前缀多义拦截
        assert_eq!(st.resolve_project("src").unwrap().id, "src");
        assert_eq!(st.resolve_project("src-copy").unwrap().id, "src-copy");
        // 前缀仍可用于唯一匹配
        assert_eq!(st.resolve_project("src-c").unwrap().id, "src-copy");
        assert!(st.resolve_project("sr").is_err(), "sr 同时前缀匹配两个，应报多义");
    }

    fn svc(id: &str, order: i32) -> ServiceCfg {
        ServiceCfg {
            id: id.into(),
            name: id.into(),
            command: "x".into(),
            workdir: String::new(),
            env: BTreeMap::new(),
            port: None,
            depends_on: vec![],
            order,
            wait_secs: None,
            build_command: String::new(),
            build_timeout_secs: None,
            classpath: vec![],
        }
    }

    fn store_with_svcs(dir_name: &str, ids: &[&str]) -> Store {
        // path 指向独立临时目录：move_service 内部会 save()（原子写），并发测试不能共享文件
        let dir = std::env::temp_dir().join(dir_name);
        let _ = fs::create_dir_all(&dir);
        let mut st =
            Store { path: dir.join("config.json"), data: ConfigData::default(), warning: None };
        let mut p = Project { id: "t".into(), name: "T".into(), remark: String::new(), services: vec![], workdir: None, proxy_listeners: Vec::new() };
        for id in ids {
            p.services.push(svc(id, 0)); // order 全 0：模拟历史数据，靠 move 归一
        }
        st.data.projects.push(p);
        st
    }

    #[test]
    fn move_service_swaps_and_normalizes_order() {
        let mut st = store_with_svcs("sp-store-move-1", &["a", "b", "c"]);
        // a、b 乱设 order 模拟历史脏数据
        st.find_project_mut("t").unwrap().services[0].order = 5;
        st.find_project_mut("t").unwrap().services[1].order = 9;

        st.move_service("t", "c", true).unwrap(); // c 上移到 b 前
        let ids: Vec<&str> = st.find_project("t").unwrap().services.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["a", "c", "b"]);
        // order 归一为 0..n：声明顺序 = 启动权重
        let orders: Vec<i32> = st.find_project("t").unwrap().services.iter().map(|s| s.order).collect();
        assert_eq!(orders, [0, 1, 2]);

        // 下移回去
        st.move_service("t", "c", false).unwrap();
        let ids: Vec<&str> = st.find_project("t").unwrap().services.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "c"]);
    }

    #[test]
    fn move_service_boundary_and_errors() {
        let mut st = store_with_svcs("sp-store-move-2", &["a", "b"]);
        assert!(st.move_service("t", "a", true).unwrap_err().contains("顶部"));
        assert!(st.move_service("t", "b", false).unwrap_err().contains("底部"));
        assert!(st.move_service("t", "nope", true).unwrap_err().contains("未找到服务"));
        assert!(st.move_service("noproj", "a", true).unwrap_err().contains("未找到项目"));
        // 边界操作不改变顺序
        let ids: Vec<&str> = st.find_project("t").unwrap().services.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
    }

    #[test]
    fn move_service_to_clamps_and_normalizes() {
        let mut st = store_with_svcs("sp-store-move-3", &["a", "b", "c", "d"]);
        // 移到末尾（越界收敛）
        st.move_service_to("t", "a", 99).unwrap();
        let ids: Vec<&str> = st.find_project("t").unwrap().services.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["b", "c", "d", "a"]);
        // 移回开头
        st.move_service_to("t", "a", 0).unwrap();
        let ids: Vec<&str> = st.find_project("t").unwrap().services.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "c", "d"]);
        let orders: Vec<i32> = st.find_project("t").unwrap().services.iter().map(|s| s.order).collect();
        assert_eq!(orders, [0, 1, 2, 3]);
        // 不存在的服务/项目
        assert!(st.move_service_to("t", "nope", 0).is_err());
        assert!(st.move_service_to("noproj", "a", 0).is_err());
    }

    #[test]
    fn move_project_to_reorders_and_clamps() {
        let mut st = Store { path: PathBuf::from("unused"), data: ConfigData::default(), warning: None };
        for id in ["p1", "p2", "p3"] {
            st.data.projects.push(Project { id: id.into(), name: id.into(), remark: String::new(), services: vec![], workdir: None, proxy_listeners: Vec::new() });
        }
        // p1 移到最后（越界收敛）
        st.move_project_to("p1", 99).unwrap();
        let ids: Vec<&str> = st.data.projects.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["p2", "p3", "p1"]);
        // p1 移到开头
        st.move_project_to("p1", 0).unwrap();
        let ids: Vec<&str> = st.data.projects.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["p1", "p2", "p3"]);
        assert!(st.move_project_to("nope", 0).is_err());
    }
}
