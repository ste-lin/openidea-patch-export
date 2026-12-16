//! PatchExport — OpenIDEA 增量补丁导出插件（Maven 项目）。
//!
//! 所有入口都打开同一个「PatchExport」面板，在一页里选完：来源（未提交改动 /
//! 某个提交 / 多个提交号）、要导出的文件（默认全选）、目录结构、是否压缩、
//! 是否带源码、输出目录（都记住上次的值），点「导出」即可。
//!
//! 入口：
//! - Git Log 里复制提交号（可多个）或改动文件名 → ⌘⌥⇧X
//! - Git 分支右键：该分支最新一次提交，或 HEAD 相对该分支的改动
//! - 项目树右键：选中的文件 / 目录
//! - Tools 菜单 / ⇧⌘A：PatchExport: 导出增量补丁
//!
//! 注：OpenIDEA 插件 API（截至 1.23）没有 Git Log 提交行、改动文件列表的
//! 右键扩展点，所以用剪贴板衔接（见 l0ng-ai/openidea#10646）。
//! OpenIDEA 不显示命令返回的文字，也不显示「权限拒绝」类错误，
//! 所以结果和失败原因一律由插件自己弹通知。

use openidea_plugin::host::{self, Project};
use openidea_plugin::views::{Body, Button, Field, FieldValue, View, ViewEvent, Viewport, Views};
use openidea_plugin::{Error, Invocation, NotificationAction, NotificationLevel, Plugin, register_plugin};

const EXPORT_SCRIPT: &str = include_str!("export.sh");

/// 文件从哪来
enum Base {
    /// 在面板里选（默认：有未提交改动就用它，否则最近一次提交）
    Ask,
    /// 已经确定的基准（WORKTREE / COMMIT:<rev> / COMMITS:<a b> / RANGE:<ref>）
    Given(String),
    /// 项目树里选中的文件，不走 git
    Selection(Vec<String>),
    /// 剪贴板：提交号（可多个）或文件名
    Clipboard,
}

const VIEW: &str = "export";

/// 目录结构：脚本用的值、面板上显示的说明（压缩 / 不压缩）
const STRUCTURES: [(&str, &str, &str); 3] = [
    ("classes", "classes.zip，包里直接是 com/…", "classes 文件夹，里面直接是 com/…"),
    ("webinf", "WEB-INF.zip，包里是 classes/com/…", "WEB-INF 文件夹，里面是 classes/com/…"),
    ("package", "patch.zip，包里直接是 com/…，Web 资源放根目录", "patch 文件夹，com/… 和 Web 资源放根目录"),
];

/// 拼回脚本：第一个参数是段数，随后是各段，再后面是给脚本的参数
const BOOTSTRAP: &str = r#"n=$1; shift; s=; while [ "$n" -gt 0 ]; do s="$s$1"; shift; n=$((n-1)); done; eval "$s""#;

/// 按字节切段，不切断 UTF-8 字符
fn script_chunks(script: &str, max: usize) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = script;
    while !rest.is_empty() {
        let mut end = rest.len().min(max);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        out.push(&rest[..end]);
        rest = &rest[end..];
    }
    out
}

/// 面板里等待导出的一批文件
struct Pending {
    /// 来源说明，例如「提交 a1b2c3d」
    source: String,
    /// 后端仓库目录（不走 git 的来源才有）
    repo: Option<String>,
    files: Vec<String>,
    checked: Vec<bool>,
    /// 来源下拉（只有从面板 / Tools 打开时有）：基准标识、显示文字
    bases: Vec<(String, String)>,
    base: Option<String>,
    /// 没有文件时的说明
    note: Option<String>,
}

#[derive(Default)]
struct PatchExport {
    pending: Option<Pending>,
    settings: Option<Settings>,
    /// 提交号输入框里的文字
    hashes: String,
}

/// 导出设置（都记住，下次作默认值）
struct Settings {
    structure: String,
    zip: bool,
    source: bool,
    outdir: String,
}

impl Settings {
    fn load(project: Option<&Project>) -> Self {
        let root = project.and_then(|p| p.root().ok()).unwrap_or_else(|| ".".into());
        Self {
            structure: remembered("last.structure").unwrap_or_else(|| "classes".into()),
            zip: remembered("last.zip").map_or(true, |v| v == "yes"),
            source: remembered("last.source").is_some_and(|v| v == "yes"),
            outdir: remembered("last.outdir").unwrap_or(root),
        }
    }

    fn save(&self) {
        remember("last.structure", &self.structure);
        remember("last.zip", yes_no(self.zip));
        remember("last.source", yes_no(self.source));
        remember("last.outdir", &self.outdir);
    }
}

fn yes_no(v: bool) -> &'static str {
    if v { "yes" } else { "no" }
}

/// 剪贴板 / 输入框里的内容全是提交号（7–40 位十六进制）时，返回这些提交号
fn commit_hashes(text: &str) -> Option<Vec<String>> {
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';' || c == '，')
        .filter(|w| !w.is_empty())
        .collect();
    let ok = !words.is_empty()
        && words.iter().all(|w| (7..=40).contains(&w.len()) && w.chars().all(|c| c.is_ascii_hexdigit()));
    ok.then(|| {
        let mut out: Vec<String> = Vec::new();
        for w in words {
            if !out.iter().any(|o| o == w) {
                out.push(w.to_string());
            }
        }
        out
    })
}

/// 提示用户并结束本次命令。
fn tell(message: &str) -> Result<Option<String>, Error> {
    host::notify(NotificationLevel::Warning, "PatchExport", message);
    Ok(None)
}

/// 把基准标识翻成人话，用在提示里
fn describe_base(base: &str) -> String {
    let short = |r: &str| {
        r.trim_start_matches("refs/heads/").trim_start_matches("refs/remotes/").to_string()
    };
    match base.split_once(':') {
        Some(("COMMIT", "HEAD")) => "最近一次提交".into(),
        Some(("COMMIT", r)) if r.starts_with("refs/") => format!("分支 {} 的最新一次提交", short(r)),
        Some(("COMMIT", r)) => format!("提交 {}", r.chars().take(10).collect::<String>()),
        Some(("RANGE", r)) => format!("HEAD 相对分支 {} 的改动", short(r)),
        Some(("AUTO", r)) => r.to_string(),
        _ => "未提交的改动".into(),
    }
}

/// 记住的选项放在插件自己的存储里；读写失败不影响导出
fn remembered(key: &str) -> Option<String> {
    host::storage::get(key).ok().flatten()
}

fn remember(key: &str, value: &str) {
    let _ = host::storage::set(key, value);
}

/// 脚本输出里的 `REPO=` 行和文件行
fn split_repo(out: &str) -> (Option<String>, Vec<String>) {
    let mut repo = None;
    let mut rest = Vec::new();
    for line in out.lines().filter(|l| !l.is_empty()) {
        match line.strip_prefix("REPO=") {
            Some(r) => repo = Some(r.to_string()),
            None => rest.push(line.to_string()),
        }
    }
    (repo, rest)
}

impl PatchExport {
    /// 跑内置脚本到结束。用 `host::start` 而不是 `run_process`：
    /// 一次调用默认只有 5 秒，开着任务时 60 秒且每次汇报都会续上；
    /// 每秒汇报一次进度，取消按钮也能真的停掉进程。
    fn run_script(
        &self,
        project: &Project,
        args: &[&str],
        stdin: Option<&str>,
        repo: Option<&str>,
        task: Option<&host::Task>,
    ) -> Result<String, Error> {
        let local;
        let task = match task {
            Some(t) => t,
            None => {
                local = host::begin_task("PatchExport", true);
                local.report(0, None, Some("读取 Git 改动…"));
                &local
            }
        };
        // OpenIDEA 限制每个进程参数最多 4096 字节，脚本比这大：切成几段传进去，
        // 由一小段引导代码拼回来再 eval，后面的参数照常给脚本用
        let chunks = script_chunks(EXPORT_SCRIPT, 4000);
        let mut cmd = host::Command::new("sh")
            .arg("-c")
            .arg(BOOTSTRAP)
            .arg("patch-export")
            .arg(&chunks.len().to_string());
        for c in &chunks {
            cmd = cmd.arg(c);
        }
        for a in args {
            cmd = cmd.arg(a);
        }
        if let Some(repo) = repo {
            cmd.env.push(("PATCH_REPO".into(), repo.into()));
        }
        let child = host::start(&cmd, Some(project))?;
        if let Some(text) = stdin {
            child.write(text)?;
        }
        child.close_stdin()?;

        let mut stdout = String::new();
        let mut stderr = String::new();
        let status = loop {
            let chunk = child.wait(500)?;
            stdout.push_str(&chunk.stdout);
            stderr.push_str(&chunk.stderr);
            if let Some(status) = chunk.status {
                break status;
            }
            if task.is_cancelled() {
                let _ = child.kill();
                return Err(Error::Cancelled);
            }
            let last = stdout.lines().last().unwrap_or("处理中…");
            task.report(0, None, Some(last));
        };
        if status == 0 {
            Ok(stdout)
        } else {
            let detail = format!("{}\n{}", stdout.trim(), stderr.trim());
            Err(Error::Failed(detail.trim().to_string()))
        }
    }

    /// 根据来源算出文件，放进面板并打开面板
    fn open(&mut self, ctx: &Invocation, base: Base) -> Result<(), Error> {
        let project = ctx.project().ok_or_else(|| Error::Failed("没有打开的项目".into()))?;
        if self.settings.is_none() {
            self.settings = Some(Settings::load(Some(&project)));
        }
        let pending = match base {
            Base::Selection(paths) => {
                if paths.is_empty() {
                    tell("没有选中文件")?;
                    return Ok(());
                }
                let out = self.run_script(&project, &["expand"], Some(&paths.join("\n")), None, None)?;
                let (repo, files) = split_repo(&out);
                let repo = repo.ok_or_else(|| Error::Failed("没找到所选文件所在的 Maven 项目".into()))?;
                let note = files.is_empty().then(|| "所选目录里没有文件".to_string());
                Pending::new("项目树里选中的文件".into(), Some(repo), files, note)
            }
            Base::Clipboard => {
                let text = host::read_clipboard()?.text.unwrap_or_default();
                if text.trim().is_empty() {
                    tell("剪贴板是空的。请先在 Git Log 里复制提交号（可多个），或在右侧改动文件列表里选中文件按 ⌘C，再按 ⌘⌥⇧X。")?;
                    return Ok(());
                }
                match commit_hashes(&text) {
                    Some(hashes) => {
                        self.hashes = hashes.join(" ");
                        self.list_base(&project, &format!("COMMITS:{}", self.hashes), Vec::new())?
                    }
                    None => self.match_names(&project, &text)?,
                }
            }
            Base::Given(b) => self.list_base(&project, &b, Vec::new())?,
            Base::Ask => {
                let bases = self.bases(&project)?;
                let mut p = self.list_base(&project, "WORKTREE", bases.clone())?;
                if p.files.is_empty() {
                    if let Some(key) = bases.get(1).map(|(k, _)| k.clone()) {
                        p = self.list_base(&project, &key, bases)?;
                    }
                }
                p
            }
        };
        self.pending = Some(pending);
        host::reveal_view(VIEW)?;
        host::refresh_view(VIEW);
        Ok(())
    }

    /// 来源下拉：未提交的改动 + 最近 30 条提交
    fn bases(&self, project: &Project) -> Result<Vec<(String, String)>, Error> {
        let log = self.run_script(project, &["commits"], None, None, None)?;
        let mut bases = vec![("WORKTREE".to_string(), "未提交的改动".to_string())];
        bases.extend(log.lines().filter_map(|line| {
            let (hash, label) = line.split_once('\t')?;
            Some((format!("COMMIT:{hash}"), label.to_string()))
        }));
        Ok(bases)
    }

    /// 按基准列改动文件
    fn list_base(&self, project: &Project, base: &str, bases: Vec<(String, String)>) -> Result<Pending, Error> {
        let out = self.run_script(project, &["list", base], None, None, None)?;
        let (repo, lines) = split_repo(&out);
        let mut outside = 0usize;
        let mut missing = Vec::new();
        let mut files = Vec::new();
        for line in lines {
            if let Some(n) = line.strip_prefix("OUTSIDE=") {
                outside = n.trim().parse().unwrap_or(0);
            } else if let Some(m) = line.strip_prefix("MISSING=") {
                missing.push(m.to_string());
            } else {
                files.push(line);
            }
        }
        let what = match base.strip_prefix("COMMITS:") {
            Some(list) => format!("提交 {list}"),
            None => describe_base(base),
        };
        let repo_dir = repo.unwrap_or_default();
        let mut notes = Vec::new();
        if !missing.is_empty() {
            notes.push(format!("这些提交号在后端仓库 {repo_dir} 里找不到：{}", missing.join("、")));
        }
        if files.is_empty() {
            notes.push(if outside > 0 && missing.is_empty() {
                format!("{what}没有改到后端 Maven 项目 {repo_dir} 里的文件（有 {outside} 个改动在它外面，比如前端）。")
            } else {
                format!("{what}在后端 Maven 项目 {repo_dir} 里没有改动文件（已删除的文件不算）。")
            });
        }
        let note = (!notes.is_empty()).then(|| notes.join("\n"));
        let mut p = Pending::new(what, None, files, note);
        if !bases.is_empty() {
            p.bases = bases;
            p.base = Some(base.to_string());
        }
        Ok(p)
    }

    /// 按文件名 / 路径匹配（Git Log 改动列表 ⌘C 复制出来的）
    fn match_names(&self, project: &Project, text: &str) -> Result<Pending, Error> {
        let out = self.run_script(project, &["match"], Some(text), None, None)?;
        let (repo, lines) = split_repo(&out);
        let (missing, files): (Vec<String>, Vec<String>) =
            lines.into_iter().partition(|l| l.starts_with("MISSING="));
        let missing: Vec<&str> = missing.iter().map(|m| m.trim_start_matches("MISSING=")).collect();
        let note = (!missing.is_empty())
            .then(|| format!("这些在后端项目 {} 里找不到，已跳过：{}", repo.clone().unwrap_or_default(), missing.join("、")));
        Ok(Pending::new("剪贴板里的文件".into(), repo, files, note))
    }

    fn do_export(&mut self, ctx: &Invocation) -> Result<(), Error> {
        let project = ctx.project().ok_or_else(|| Error::Failed("没有打开的项目".into()))?;
        let Some(p) = &self.pending else {
            tell("还没有要导出的文件")?;
            return Ok(());
        };
        let selected: Vec<&str> =
            p.files.iter().zip(&p.checked).filter(|(_, c)| **c).map(|(f, _)| f.as_str()).collect();
        if selected.is_empty() {
            tell("没有勾选任何文件")?;
            return Ok(());
        }
        let s = self.settings.get_or_insert_with(|| Settings::load(Some(&project)));
        s.save();
        let (structure, zip, outdir, source) = (s.structure.clone(), s.zip, s.outdir.clone(), s.source);
        let args = ["export", structure.as_str(), yes_no(zip), outdir.as_str(), yes_no(source)];

        let task = host::begin_task("导出增量补丁", true);
        task.report(0, None, Some("Maven 编译并收集 class…"));
        let summary = self.run_script(&project, &args, Some(&selected.join("\n")), p.repo.as_deref(), Some(&task))?;
        drop(task);

        // 脚本最后一行 RESULT_PATH=<路径>，用于通知按钮定位文件
        let (result_path, body) = match summary.rsplit_once("RESULT_PATH=") {
            Some((before, path)) => (Some(path.trim().to_string()), before.trim().to_string()),
            None => (None, summary.trim().to_string()),
        };
        match &result_path {
            Some(path) => {
                let action = NotificationAction::new("在文件管理器中显示", "reveal-result").argument(path.clone());
                let _ = host::notify_with_actions(NotificationLevel::Info, "增量补丁已导出", &body, &[action]);
            }
            None => host::notify(NotificationLevel::Info, "增量补丁已导出", &body),
        }
        Ok(())
    }

    fn on_event(&mut self, event: ViewEvent, ctx: &Invocation) -> Result<(), Error> {
        match event {
            ViewEvent::Button(id) => match id.as_str() {
                "export" => self.do_export(ctx)?,
                "clipboard" => self.open(ctx, Base::Clipboard)?,
                "commits" => self.open(ctx, Base::Ask)?,
                "browse" => {
                    let s = self.settings.get_or_insert_with(|| Settings::load(ctx.project().as_ref()));
                    if let Some(dir) = host::pick_directory("选择补丁输出目录", Some(&s.outdir))? {
                        s.outdir = dir;
                        s.save();
                    }
                }
                "all" | "none" => {
                    if let Some(p) = &mut self.pending {
                        p.checked.iter_mut().for_each(|c| *c = id == "all");
                    }
                }
                _ => {}
            },
            ViewEvent::Field(key, value) => {
                let on = value == "true";
                if let Some(i) = key.strip_prefix("f:").and_then(|i| i.parse::<usize>().ok()) {
                    if let Some(c) = self.pending.as_mut().and_then(|p| p.checked.get_mut(i)) {
                        *c = on;
                    }
                } else if key == "base" {
                    let project = ctx.project().ok_or_else(|| Error::Failed("没有打开的项目".into()))?;
                    let bases = self.pending.as_ref().map(|p| p.bases.clone()).unwrap_or_default();
                    if let Some((b, _)) = bases.iter().find(|(_, label)| *label == value).cloned() {
                        self.pending = Some(self.list_base(&project, &b, bases)?);
                    }
                } else if key == "hashes" {
                    self.hashes = value.clone();
                    if let Some(hashes) = commit_hashes(&value) {
                        let project = ctx.project().ok_or_else(|| Error::Failed("没有打开的项目".into()))?;
                        self.hashes = hashes.join(" ");
                        let bases = self.pending.as_ref().map(|p| p.bases.clone()).unwrap_or_default();
                        let mut p = self.list_base(&project, &format!("COMMITS:{}", self.hashes), Vec::new())?;
                        p.bases = bases;
                        self.pending = Some(p);
                    }
                } else {
                    let s = self.settings.get_or_insert_with(|| Settings::load(ctx.project().as_ref()));
                    match key.as_str() {
                        "structure" => {
                            if let Some((k, _, _)) = STRUCTURES.iter().find(|(_, z, d)| *z == value || *d == value) {
                                s.structure = k.to_string();
                            }
                        }
                        "zip" => s.zip = on,
                        "source" => s.source = on,
                        "outdir" => s.outdir = value.trim().to_string(),
                        _ => return Ok(()),
                    }
                    s.save();
                }
            }
            _ => return Ok(()),
        }
        host::refresh_view(VIEW);
        Ok(())
    }

    fn render_view(&mut self, ctx: &Invocation) -> View {
        let s = self.settings.get_or_insert_with(|| Settings::load(ctx.project().as_ref()));
        let toolbar = |v: View, can_export: bool| {
            v.button(Button::new("export", "导出").icon("run").enabled(can_export))
                .button(Button::new("clipboard", "读取剪贴板").icon("add"))
                .button(Button::new("commits", "按提交选择").icon("refresh"))
                .button(Button::new("all", "全选"))
                .button(Button::new("none", "全不选"))
                .button(Button::new("browse", "选择输出目录…").icon("settings"))
        };
        let mut fields = Vec::new();
        let (checked, total) = match &self.pending {
            Some(p) => (p.checked.iter().filter(|c| **c).count(), p.files.len()),
            None => (0, 0),
        };
        match &self.pending {
            None => fields.push(Field::new(
                "help",
                "说明",
                FieldValue::readonly_text(
                    "在 Git Log 里复制提交号（可多个）或改动文件名，按 ⌘⌥⇧X；\n\
                     或在下面粘贴提交号；或点上方「按提交选择」。\n\
                     分支右键、项目树右键也会打开这里。",
                    true,
                ),
            )),
            Some(p) => {
                if !p.bases.is_empty() {
                    let labels: Vec<String> = p.bases.iter().map(|(_, l)| l.clone()).collect();
                    let current = p
                        .base
                        .as_ref()
                        .and_then(|b| p.bases.iter().find(|(k, _)| k == b))
                        .map(|(_, l)| l.clone())
                        .unwrap_or_else(|| "（按提交号）".into());
                    let mut options = labels;
                    if p.base.is_none() {
                        options.insert(0, current.clone());
                    }
                    fields.push(Field::new("base", "来源", FieldValue::Choice(options, current)));
                } else {
                    fields.push(Field::new("source", "来源", FieldValue::label(&p.source)));
                }
            }
        }
        fields.push(Field::new(
            "hashes",
            "提交号（可多个，空格分隔）",
            FieldValue::Text(self.hashes.clone()),
        ));
        if let Some(p) = &self.pending {
            if let Some(note) = &p.note {
                fields.push(Field::new("note", "提示", FieldValue::readonly_text(note, true)));
            }
            if total > 0 {
                fields.push(Field::new("count", "文件", FieldValue::label(&format!("已选 {checked} / {total} 个"))));
            }
            for (i, (f, c)) in p.files.iter().zip(&p.checked).enumerate() {
                fields.push(Field::new(&format!("f:{i}"), f, FieldValue::Checkbox(*c)));
            }
        }
        let current = STRUCTURES
            .iter()
            .find(|(k, _, _)| *k == s.structure)
            .unwrap_or(&STRUCTURES[0]);
        let pick = |t: &(&str, &str, &str)| if s.zip { t.1.to_string() } else { t.2.to_string() };
        fields.push(Field::new(
            "structure",
            "目录结构",
            FieldValue::Choice(STRUCTURES.iter().map(pick).collect(), pick(current)),
        ));
        fields.push(Field::new("zip", "压缩成 zip（同名旧包会被覆盖）", FieldValue::Checkbox(s.zip)));
        fields.push(Field::new("source", "附带 .java 源码（放在 src/ 下）", FieldValue::Checkbox(s.source)));
        fields.push(Field::new("outdir", "输出目录", FieldValue::Text(s.outdir.clone())));

        let status = if total > 0 {
            format!("已选 {checked} / {total} 个文件 · 输出到 {}", s.outdir)
        } else {
            format!("输出到 {}", s.outdir)
        };
        toolbar(View::new(Body::Form(fields)), checked > 0).status(&status)
    }
}

impl Pending {
    fn new(source: String, repo: Option<String>, files: Vec<String>, note: Option<String>) -> Self {
        let checked = vec![true; files.len()];
        Self { source, repo, files, checked, bases: Vec::new(), base: None, note }
    }
}

/// 失败原因由插件自己弹通知（IDE 对「权限拒绝」类错误不弹）
fn report(result: Result<(), Error>) {
    match result {
        Ok(()) | Err(Error::Cancelled) => {}
        Err(e) => {
            let message = match e {
                Error::Denied(what) => format!(
                    "权限不足（{what}）。请到 Settings › Plugins › PatchExport 点 Review Permissions 授权，\
                     并确认当前项目已信任（不在 Restricted Mode）。"
                ),
                other => other.to_string(),
            };
            host::notify(NotificationLevel::Error, "PatchExport 出错", &message);
        }
    }
}

impl Plugin for PatchExport {
    fn run_command(&mut self, id: &str, ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
        let branch_ref = || {
            ctx.git_action_context()
                .and_then(|c| c.branch)
                .map(|b| b.full_ref)
                .ok_or_else(|| Error::Failed("没有拿到所选分支".into()))
        };
        let result = match id {
            "export" => self.open(ctx, Base::Ask),
            "export-clipboard" => self.open(ctx, Base::Clipboard),
            // Git 分支右键：当前 HEAD 相对该分支的改动
            "export-from-branch" => branch_ref().and_then(|r| self.open(ctx, Base::Given(format!("RANGE:{r}")))),
            // Git 分支右键：该分支最新一次提交的文件
            "export-branch-tip" => branch_ref().and_then(|r| self.open(ctx, Base::Given(format!("COMMIT:{r}")))),
            // 项目树右键：选中的文件 / 目录
            "export-selected" => self.open(ctx, Base::Selection(ctx.selected_paths())),
            // 通知按钮回调：在 Finder / 资源管理器中定位导出的文件
            "reveal-result" => (|| {
                let project = ctx.project().ok_or_else(|| Error::Failed("没有打开的项目".into()))?;
                let path = arg.ok_or_else(|| Error::Failed("没有要定位的文件".into()))?;
                self.run_script(&project, &["reveal", path], None, None, None)?;
                Ok(())
            })(),
            _ => return Err(Error::NotFound(format!("command {id}"))),
        };
        report(result);
        Ok(None)
    }
}

impl Views for PatchExport {
    fn render(&mut self, _view: &str, _viewport: Option<Viewport>, ctx: &Invocation) -> Result<View, Error> {
        Ok(self.render_view(ctx))
    }

    fn handle(&mut self, _view: &str, event: ViewEvent, ctx: &Invocation) -> Result<(), Error> {
        let result = self.on_event(event, ctx);
        report(result);
        host::refresh_view(VIEW);
        Ok(())
    }
}

register_plugin!(PatchExport, views);
